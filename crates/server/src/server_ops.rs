//! 伺服器層操作：狀態、重載、還原點、重播、變更連線角色密碼

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_core::ident::literal;
use pgmote_ops::wizard::scram_verifier;
use serde::{Deserialize, Serialize};

use crate::{
    audit,
    auth::{Account, Actor, Owner},
    connections,
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
};

#[derive(Serialize)]
pub struct ServerStatus {
    in_recovery: bool,
    replay_paused: Option<bool>,
    wal_level: String,
    user: String,
    is_superuser: bool,
    version: String,
}

#[derive(Serialize)]
pub struct Done {
    ok: bool,
}

pub async fn status(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<ServerStatus>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let row = client
        .query_one(
            "SELECT pg_catalog.pg_is_in_recovery(), pg_catalog.current_setting('wal_level'), current_user::text,
                    (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user), pg_catalog.version()",
            &[],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let in_recovery: bool = row.get(0);
    let replay_paused = if in_recovery {
        client.query_one("SELECT pg_catalog.pg_is_wal_replay_paused()", &[]).await.ok().map(|r| r.get(0))
    } else {
        None
    };
    Ok(Json(ServerStatus {
        in_recovery,
        replay_paused,
        wal_level: row.get(1),
        user: row.get(2),
        is_superuser: row.get(3),
        version: row.get(4),
    }))
}

pub async fn reload(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Done>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let result = client.query_one("SELECT pg_catalog.pg_reload_conf()", &[]).await;
    let ok = result.as_ref().map(|r| r.get::<_, bool>(0)).unwrap_or(false);
    audit::record(&state, "server.reloaded", ok, who, Some(link.info.name.clone()), None).await;
    result.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Done { ok }))
}

#[derive(Deserialize)]
pub struct RestorePointRequest {
    name: String,
}

#[derive(Serialize)]
pub struct RestorePoint {
    lsn: String,
}

pub async fn restore_point(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<RestorePointRequest>,
) -> ApiResult<Json<RestorePoint>> {
    let name = request.name.trim().to_owned();
    if name.is_empty() || name.len() > 63 || name.chars().any(char::is_control) {
        return Err(ApiErr::field("name", "還原點名稱必須是 1 到 63 位元組，不可有換行等控制字元"));
    }
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let result = client.query_one("SELECT pg_catalog.pg_create_restore_point($1)::text", &[&name]).await;
    audit::record(&state, "server.restore_point", result.is_ok(), who, Some(link.info.name.clone()), Some(name)).await;
    let lsn: String = result.map_err(|e| ApiErr::pg(&e))?.get(0);
    Ok(Json(RestorePoint { lsn }))
}

#[derive(Deserialize)]
pub struct ReplayRequest {
    paused: bool,
}

pub async fn replay(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<ReplayRequest>,
) -> ApiResult<Json<Done>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let in_recovery: bool =
        client.query_one("SELECT pg_catalog.pg_is_in_recovery()", &[]).await.map_err(|e| ApiErr::pg(&e))?.get(0);
    if !in_recovery {
        return Err(ApiErr::conflict("這台伺服器不在復原模式（不是備援伺服器），沒有重播可以暫停或恢復"));
    }
    let sql = if request.paused { "SELECT pg_catalog.pg_wal_replay_pause()" } else { "SELECT pg_catalog.pg_wal_replay_resume()" };
    let result = client.execute(sql, &[]).await;
    let action = if request.paused { "暫停" } else { "恢復" };
    audit::record(&state, "server.replay", result.is_ok(), who, Some(link.info.name.clone()), Some(action.into())).await;
    result.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Done { ok: true }))
}

#[derive(Deserialize)]
pub struct PasswordRequest {
    password: String,
}

#[derive(Serialize)]
pub struct PasswordChanged {
    saved: bool,
}

pub async fn password(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<PasswordRequest>,
) -> ApiResult<Json<PasswordChanged>> {
    if request.password.is_empty() || request.password.len() > 1000 || request.password.contains('\0') {
        return Err(ApiErr::field("password", "密碼必須是 1 到 1000 位元組"));
    }
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    // 密碼先轉成 SCRAM 驗證碼，語句裡不出現明文
    let sql = format!("ALTER ROLE CURRENT_USER WITH PASSWORD {}", literal(&scram_verifier(&request.password)));
    let result = client.execute(sql.as_str(), &[]).await;
    drop(client);
    let role = link.params.username.clone();
    audit::record(&state, "server.password_changed", result.is_ok(), who, Some(link.info.name.clone()), Some(role.clone()))
        .await;
    result.map_err(|e| ApiErr::pg(&e))?;
    let saved = match link.info.connection_id {
        Some(id) => connections::store_new_password(&state, account.id, id, &role, &request.password).await?,
        None => false,
    };
    // 連線池裡的參數還是舊密碼，關掉這條 link 讓使用者重新開啟
    let lid = link.info.id.clone();
    state.close_links(|l| l.info.id == lid);
    Ok(Json(PasswordChanged { saved }))
}
