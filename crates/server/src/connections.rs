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
    CONNECTION_COLORS, ConnectionExtra, ConnectionInfo, ConnectionInput, ConnectionMeta, IdResponse, Items, Permission,
    TestRequest, TestResult,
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
    groups, shares,
    ssh::{self, Profile},
    state::AppState,
    tunnel::Tunnel,
    users,
};

const PEM_LIMIT: usize = 64 * 1024;
/// 密碼檔與服務檔的大小上限
const FILE_LIMIT: u64 = 1024 * 1024;
const PARAM_LIMIT: usize = 50;
const TAG_LIMIT: usize = 10;
/// 連線時執行的語句的大小上限
const ON_CONNECT_LIMIT: usize = 4096;

/// 本地儲存中的一筆連線設定
pub struct Row {
    pub info: ConnectionInfo,
    owner_id: i64,
    password_enc: Option<Vec<u8>>,
    root_cert: Option<String>,
    client_cert: Option<String>,
    client_key_enc: Option<Vec<u8>>,
}

const COLUMNS: &str = "id, name, host, port, database, username, password_mode, passfile_path, ssl_mode,
    ssl_root_cert, ssl_client_cert, created_at, updated_at, password_enc, ssl_client_key_enc,
    service_file, service_name, connect_timeout, role, params,
    COALESCE((SELECT s.tunnel FROM ssh_profiles s WHERE s.connection_id = connections.id), 0),
    group_id, tags, color, on_connect_sql,
    EXISTS (SELECT 1 FROM connection_shares s WHERE s.connection_id = connections.id), owner_user_id";

/// 自己的，或共用給自己與自己角色的；?1 是帳號編號
const VISIBLE: &str = "(owner_user_id = ?1 OR id IN (SELECT connection_id FROM connection_shares
    WHERE user_id = ?1 OR role_id = (SELECT role_id FROM users WHERE id = ?1)))";

fn json_list(text: Option<String>) -> Vec<String> {
    text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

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
                params: json_list(row.get(19)?),
                on_connect_sql: row.get(24)?,
            },
            ssh_tunnel: row.get(20)?,
            meta: ConnectionMeta { group_id: row.get(21)?, tags: json_list(row.get(22)?), color: row.get(23)? },
            owner: None,
            shared: row.get(25)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        },
        owner_id: row.get(26)?,
        password_enc: row.get(13)?,
        root_cert,
        client_cert,
        client_key_enc: row.get(14)?,
    })
}

/// 找自己的連線與共用給自己的連線，其他的當作不存在
fn find(conn: &Connection, user: i64, id: i64) -> rusqlite::Result<Option<Row>> {
    let sql = format!("SELECT {COLUMNS} FROM connections WHERE id = ?2 AND {VISIBLE}");
    conn.query_row(&sql, [user, id], read_row).optional()
}

/// 只有擁有者能做的動作用這個取得連線
pub async fn owned(state: &AppState, account: &Account, id: i64) -> ApiResult<Row> {
    let user = account.id;
    let row = state.store.call(move |conn| find(conn, user, id)).await?.ok_or_else(ApiErr::not_found)?;
    if row.owner_id == user { Ok(row) } else { Err(ApiErr::owner_only()) }
}

/// 寫入前在同一個交易裡再確認一次，避免擁有權剛轉走
pub fn check_owner(conn: &Connection, user: i64, id: i64) -> ApiResult<()> {
    match find(conn, user, id)? {
        Some(row) if row.owner_id == user => Ok(()),
        Some(_) => Err(ApiErr::owner_only()),
        None => Err(ApiErr::not_found()),
    }
}

