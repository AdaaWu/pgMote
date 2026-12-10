//! 結構類物件的清單與物件操作端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::{
    catalog::Kind,
    ops::{self, Built, OpError},
    structure::{self, ListKind},
    tokio_postgres::Client,
};
use pgmote_shared::{DdlApplied, DdlPreview, DdlRequest, Items, ObjectItem};
use serde::Deserialize;

use crate::{
    audit,
    auth::{ClientIp, Owner},
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
pub struct ListQuery {
    kind: Option<String>,
    parent: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Items<ObjectItem>>> {
    let kind =
        query.kind.as_deref().and_then(ListKind::parse).ok_or_else(|| ApiErr::field("kind", "不是可列出的物件種類"))?;
    let parent = match query.parent.as_deref() {
        Some(text) => Some(text.parse::<u32>().map_err(|_| ApiErr::field("parent", "必須是 oid"))?),
        None => None,
    };
    if kind.needs_parent() && parent.is_none() {
        return Err(ApiErr::field("parent", "這種物件需要上層物件的 oid"));
    }
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let items = structure::list(&client, kind, parent.unwrap_or_default()).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

pub(crate) fn op_error(error: OpError) -> ApiErr {
    match error {
        OpError::Field(field, message) => ApiErr::field(field, message),
        OpError::Pg(error) => ApiErr::pg(&error),
    }
}

/// 查出對象並產生語句
pub(crate) async fn prepare(client: &Client, request: &DdlRequest) -> ApiResult<(Built, Option<String>)> {
    let target = match &request.target {
        Some(target) => {
            let kind = Kind::parse(&target.kind).ok_or_else(|| ApiErr::field("target", "不是可操作的物件種類"))?;
            let found = ops::resolve(client, kind, target.oid).await.map_err(|e| ApiErr::pg(&e))?;
            Some(found.ok_or_else(ApiErr::not_found)?)
        }
        None => None,
    };
    let built = ops::build(client, target.as_ref(), &request.action).await.map_err(op_error)?;
    Ok((built, target.map(|t| t.kind.as_str().to_owned())))
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<DdlRequest>,
) -> ApiResult<Json<DdlPreview>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let (built, _) = prepare(&client, &request).await?;
    Ok(Json(DdlPreview { sql: built.sql, summary: built.summary }))
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<DdlRequest>,
) -> ApiResult<Json<DdlApplied>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let (built, _) = prepare(&client, &request).await?;

    // 延伸查詢協定一次只接受一個語句，運算式欄位無法夾帶其他語句
    let result = client.execute(built.sql.as_str(), &[]).await;
    drop(client);
    let action = serde_json::to_value(&request.action)
        .ok()
        .and_then(|v| v.get("action").and_then(|a| a.as_str()).map(str::to_owned))
        .unwrap_or_default();
    let target = format!("{action} {} @ {db}", built.summary);
    audit::record(&state, "ddl.changed", result.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
    result.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(DdlApplied { sql: built.sql, summary: built.summary, dropped: built.dropped }))
}
