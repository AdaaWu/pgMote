//! 建立精靈的端點：資料表、索引、schema

use std::collections::HashSet;

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_core::{
    create::{self, INDEX_METHODS},
    tokio_postgres::Client,
};
use pgmote_shared::{CreateApplied, CreatePreview, CreateRequest};

use crate::{
    audit,
    auth::{ClientIp, Owner},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 63 && !name.contains('\0')
}

/// 檢查格式，再請伺服器確認型別存在
async fn check(client: &Client, request: &CreateRequest) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check(name_ok(&request.name), "name", "名稱必須是 1 到 63 位元組");
    match request.kind.as_str() {
        "schema" => {
            if let Some(owner) = request.owner.as_deref().filter(|o| !o.is_empty()) {
                fields.check(name_ok(owner), "owner", "擁有者名稱必須是 1 到 63 位元組");
            }
        }
        "table" => {
            fields.check(request.schema.as_deref().is_some_and(name_ok), "schema", "請選擇 schema");
            fields.check((1..=200).contains(&request.columns.len()), "columns", "欄位必須是 1 到 200 個");
            let mut seen = HashSet::new();
            for column in &request.columns {
                fields.check(name_ok(&column.name), "columns", "欄位名稱必須是 1 到 63 位元組");
                fields.check(seen.insert(column.name.as_str()), "columns", "欄位名稱不可重複");
                fields.check(create::type_shape_ok(&column.type_name), "columns", "欄位型別的寫法不正確");
                fields.check(
                    !(column.identity && column.default.as_deref().is_some_and(|d| !d.trim().is_empty())),
                    "columns",
                    "自動編號欄位不能再設預設值",
                );
            }
        }
        "index" => {
            fields.check(request.schema.as_deref().is_some_and(name_ok), "schema", "請選擇 schema");
            fields.check(request.table.as_deref().is_some_and(name_ok), "table", "請選擇資料表");
            fields.check((1..=32).contains(&request.index_columns.len()), "index_columns", "索引欄位必須是 1 到 32 個");
            fields.check(
                request.method.as_deref().is_none_or(|m| INDEX_METHODS.contains(&m)),
                "method",
                "索引方法必須是 btree、hash、gist、gin、brin、spgist 之一",
            );
        }
        _ => fields.add("kind", "必須是 table、index、schema 之一"),
    }
    fields.finish()?;

    let mut fields = Fields::default();
    if request.kind == "table" {
        for column in &request.columns {
            let known: bool = client
                .query_one("SELECT to_regtype($1) IS NOT NULL", &[&column.type_name.trim()])
                .await
                .map(|row| row.get(0))
                .unwrap_or(false);
            fields.check(known, "columns", &format!("資料庫不認得欄位「{}」的型別", column.name));
        }
    }
    if request.kind == "index" {
        let rows = client
            .query(
                "SELECT a.attname FROM pg_catalog.pg_attribute a \
                 JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped",
                &[&request.schema, &request.table],
            )
            .await
            .map_err(|e| ApiErr::pg(&e))?;
        let names: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
        fields.check(!names.is_empty(), "table", "找不到這張資料表");
        fields.check(
            request.index_columns.iter().all(|c| names.contains(c)),
            "index_columns",
            "索引欄位必須都在資料表中",
        );
    }
    fields.finish()
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<CreateRequest>,
) -> ApiResult<Json<CreatePreview>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    check(&client, &request).await?;
    Ok(Json(CreatePreview { sql: create::statement(&request).0 }))
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<CreateRequest>,
) -> ApiResult<Json<CreateApplied>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    check(&client, &request).await?;
    let (sql, qualified_name) = create::statement(&request);

    // 延伸查詢協定一次只接受一個語句，預設值運算式無法夾帶其他語句
    let result = client.execute(sql.as_str(), &[]).await;
    drop(client);
    let target = format!("{} {qualified_name}", request.kind);
    audit::record(&state, "ddl.created", result.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
    result.map_err(|e| ApiErr::pg(&e))?;

    Ok(Json(CreateApplied { sql, kind: request.kind, qualified_name }))
}