/// 換擁有者：各自留著自己的資料庫帳密，其他屬於個人的設定都清掉；回傳新的名稱
pub fn hand_over(conn: &Connection, key: &Key, id: i64, from: &Account, to: i64) -> ApiResult<String> {
    check_owner(conn, from.id, id)?;
    let row = find(conn, from.id, id)?.ok_or_else(ApiErr::not_found)?;
    let theirs = shares::saved(conn, id, to)?;
    let given = theirs.as_ref().map(|saved| saved.password(key, id, to)).transpose()?.flatten();
    let kept = row.password_enc.as_deref().map(|sealed| decrypt(key, id, "password", sealed)).transpose()?;

    let name = users::free_name(conn, to, &row.info.name, &from.username)?;
    let username = theirs.map_or_else(|| row.info.username.clone(), |saved| saved.username);
    let mode = if given.is_some() { "stored" } else { "prompt" };
    let sealed = given.map(|text| crypto::seal(key, &aad(id, "password"), text.as_bytes()));
    conn.execute(
        "UPDATE connections
         SET owner_user_id = ?1, name = ?2, username = ?3, password_mode = ?4, password_enc = ?5, passfile_path = NULL,
             ssl_client_cert = NULL, ssl_client_key_enc = NULL, role = NULL, params = NULL, on_connect_sql = NULL,
             group_id = NULL, updated_at = ?6
         WHERE id = ?7",
        params![to, name, username, mode, sealed, clock::now(), id],
    )?;
    conn.execute("UPDATE ssh_profiles SET secret_enc = x'' WHERE connection_id = ?1", [id])?;
    shares::moved(conn, id, to)?;
    shares::keep(conn, key, id, from.id, &row.info.username, kept.as_ref())?;
    Ok(name)
}

/// 是不是別人共用給我的；看不到的連線回 404
pub async fn borrowed(state: &AppState, account: &Account, id: i64) -> ApiResult<bool> {
    let user = account.id;
    let row = state.store.call(move |conn| find(conn, user, id)).await?.ok_or_else(ApiErr::not_found)?;
    Ok(row.owner_id != user)
}

