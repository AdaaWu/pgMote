//! 資料表瀏覽與編輯的端點

use std::collections::BTreeMap;

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_core::{
    ident::quote,
    sqlscan,
    tokio_postgres::{Client, types::ToSql},
};
use pgmote_shared::{
    DataColumn, DataRow, Editable, EditableRequest, EditsDone, EditsRequest, RowChange, RowsRequest, TableRows,
};

use crate::{
    audit,
    auth::{Actor, Owner},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

/// 瀏覽時每格最多回傳的字元數，超過的標記截斷且不可編輯
const CELL_CHARS: usize = 4000;
/// 約 1,000 個頂點
const GEOMETRY_CHARS: usize = 32_000;
const MAX_CHANGES: usize = 1000;

struct Column {
    name: String,
    type_name: String,
    nullable: bool,
    has_default: bool,
    generated: bool,
    attnum: i16,
}

fn cell_chars(column: &Column) -> usize {
    let name = column.type_name.rsplit('.').next().unwrap_or_default();
    if name.starts_with("geometry") || name.starts_with("geography") { GEOMETRY_CHARS } else { CELL_CHARS }
}

/// 資料表的欄位與主鍵
struct Meta {
    qualified: String,
    display: String,
    is_table: bool,
    columns: Vec<Column>,
    key: Vec<String>,
}

impl Meta {
    fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    fn readonly_reason(&self) -> Option<String> {
        if !self.is_table {
            Some("檢視、具體化檢視與外部資料表只能瀏覽".into())
        } else if self.key.is_empty() {
            Some("這張資料表沒有主鍵，無法確定要修改哪一列，只能瀏覽".into())
        } else {
            None
        }
    }
}

async fn meta(client: &Client, oid: u32) -> ApiResult<Meta> {
    let relation = client
        .query_opt(
            "SELECT n.nspname, c.relname, c.relkind::text FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.oid = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
            &[&oid],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .ok_or_else(ApiErr::not_found)?;
    let (schema, name, kind): (String, String, String) = (relation.get(0), relation.get(1), relation.get(2));
    let columns = client
        .query(
            "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
             a.atthasdef OR a.attidentity <> '', a.attgenerated <> '', a.attnum \
             FROM pg_catalog.pg_attribute a WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum",
            &[&oid],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .into_iter()
        .map(|row| Column {
            name: row.get(0),
            type_name: row.get(1),
            nullable: row.get(2),
            has_default: row.get(3),
            generated: row.get(4),
            attnum: row.get(5),
        })
        .collect();
    let key = client
        .query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, ord) \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
             WHERE i.indrelid = $1 AND i.indisprimary ORDER BY k.ord",
            &[&oid],
        )
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .into_iter()
        .map(|row| row.get(0))
        .collect();
    Ok(Meta {
        qualified: format!("{}.{}", quote(&schema), quote(&name)),
        display: format!("{schema}.{name}"),
        is_table: matches!(kind.as_str(), "r" | "p"),
        columns,
        key,
    })
}

/// 收集查詢參數，回傳對應的佔位符
#[derive(Default)]
struct Params(Vec<Option<String>>);

impl Params {
    fn push(&mut self, value: Option<String>) -> String {
        self.0.push(value);
        format!("${}", self.0.len())
    }

    /// 以文字送出，由伺服器轉成欄位型別
    fn typed(&mut self, value: Option<String>, column: &Column) -> String {
        format!("CAST({}::text AS {})", self.push(value), column.type_name)
    }

    fn refs(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.0.iter().map(|v| v as &(dyn ToSql + Sync)).collect()
    }
}

fn operator(op: &str) -> Option<&'static str> {
    Some(match op {
        "eq" => "=",
        "ne" => "<>",
        "lt" => "<",
        "gt" => ">",
        "le" => "<=",
        "ge" => ">=",
        "like" => "LIKE",
        "ilike" => "ILIKE",
        "null" => "IS NULL",
        "not_null" => "IS NOT NULL",
        _ => return None,
    })
}

