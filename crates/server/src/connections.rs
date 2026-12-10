//! 連線設定的增修刪查、密碼加解密、測試連線

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_core::{
    connect::{self, ConnParams, SslMode},
    passfile, tls,
};
use pgmote_ops::doctor;
use pgmote_shared::{ConnectionInfo, ConnectionInput, IdResponse, Items, TestRequest, TestResult};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::{
    audit,
    auth::ClientIp,
    clock,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

const PEM_LIMIT: usize = 64 * 1024;

/// 本地儲存中的一筆連線設定
struct Row {
    info: ConnectionInfo,
    password_enc: Option<Vec<u8>>,
    root_cert: Option<String>,
    client_cert: Option<String>,
    client_key_enc: Option<Vec<u8>>,
}

const COLUMNS: &str = "id, name, host, port, database, username, password_mode, passfile_path, ssl_mode,
    ssl_root_cert, ssl_client_cert, created_at, updated_at, password_enc, ssl_client_key_enc";

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let root_cert: Option<String> = row.get(9)?;
    let client_cert: Option<String> = row.get(10)?;
    Ok(Row {
        info: ConnectionInfo {
            id: row.get(0)?,
            name: row.get(1)?,
            host: row.get(2)?,
            port: row.get(3)?,
            database: row.get(4)?,
            username: row.get(5)?,
            password_mode: row.get(6)?,
            passfile_path: row.get(7)?,
            ssl_mode: row.get(8)?,
            has_root_cert: root_cert.is_some(),
            has_client_cert: client_cert.is_some(),
            ssl_root_cert: root_cert.clone(),
            ssl_client_cert: client_cert.clone(),
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        },
        password_enc: row.get(13)?,
        root_cert,
        client_cert,
        client_key_enc: row.get(14)?,
    })
}

fn find(conn: &Connection, id: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM connections WHERE id = ?1"), [id], read_row).optional()
}

fn aad(id: i64, what: &str) -> Vec<u8> {
    format!("pgmote:conn:{id}:{what}").into_bytes()
}

fn dek(state: &AppState) -> ApiResult<Key> {
    state.auth().dek().ok_or_else(ApiErr::vault_locked)
}

fn none_if_blank(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

/// 把空字串當成沒填
fn normalize(mut input: ConnectionInput) -> ConnectionInput {
    input.name = input.name.trim().to_owned();
    input.host = input.host.trim().to_owned();
    input.password = input.password.filter(|text| !text.is_empty());
    input.passfile_path = none_if_blank(input.passfile_path);
    input.ssl_root_cert = none_if_blank(input.ssl_root_cert);
    input.ssl_client_cert = none_if_blank(input.ssl_client_cert);
    input.ssl_client_key = none_if_blank(input.ssl_client_key);
    input
}

/// 驗證的情境
struct Check {
    /// 要不要檢查名稱
    named: bool,
    /// 既有設定已經有儲存的密碼
    has_stored_password: bool,
    /// 既有設定已經有用戶端私鑰
    has_stored_key: bool,
}

fn validate(input: &ConnectionInput, check: &Check) -> ApiResult<()> {
    let mut fields = Fields::default();

    if check.named {
        let length = input.name.chars().count();
        fields.check((1..=64).contains(&length), "name", "名稱必須是 1 到 64 個字元");
    }
    let host_ok =
        (1..=255).contains(&input.host.len()) && !input.host.chars().any(|c| c.is_whitespace() || c.is_control());
    fields.check(host_ok, "host", "主機必須是 1 到 255 個字元，不含空白");
    fields.check((1..=65535).contains(&input.port), "port", "埠號必須在 1 到 65535 之間");
    for (field, value) in [("database", &input.database), ("username", &input.username)] {
        let ok = (1..=63).contains(&value.len()) && !value.contains('\0');
        fields.check(ok, field, "必須是 1 到 63 個位元組");
    }

    match input.password_mode.as_str() {
        "stored" => {
            let present = input.password.is_some() || check.has_stored_password;
            fields.check(present, "password", "選擇儲存密碼時必須輸入密碼");
            fields.check(input.passfile_path.is_none(), "passfile_path", "只有密碼檔模式可以填");
        }
        "prompt" => fields.check(input.passfile_path.is_none(), "passfile_path", "只有密碼檔模式可以填"),
        "passfile" => {
            fields.check(input.password.is_none(), "password", "密碼檔模式不可填密碼");
            let absolute = input.passfile_path.as_deref().is_some_and(|path| std::path::Path::new(path).is_absolute());
            fields.check(absolute, "passfile_path", "密碼檔模式必須填絕對路徑");
        }
        _ => fields.add("password_mode", "必須是 stored、prompt、passfile 之一"),
    }
    if input.password.as_deref().is_some_and(|password| password.chars().count() > 1024) {
        fields.add("password", "密碼最多 1024 個字元");
    }

    fields.check(SslMode::parse(&input.ssl_mode).is_some(), "ssl_mode", "不是支援的 TLS 模式");
    for (field, pem) in [("ssl_root_cert", &input.ssl_root_cert), ("ssl_client_cert", &input.ssl_client_cert)] {
        if let Some(pem) = pem {
            if pem.len() > PEM_LIMIT {
                fields.add(field, "憑證最多 64 KiB");
            } else if let Err(message) = tls::parse_certs(pem) {
                fields.add(field, message);
            }
        }
    }
    if let Some(pem) = &input.ssl_client_key {
        if pem.len() > PEM_LIMIT {
            fields.add("ssl_client_key", "私鑰最多 64 KiB");
        } else if let Err(message) = tls::parse_key(pem) {
            fields.add("ssl_client_key", message);
        }
    }
    let has_key = input.ssl_client_key.is_some() || (check.has_stored_key && input.ssl_client_cert.is_some());
    if input.ssl_client_cert.is_some() != has_key && !fields.has("ssl_client_key") {
        fields.add("ssl_client_key", "用戶端憑證與私鑰必須同時提供");
    }

    fields.finish()
}

fn is_unique_violation(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::ConstraintViolation)
}

