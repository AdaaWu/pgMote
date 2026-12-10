//! 物件瀏覽器的端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::{
    catalog::{self, Kind},
    ddl,
};
use pgmote_shared::{
    Completion, CompletionTable, DatabaseItem, Definition, Dependencies, IndexItem, Items, ObjectItem, RoleItem,
    SchemaItem, SearchResult,
};
use serde::Deserialize;

use crate::{
    auth::Owner,
    error::{ApiErr, ApiResult},
    state::AppState,
};

pub async fn databases(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<DatabaseItem>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let items = catalog::databases(&client).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

pub async fn roles(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<RoleItem>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let items = catalog::roles(&client).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

pub async fn schemas(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<Items<SchemaItem>>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let items = catalog::schemas(&client).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

#[derive(Deserialize)]
pub struct ObjectsQuery {
    kind: Option<String>,
}

pub async fn objects(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
    Query(query): Query<ObjectsQuery>,
) -> ApiResult<Json<Items<ObjectItem>>> {
    let kind = query
        .kind
        .as_deref()
        .and_then(Kind::parse)
        .filter(|kind| matches!(kind, Kind::Table | Kind::View | Kind::Function))
        .ok_or_else(|| ApiErr::field("kind", "必須是 table、view、function 之一"))?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let items = catalog::objects(&client, oid, kind).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

pub async fn indexes(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
) -> ApiResult<Json<Items<IndexItem>>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let items = catalog::indexes(&client, oid).await.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(Items { items }))
}

pub async fn definition(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, kind, oid)): Path<(String, String, String, u32)>,
) -> ApiResult<Json<Definition>> {
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    ddl::definition_of(&client, kind, oid, client.version_num())
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .map(Json)
        .ok_or_else(ApiErr::not_found)
}

pub async fn dependencies(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, kind, oid)): Path<(String, String, String, u32)>,
) -> ApiResult<Json<Dependencies>> {
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    catalog::dependencies(&client, kind, oid).await.map(Json).map_err(|e| ApiErr::pg(&e))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
    limit: Option<String>,
}

pub async fn search(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<SearchResult>> {
    let text = query.q.unwrap_or_default();
    if !(1..=100).contains(&text.chars().count()) {
        return Err(ApiErr::field("q", "搜尋文字必須是 1 到 100 個字元"));
    }
    let limit = match query.limit.as_deref() {
        None => 50,
        Some(value) => match value.parse::<i64>() {
            Ok(n) if (1..=200).contains(&n) => n,
            _ => return Err(ApiErr::field("limit", "必須是 1 到 200 的整數")),
        },
    };
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    catalog::search(&client, &text, limit).await.map(Json).map_err(|e| ApiErr::pg(&e))
}

/// 補全清單最多帶的欄位數
const COMPLETION_COLUMNS: usize = 20_000;

pub async fn completion(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<Completion>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let rows = client
        .query(
            "SELECT n.nspname, c.relname, array_agg(a.attname::text ORDER BY a.attnum) \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp%' \
             GROUP BY n.nspname, c.relname ORDER BY n.nspname, c.relname",
            &[],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let (mut tables, mut total, mut truncated) = (Vec::new(), 0, false);
    for row in rows {
        let columns: Vec<String> = row.get(2);
        if total + columns.len() > COMPLETION_COLUMNS {
            truncated = true;
            break;
        }
        total += columns.len();
        tables.push(CompletionTable { schema: row.get(0), name: row.get(1), columns });
    }
    Ok(Json(Completion { tables, truncated }))
}
