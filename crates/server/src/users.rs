//! 帳號管理：清單、新增、修改、重設密碼、刪除

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_shared::{AuthSource, IdResponse, Items, UserCreate, UserDelete, UserInfo, UserPassword, UserUpdate};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::{
    accounts, audit,
    auth::{self, Account, Actor},
    clock,
    crypto::Key,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    files, shares,
    state::AppState,
};

const NAME_LIMIT: usize = 64;

const COLUMNS: &str = "u.id, u.username, u.display_name, u.role_id, r.name, u.disabled, u.must_change_password,
    (SELECT count(*) FROM connections c WHERE c.owner_user_id = u.id), u.created_at, u.last_login_at,
    EXISTS (SELECT 1 FROM user_mfa m WHERE m.user_id = u.id), u.source
    FROM users u JOIN roles r ON r.id = u.role_id";

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserInfo> {
    Ok(UserInfo {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        role_id: row.get(3)?,
        role_name: row.get(4)?,
        disabled: row.get(5)?,
        must_change_password: row.get(6)?,
        connections: row.get(7)?,
        created_at: row.get(8)?,
        last_login_at: row.get(9)?,
        mfa: row.get(10)?,
        source: accounts::read_source(row, 11)?,
        role_locked: false,
    })
}

fn find(conn: &Connection, id: i64) -> rusqlite::Result<Option<UserInfo>> {
    conn.query_row(&format!("SELECT {COLUMNS} WHERE u.id = ?1"), [id], read).optional()
}

fn role_exists(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM roles WHERE id = ?1)", [id], |row| row.get(0))
}

/// 至少要留一個啟用中的管理員，否則沒有人能再管理帳號
fn admin_remains(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users u JOIN roles r ON r.id = u.role_id
         WHERE r.builtin = 'admin' AND u.disabled = 0 AND u.password_hash IS NOT NULL)",
        [],
        |row| row.get(0),
    )
}

fn last_admin() -> ApiErr {
    ApiErr::conflict("至少要保留一個啟用中的管理員")
}

fn unknown_role() -> ApiErr {
    ApiErr::field("role_id", "沒有這個角色")
}

fn dek(state: &AppState) -> ApiResult<Key> {
    state.auth().dek().ok_or_else(ApiErr::vault_locked)
}

fn check_username(name: &str, fields: &mut Fields) {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let ok = (1..=32).contains(&name.len())
        && name.chars().all(allowed)
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    fields.check(ok, "username", "帳號名稱必須是 1 到 32 個英數、句點、底線或連字號，開頭是英數");
}

/// 去掉頭尾空白；沒填就用帳號名稱
fn display_name(given: &str, username: &str, fields: &mut Fields) -> String {
    let name = given.trim();
    let ok = name.chars().count() <= NAME_LIMIT && !name.chars().any(char::is_control);
    fields.check(ok, "display_name", "顯示名稱最多 64 個字元");
    if name.is_empty() { username.to_owned() } else { name.to_owned() }
}