fn name_conflict(error: rusqlite::Error) -> ApiErr {
    if is_unique_violation(&error) { ApiErr::conflict("已經有同名的連線設定") } else { error.into() }
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Items<ConnectionInfo>>> {
    let items = state
        .store
        .call(|conn| {
            let mut statement =
                conn.prepare(&format!("SELECT {COLUMNS} FROM connections ORDER BY name COLLATE NOCASE"))?;
            let rows = statement.query_map([], |row| read_row(row).map(|row| row.info))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<(StatusCode, Json<ConnectionInfo>)> {
    let input = normalize(input);
    validate(&input, &Check { named: true, has_stored_password: false, has_stored_key: false })?;
    let key = dek(&state)?;

    let name = input.name.clone();
    let info = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let now = clock::now();
            tx.execute(
                "INSERT INTO connections (name, host, port, database, username, password_mode, passfile_path,
                    ssl_mode, ssl_root_cert, ssl_client_cert, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                params![
                    input.name,
                    input.host,
                    input.port,
                    input.database,
                    input.username,
                    input.password_mode,
                    input.passfile_path,
                    input.ssl_mode,
                    input.ssl_root_cert,
                    input.ssl_client_cert,
                    now
                ],
            )?;
            let id = tx.last_insert_rowid();
            let password_enc = match (input.password_mode.as_str(), &input.password) {
                ("stored", Some(password)) => Some(crypto::seal(&key, &aad(id, "password"), password.as_bytes())),
                _ => None,
            };
            let key_enc =
                input.ssl_client_key.as_ref().map(|pem| crypto::seal(&key, &aad(id, "client_key"), pem.as_bytes()));
            tx.execute(
                "UPDATE connections SET password_enc = ?1, ssl_client_key_enc = ?2 WHERE id = ?3",
                params![password_enc, key_enc, id],
            )?;
            let row = find(&tx, id)?.expect("剛寫入的列一定存在");
            tx.commit()?;
            Ok(row.info)
        })
        .await
        .map_err(name_conflict)?;

    audit::record(&state, "connection.created", true, ip, Some(name), None).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<Json<ConnectionInfo>> {
    let input = normalize(input);
    let existing = state.store.call(move |conn| find(conn, id)).await?.ok_or_else(ApiErr::not_found)?;
    let check = Check {
        named: true,
        has_stored_password: existing.info.password_mode == "stored" && existing.password_enc.is_some(),
        has_stored_key: existing.client_key_enc.is_some(),
    };
    validate(&input, &check)?;
    let key = dek(&state)?;

    let old = &existing.info;
    let mut changed = Vec::new();
    let mut note = |field: &'static str, differs: bool| {
        if differs {
            changed.push(field);
        }
    };
    note("name", old.name != input.name);
    note("host", old.host != input.host);
    note("port", i64::from(old.port) != input.port);
    note("database", old.database != input.database);
    note("username", old.username != input.username);
    note("password_mode", old.password_mode != input.password_mode);
    note("password", input.password.is_some());
    note("passfile_path", old.passfile_path != input.passfile_path);
    note("ssl_mode", old.ssl_mode != input.ssl_mode);
    note("ssl_root_cert", existing.root_cert != input.ssl_root_cert);
    note("ssl_client_cert", existing.client_cert != input.ssl_client_cert);
    note("ssl_client_key", input.ssl_client_key.is_some());

    let password_enc = match (input.password_mode.as_str(), &input.password) {
        ("stored", Some(password)) => Some(crypto::seal(&key, &aad(id, "password"), password.as_bytes())),
        ("stored", None) => existing.password_enc.clone(),
        _ => None,
    };
    let key_enc = match (&input.ssl_client_cert, &input.ssl_client_key) {
        (Some(_), Some(pem)) => Some(crypto::seal(&key, &aad(id, "client_key"), pem.as_bytes())),
        (Some(_), None) => existing.client_key_enc.clone(),
        _ => None,
    };

    let name = input.name.clone();
    let info = state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE connections
                 SET name = ?1, host = ?2, port = ?3, database = ?4, username = ?5, password_mode = ?6,
                     password_enc = ?7, passfile_path = ?8, ssl_mode = ?9, ssl_root_cert = ?10,
                     ssl_client_cert = ?11, ssl_client_key_enc = ?12, updated_at = ?13
                 WHERE id = ?14",
                params![
                    input.name,
                    input.host,
                    input.port,
                    input.database,
                    input.username,
                    input.password_mode,
                    password_enc,
                    input.passfile_path,
                    input.ssl_mode,
                    input.ssl_root_cert,
                    input.ssl_client_cert,
                    key_enc,
                    clock::now(),
                    id
                ],
            )?;
            Ok(find(conn, id)?.map(|row| row.info))
        })
        .await
        .map_err(name_conflict)?
        .ok_or_else(ApiErr::not_found)?;

    audit::record(&state, "connection.updated", true, ip, Some(name), Some(changed.join(","))).await;
    Ok(Json(info))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let name = state
        .store
        .call(move |conn| {
            let name = find(conn, id)?.map(|row| row.info.name);
            conn.execute("DELETE FROM connections WHERE id = ?1", [id])?;
            Ok(name)
        })
        .await?
        .ok_or_else(ApiErr::not_found)?;

    state.close_links_of_connection(id);
    audit::record(&state, "connection.deleted", true, ip, Some(name), None).await;
    Ok(Json(IdResponse { id }))
}

