//! 連線設定的增修刪查、密碼加解密、測試連線

use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_core::{
    connect::{self, ConnParams, SslMode},
    ident, passfile, service, tls,
};
use pgmote_ops::doctor;
use pgmote_shared::{
    ConnectionExtra, ConnectionInfo, ConnectionInput, IdResponse, Items, Permission, TestRequest, TestResult,
};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::io::AsyncReadExt;
use zeroize::Zeroizing;

use crate::{
    audit,
    auth::{Account, Actor},
    clock,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    ssh::{self, Profile},
    state::AppState,
    tunnel::Tunnel,
};

const PEM_LIMIT: usize = 64 * 1024;
/// 密碼檔與服務檔的大小上限
const FILE_LIMIT: u64 = 1024 * 1024;
const PARAM_LIMIT: usize = 50;

/// 本地儲存中的一筆連線設定
struct Row {
    info: ConnectionInfo,
    password_enc: Option<Vec<u8>>,
    root_cert: Option<String>,
    client_cert: Option<String>,
    client_key_enc: Option<Vec<u8>>,
}

const COLUMNS: &str = "id, name, host, port, database, username, password_mode, passfile_path, ssl_mode,
    ssl_root_cert, ssl_client_cert, created_at, updated_at, password_enc, ssl_client_key_enc,
    service_file, service_name, connect_timeout, role, params,
    COALESCE((SELECT s.tunnel FROM ssh_profiles s WHERE s.connection_id = connections.id), 0)";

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
            extra: ConnectionExtra {
                service_file: row.get(15)?,
                service_name: row.get(16)?,
                connect_timeout: row.get(17)?,
                role: row.get(18)?,
                params: row
                    .get::<_, Option<String>>(19)?
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .unwrap_or_default(),
            },
            ssh_tunnel: row.get(20)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        },
        password_enc: row.get(13)?,
        root_cert,
        client_cert,
        client_key_enc: row.get(14)?,
    })
}

/// 只找得到自己的連線，別人的當作不存在
fn find(conn: &Connection, owner: i64, id: i64) -> rusqlite::Result<Option<Row>> {
    let sql = format!("SELECT {COLUMNS} FROM connections WHERE id = ?1 AND owner_user_id = ?2");
    conn.query_row(&sql, [id, owner], read_row).optional()
}

/// 密碼檔與服務檔在 pgMote 主機上，可能含別人的密碼，要另外授權才能用
fn check_host_files(account: &Account, password_mode: &str, extra: &ConnectionExtra) -> ApiResult<()> {
    if password_mode == "passfile" || extra.service_file.is_some() || extra.service_name.is_some() {
        account.require(Permission::HostFiles)?;
    }
    Ok(())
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
    let trimmed = |value: Option<String>| none_if_blank(value).map(|text| text.trim().to_owned());
    let extra = &mut input.extra;
    extra.service_file = trimmed(extra.service_file.take());
    extra.service_name = trimmed(extra.service_name.take());
    extra.role = trimmed(extra.role.take());
    extra.params = extra.params.iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect();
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
    /// 這條連線走 SSH 通道
    tunnel: bool,
}

impl Check {
    fn fresh(named: bool) -> Self {
        Self { named, has_stored_password: false, has_stored_key: false, tunnel: false }
    }

    fn existing(named: bool, row: &Row) -> Self {
        Self {
            named,
            has_stored_password: row.info.password_mode == "stored" && row.password_enc.is_some(),
            has_stored_key: row.client_key_enc.is_some(),
            tunnel: row.info.ssh_tunnel,
        }
    }
}

fn params_json(params: &[String]) -> Option<String> {
    if params.is_empty() { None } else { serde_json::to_string(params).ok() }
}

