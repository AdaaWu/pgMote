//! 即時監控端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::monitor;
use pgmote_shared::{MonitorActivity, MonitorStats, ReplicationStatus, ServerLog, SessionActionResult};
use serde::Deserialize;

use crate::{
    audit,
    auth::{Actor, Owner},
    error::{ApiErr, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
pub struct StatsQuery {
    sizes: Option<bool>,
}

pub async fn stats(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    Query(query): Query<StatsQuery>,
) -> ApiResult<Json<MonitorStats>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    Ok(Json(monitor::stats(&client, query.sizes.unwrap_or(true)).await.map_err(|e| ApiErr::pg(&e))?))
}

pub async fn activity(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<MonitorActivity>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    Ok(Json(monitor::activity(&client).await.map_err(|e| ApiErr::pg(&e))?))
}

pub async fn replication(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<ReplicationStatus>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    Ok(Json(monitor::replication(&client).await.map_err(|e| ApiErr::pg(&e))?))
}

pub async fn signal(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, pid, action)): Path<(String, i32, String)>,
) -> ApiResult<Json<SessionActionResult>> {
    let terminate = match action.as_str() {
        "cancel" => false,
        "terminate" => true,
        _ => return Err(ApiErr::not_found()),
    };
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let result = monitor::signal(&client, pid, terminate).await;
    let (ok, user) = match &result {
        Ok((ok, user)) => (*ok, user.clone()),
        Err(_) => (false, None),
    };
    let event = if terminate { "session.terminated" } else { "session.cancelled" };
    let target = format!("pid {pid}{}", user.map(|u| format!(" · {u}")).unwrap_or_default());
    audit::record(&state, event, ok, who, Some(link.info.name.clone()), Some(target)).await;
    result.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(SessionActionResult { ok }))
}

#[derive(Deserialize)]
pub struct LogQuery {
    bytes: Option<i64>,
}

pub async fn log(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<ServerLog>> {
    let bytes = query.bytes.unwrap_or(64 * 1024).clamp(1024, 1024 * 1024);
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    Ok(Json(monitor::log(&client, bytes).await))
}
