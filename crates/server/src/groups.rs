//! 連線分組：每個帳號自己的分組，依名稱排序

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_shared::{GroupInfo, GroupWrite, IdResponse, Items};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    auth::Account,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

fn check_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    let mut fields = Fields::default();
    let ok = (1..=64).contains(&name.chars().count()) && !name.chars().any(char::is_control);
    fields.check(ok, "name", "名稱必須是 1 到 64 個字元");
    fields.finish()?;
    Ok(name.to_owned())
}

fn name_taken() -> ApiErr {
    ApiErr::conflict("已經有同名的分組")
}

/// 這個分組是不是自己的
pub fn is_mine(conn: &Connection, user: i64, id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM connection_groups WHERE id = ?1 AND user_id = ?2)", [id, user], |row| {
        row.get(0)
    })
}

/// 依名稱找分組，沒有就建立
pub fn find_or_create(conn: &Connection, user: i64, name: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO connection_groups (user_id, name) VALUES (?1, ?2) ON CONFLICT (user_id, name) DO NOTHING",
        params![user, name],
    )?;
    conn.query_row("SELECT id FROM connection_groups WHERE user_id = ?1 AND name = ?2", params![user, name], |row| {
        row.get(0)
    })
}

/// 自己的全部分組
pub fn all(conn: &Connection, user: i64) -> rusqlite::Result<Vec<GroupInfo>> {
    let mut statement = conn.prepare("SELECT id, name FROM connection_groups WHERE user_id = ?1 ORDER BY name")?;
    statement.query_map([user], |row| Ok(GroupInfo { id: row.get(0)?, name: row.get(1)? }))?.collect()
}

pub async fn list(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<Items<GroupInfo>>> {
    let items = state.store.call(move |conn| all(conn, account.id)).await?;
    Ok(Json(Items { items }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<GroupWrite>,
) -> ApiResult<(StatusCode, Json<GroupInfo>)> {
    let name = check_name(&request.name)?;
    let stored = name.clone();
    let id = state
        .store
        .call(move |conn| {
            let added = conn.execute(
                "INSERT INTO connection_groups (user_id, name) VALUES (?1, ?2) ON CONFLICT (user_id, name) DO NOTHING",
                params![account.id, stored],
            )?;
            Ok((added > 0).then(|| conn.last_insert_rowid()))
        })
        .await?
        .ok_or_else(name_taken)?;
    Ok((StatusCode::CREATED, Json(GroupInfo { id, name })))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<GroupWrite>,
) -> ApiResult<Json<GroupInfo>> {
    let name = check_name(&request.name)?;
    let stored = name.clone();
    state
        .store
        .call(move |conn| {
            if !is_mine(conn, account.id, id)? {
                return Ok(Err(ApiErr::not_found()));
            }
            let taken = conn
                .query_row(
                    "SELECT id FROM connection_groups WHERE user_id = ?1 AND name = ?2 AND id <> ?3",
                    params![account.id, stored, id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            if taken.is_some() {
                return Ok(Err(name_taken()));
            }
            conn.execute("UPDATE connection_groups SET name = ?1 WHERE id = ?2", params![stored, id])?;
            Ok(Ok(()))
        })
        .await??;
    Ok(Json(GroupInfo { id, name }))
}

/// 組內的連線由外鍵改為未分組
pub async fn delete(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let removed = state
        .store
        .call(move |conn| {
            conn.execute("DELETE FROM connection_groups WHERE id = ?1 AND user_id = ?2", [id, account.id])
        })
        .await?;
    if removed == 0 { Err(ApiErr::not_found()) } else { Ok(Json(IdResponse { id })) }
}