fn validate_extra(extra: &ConnectionExtra, fields: &mut Fields) {
    if extra.service_file.is_some() || extra.service_name.is_some() {
        let absolute = extra.service_file.as_deref().is_some_and(|path| std::path::Path::new(path).is_absolute());
        fields.check(absolute, "service_file", "服務檔要填絕對路徑");
        let named = extra.service_name.as_deref().is_some_and(|name| name.len() <= 200 && !name.contains(['[', ']', '\n']));
        fields.check(named, "service_name", "服務名稱必填，最多 200 位元組，不含方括號");
    }
    if let Some(seconds) = extra.connect_timeout {
        fields.check((1..=300).contains(&seconds), "connect_timeout", "連線逾時必須是 1 到 300 秒");
    }
    if let Some(role) = &extra.role {
        fields.check(role.len() <= 63 && !role.contains('\0'), "role", "必須是 1 到 63 個位元組");
    }
    fields.check(extra.params.len() <= PARAM_LIMIT, "params", "參數最多 50 項");
    for param in &extra.params {
        let ok = param.split_once('=').is_some_and(|(name, value)| {
            ident::is_setting(name.trim()) && value.len() <= 1000 && !value.contains('\0')
        });
        if !ok {
            fields.add("params", format!("「{param}」要寫成 名稱=值，名稱只能用英數、底線、句點"));
            break;
        }
    }
}

fn validate(input: &ConnectionInput, check: &Check) -> ApiResult<()> {
    let mut fields = Fields::default();

    if check.named {
        let length = input.name.chars().count();
        fields.check((1..=64).contains(&length), "name", "名稱必須是 1 到 64 個字元");
    }
    // 有服務檔時，留空的欄位由服務檔補上
    let service = input.extra.service_name.is_some();
    let host_ok = (service && input.host.is_empty())
        || ((1..=255).contains(&input.host.len())
            && !input.host.chars().any(|c| c.is_whitespace() || c.is_control()));
    fields.check(host_ok, "host", "主機必須是 1 到 255 個字元，不含空白");
    if check.tunnel && input.host.starts_with('/') {
        fields.add("host", "走 SSH 通道時主機不能是 socket 目錄");
    }
    let port_ok = (1..=65535).contains(&input.port) || (service && input.port == 0);
    fields.check(port_ok, "port", "埠號必須在 1 到 65535 之間");
    for (field, value) in [("database", &input.database), ("username", &input.username)] {
        let ok = ((1..=63).contains(&value.len()) && !value.contains('\0')) || (service && value.is_empty());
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
            let from_service = service && input.passfile_path.is_none();
            fields.check(absolute || from_service, "passfile_path", "密碼檔模式必須填絕對路徑");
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

    validate_extra(&input.extra, &mut fields);
    fields.finish()
}

fn is_unique_violation(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::ConstraintViolation)
}

fn name_conflict(error: rusqlite::Error) -> ApiErr {
    if is_unique_violation(&error) { ApiErr::conflict("已經有同名的連線設定") } else { error.into() }
}