/// 被共用的人看到的樣子：只留連線的位置，帳號換成自己記住的
fn lent(info: ConnectionInfo, owner: String, mine: Option<&shares::Saved>) -> ConnectionInfo {
    ConnectionInfo {
        username: mine.map(|saved| saved.username.clone()).unwrap_or_default(),
        password_mode: if mine.is_some_and(shares::Saved::has_password) { "stored" } else { "prompt" }.into(),
        passfile_path: None,
        has_client_cert: false,
        ssl_client_cert: None,
        extra: ConnectionExtra { connect_timeout: info.extra.connect_timeout, ..ConnectionExtra::default() },
        meta: ConnectionMeta { group_id: None, ..info.meta },
        owner: Some(owner),
        shared: false,
        ..info
    }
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

pub fn dek(state: &AppState) -> ApiResult<Key> {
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
    extra.on_connect_sql = trimmed(extra.on_connect_sql.take());
    input.meta = normalize_meta(input.meta);
    input
}

/// 去掉空白與重複的標籤
fn normalize_meta(mut meta: ConnectionMeta) -> ConnectionMeta {
    let mut tags = Vec::new();
    for tag in meta.tags.iter().map(|tag| tag.trim()).filter(|tag| !tag.is_empty()) {
        if !tags.iter().any(|known| known == tag) {
            tags.push(tag.to_owned());
        }
    }
    meta.tags = tags;
    meta.color = none_if_blank(meta.color);
    meta
}

fn validate_meta(meta: &ConnectionMeta, fields: &mut Fields) {
    fields.check(meta.tags.len() <= TAG_LIMIT, "tags", "標籤最多 10 個");
    let ok = |tag: &String| tag.chars().count() <= 30 && !tag.chars().any(char::is_control);
    fields.check(meta.tags.iter().all(ok), "tags", "每個標籤最多 30 個字元");
    let known = |color: &String| CONNECTION_COLORS.iter().any(|(name, _)| name == color);
    fields.check(meta.color.as_ref().is_none_or(known), "color", "沒有這個顏色");
}

fn unknown_group() -> ApiErr {
    ApiErr::field("group_id", "沒有這個分組")
}

fn group_ok(conn: &Connection, user: i64, meta: &ConnectionMeta) -> rusqlite::Result<bool> {
    meta.group_id.map_or(Ok(true), |id| groups::is_mine(conn, user, id))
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

fn list_json(items: &[String]) -> Option<String> {
    if items.is_empty() { None } else { serde_json::to_string(items).ok() }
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
    if let Some(sql) = &extra.on_connect_sql {
        fields.check(sql.len() <= ON_CONNECT_LIMIT && !sql.contains('\0'), "on_connect_sql", "連入後執行的語句最多 4 KiB");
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
    validate_meta(&input.meta, &mut fields);
    fields.finish()
}

pub fn is_unique_violation(error: &rusqlite::Error) -> bool {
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
                "SELECT {COLUMNS}, (SELECT display_name FROM users u WHERE u.id = owner_user_id)
                 FROM connections WHERE {VISIBLE} ORDER BY name COLLATE NOCASE"
            ))?;
            let mine = shares::saved_by(conn, account.id)?;
            let rows = statement.query_map([account.id], |row| {
                let owner: String = row.get(27)?;
                let row = read_row(row)?;
                let saved = mine.get(&row.info.id);
                Ok(if row.owner_id == account.id { row.info } else { lent(row.info, owner, saved) })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

/// 自己的全部連線
pub fn mine(conn: &Connection, user: i64) -> rusqlite::Result<Vec<Row>> {
    let sql = format!("SELECT {COLUMNS} FROM connections WHERE owner_user_id = ?1 ORDER BY name COLLATE NOCASE");
    conn.prepare(&sql)?.query_map([user], read_row)?.collect()
}

/// 看得到的連線的編號與名稱
pub fn names(conn: &Connection, user: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    let sql = format!("SELECT id, name FROM connections WHERE {VISIBLE}");
    conn.prepare(&sql)?.query_map([user], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

/// 整理並檢查要新增的連線
pub fn prepare_new(account: &Account, input: ConnectionInput) -> ApiResult<ConnectionInput> {
    let input = normalize(input);
    check_host_files(account, &input.password_mode, &input.extra)?;
    validate(&input, &Check::fresh(true))?;
    Ok(input)
}

/// 寫入一筆檢查過的連線，回傳編號
pub fn insert(conn: &Connection, key: &Key, owner: i64, input: &ConnectionInput) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO connections (owner_user_id, name, host, port, database, username, password_mode, passfile_path,
            ssl_mode, ssl_root_cert, ssl_client_cert, created_at, updated_at,
            service_file, service_name, connect_timeout, role, params, on_connect_sql, group_id, tags, color)
         VALUES (?17, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, ?14, ?15, ?16, ?18, ?19, ?20, ?21)",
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
            clock::now(),
            input.extra.service_file,
            input.extra.service_name,
            input.extra.connect_timeout,
            input.extra.role,
            list_json(&input.extra.params),
            owner,
            input.extra.on_connect_sql,
            input.meta.group_id,
            list_json(&input.meta.tags),
            input.meta.color
        ],
    )?;
    let id = conn.last_insert_rowid();
    let password_enc = match (input.password_mode.as_str(), &input.password) {
        ("stored", Some(password)) => Some(crypto::seal(key, &aad(id, "password"), password.as_bytes())),
        _ => None,
    };
    let key_enc = input.ssl_client_key.as_ref().map(|pem| crypto::seal(key, &aad(id, "client_key"), pem.as_bytes()));
    conn.execute(
        "UPDATE connections SET password_enc = ?1, ssl_client_key_enc = ?2 WHERE id = ?3",
        params![password_enc, key_enc, id],
    )?;
    Ok(id)
}

pub async fn create(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<(StatusCode, Json<ConnectionInfo>)> {
    let info = store_new(&state, account.id, prepare_new(&account, input)?).await?;
    audit::record(&state, "connection.created", true, who, Some(info.name.clone()), None).await;
    Ok((StatusCode::CREATED, Json(info)))
}

/// 寫入一筆檢查過的連線，回傳存好的內容
pub async fn store_new(state: &AppState, owner: i64, input: ConnectionInput) -> ApiResult<ConnectionInfo> {
    let key = dek(state)?;
    state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            if !group_ok(&tx, owner, &input.meta)? {
                return Ok(Err(unknown_group()));
            }
            let id = insert(&tx, &key, owner, &input)?;
            let row = find(&tx, owner, id)?.expect("剛寫入的列一定存在");
            tx.commit()?;
            Ok(Ok(row.info))
        })
        .await
        .map_err(name_conflict)?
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
    let existing = owned(&state, &account, id).await?;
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
    note("on_connect_sql", old.extra.on_connect_sql != input.extra.on_connect_sql);
    note("group", old.meta.group_id != input.meta.group_id);
    note("tags", old.meta.tags != input.meta.tags);
    note("color", old.meta.color != input.meta.color);
    let moved = ["host", "port", "ssl_mode", "ssl_root_cert"].iter().any(|field| changed.contains(field));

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
            let tx = conn.transaction()?;
            if let Err(error) = check_owner(&tx, owner, id) {
                return Ok(Err(error));
            }
            if !group_ok(&tx, owner, &input.meta)? {
                return Ok(Err(unknown_group()));
            }
            if input.extra.service_name.is_some() && shares::is_shared(&tx, id)? {
                return Ok(Err(ApiErr::field("service_name", "已共用的連線不能改用服務檔，請先取消共用")));
            }
            tx.execute(
                "UPDATE connections
                 SET name = ?1, host = ?2, port = ?3, database = ?4, username = ?5, password_mode = ?6,
                     password_enc = ?7, passfile_path = ?8, ssl_mode = ?9, ssl_root_cert = ?10,
                     ssl_client_cert = ?11, ssl_client_key_enc = ?12, updated_at = ?13,
                     service_file = ?15, service_name = ?16, connect_timeout = ?17, role = ?18, params = ?19,
                     on_connect_sql = ?20, group_id = ?21, tags = ?22, color = ?23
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
                    list_json(&input.extra.params),
                    input.extra.on_connect_sql,
                    input.meta.group_id,
                    list_json(&input.meta.tags),
                    input.meta.color
                ],
            )?;
            if moved {
                shares::forget_passwords(&tx, id)?;
            }
            let info = find(&tx, owner, id)?.map(|row| row.info);
            tx.commit()?;
            Ok(info.ok_or_else(ApiErr::not_found))
        })
        .await
        .map_err(name_conflict)??;

    audit::record(&state, "connection.updated", true, who, Some(name), Some(changed.join(","))).await;
    Ok(Json(info))
}

