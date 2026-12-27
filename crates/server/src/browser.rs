//! 物件瀏覽器的端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::{
    catalog::{self, Kind},
    ddl,
    epas::EdbKind,
    script, stats,
    tokio_postgres::error::SqlState,
};
use pgmote_shared::{
    Completion, CompletionTable, DatabaseItem, Definition, Dependencies, Empty, IndexItem, Items, ObjectItem, ObjectScript,
    ObjectStats, RoleItem, RowCount, SchemaItem, SearchResult, TreeShown,
};
use serde::Deserialize;

use crate::{
    auth::{Account, Owner},
    edb,
    error::{ApiErr, ApiJson, ApiResult},
    preferences,
    state::AppState,
};

pub async fn databases(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(account): Extension<Account>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<DatabaseItem>>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.default_client().await?;
    let mut items = catalog::databases(&client).await.map_err(|e| ApiErr::pg(&e))?;
    let shown = preferences::shown(&state, account.id, link.info.connection_id, None).await?;
    items.iter_mut().for_each(|item| item.hidden = !shown.is_empty() && !shown.contains(&item.name));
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
    Extension(account): Extension<Account>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<Items<SchemaItem>>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let mut items = catalog::schemas(&client).await.map_err(|e| ApiErr::pg(&e))?;
    if link.info.epas {
        edb::tidy_schemas(&client, &mut items).await?;
    }
    let shown = preferences::shown(&state, account.id, link.info.connection_id, Some(&db)).await?;
    items.iter_mut().for_each(|item| item.hidden = !item.is_system && !shown.is_empty() && !shown.contains(&item.name));
    Ok(Json(Items { items }))
}

/// 設定物件樹只顯示哪些資料庫或 schema
pub async fn set_shown(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(account): Extension<Account>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<TreeShown>,
) -> ApiResult<Json<Empty>> {
    let link = state.links.get(&owner, &lid)?;
    let Some(connection) = link.info.connection_id else {
        return Err(ApiErr::field("database", "臨時連線沒有存下來，不能設定要顯示哪些"));
    };
    let bad = |name: &String| name.is_empty() || name.len() > 255 || name.contains('\0');
    if request.names.iter().chain(&request.database).any(bad) {
        return Err(ApiErr::field("names", "名稱必須是 1 到 255 位元組"));
    }
    preferences::set_shown(&state, account.id, connection, request).await?;
    Ok(Json(Empty {}))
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
    let link = state.links.get(&owner, &lid)?;
    if let Some(kind) = EdbKind::parse(&kind) {
        return edb::definition(&link, &db, kind, oid).await;
    }
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let client = link.client(&db).await?;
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
    let link = state.links.get(&owner, &lid)?;
    if EdbKind::parse(&kind).is_some() {
        edb::need_epas(&link)?;
        return Ok(Json(Dependencies { depends_on: Vec::new(), dependents: Vec::new() }));
    }
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let client = link.client(&db).await?;
    catalog::dependencies(&client, kind, oid).await.map(Json).map_err(|e| ApiErr::pg(&e))
}

pub async fn object_stats(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, kind, oid)): Path<(String, String, String, u32)>,
) -> ApiResult<Json<ObjectStats>> {
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    // 獨立執行，請求中斷時交易仍會結束
    tokio::spawn(async move {
        client.batch_execute("BEGIN READ ONLY").await.map_err(|e| ApiErr::pg(&e))?;
        let found = stats::object(&client, kind, oid).await.map_err(|e| ApiErr::pg(&e));
        client.batch_execute("ROLLBACK").await.map_err(|e| ApiErr::pg(&e))?;
        found?.map(Json).ok_or_else(ApiErr::not_found)
    })
    .await
    .map_err(ApiErr::internal)?
}

#[derive(Deserialize)]
pub struct ScriptQuery {
    action: Option<String>,
}

pub async fn object_script(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, kind, oid)): Path<(String, String, String, u32)>,
    Query(query): Query<ScriptQuery>,
) -> ApiResult<Json<ObjectScript>> {
    let bad_action = || ApiErr::field("action", "這種物件沒有這個語句樣板");
    let link = state.links.get(&owner, &lid)?;
    if let Some(kind) = EdbKind::parse(&kind) {
        let action = query.action.filter(|action| kind.has_action(action)).ok_or_else(bad_action)?;
        return edb::script(&link, &db, kind, oid, &action).await;
    }
    let kind = Kind::parse(&kind).ok_or_else(ApiErr::not_found)?;
    let action = query
        .action
        .as_deref()
        .and_then(script::Action::parse)
        .filter(|action| action.fits(kind))
        .ok_or_else(bad_action)?;
    let client = link.client(&db).await?;
    let sql = script::build(&client, kind, oid, action).await.map_err(|e| ApiErr::pg(&e))?;
    sql.map(|sql| Json(ObjectScript { sql })).ok_or_else(ApiErr::not_found)
}

pub async fn row_count(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
) -> ApiResult<Json<RowCount>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let name: Option<String> = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname)
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
            &[&oid],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .map(|row| row.get(0));
    let name = name.ok_or_else(ApiErr::not_found)?;
    tokio::spawn(async move {
        client.batch_execute("BEGIN READ ONLY; SET LOCAL statement_timeout = '60s'").await.map_err(|e| ApiErr::pg(&e))?;
        let started = std::time::Instant::now();
        let counted = client.query_one(&format!("SELECT pg_catalog.count(*) FROM {name}"), &[]).await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        client.batch_execute("ROLLBACK").await.map_err(|e| ApiErr::pg(&e))?;
        match counted {
            Ok(row) => Ok(Json(RowCount { rows: row.get(0), elapsed_ms })),
            Err(e) if e.code() == Some(&SqlState::QUERY_CANCELED) => {
                Err(ApiErr::field("table", "60 秒內數不完，請改看估計列數"))
            }
            Err(e) => Err(ApiErr::pg(&e)),
        }
    })
    .await
    .map_err(ApiErr::internal)?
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
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    catalog::search(&client, &text, limit, link.info.epas).await.map(Json).map_err(|e| ApiErr::pg(&e))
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
