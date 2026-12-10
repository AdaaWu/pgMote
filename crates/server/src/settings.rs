//! 伺服器參數端點

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_core::settings;
use pgmote_shared::{Items, SettingItem, SettingsApplied, SettingsPlan, SettingsRequest};

use crate::{
    audit,
    auth::{ClientIp, Owner},
    ddl_ops::op_error,
    error::{ApiErr, ApiJson, ApiResult},
    jobs::pg_text,
    state::AppState,
};

pub async fn list(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<SettingItem>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let items = settings::list(&client, None).await.map_err(op_error)?;
    Ok(Json(Items { items }))
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<SettingsRequest>,
) -> ApiResult<Json<SettingsPlan>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let (statements, restart_required) = settings::plan(&client, &request.changes).await.map_err(op_error)?;
    Ok(Json(SettingsPlan { statements, restart_required }))
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<SettingsRequest>,
) -> ApiResult<Json<SettingsApplied>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let (statements, restart_required) = settings::plan(&client, &request.changes).await.map_err(op_error)?;
    let names: Vec<String> = request.changes.iter().map(|c| c.name.clone()).collect();
    // ALTER SYSTEM 不能放在交易內，逐句以延伸查詢協定執行，失敗就停
    let mut failure = None;
    for (sql, name) in statements.iter().zip(names.iter().map(Some).chain(std::iter::repeat(None))) {
        if let Err(e) = client.execute(sql.as_str(), &[]).await {
            let label = name.map(|n| format!("「{n}」")).unwrap_or_else(|| "重載設定".into());
            failure = Some(ApiErr::pg_error(e.as_db_error().map(|d| d.code().code().to_owned()), format!("{label}：{}", pg_text(&e))));
            break;
        }
    }
    audit::record(&state, "settings.changed", failure.is_none(), ip, Some(link.info.name.clone()), Some(names.join(", "))).await;
    if let Some(error) = failure {
        return Err(error);
    }
    let items = settings::list(&client, Some(&names)).await.map_err(op_error)?;
    Ok(Json(SettingsApplied { items, restart_required }))
}
