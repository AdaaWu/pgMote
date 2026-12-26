//! 共用連線：設定共用對象、被共用的人記住自己的資料庫帳密、收回使用權

use std::collections::{HashMap, HashSet};

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_shared::{IdResponse, MyCredentials, ShareKind, ShareList, ShareTarget};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::{
    audit,
    auth::{Account, Actor},
    clock, connections,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

const TARGET_LIMIT: usize = 200;

/// 顯示名稱和帳號不同時一起列出，避免同名分不清楚
const USER_LABEL: &str =
    "CASE WHEN u.display_name = u.username THEN u.username ELSE u.display_name || ' (' || u.username || ')' END";

/// 記住的資料庫帳密
pub struct Saved {
    pub username: String,
    password_enc: Option<Vec<u8>>,
}

fn aad(connection: i64, user: i64) -> Vec<u8> {
    format!("pgmote:share:{connection}:{user}:password").into_bytes()
}

impl Saved {
    pub fn has_password(&self) -> bool {
        self.password_enc.is_some()
    }

    pub fn password(&self, key: &Key, connection: i64, user: i64) -> ApiResult<Option<Zeroizing<String>>> {
        let Some(sealed) = &self.password_enc else { return Ok(None) };
        let plain = crypto::open(key, &aad(connection, user), sealed).ok_or_else(|| ApiErr::internal("已存的密文解不開"))?;
        String::from_utf8(plain.to_vec()).map(|text| Some(Zeroizing::new(text))).map_err(ApiErr::internal)
    }
}

fn read_saved(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, Saved)> {
    Ok((row.get(0)?, Saved { username: row.get(1)?, password_enc: row.get(2)? }))
}

/// 這個帳號在各條共用連線上記住的帳密
pub fn saved_by(conn: &Connection, user: i64) -> rusqlite::Result<HashMap<i64, Saved>> {
    let mut statement =
        conn.prepare("SELECT connection_id, username, password_enc FROM shared_credentials WHERE user_id = ?1")?;
    statement.query_map([user], read_saved)?.collect()
}

pub fn saved(conn: &Connection, connection: i64, user: i64) -> rusqlite::Result<Option<Saved>> {
    conn.query_row(
        "SELECT connection_id, username, password_enc FROM shared_credentials WHERE connection_id = ?1 AND user_id = ?2",
        [connection, user],
        read_saved,
    )
    .optional()
    .map(|found| found.map(|(_, saved)| saved))
}

pub fn is_shared(conn: &Connection, connection: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM connection_shares WHERE connection_id = ?1)", [connection], |row| {
        row.get(0)
    })
}

/// 連線的位置或加密方式改變後，不可以把別人記住的密碼送過去
pub fn forget_passwords(conn: &Connection, connection: i64) -> rusqlite::Result<usize> {
    conn.execute("UPDATE shared_credentials SET password_enc = NULL WHERE connection_id = ?1", [connection])
}

/// 連線換了擁有者：新擁有者不再是被共用的人
pub fn moved(conn: &Connection, connection: i64, owner: i64) -> rusqlite::Result<()> {
    for table in ["connection_shares", "shared_credentials"] {
        conn.execute(&format!("DELETE FROM {table} WHERE connection_id = ?1 AND user_id = ?2"), [connection, owner])?;
    }
    Ok(())
}

/// 可以用這條連線的帳號，包含擁有者
fn users_allowed(conn: &Connection, connection: i64) -> rusqlite::Result<HashSet<i64>> {
    let mut statement = conn.prepare(
        "SELECT owner_user_id FROM connections WHERE id = ?1
         UNION SELECT user_id FROM connection_shares WHERE connection_id = ?1 AND user_id IS NOT NULL
         UNION SELECT u.id FROM connection_shares s JOIN users u ON u.role_id = s.role_id WHERE s.connection_id = ?1",
    )?;
    statement.query_map([connection], |row| row.get(0))?.collect()
}

fn targets(conn: &Connection, sql: &str, kind: ShareKind, id: i64) -> rusqlite::Result<Vec<ShareTarget>> {
    let mut statement = conn.prepare(sql)?;
    statement.query_map([id], |row| Ok(ShareTarget { kind, id: row.get(0)?, name: row.get(1)? }))?.collect()
}

