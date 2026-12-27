//! 資料庫總覽、物件數量、資料表結構頁的端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::overview;
use pgmote_shared::{DbOverview, Items, KindCount, TableProfile};
use serde::Deserialize;

use crate::{
    auth::Owner,
    edb,
    error::{ApiErr, ApiResult},
    state::AppState,
};

pub async fn database(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<DbOverview>> {
    let link = state.links.get(&owner, &lid)?;
    let (client, epas) = (link.client(&db).await?, link.info.epas);
    // 獨立執行，請求中斷時交易仍會結束，連線不會帶著未結束的交易回到池中
    tokio::spawn(async move {
        client.batch_execute("BEGIN READ ONLY").await.map_err(|e| ApiErr::pg(&e))?;
        let found = overview::database(&client, epas).await.map_err(|e| ApiErr::pg(&e));
        client.batch_execute("ROLLBACK").await.map_err(|e| ApiErr::pg(&e))?;
        found.map(Json)
    })
    .await
    .map_err(ApiErr::internal)?
}

#[derive(Deserialize)]
pub struct CountsQuery {
    schema: Option<String>,
}

pub async fn counts(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<CountsQuery>,
) -> ApiResult<Json<Items<KindCount>>> {
    let schema = match query.schema.as_deref() {
        Some(text) => Some(text.parse::<u32>().map_err(|_| ApiErr::field("schema", "必須是 oid"))?),
        None => None,
    };
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let mut items = overview::counts(&client, schema, link.info.epas).await.map_err(|e| ApiErr::pg(&e))?;
    if let Some(schema) = schema.filter(|_| link.info.epas) {
        items.extend(edb::counts(&client, schema).await?);
    }
    Ok(Json(Items { items }))
}

pub async fn profile(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
) -> ApiResult<Json<TableProfile>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    tokio::spawn(async move {
        client.batch_execute("BEGIN READ ONLY").await.map_err(|e| ApiErr::pg(&e))?;
        let found = overview::profile(&client, oid).await.map_err(|e| ApiErr::pg(&e));
        client.batch_execute("ROLLBACK").await.map_err(|e| ApiErr::pg(&e))?;
        found?.map(Json).ok_or_else(ApiErr::not_found)
    })
    .await
    .map_err(ApiErr::internal)?
}