/// 只改分組、標籤、顏色，拖曳換組時用
pub async fn set_meta(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(meta): ApiJson<ConnectionMeta>,
) -> ApiResult<Json<ConnectionInfo>> {
    let meta = normalize_meta(meta);
    let mut fields = Fields::default();
    validate_meta(&meta, &mut fields);
    fields.finish()?;
    owned(&state, &account, id).await?;
    let info = state
        .store
        .call(move |conn| {
            if let Err(error) = check_owner(conn, account.id, id) {
                return Ok(Err(error));
            }
            if !group_ok(conn, account.id, &meta)? {
                return Ok(Err(unknown_group()));
            }
            conn.execute(
                "UPDATE connections SET group_id = ?1, tags = ?2, color = ?3 WHERE id = ?4",
                params![meta.group_id, list_json(&meta.tags), meta.color, id],
            )?;
            Ok(find(conn, account.id, id)?.map(|row| row.info).ok_or_else(ApiErr::not_found))
        })
        .await??;
    Ok(Json(info))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let name = owned(&state, &account, id).await?.info.name;
    let owner = account.id;
    state
        .store
        .call(move |conn| conn.execute("DELETE FROM connections WHERE id = ?1 AND owner_user_id = ?2", [id, owner]))
        .await?;

    state.close_links_of_connection(id);
    state.revoke_connection(id, &name, |user| user == owner);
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
    /// 別人共用的連線
    pub shared: bool,
}