pub async fn list(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<Items<ConnectionInfo>>> {
    let items = state
        .store
        .call(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM connections WHERE owner_user_id = ?1 ORDER BY name COLLATE NOCASE"
            ))?;
            let rows = statement.query_map([account.id], |row| read_row(row).map(|row| row.info))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<(StatusCode, Json<ConnectionInfo>)> {
    let input = normalize(input);
    check_host_files(&account, &input.password_mode, &input.extra)?;
    validate(&input, &Check::fresh(true))?;
    let key = dek(&state)?;

    let owner = account.id;
    let name = input.name.clone();
    let info = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let now = clock::now();
            tx.execute(
                "INSERT INTO connections (owner_user_id, name, host, port, database, username, password_mode, passfile_path,
                    ssl_mode, ssl_root_cert, ssl_client_cert, created_at, updated_at,
                    service_file, service_name, connect_timeout, role, params)
                 VALUES (?17, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, ?14, ?15, ?16)",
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
                    now,
                    input.extra.service_file,
                    input.extra.service_name,
                    input.extra.connect_timeout,
                    input.extra.role,
                    params_json(&input.extra.params),
                    owner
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
            let row = find(&tx, owner, id)?.expect("剛寫入的列一定存在");
            tx.commit()?;
            Ok(row.info)
        })
        .await
        .map_err(name_conflict)?;

    audit::record(&state, "connection.created", true, who, Some(name), None).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<Json<ConnectionInfo>> {
    let input = normalize(input);
    let owner = account.id;
    let existing = state.store.call(move |conn| find(conn, owner, id)).await?.ok_or_else(ApiErr::not_found)?;
    check_host_files(&account, &input.password_mode, &input.extra)?;
    validate(&input, &Check::existing(true, &existing))?;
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
    note("service_file", old.extra.service_file != input.extra.service_file);
    note("service_name", old.extra.service_name != input.extra.service_name);
    note("connect_timeout", old.extra.connect_timeout != input.extra.connect_timeout);
    note("role", old.extra.role != input.extra.role);
    note("params", old.extra.params != input.extra.params);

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
                     ssl_client_cert = ?11, ssl_client_key_enc = ?12, updated_at = ?13,
                     service_file = ?15, service_name = ?16, connect_timeout = ?17, role = ?18, params = ?19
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
                    id,
                    input.extra.service_file,
                    input.extra.service_name,
                    input.extra.connect_timeout,
                    input.extra.role,
                    params_json(&input.extra.params)
                ],
            )?;
            Ok(find(conn, owner, id)?.map(|row| row.info))
        })
        .await
        .map_err(name_conflict)?
        .ok_or_else(ApiErr::not_found)?;

    audit::record(&state, "connection.updated", true, who, Some(name), Some(changed.join(","))).await;
    Ok(Json(info))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let name = state
        .store
        .call(move |conn| {
            let name = find(conn, account.id, id)?.map(|row| row.info.name);
            conn.execute("DELETE FROM connections WHERE id = ?1 AND owner_user_id = ?2", [id, account.id])?;
            Ok(name)
        })
        .await?
        .ok_or_else(ApiErr::not_found)?;

    state.close_links_of_connection(id);
    audit::record(&state, "connection.deleted", true, who, Some(name), None).await;
    Ok(Json(IdResponse { id }))
}

/// 讀使用者指定的設定檔；只讀一般檔案，超過上限就拒絕
async fn read_config(path: &str, field: &str, label: &str) -> ApiResult<Zeroizing<String>> {
    let failed = |e: std::io::Error| ApiErr::field(field, format!("讀不到{label}：{}", e.kind()));
    let file = tokio::fs::File::open(path).await.map_err(failed)?;
    let meta = file.metadata().await.map_err(failed)?;
    if !meta.is_file() || meta.len() > FILE_LIMIT {
        return Err(ApiErr::field(field, format!("{label}必須是一般檔案，最多 1 MiB")));
    }
    let mut content = Zeroizing::new(String::new());
    file.take(FILE_LIMIT).read_to_string(&mut content).await.map_err(failed)?;
    Ok(content)
}

/// 讀密碼檔並找出符合的密碼
async fn passfile_password(path: &str, input: &ConnectionInput) -> ApiResult<Zeroizing<String>> {
    let content = read_config(path, "passfile_path", "密碼檔").await?;
    passfile::lookup(&content, &input.host, input.port as u16, &input.database, &input.username)
        .ok_or_else(|| ApiErr::field("passfile_path", "密碼檔中沒有符合這個主機、埠號、資料庫、使用者的項目"))
}

/// 用服務檔補上留空的欄位，回傳檔內的密碼；TLS 模式取較嚴格的一個
async fn fill_from_service(input: &mut ConnectionInput) -> ApiResult<Option<Zeroizing<String>>> {
    let (Some(path), Some(name)) = (&input.extra.service_file, &input.extra.service_name) else { return Ok(None) };
    let content = read_config(path, "service_file", "服務檔").await?;
    let found = service::lookup(&content, name)
        .ok_or_else(|| ApiErr::field("service_name", format!("服務檔裡沒有「{name}」這個服務")))?;

    let invalid = |key: &str| ApiErr::field("service_name", format!("服務檔裡這個服務的 {key} 格式不對"));
    if input.host.is_empty() {
        input.host = found.host.unwrap_or_default();
    }
    if input.port == 0 {
        input.port = match &found.port {
            Some(port) => port.parse().map_err(|_| invalid("port"))?,
            None => 5432,
        };
    }
    if input.username.is_empty() {
        input.username = found.username.unwrap_or_default();
    }
    if input.database.is_empty() {
        input.database = found.database.unwrap_or_else(|| input.username.clone());
    }
    if let Some(mode) = found.ssl_mode {
        let theirs = if mode == "allow" { Some(SslMode::Prefer) } else { SslMode::parse(&mode) };
        if theirs.ok_or_else(|| invalid("sslmode"))? > SslMode::parse(&input.ssl_mode).unwrap_or(SslMode::Prefer) {
            input.ssl_mode = mode;
        }
    }
    if let (None, Some(seconds)) = (input.extra.connect_timeout, &found.connect_timeout) {
        // 服務檔寫 0 代表不限時，這裡沿用預設值
        input.extra.connect_timeout = Some(seconds.parse().map_err(|_| invalid("connect_timeout"))?).filter(|s| *s != 0);
    }
    for (value, field, key) in
        [(&input.host, "host", "host"), (&input.username, "username", "user"), (&input.database, "database", "dbname")]
    {
        if value.is_empty() {
            return Err(ApiErr::field(field, format!("服務檔沒有寫 {key}，請在這裡填")));
        }
    }
    Ok(found.password)
}

