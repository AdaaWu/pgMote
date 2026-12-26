//! 資料表匯入與匯出：驗證選項並組出 COPY 語句

use tokio_postgres::Client;

use crate::{
    ident::literal,
    ops::{OpError, columns_ok},
};

/// 匯入匯出的選項，來自網址查詢字串
#[derive(Debug, Clone, Default)]
pub struct CopyOptions {
    /// csv 或 text
    pub format: String,
    pub header: bool,
    pub delimiter: Option<String>,
    pub quote: Option<String>,
    pub null: Option<String>,
    pub encoding: Option<String>,
    pub columns: Vec<String>,
    /// stop 或 ignore
    pub on_error: Option<String>,
}

/// 組好的語句與給人看的名稱
pub struct Prepared {
    pub sql: String,
    pub name: String,
    pub file_name: String,
}

type Result<T> = std::result::Result<T, OpError>;

fn invalid<T>(field: &'static str, message: &str) -> Result<T> {
    Err(OpError::Field(field, message.to_owned()))
}

fn one_char(field: &'static str, value: Option<&str>) -> Result<Option<String>> {
    match value.filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) if v.chars().count() == 1 && !v.contains(['\n', '\r', '\0']) => Ok(Some(literal(v))),
        Some(_) => invalid(field, "必須剛好一個字元，且不可是換行"),
    }
}

/// 組出 WITH (...) 選項
async fn with_clause(client: &Client, opts: &CopyOptions, import: bool) -> Result<String> {
    let csv = match opts.format.as_str() {
        "" | "csv" => true,
        "text" => false,
        _ => return invalid("format", "格式必須是 csv 或 text"),
    };
    let mut parts = vec![format!("FORMAT {}", if csv { "csv" } else { "text" })];
    if opts.header {
        if !csv {
            return invalid("header", "只有 csv 格式可以有標題列");
        }
        parts.push("HEADER true".into());
    }
    if let Some(delimiter) = one_char("delimiter", opts.delimiter.as_deref())? {
        parts.push(format!("DELIMITER {delimiter}"));
    }
    if let Some(quote) = one_char("quote", opts.quote.as_deref())? {
        if !csv {
            return invalid("quote", "只有 csv 格式可以指定引號");
        }
        parts.push(format!("QUOTE {quote}"));
    }
    if let Some(null) = opts.null.as_deref() {
        if null.len() > 100 || null.contains(['\n', '\r', '\0']) {
            return invalid("null", "NULL 字串最多 100 位元組且不可換行");
        }
        if !null.is_empty() || !csv {
            parts.push(format!("NULL {}", literal(null)));
        }
    }
    if let Some(encoding) = opts.encoding.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        let known: bool = client
            .query_one("SELECT pg_catalog.pg_char_to_encoding($1) >= 0", &[&encoding])
            .await
            .map_err(OpError::Pg)?
            .get(0);
        if !known || encoding.len() > 63 {
            return invalid("encoding", "資料庫不認得這個編碼名稱");
        }
        parts.push(format!("ENCODING {}", literal(encoding)));
    }
    match opts.on_error.as_deref().unwrap_or("stop") {
        "" | "stop" => {}
        "ignore" if import => {
            let version: i32 = client
                .query_one("SELECT pg_catalog.current_setting('server_version_num')::int", &[])
                .await
                .map_err(OpError::Pg)?
                .get(0);
            if version < 170_000 {
                return invalid("on_error", "略過錯誤列需要 PostgreSQL 17 以上");
            }
            parts.push("ON_ERROR ignore".into());
        }
        _ => return invalid("on_error", "錯誤處理必須是 stop 或 ignore（只限匯入）"),
    }
    Ok(parts.join(", "))
}

/// 查出物件名稱與種類代碼
async fn relation(client: &Client, oid: u32) -> Result<Option<(String, String, String)>> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    c.relkind::text, n.nspname || '.' || c.relname
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1",
            &[&oid],
        )
        .await
        .map_err(OpError::Pg)?;
    Ok(row.map(|row| (row.get(0), row.get(1), row.get(2))))
}