/// 開啟連線時才輸入的帳密
#[derive(Default)]
pub struct Given {
    /// 只用在別人共用的連線
    pub username: Option<String>,
    pub password: Option<String>,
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
            on_connect_sql: input.extra.on_connect_sql,
            dialer: tunnel.clone().map(|tunnel| tunnel as _),
        },
        name: input.name,
        connection_id,
        tunnel,
        shared: false,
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
    let row = owned(state, account, id).await?;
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

/// 別人共用的連線：只用它的位置，帳密用自己的，其他設定都不套用
async fn resolve_borrowed(state: &AppState, account: &Account, row: Row, given: Given) -> ApiResult<Resolved> {
    let (id, user) = (row.info.id, account.id);
    if row.info.extra.service_name.is_some() {
        return Err(ApiErr::conflict("這條連線改用服務檔，不能共用，請聯絡擁有者"));
    }
    let saved = state.store.call(move |conn| shares::saved(conn, id, user)).await?;
    let typed = given.username.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
    let username = typed
        .or_else(|| saved.as_ref().map(|saved| saved.username.clone()))
        .ok_or_else(|| ApiErr::field("username", "請輸入你在這個資料庫的帳號"))?;
    let mut fields = Fields::default();
    shares::check_username(&username, &mut fields);
    fields.finish()?;
    // 記住的密碼只配記住的帳號
    let password = match (given.password.filter(|text| !text.is_empty()), saved) {
        (Some(password), _) => Some(Zeroizing::new(password)),
        (None, Some(saved)) if saved.username == username => saved.password(&dek(state)?, id, user)?,
        _ => None,
    };
    let password = password.ok_or_else(|| ApiErr::field("password", "這個連線每次都要輸入密碼"))?;
    let profile = tunnel_profile(state, id).await?;
    let info = row.info;
    let input = ConnectionInput {
        name: info.name,
        host: info.host,
        port: i64::from(info.port),
        database: info.database,
        username,
        password_mode: "prompt".into(),
        ssl_mode: info.ssl_mode,
        ssl_root_cert: row.root_cert,
        extra: ConnectionExtra { connect_timeout: info.extra.connect_timeout, ..ConnectionExtra::default() },
        ..ConnectionInput::default()
    };
    let resolved = assemble(input, Some(password), None, profile, Some(id)).await?;
    Ok(Resolved { shared: true, ..resolved })
}

/// 由已儲存的連線設定組出連線參數
pub async fn resolve_stored(state: &AppState, account: &Account, id: i64, given: Given) -> ApiResult<Resolved> {
    let user = account.id;
    let row = state.store.call(move |conn| find(conn, user, id)).await?.ok_or_else(ApiErr::not_found)?;
    if row.owner_id != user {
        return resolve_borrowed(state, account, row, given).await;
    }
    let given = given.password.filter(|text| !text.is_empty()).map(Zeroizing::new);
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
        (Some(id), None) => {
            resolve_stored(&state, &account, id, Given { username: None, password: request.password }).await?
        }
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
    user: i64,
    id: i64,
    username: &str,
    password: &str,
) -> ApiResult<bool> {
    let existing = state.store.call(move |conn| find(conn, user, id)).await?.ok_or_else(ApiErr::not_found)?;
    if existing.owner_id != user {
        let saved = state.store.call(move |conn| shares::saved(conn, id, user)).await?;
        let same = saved.is_some_and(|saved| saved.has_password() && saved.username == username);
        if same {
            shares::remember(state, id, user, username.to_owned(), Some(Zeroizing::new(password.to_owned()))).await?;
        }
        return Ok(same);
    }
    if existing.info.password_mode != "stored" || existing.info.username != username {
        return Ok(false);
    }
    let key = dek(state)?;
    let sealed = crypto::seal(&key, &aad(id, "password"), password.as_bytes());
    let now = clock::now();
    state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE connections SET password_enc = ?1, updated_at = ?2 WHERE id = ?3 AND owner_user_id = ?4",
                params![sealed, now, id, user],
            )
        })
        .await?;
    Ok(true)
}