/// 可用來連線的參數，以及它的來源
pub struct Resolved {
    pub params: ConnParams,
    pub name: String,
    pub connection_id: Option<i64>,
    pub tunnel: Option<Arc<Tunnel>>,
}

/// 把輸入內容、密碼、私鑰、SSH 設定組成連線參數
async fn assemble(
    mut input: ConnectionInput,
    password: Option<Zeroizing<String>>,
    client_key: Option<Zeroizing<String>>,
    profile: Option<Profile>,
    connection_id: Option<i64>,
) -> ApiResult<Resolved> {
    let service_password = fill_from_service(&mut input).await?;
    if input.extra.service_name.is_some() {
        validate(&input, &Check { named: false, has_stored_password: true, has_stored_key: true, tunnel: profile.is_some() })?;
    }
    let password = match input.password_mode.as_str() {
        "passfile" => match (service_password, &input.passfile_path) {
            (Some(password), _) => Some(password),
            (None, Some(path)) => Some(passfile_password(path, &input).await?),
            (None, None) => return Err(ApiErr::field("passfile_path", "服務檔沒有寫密碼，請填密碼檔")),
        },
        _ => password,
    };
    let tunnel = profile.map(|profile| Tunnel::new(profile, &input.host));
    let settings = input
        .extra
        .params
        .iter()
        .filter_map(|param| param.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok(Resolved {
        params: ConnParams {
            host: input.host,
            port: input.port as u16,
            database: input.database,
            username: input.username,
            password,
            ssl_mode: SslMode::parse(&input.ssl_mode).unwrap_or(SslMode::Prefer),
            root_cert: input.ssl_root_cert,
            client_cert: input.ssl_client_cert,
            client_key,
            connect_timeout: input.extra.connect_timeout.map(|s| Duration::from_secs(s.unsigned_abs())),
            settings,
            role: input.extra.role,
            dialer: tunnel.clone().map(|tunnel| tunnel as _),
        },
        name: input.name,
        connection_id,
        tunnel,
    })
}

/// 由未儲存的輸入內容組出連線參數
pub async fn resolve_input(account: &Account, input: ConnectionInput, named: bool) -> ApiResult<Resolved> {
    account.require(Permission::ConnectionsManage)?;
    let mut input = normalize(input);
    check_host_files(account, &input.password_mode, &input.extra)?;
    validate(&input, &Check::fresh(named))?;
    let password = input.password.take().map(Zeroizing::new);
    let client_key = input.ssl_client_key.take().map(Zeroizing::new);
    assemble(input, password, client_key, None, None).await
}

fn decrypt(key: &Key, id: i64, what: &str, sealed: &[u8]) -> ApiResult<Zeroizing<String>> {
    let plain = crypto::open(key, &aad(id, what), sealed).ok_or_else(|| ApiErr::internal("已存的密文解不開"))?;
    String::from_utf8(plain.to_vec()).map(Zeroizing::new).map_err(ApiErr::internal)
}

/// 這條連線啟用通道時的 SSH 設定
async fn tunnel_profile(state: &AppState, id: i64) -> ApiResult<Option<Profile>> {
    Ok(ssh::load(state, id).await?.filter(|profile| profile.tunnel))
}

/// 由編輯中的內容組出連線參數，沒重填的密碼與私鑰沿用已儲存的
async fn resolve_edited(state: &AppState, account: &Account, id: i64, input: ConnectionInput) -> ApiResult<Resolved> {
    account.require(Permission::ConnectionsManage)?;
    let mut input = normalize(input);
    let owner = account.id;
    let row = state.store.call(move |conn| find(conn, owner, id)).await?.ok_or_else(ApiErr::not_found)?;
    check_host_files(account, &input.password_mode, &input.extra)?;
    validate(&input, &Check::existing(false, &row))?;
    let password = match (input.password.take(), &row.password_enc) {
        (Some(password), _) => Some(Zeroizing::new(password)),
        (None, Some(sealed)) if input.password_mode == "stored" => Some(decrypt(&dek(state)?, id, "password", sealed)?),
        _ => None,
    };
    let client_key = match (input.ssl_client_key.take(), &row.client_key_enc) {
        (Some(pem), _) => Some(Zeroizing::new(pem)),
        (None, Some(sealed)) if input.ssl_client_cert.is_some() => Some(decrypt(&dek(state)?, id, "client_key", sealed)?),
        _ => None,
    };
    let profile = tunnel_profile(state, id).await?;
    assemble(input, password, client_key, profile, Some(id)).await
}

/// 由已儲存的連線設定組出連線參數
pub async fn resolve_stored(state: &AppState, account: &Account, id: i64, given: Option<String>) -> ApiResult<Resolved> {
    let given = given.filter(|text| !text.is_empty()).map(Zeroizing::new);
    let owner = account.id;
    let row = state.store.call(move |conn| find(conn, owner, id)).await?.ok_or_else(ApiErr::not_found)?;
    check_host_files(account, &row.info.password_mode, &row.info.extra)?;
    let password = match (row.info.password_mode.as_str(), &row.password_enc) {
        ("stored", Some(sealed)) => Some(decrypt(&dek(state)?, id, "password", sealed)?),
        ("prompt", _) => Some(given.ok_or_else(|| ApiErr::field("password", "這個連線每次都要輸入密碼"))?),
        _ => None,
    };
    let client_key = match &row.client_key_enc {
        Some(sealed) => Some(decrypt(&dek(state)?, id, "client_key", sealed)?),
        None => None,
    };
    let profile = tunnel_profile(state, id).await?;
    let info = row.info;
    let input = ConnectionInput {
        name: info.name,
        host: info.host,
        port: i64::from(info.port),
        database: info.database,
        username: info.username,
        password_mode: info.password_mode,
        passfile_path: info.passfile_path,
        ssl_mode: info.ssl_mode,
        ssl_root_cert: row.root_cert,
        ssl_client_cert: row.client_cert,
        extra: info.extra,
        ..ConnectionInput::default()
    };
    assemble(input, password, client_key, profile, Some(id)).await
}

/// 走 SSH 通道的連線先登入 SSH，主機金鑰與帳密的問題在這裡回報
pub async fn prepare_tunnel(state: &AppState, resolved: &Resolved, who: Actor) -> ApiResult<()> {
    let Some(tunnel) = &resolved.tunnel else { return Ok(()) };
    match tunnel.ready().await {
        Ok(()) => Ok(()),
        Err(e) => Err(e.into_api(state, who, &resolved.name).await),
    }
}

pub async fn test(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<TestRequest>,
) -> ApiResult<Json<TestResult>> {
    let resolved = match (request.connection_id, request.params) {
        (Some(id), None) => resolve_stored(&state, &account, id, request.password).await?,
        (Some(id), Some(params)) => resolve_edited(&state, &account, id, params).await?,
        (None, Some(params)) => resolve_input(&account, params, false).await?,
        (None, None) => return Err(ApiErr::field("connection_id", "connection_id 與 params 至少要提供一個")),
    };
    prepare_tunnel(&state, &resolved, who).await?;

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
pub async fn store_new_password(
    state: &AppState,
    owner: i64,
    id: i64,
    username: &str,
    password: &str,
) -> ApiResult<bool> {
    let existing = state.store.call(move |conn| find(conn, owner, id)).await?.ok_or_else(ApiErr::not_found)?;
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