/// 結束這個帳號的所有登入狀態與它開著的連線
fn end_sessions(state: &AppState, id: i64) {
    let ended = state.auth().end_sessions(|user| user.id == id);
    state.sessions_ended(&ended);
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Items<UserInfo>>> {
    let items = state
        .store
        .call(|conn| {
            let mut statement = conn.prepare(&format!("SELECT {COLUMNS} ORDER BY u.username"))?;
            statement.query_map([], read)?.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    let marked = |user: UserInfo| UserInfo { role_locked: state.config.login.role_locked(user.source), ..user };
    Ok(Json(Items { items: items.into_iter().map(marked).collect() }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<UserCreate>,
) -> ApiResult<(StatusCode, Json<UserInfo>)> {
    let password = Zeroizing::new(request.password);
    let username = request.username.trim().to_owned();
    let mut fields = Fields::default();
    check_username(&username, &mut fields);
    let display_name = display_name(&request.display_name, &username, &mut fields);
    fields.finish()?;
    auth::validate_password("password", &password)?;

    let role_id = request.role_id;
    let key = dek(&state)?;
    let new = auth::hash_new_password(&state, password, Some(key)).await?;
    let name = username.clone();
    let info = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            if !role_exists(&tx, role_id)? {
                return Ok(Err(unknown_role()));
            }
            let now = clock::now();
            let added = tx.execute(
                "INSERT INTO users (username, display_name, role_id, must_change_password, password_hash, kdf_salt,
                    wrapped_dek, created_at, password_changed_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?7) ON CONFLICT (username) DO NOTHING",
                params![name, display_name, role_id, new.hash, new.salt, new.wrapped_dek, now],
            )?;
            if added == 0 {
                return Ok(Err(ApiErr::conflict("已經有同名的帳號")));
            }
            let info = find(&tx, tx.last_insert_rowid())?.expect("剛寫入的列一定存在");
            tx.commit()?;
            Ok(Ok(info))
        })
        .await??;

    audit::record(&state, "user.created", true, who, None, Some(username)).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<UserUpdate>,
) -> ApiResult<Json<UserInfo>> {
    let old = state.store.call(move |conn| find(conn, id)).await?.ok_or_else(ApiErr::not_found)?;
    let mut fields = Fields::default();
    let display_name = display_name(&request.display_name, &old.username, &mut fields);
    fields.finish()?;
    if id == account.id && (request.disabled || request.role_id != old.role_id) {
        return Err(ApiErr::conflict("不能停用自己，也不能換自己的角色"));
    }
    let role_locked = state.config.login.role_locked(old.source);
    if role_locked && request.role_id != old.role_id {
        return Err(ApiErr::conflict("這個帳號的角色由外部的群組決定，請到公司的帳號系統調整群組"));
    }
    if id == account.id && request.reset_mfa {
        return Err(ApiErr::conflict("自己的兩階段驗證請在帳號選單移除，要先輸入密碼"));
    }

    let new_name = display_name.clone();
    let info = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            if !role_exists(&tx, request.role_id)? {
                return Ok(Err(unknown_role()));
            }
            tx.execute(
                "UPDATE users SET display_name = ?1, role_id = ?2, disabled = ?3 WHERE id = ?4",
                params![new_name, request.role_id, request.disabled, id],
            )?;
            if !admin_remains(&tx)? {
                return Ok(Err(last_admin()));
            }
            if request.reset_mfa {
                accounts::clear_mfa(&tx, id)?;
            }
            let info = find(&tx, id)?;
            tx.commit()?;
            Ok(info.ok_or_else(ApiErr::not_found))
        })
        .await??;

    // 只改顯示名稱不必把對方登出
    if info.role_id != old.role_id || info.disabled != old.disabled || request.reset_mfa {
        end_sessions(&state, id);
    } else {
        state.auth().rename(id, &display_name);
    }
    let changed = [
        ("display_name", info.display_name != old.display_name),
        ("role", info.role_id != old.role_id),
        ("disabled", info.disabled != old.disabled),
        ("mfa", info.mfa != old.mfa),
    ];
    let changed = changed.iter().filter(|(_, differs)| *differs).map(|(name, _)| *name).collect::<Vec<_>>();
    let target = format!("{} · {}", info.username, changed.join(","));
    audit::record(&state, "user.updated", true, who, None, Some(target)).await;
    Ok(Json(UserInfo { role_locked, ..info }))
}