fn check_rows(request: &RowsRequest, meta: &Meta) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check(request.offset >= 0, "offset", "必須大於或等於 0");
    fields.check((1..=1000).contains(&request.limit), "limit", "必須是 1 到 1000");
    fields.check(request.sort.len() <= 10, "sort", "最多 10 個排序欄位");
    fields.check(request.filters.len() <= 10, "filters", "最多 10 個過濾條件");
    for sort in &request.sort {
        fields.check(meta.column(&sort.column).is_some(), "sort", "排序欄位不存在");
    }
    for filter in &request.filters {
        fields.check(meta.column(&filter.column).is_some(), "filters", "過濾欄位不存在");
        let Some(op) = operator(&filter.op) else {
            fields.add("filters", "不支援的比較方式");
            continue;
        };
        let needs_value = !op.starts_with("IS");
        fields.check(filter.value.is_some() == needs_value, "filters", "比較值與比較方式不相符");
    }
    fields.finish()
}

pub async fn rows(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
    ApiJson(request): ApiJson<RowsRequest>,
) -> ApiResult<Json<TableRows>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let meta = meta(&client, oid).await?;
    check_rows(&request, &meta)?;

    let mut params = Params::default();
    let select: Vec<String> =
        meta.columns.iter().map(|c| format!("left(({})::text, {})", quote(&c.name), cell_chars(c) + 1)).collect();
    let mut conditions = Vec::new();
    for filter in &request.filters {
        let column = meta.column(&filter.column).expect("已檢查欄位存在");
        let op = operator(&filter.op).expect("已檢查比較方式");
        let target = quote(&column.name);
        conditions.push(match filter.op.as_str() {
            "null" | "not_null" => format!("{target} {op}"),
            "like" | "ilike" => format!("({target})::text {op} {}::text", params.push(filter.value.clone())),
            _ => format!("{target} {op} {}", params.typed(filter.value.clone(), column)),
        });
    }
    let mut order: Vec<String> = request
        .sort
        .iter()
        .map(|s| format!("{} {}", quote(&s.column), if s.desc { "DESC NULLS LAST" } else { "ASC NULLS FIRST" }))
        .collect();
    order.extend(meta.key.iter().map(|k| quote(k)));

    let mut sql = format!("SELECT {} FROM {}", select.join(", "), meta.qualified);
    if select.is_empty() {
        sql = format!("SELECT FROM {}", meta.qualified);
    }
    if !conditions.is_empty() {
        sql.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
    }
    if !order.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", order.join(", ")));
    }
    sql.push_str(&format!(" LIMIT {} OFFSET {}", request.limit + 1, request.offset));

    let found = client.query(&sql, &params.refs()).await.map_err(|e| ApiErr::pg(&e))?;
    let has_more = found.len() as i64 > request.limit;
    let rows = found
        .iter()
        .take(request.limit as usize)
        .map(|row| {
            let mut cut = Vec::new();
            let v = (0..meta.columns.len())
                .map(|index| {
                    row.get::<_, Option<String>>(index).map(|text| match text.char_indices().nth(cell_chars(&meta.columns[index])) {
                        Some((end, _)) => {
                            cut.push(index);
                            text[..end].to_owned()
                        }
                        None => text,
                    })
                })
                .collect();
            DataRow { v, cut }
        })
        .collect();

    Ok(Json(TableRows {
        columns: meta
            .columns
            .iter()
            .map(|c| DataColumn {
                name: c.name.clone(),
                type_name: c.type_name.clone(),
                nullable: c.nullable,
                has_default: c.has_default,
                editable: meta.readonly_reason().is_none() && !c.generated,
            })
            .collect(),
        readonly_reason: meta.readonly_reason(),
        key: meta.key,
        rows,
        has_more,
    }))
}