/// 讀密碼檔並找出符合的密碼
async fn passfile_password(path: &str, input: &ConnectionInput) -> ApiResult<Zeroizing<String>> {
    let content = tokio::fs::read_to_string(path)
        .await
        .map(Zeroizing::new)
        .map_err(|e| ApiErr::field("passfile_path", format!("讀不到密碼檔：{}", e.kind())))?;
    passfile::lookup(&content, &input.host, input.port as u16, &input.database, &input.username)
        .ok_or_else(|| ApiErr::field("passfile_path", "密碼檔中沒有符合這個主機、埠號、資料庫、使用者的項目"))
}

/// 可用來連線的參數，以及它的來源
pub struct Resolved {
    pub params: ConnParams,
    pub name: String,
    pub connection_id: Option<i64>,
}

/// 由未儲存的輸入內容組出連線參數
pub async fn resolve_input(input: ConnectionInput, named: bool) -> ApiResult<Resolved> {
    let mut input = normalize(input);
    validate(&input, &Check { named, has_stored_password: false, has_stored_key: false })?;

    let password = match input.password_mode.as_str() {
        "passfile" => Some(passfile_password(input.passfile_path.as_deref().unwrap_or(""), &input).await?),
        _ => input.password.take().map(Zeroizing::new),
    };
    Ok(Resolved {
        params: ConnParams {
            host: input.host,
            port: input.port as u16,
            database: input.database,
            username: input.username,
            password,
            ssl_mode: SslMode::parse(&input.ssl_mode).expect("已驗證"),
            root_cert: input.ssl_root_cert,
            client_cert: input.ssl_client_cert,
            client_key: input.ssl_client_key.map(Zeroizing::new),
        },
        name: input.name,
        connection_id: None,
    })
}

