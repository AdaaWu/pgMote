//! 角色管理：內建角色唯讀，自訂角色可增修刪

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_shared::{IdResponse, Permission, PermissionLabel, RoleInfo, RoleList, RoleWrite};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    accounts, audit,
    auth::Actor,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

const COLUMNS: &str =
    "r.id, r.name, r.builtin, r.permissions, (SELECT count(*) FROM users u WHERE u.role_id = r.id) FROM roles r";

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoleInfo> {
    let builtin: Option<String> = row.get(2)?;
    Ok(RoleInfo {
        id: row.get(0)?,
        name: row.get(1)?,
        permissions: accounts::permissions_of(builtin.as_deref(), &row.get::<_, String>(3)?),
        builtin: builtin.is_some(),
        user_count: row.get(4)?,
    })
}

fn find(conn: &Connection, id: i64) -> rusqlite::Result<Option<RoleInfo>> {
    conn.query_row(&format!("SELECT {COLUMNS} WHERE r.id = ?1"), [id], read).optional()
}

/// 檢查名稱，並把權限排成固定順序、去掉重複
fn normalize(request: RoleWrite) -> ApiResult<(String, String)> {
    let name = request.name.trim().to_owned();
    let mut fields = Fields::default();
    let ok = (1..=32).contains(&name.chars().count()) && !name.chars().any(char::is_control);
    fields.check(ok, "name", "角色名稱必須是 1 到 32 個字元");
    fields.finish()?;
    let permissions = Permission::ALL.into_iter().filter(|p| request.permissions.contains(p)).collect::<Vec<_>>();
    Ok((name, serde_json::to_string(&permissions).map_err(ApiErr::internal)?))
}

fn name_taken() -> ApiErr {
    ApiErr::conflict("已經有同名的角色")
}

fn builtin_role() -> ApiErr {
    ApiErr::conflict("內建角色不能修改或刪除")
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<RoleList>> {
    let items = state
        .store
        .call(|conn| {
            let mut statement = conn.prepare(&format!("SELECT {COLUMNS} ORDER BY r.builtin IS NULL, r.id"))?;
            statement.query_map([], read)?.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    let permissions =
        Permission::ALL.into_iter().map(|key| PermissionLabel { key, label: key.label().into() }).collect();
    Ok(Json(RoleList { items, permissions }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<RoleWrite>,
) -> ApiResult<(StatusCode, Json<RoleInfo>)> {
    let (name, permissions) = normalize(request)?;
    let label = name.clone();
    let info = state
        .store
        .call(move |conn| {
            let added = conn.execute(
                "INSERT INTO roles (name, permissions) VALUES (?1, ?2) ON CONFLICT (name) DO NOTHING",
                params![name, permissions],
            )?;
            if added == 0 { Ok(None) } else { find(conn, conn.last_insert_rowid()) }
        })
        .await?
        .ok_or_else(name_taken)?;
    audit::record(&state, "role.created", true, who, None, Some(label)).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<RoleWrite>,
) -> ApiResult<Json<RoleInfo>> {
    let (name, permissions) = normalize(request)?;
    let (info, members) = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let Some(old) = find(&tx, id)? else { return Ok(Err(ApiErr::not_found())) };
            if old.builtin {
                return Ok(Err(builtin_role()));
            }
            let taken = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM roles WHERE name = ?1 AND id <> ?2)",
                params![name, id],
                |row| row.get::<_, bool>(0),
            )?;
            if taken {
                return Ok(Err(name_taken()));
            }
            tx.execute("UPDATE roles SET name = ?1, permissions = ?2 WHERE id = ?3", params![name, permissions, id])?;
            let info = find(&tx, id)?.expect("剛更新的列一定存在");
            let members = tx
                .prepare("SELECT id FROM users WHERE role_id = ?1")?
                .query_map([id], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            tx.commit()?;
            Ok(Ok((info, members)))
        })
        .await??;

    // 權限記在登入狀態裡，改了角色就要重新登入才會生效
    let ended = state.auth().end_sessions(|user| members.contains(&user.id));
    state.sessions_ended(&ended);
    audit::record(&state, "role.updated", true, who, None, Some(info.name.clone())).await;
    Ok(Json(info))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let name = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let Some(old) = find(&tx, id)? else { return Ok(Err(ApiErr::not_found())) };
            if old.builtin {
                return Ok(Err(builtin_role()));
            }
            if old.user_count > 0 {
                return Ok(Err(ApiErr::conflict("還有帳號使用這個角色，先把這些帳號換到別的角色")));
            }
            tx.execute("DELETE FROM roles WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(Ok(old.name))
        })
        .await??;
    audit::record(&state, "role.deleted", true, who, None, Some(name)).await;
    Ok(Json(IdResponse { id }))
}