fn check_changes(request: &EditsRequest, meta: &Meta) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check((1..=MAX_CHANGES).contains(&request.changes.len()), "changes", "必須是 1 到 1000 筆變更");
    for change in &request.changes {
        let writable = |name: &String| meta.column(name).is_some_and(|c| !c.generated);
        let full_key = change.key.len() == meta.key.len() && meta.key.iter().all(|k| change.key.contains_key(k));
        match change.op.as_str() {
            "insert" => {
                fields.check(change.values.keys().all(writable), "changes", "新增的欄位不存在或不可寫入");
            }
            "update" => {
                fields.check(full_key, "changes", "修改必須帶完整主鍵");
                fields.check(!change.values.is_empty(), "changes", "修改至少要有一個欄位");
                fields.check(change.values.keys().all(writable), "changes", "修改的欄位不存在或不可寫入");
                fields.check(
                    change.values.keys().all(|k| change.original.contains_key(k)),
                    "changes",
                    "修改的欄位都要附上原本的值",
                );
            }
            "delete" => fields.check(full_key, "changes", "刪除必須帶完整主鍵"),
            _ => fields.add("changes", "op 必須是 insert、update、delete 之一"),
        }
    }
    fields.finish()
}

fn key_conditions(meta: &Meta, key: &BTreeMap<String, String>, params: &mut Params) -> Vec<String> {
    meta.key
        .iter()
        .map(|name| {
            let column = meta.column(name).expect("主鍵欄位一定存在");
            format!("{} = {}", quote(name), params.typed(key.get(name).cloned(), column))
        })
        .collect()
}

/// 一筆變更的語句與參數
fn statement(meta: &Meta, change: &RowChange) -> (String, Params) {
    let mut params = Params::default();
    let sql = match change.op.as_str() {
        "insert" if change.values.is_empty() => format!("INSERT INTO {} DEFAULT VALUES", meta.qualified),
        "insert" => {
            let (names, values): (Vec<String>, Vec<String>) = change
                .values
                .iter()
                .map(|(name, value)| {
                    let column = meta.column(name).expect("已檢查欄位存在");
                    (quote(name), params.typed(value.clone(), column))
                })
                .unzip();
            format!("INSERT INTO {} ({}) VALUES ({})", meta.qualified, names.join(", "), values.join(", "))
        }
        "update" => {
            let sets: Vec<String> = change
                .values
                .iter()
                .map(|(name, value)| {
                    let column = meta.column(name).expect("已檢查欄位存在");
                    format!("{} = {}", quote(name), params.typed(value.clone(), column))
                })
                .collect();
            let mut conditions = key_conditions(meta, &change.key, &mut params);
            for name in change.values.keys() {
                let original = change.original.get(name).cloned().flatten();
                conditions.push(format!(
                    "({})::text IS NOT DISTINCT FROM {}::text",
                    quote(name),
                    params.push(original)
                ));
            }
            format!("UPDATE {} SET {} WHERE {}", meta.qualified, sets.join(", "), conditions.join(" AND "))
        }
        _ => {
            let conditions = key_conditions(meta, &change.key, &mut params);
            format!("DELETE FROM {} WHERE {}", meta.qualified, conditions.join(" AND "))
        }
    };
    (sql, params)
}

/// 在同一個交易裡依序執行，任何一筆失敗或沒對到列就整批復原
async fn run_changes(client: &Client, meta: &Meta, changes: &[RowChange]) -> ApiResult<EditsDone> {
    let mut done = EditsDone::default();
    for (index, change) in changes.iter().enumerate() {
        let (sql, params) = statement(meta, change);
        let affected = client.execute(&sql, &params.refs()).await.map_err(|e| {
            let mut error = ApiErr::pg(&e);
            error.body.index = Some(index);
            error
        })?;
        if change.op != "insert" && affected != 1 {
            let mut error = ApiErr::new(
                axum::http::StatusCode::CONFLICT,
                "row_changed",
                format!("第 {} 筆變更的資料已被別人修改或刪除，整批沒有儲存", index + 1),
            );
            error.body.index = Some(index);
            return Err(error);
        }
        match change.op.as_str() {
            "insert" => done.inserted += affected,
            "update" => done.updated += affected,
            _ => done.deleted += affected,
        }
    }
    Ok(done)
}