fn read_list(conn: &Connection, connection: i64, owner: i64) -> rusqlite::Result<ShareList> {
    let shared_users = format!(
        "SELECT u.id, {USER_LABEL} FROM connection_shares s JOIN users u ON u.id = s.user_id
         WHERE s.connection_id = ?1 ORDER BY 2"
    );
    let shared_roles = "SELECT r.id, r.name FROM connection_shares s JOIN roles r ON r.id = s.role_id
         WHERE s.connection_id = ?1 ORDER BY r.builtin IS NULL, r.id";
    let users = format!("SELECT u.id, {USER_LABEL} FROM users u WHERE u.id <> ?1 AND u.disabled = 0 ORDER BY 2");
    let roles = "SELECT r.id, r.name FROM roles r WHERE ?1 IS NOT NULL ORDER BY r.builtin IS NULL, r.id";
    let mut items = targets(conn, shared_roles, ShareKind::Role, connection)?;
    items.extend(targets(conn, &shared_users, ShareKind::User, connection)?);
    let mut choices = targets(conn, roles, ShareKind::Role, owner)?;
    choices.extend(targets(conn, &users, ShareKind::User, owner)?);
    Ok(ShareList { items, choices })
}

pub async fn list(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<ShareList>> {
    connections::owned(&state, &account, id).await?;
    Ok(Json(state.store.call(move |conn| read_list(conn, id, account.id)).await?))
}

pub async fn put(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<ShareList>,
) -> ApiResult<Json<ShareList>> {
    let connection = connections::owned(&state, &account, id).await?;
    if request.items.len() > TARGET_LIMIT {
        return Err(ApiErr::field("items", "共用對象最多 200 個"));
    }
    if !request.items.is_empty() && connection.info.extra.service_name.is_some() {
        return Err(ApiErr::field("items", "用服務檔的連線不能共用，請先改填主機、資料庫與使用者"));
    }

    let owner = account.id;
    let (list, allowed) = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM connection_shares WHERE connection_id = ?1", [id])?;
            for target in &request.items {
                let (table, column) = match target.kind {
                    ShareKind::User => ("users", "user_id"),
                    ShareKind::Role => ("roles", "role_id"),
                };
                let known = tx.query_row(
                    &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ?1)"),
                    [target.id],
                    |row| row.get::<_, bool>(0),
                )?;
                if !known || (target.kind == ShareKind::User && target.id == owner) {
                    return Ok(Err(ApiErr::field("items", "共用的對象不存在，或是你自己")));
                }
                tx.execute(
                    &format!("INSERT OR IGNORE INTO connection_shares (connection_id, {column}) VALUES (?1, ?2)"),
                    [id, target.id],
                )?;
            }
            let allowed = users_allowed(&tx, id)?;
            // 失去使用權的人，記住的帳密也一起清掉
            let holders = tx
                .prepare("SELECT user_id FROM shared_credentials WHERE connection_id = ?1")?
                .query_map([id], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for user in holders.into_iter().filter(|user| !allowed.contains(user)) {
                tx.execute("DELETE FROM shared_credentials WHERE connection_id = ?1 AND user_id = ?2", [id, user])?;
            }
            let list = read_list(&tx, id, owner)?;
            tx.commit()?;
            Ok(Ok((list, allowed)))
        })
        .await??;

    state.revoke_connection(id, &connection.info.name, |user| allowed.contains(&user));
    let names = list.items.iter().map(|target| target.name.as_str()).collect::<Vec<_>>().join(", ");
    audit::record(&state, "connection.shared", true, who, Some(connection.info.name), Some(names)).await;
    Ok(Json(list))
}

pub async fn my_credentials(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<MyCredentials>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let username = request.username.trim().to_owned();
    let password = request.password.filter(|text| !text.is_empty()).map(Zeroizing::new);
    let mut fields = Fields::default();
    check_username(&username, &mut fields);
    if password.as_ref().is_some_and(|text| text.chars().count() > 1024) {
        fields.add("password", "密碼最多 1024 個字元");
    }
    fields.finish()?;
    if !connections::borrowed(&state, &account, id).await? {
        return Err(ApiErr::conflict("這是你自己的連線，請直接編輯"));
    }
    remember(&state, id, account.id, username, password).await?;
    Ok(Json(IdResponse { id }))
}

pub fn check_username(username: &str, fields: &mut Fields) {
    fields.check(
        (1..=63).contains(&username.len()) && !username.contains('\0'),
        "username",
        "必須是 1 到 63 個位元組",
    );
}

pub async fn remember(
    state: &AppState,
    connection: i64,
    user: i64,
    username: String,
    password: Option<Zeroizing<String>>,
) -> ApiResult<()> {
    let key = state.auth().dek().ok_or_else(ApiErr::vault_locked)?;
    let sealed = password.map(|text| crypto::seal(&key, &aad(connection, user), text.as_bytes()));
    state
        .store
        .call(move |conn| {
            conn.execute(
                "INSERT INTO shared_credentials (connection_id, user_id, username, password_enc, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (connection_id, user_id) DO UPDATE SET username = ?3, password_enc = ?4, updated_at = ?5",
                params![connection, user, username, sealed, clock::now()],
            )
        })
        .await?;
    Ok(())
}