fn file_name(display: &str, opts: &CopyOptions) -> String {
    let ext = if opts.format == "text" { "txt" } else { "csv" };
    format!("{display}.{ext}")
}

/// 匯出：資料表、檢視、具體化檢視、外部資料表
pub async fn export(client: &Client, oid: u32, opts: &CopyOptions) -> Result<Option<Prepared>> {
    let Some((name, kind, display)) = relation(client, oid).await? else { return Ok(None) };
    if !matches!(kind.as_str(), "r" | "p" | "v" | "m" | "f") {
        return invalid("oid", "只能匯出資料表、檢視、具體化檢視或外部資料表");
    }
    let columns = if opts.columns.is_empty() { "*".to_owned() } else { columns_ok(client, "columns", oid, &opts.columns).await? };
    let with = with_clause(client, opts, false).await?;
    Ok(Some(Prepared {
        sql: format!("COPY (SELECT {columns} FROM {name}) TO STDOUT WITH ({with})"),
        file_name: file_name(&display, opts),
        name: display,
    }))
}

/// 匯出查詢結果；先單獨解析查詢，確認它是一個會回傳資料列的語句
pub async fn export_query(client: &Client, sql: &str, opts: &CopyOptions) -> Result<Prepared> {
    let query = sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace()).trim_start();
    if query.is_empty() {
        return invalid("sql", "沒有可匯出的查詢");
    }
    let parsed = match client.prepare(query).await {
        Ok(parsed) => parsed,
        Err(e) if is_syntax_error(&e) && has_many(&e) => {
            return invalid("sql", "一次只能匯出一個查詢，請只執行要匯出的那一句再匯出");
        }
        Err(e) => return Err(OpError::Pg(e)),
    };
    if !parsed.params().is_empty() {
        return invalid("sql", "匯出的查詢不能帶參數");
    }
    if parsed.columns().is_empty() {
        return invalid("sql", "只能匯出會回傳資料列的查詢");
    }
    let with = with_clause(client, opts, false).await?;
    // 換行隔開，查詢最後一行是註解時右括號才不會被吃掉
    let sql = format!("COPY (\n{query}\n) TO STDOUT WITH ({with})");
    match client.prepare(&sql).await {
        Ok(_) => Ok(Prepared { sql, file_name: file_name("query", opts), name: "查詢結果".into() }),
        // SHOW、EXPLAIN 會回傳資料列，但不能放進 COPY
        Err(e) if is_syntax_error(&e) => invalid("sql", "只能匯出 SELECT、VALUES、TABLE 或 WITH 查詢"),
        Err(e) => Err(OpError::Pg(e)),
    }
}

fn is_syntax_error(error: &tokio_postgres::Error) -> bool {
    error.code() == Some(&tokio_postgres::error::SqlState::SYNTAX_ERROR)
}

/// 一次送了多個語句；伺服器訊息不是英文時判斷不到，照原文顯示
fn has_many(error: &tokio_postgres::Error) -> bool {
    error.as_db_error().is_some_and(|e| e.message().contains("multiple commands"))
}

/// 匯入：一般資料表與分割表
pub async fn import(client: &Client, oid: u32, opts: &CopyOptions) -> Result<Option<Prepared>> {
    let Some((name, kind, display)) = relation(client, oid).await? else { return Ok(None) };
    if !matches!(kind.as_str(), "r" | "p") {
        return invalid("oid", "只能匯入資料表");
    }
    let columns =
        if opts.columns.is_empty() { String::new() } else { format!(" ({})", columns_ok(client, "columns", oid, &opts.columns).await?) };
    let with = with_clause(client, opts, true).await?;
    Ok(Some(Prepared { sql: format!("COPY {name}{columns} FROM STDIN WITH ({with})"), file_name: file_name(&display, opts), name: display }))
}