pub async fn reset_password(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<UserPassword>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let password = Zeroizing::new(request.password);
    let target = state.store.call(move |conn| find(conn, id)).await?.ok_or_else(ApiErr::not_found)?;
    if id == account.id {
        return Err(ApiErr::conflict("自己的密碼請用「變更密碼」，要先輸入目前的密碼"));
    }
    if target.source != AuthSource::Local {
        return Err(ApiErr::conflict("這個帳號的密碼不在 pgMote，請到公司的帳號系統重設"));
    }
    auth::validate_password("password", &password)?;

    let key = dek(&state)?;
    let new = auth::hash_new_password(&state, password, Some(key)).await?;
    let changed = state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE users SET password_hash = ?1, kdf_salt = ?2, wrapped_dek = ?3, password_changed_at = ?4,
                    must_change_password = 1
                 WHERE id = ?5",
                params![new.hash, new.salt, new.wrapped_dek, clock::now(), id],
            )
        })
        .await?;
    if changed == 0 {
        return Err(ApiErr::not_found());
    }
    end_sessions(&state, id);
    audit::record(&state, "user.password_reset", true, who, None, Some(target.username)).await;
    Ok(Json(IdResponse { id }))
}

/// 轉給別人時避開同名：加上原擁有者，還是重複就加編號
pub fn free_name(conn: &Connection, owner: i64, name: &str, from: &str) -> rusqlite::Result<String> {
    let mut statement =
        conn.prepare("SELECT EXISTS (SELECT 1 FROM connections WHERE owner_user_id = ?1 AND name = ?2)")?;
    let mut candidate = name.to_owned();
    let mut number = 1;
    while statement.query_row(params![owner, candidate], |row| row.get::<_, bool>(0))? {
        let suffix = if number == 1 { format!(" ({from})") } else { format!(" ({from} {number})") };
        let keep = NAME_LIMIT.saturating_sub(suffix.chars().count());
        candidate = name.chars().take(keep).collect::<String>() + &suffix;
        number += 1;
    }
    Ok(candidate)
}

fn owned(conn: &Connection, user: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut statement = conn.prepare("SELECT id, name FROM connections WHERE owner_user_id = ?1 ORDER BY id")?;
    statement.query_map([user], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

fn transfer(conn: &Connection, from: &UserInfo, to: i64) -> rusqlite::Result<()> {
    for (id, name) in owned(conn, from.id)? {
        let name = free_name(conn, to, &name, &from.username)?;
        conn.execute(
            "UPDATE connections SET owner_user_id = ?1, name = ?2, group_id = NULL WHERE id = ?3",
            params![to, name, id],
        )?;
        shares::moved(conn, id, to)?;
    }
    Ok(())
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<UserDelete>,
) -> ApiResult<Json<IdResponse<i64>>> {
    if id == account.id {
        return Err(ApiErr::conflict("不能刪除自己"));
    }
    let (target, username, gone) = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let Some(old) = find(&tx, id)? else { return Ok(Err(ApiErr::not_found())) };
            let heir = match request.transfer_to {
                Some(to) => match find(&tx, to)?.filter(|user| user.id != id) {
                    Some(user) => Some(user),
                    None => return Ok(Err(ApiErr::field("transfer_to", "沒有這個帳號可以接收連線"))),
                },
                None => None,
            };
            if let Some(user) = &heir {
                transfer(&tx, &old, user.id)?;
            }
            let gone = owned(&tx, id)?;
            // 留在這個帳號底下的連線、偏好、歷史、常用語句由外鍵一起刪除
            tx.execute("DELETE FROM users WHERE id = ?1", [id])?;
            if !admin_remains(&tx)? {
                return Ok(Err(last_admin()));
            }
            tx.commit()?;
            let target = match heir {
                Some(user) => format!("{} → {}", old.username, user.username),
                None => old.username.clone(),
            };
            Ok(Ok((target, old.username, gone)))
        })
        .await??;

    end_sessions(&state, id);
    // 一起刪掉的連線可能正被別人共用
    for (connection, name) in gone {
        state.revoke_connection(connection, &name, |_| false);
    }
    // 帳號已經刪掉，失敗時檔案留在原處
    if let Err(e) = files::hand_over(&state.config, id, &username, request.transfer_to) {
        eprintln!("帳號 {username} 的檔案沒有處理完：{e}");
    }
    audit::record(&state, "user.deleted", true, who, None, Some(target)).await;
    Ok(Json(IdResponse { id }))
}