pub async fn edits(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
    ApiJson(request): ApiJson<EditsRequest>,
) -> ApiResult<Json<EditsDone>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let meta = meta(&client, oid).await?;
    if let Some(reason) = meta.readonly_reason() {
        return Err(ApiErr::new(axum::http::StatusCode::CONFLICT, "table_readonly", reason));
    }
    check_changes(&request, &meta)?;

    // 獨立執行，請求中斷時交易仍會提交或復原，連線不會帶著未結束的交易回到池中
    let target = meta.display.clone();
    let result = tokio::spawn(async move {
        client.batch_execute("BEGIN").await.map_err(|e| ApiErr::pg(&e))?;
        let result = run_changes(&client, &meta, &request.changes).await;
        let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        client.batch_execute(end).await.map_err(|e| ApiErr::pg(&e))?;
        result
    })
    .await
    .map_err(ApiErr::internal)?;

    let summary = match &result {
        Ok(done) => format!("{target}（新增 {}、修改 {}、刪除 {}）", done.inserted, done.updated, done.deleted),
        Err(_) => target,
    };
    audit::record(&state, "data.edited", result.is_ok(), who, Some(link.info.name.clone()), Some(summary)).await;
    result.map(Json)
}

fn not_editable(reason: &str) -> Json<Editable> {
    Json(Editable {
        editable: false,
        table_oid: None,
        table: None,
        columns: Vec::new(),
        types: Vec::new(),
        key: Vec::new(),
        reason: Some(reason.into()),
    })
}

pub async fn editable(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<EditableRequest>,
) -> ApiResult<Json<Editable>> {
    if request.sql.trim().is_empty() || request.sql.len() > 1_000_000 {
        return Err(ApiErr::field("sql", "必須是 1 到 1000000 位元組"));
    }
    let statements = sqlscan::split(&request.sql);
    if statements.len() != 1 {
        return Ok(not_editable("只有單一查詢的結果可以編輯"));
    }
    if sqlscan::keywords(statements[0], 1).first().map(String::as_str) != Some("SELECT") {
        return Ok(not_editable("只有 SELECT 查詢的結果可以編輯"));
    }

    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    // 只準備不執行，由伺服器回報每個結果欄來自哪張資料表的哪個欄位
    let prepared = match client.prepare(statements[0]).await {
        Ok(prepared) => prepared,
        Err(_) => return Ok(not_editable("這段查詢無法分析")),
    };
    let sources: Vec<(u32, i16)> = prepared
        .columns()
        .iter()
        .filter_map(|c| Some((c.table_oid().filter(|oid| *oid != 0)?, c.column_id()?)))
        .collect();
    if sources.is_empty() || sources.len() != prepared.columns().len() {
        return Ok(not_editable("結果含有計算出來的欄位，無法對應回資料表"));
    }
    let oid = sources[0].0;
    if sources.iter().any(|(table, _)| *table != oid) {
        return Ok(not_editable("結果來自多張資料表，無法確定要修改哪一張"));
    }
    let meta = meta(&client, oid).await?;
    if let Some(reason) = meta.readonly_reason() {
        return Ok(not_editable(&reason));
    }
    let mut columns = Vec::with_capacity(sources.len());
    for (_, attnum) in &sources {
        let column = meta.columns.iter().find(|c| c.attnum == *attnum).ok_or_else(ApiErr::not_found)?;
        if columns.contains(&column.name) {
            return Ok(not_editable("同一個欄位在結果中出現多次"));
        }
        columns.push(column.name.clone());
    }
    if !meta.key.iter().all(|k| columns.contains(k)) {
        return Ok(not_editable("結果沒有包含全部主鍵欄位，無法確定要修改哪一列"));
    }

    Ok(Json(Editable {
        editable: true,
        table_oid: Some(oid),
        table: Some(meta.display.clone()),
        types: columns.iter().map(|name| meta.column(name).map(|c| c.type_name.clone()).unwrap_or_default()).collect(),
        columns,
        key: meta.key,
        reason: None,
    }))
}