fn decrypt(key: &Key, id: i64, what: &str, sealed: &[u8]) -> ApiResult<Zeroizing<String>> {
    let plain = crypto::open(key, &aad(id, what), sealed).ok_or_else(|| ApiErr::internal("已存的密文解不開"))?;
    String::from_utf8(plain.to_vec()).map(Zeroizing::new).map_err(ApiErr::internal)
}

/// 由已儲存的連線設定組出連線參數
pub async fn resolve_stored(state: &AppState, id: i64, given: Option<String>) -> ApiResult<Resolved> {
    let given = given.filter(|text| !text.is_empty()).map(Zeroizing::new);
    let row = state.store.call(move |conn| find(conn, id)).await?.ok_or_else(ApiErr::not_found)?;
    let info = &row.info;

    let password = match info.password_mode.as_str() {
        "stored" => match &row.password_enc {
            Some(sealed) => Some(decrypt(&dek(state)?, id, "password", sealed)?),
            None => None,
        },
        "prompt" => Some(given.ok_or_else(|| ApiErr::field("password", "這個連線每次都要輸入密碼"))?),
        _ => {
            let lookup = ConnectionInput {
                host: info.host.clone(),
                port: i64::from(info.port),
                database: info.database.clone(),
                username: info.username.clone(),
                ..ConnectionInput::default()
            };
            Some(passfile_password(info.passfile_path.as_deref().unwrap_or(""), &lookup).await?)
        }
    };
    let client_key = match &row.client_key_enc {
        Some(sealed) => Some(decrypt(&dek(state)?, id, "client_key", sealed)?),
        None => None,
    };

    Ok(Resolved {
        params: ConnParams {
            host: info.host.clone(),
            port: info.port,
            database: info.database.clone(),
            username: info.username.clone(),
            password,
            ssl_mode: SslMode::parse(&info.ssl_mode).unwrap_or(SslMode::Prefer),
            root_cert: row.root_cert.clone(),
            client_cert: row.client_cert.clone(),
            client_key,
        },
        name: info.name.clone(),
        connection_id: Some(id),
    })
}

pub async fn test(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<TestRequest>,
) -> ApiResult<Json<TestResult>> {
    let resolved = match (request.connection_id, request.params) {
        (Some(id), None) => resolve_stored(&state, id, request.password).await?,
        (None, Some(params)) => resolve_input(params, false).await?,
        _ => return Err(ApiErr::field("connection_id", "connection_id 與 params 必須恰好提供一個")),
    };

    let result = match connect::connect(&resolved.params).await {
        Ok(connected) => TestResult {
            ok: true,
            server_version: Some(connected.server_version),
            tls: Some(connected.tls),
            diagnosis: None,
        },
        Err(failure) => TestResult {
            ok: false,
            server_version: None,
            tls: None,
            diagnosis: Some(doctor::diagnose(&failure, &resolved.params)),
        },
    };
    Ok(Json(result))
}

/// 連線設定是「儲存密碼」且帳號相同時，換成新密碼；回傳是否有更新
pub async fn store_new_password(state: &AppState, id: i64, username: &str, password: &str) -> ApiResult<bool> {
    let existing = state.store.call(move |conn| find(conn, id)).await?.ok_or_else(ApiErr::not_found)?;
    if existing.info.password_mode != "stored" || existing.info.username != username {
        return Ok(false);
    }
    let key = dek(state)?;
    let sealed = crypto::seal(&key, &aad(id, "password"), password.as_bytes());
    let now = clock::now();
    state
        .store
        .call(move |conn| {
            conn.execute("UPDATE connections SET password_enc = ?1, updated_at = ?2 WHERE id = ?3", params![sealed, now, id])
        })
        .await?;
    Ok(true)
}
