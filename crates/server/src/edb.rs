//! EDB 專屬物件、排程器與 PGD 的端點；只讀取與產生語句，不改資料庫

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use pgmote_core::{
    dbms_scheduler,
    epas::{self, EdbKind},
    pgd,
    tokio_postgres::{Client, Error},
};
use pgmote_shared::{
    DbmsList, DbmsRun, DbmsStatus, Definition, EdbStatement, Items, KindCount, ObjectItem, ObjectScript, PackageMember,
    PgdGroup, PgdNode, PgdReplication, PgdStatus, SchemaItem,
};
use serde::Deserialize;

use crate::{
    auth::Owner,
    error::{ApiErr, ApiJson, ApiResult},
    links::Link,
    state::AppState,
};

/// 欄位和文件不同時說明原因，其他錯誤照轉
fn pg(error: Error) -> ApiErr {
    let mut found = ApiErr::pg(&error);
    if error.code().is_some_and(pgd::is_missing) {
        let detail = found.body.server_message.take();
        found = ApiErr::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "edb_unsupported",
            "這台的 EDB 版本和官方文件上的欄位不同，讀不到這項資料",
        );
        found.body.server_message = detail;
    }
    found
}

pub fn need_epas(link: &Link) -> ApiResult<()> {
    if link.info.epas {
        return Ok(());
    }
    Err(ApiErr::new(StatusCode::UNPROCESSABLE_ENTITY, "not_epas", "這條連線不是 EDB Postgres Advanced Server"))
}

pub async fn list(link: &Link, db: &str, kind: Option<EdbKind>, parent: u32) -> ApiResult<Json<Items<ObjectItem>>> {
    need_epas(link)?;
    let kind = kind.ok_or_else(ApiErr::not_found)?;
    let client = link.client(db).await?;
    Ok(Json(Items { items: epas::list(&client, kind, parent).await.map_err(pg)? }))
}

pub async fn definition(link: &Link, db: &str, kind: EdbKind, oid: u32) -> ApiResult<Json<Definition>> {
    need_epas(link)?;
    let client = link.client(db).await?;
    epas::definition(&client, kind, oid).await.map_err(pg)?.map(Json).ok_or_else(ApiErr::not_found)
}

pub async fn script(link: &Link, db: &str, kind: EdbKind, oid: u32, action: &str) -> ApiResult<Json<ObjectScript>> {
    need_epas(link)?;
    let client = link.client(db).await?;
    let sql = epas::script(&client, kind, oid, action).await.map_err(pg)?;
    sql.map(|sql| Json(ObjectScript { sql })).ok_or_else(ApiErr::not_found)
}

pub async fn counts(client: &Client, schema: u32) -> ApiResult<Vec<KindCount>> {
    epas::counts(client, schema).await.map_err(pg)
}

/// 拿掉 Package 佔用的 schema，EPAS 內建的歸到系統 schema
pub async fn tidy_schemas(client: &Client, items: &mut Vec<SchemaItem>) -> ApiResult<()> {
    let implicit = epas::implicit_schemas(client).await.map_err(pg)?;
    items.retain(|item| !implicit.contains(&item.oid));
    for item in items.iter_mut() {
        item.is_system |= epas::is_catalog_schema(&item.name);
    }
    items.sort_by_key(|item| item.is_system);
    Ok(())
}

/// 一般觸發器清單不列 Compound Trigger
pub async fn drop_compound(client: &Client, table: u32, items: &mut Vec<ObjectItem>) -> ApiResult<()> {
    let compound = epas::list(client, EdbKind::CompoundTrigger, table).await.map_err(pg)?;
    items.retain(|item| !compound.iter().any(|c| c.oid == item.oid));
    Ok(())
}

/// 159
pub async fn statement(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<EdbStatement>,
) -> ApiResult<Json<ObjectScript>> {
    need_epas(&*state.links.get(&owner, &lid)?)?;
    let sql = epas::statement(&request).map_err(|(field, message)| ApiErr::field(field, message))?;
    Ok(Json(ObjectScript { sql }))
}

/// 160
pub async fn members(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
) -> ApiResult<Json<Items<PackageMember>>> {
    let link = state.links.get(&owner, &lid)?;
    need_epas(&link)?;
    let client = link.client(&db).await?;
    Ok(Json(Items { items: epas::members(&client, oid).await.map_err(pg)? }))
}

/// 164
pub async fn scheduler_status(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<DbmsStatus>> {
    let link = state.links.get(&owner, &lid)?;
    need_epas(&link)?;
    let client = link.client(&db).await?;
    dbms_scheduler::status(&client).await.map(Json).map_err(pg)
}

/// 165
pub async fn scheduler(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<DbmsList>> {
    let link = state.links.get(&owner, &lid)?;
    need_epas(&link)?;
    let client = link.client(&db).await?;
    dbms_scheduler::list(&client).await.map(Json).map_err(pg)
}

#[derive(Deserialize)]
pub struct RunsQuery {
    job: Option<String>,
    limit: Option<String>,
}

/// 169
pub async fn scheduler_runs(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<RunsQuery>,
) -> ApiResult<Json<Items<DbmsRun>>> {
    let job = query.job.filter(|job| !job.is_empty()).ok_or_else(|| ApiErr::field("job", "不可空白"))?;
    if job.chars().any(char::is_control) {
        return Err(ApiErr::field("job", "不可含有控制字元"));
    }
    let limit = match query.limit.as_deref().map(str::parse::<i64>) {
        None => 50,
        Some(Ok(n)) if (1..=200).contains(&n) => n,
        Some(_) => return Err(ApiErr::field("limit", "必須是 1 到 200 的整數")),
    };
    let link = state.links.get(&owner, &lid)?;
    need_epas(&link)?;
    let client = link.client(&db).await?;
    Ok(Json(Items { items: dbms_scheduler::runs(&client, &job, limit).await.map_err(pg)? }))
}

/// 170
pub async fn pgd_status(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<PgdStatus>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    pgd::status(&client).await.map(Json).map_err(pg)
}

/// 171
pub async fn pgd_groups(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<PgdGroup>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    Ok(Json(Items { items: pgd::groups(&client).await.map_err(pg)? }))
}

/// 172
pub async fn pgd_nodes(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<PgdNode>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    // 獨立執行，請求中斷時逾時設定仍會改回來
    tokio::spawn(async move { pgd::nodes(&client).await.map(|items| Json(Items { items })).map_err(pg) })
        .await
        .map_err(ApiErr::internal)?
}

/// 173
pub async fn pgd_replication(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<PgdReplication>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    tokio::spawn(async move { pgd::replication(&client).await.map(Json).map_err(pg) }).await.map_err(ApiErr::internal)?
}
