//! 資料表匯入與匯出：驗證選項並組出 COPY 語句

use tokio_postgres::Client;

use crate::{
    ident::literal,
    ops::{OpError, columns_ok, pick, since},
};

/// 匯入匯出的選項，來自網址查詢字串
#[derive(Debug, Clone, Default)]
pub struct CopyOptions {
    /// csv、text 或 binary
    pub format: String,
    pub header: bool,
    pub delimiter: Option<String>,
    pub quote: Option<String>,
    pub escape: Option<String>,
    pub null: Option<String>,
    pub encoding: Option<String>,
    pub columns: Vec<String>,
    /// stop 或 ignore
    pub on_error: Option<String>,
    /// 匯入時代表「用欄位預設值」的字串
    pub default: Option<String>,
    /// 匯出時一律加引號的欄位，只有一個 * 代表全部
    pub force_quote: Vec<String>,
    /// 匯入時不比對空值字串的欄位
    pub force_not_null: Vec<String>,
    /// 匯入時加了引號也比對空值字串的欄位
    pub force_null: Vec<String>,
    /// default 或 verbose
    pub log_verbosity: Option<String>,
    /// 最多略過幾列
    pub reject_limit: Option<i64>,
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
async fn with_clause(client: &Client, oid: Option<u32>, opts: &CopyOptions, import: bool) -> Result<String> {
    let csv = match opts.format.as_str() {
        "" | "csv" => true,
        "text" => false,
        "binary" => return binary_clause(opts),
        _ => return invalid("format", "格式必須是 csv、text 或 binary"),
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
    if let Some(escape) = one_char("escape", opts.escape.as_deref())? {
        if !csv {
            return invalid("escape", "只有 csv 格式可以指定跳脫字元");
        }
        parts.push(format!("ESCAPE {escape}"));
    }
    for (field, word, names, usable) in [
        ("force_quote", "FORCE_QUOTE", &opts.force_quote, !import),
        ("force_not_null", "FORCE_NOT_NULL", &opts.force_not_null, import),
        ("force_null", "FORCE_NULL", &opts.force_null, import),
    ] {
        if names.is_empty() {
            continue;
        }
        if !csv || !usable {
            return invalid(field, if word == "FORCE_QUOTE" { "只有匯出 csv 時可以設定" } else { "只有匯入 csv 時可以設定" });
        }
        if word == "FORCE_QUOTE" && names.as_slice() == ["*"] {
            parts.push("FORCE_QUOTE *".into());
            continue;
        }
        let Some(oid) = oid else { return invalid(field, "查詢結果只能填 *，代表所有欄位") };
        parts.push(format!("{word} ({})", columns_ok(client, field, oid, names).await?));
    }
    if let Some(default) = opts.default.as_deref().filter(|d| !d.is_empty()) {
        if !import {
            return invalid("default", "只有匯入時可以設定");
        }
        if default.len() > 100 || default.contains(['\n', '\r', '\0']) {
            return invalid("default", "最多 100 位元組且不可換行");
        }
        since(client, "default", 16).await?;
        parts.push(format!("DEFAULT {}", literal(default)));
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
            since(client, "on_error", 17).await?;
            parts.push("ON_ERROR ignore".into());
            if let Some(verbosity) = pick("log_verbosity", opts.log_verbosity.as_deref(), &["default", "verbose"])? {
                parts.push(format!("LOG_VERBOSITY {verbosity}"));
            }
            if let Some(limit) = opts.reject_limit {
                if limit < 1 {
                    return invalid("reject_limit", "必須是 1 以上的整數");
                }
                since(client, "reject_limit", 18).await?;
                parts.push(format!("REJECT_LIMIT {limit}"));
            }
            return Ok(parts.join(", "));
        }
        _ => return invalid("on_error", "錯誤處理必須是 stop 或 ignore（只限匯入）"),
    }
    if opts.log_verbosity.as_deref().is_some_and(|v| !v.is_empty()) {
        return invalid("log_verbosity", "略過錯誤的列時才能設定");
    }
    if opts.reject_limit.is_some() {
        return invalid("reject_limit", "略過錯誤的列時才能設定");
    }
    Ok(parts.join(", "))
}

/// 二進位格式的內容由型別決定，其他設定都不適用
fn binary_clause(opts: &CopyOptions) -> Result<String> {
    let filled = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
    for (field, used) in [
        ("header", opts.header),
        ("delimiter", filled(&opts.delimiter)),
        ("quote", filled(&opts.quote)),
        ("escape", filled(&opts.escape)),
        ("null", filled(&opts.null)),
        ("default", filled(&opts.default)),
        ("encoding", filled(&opts.encoding)),
        ("force_quote", !opts.force_quote.is_empty()),
        ("force_not_null", !opts.force_not_null.is_empty()),
        ("force_null", !opts.force_null.is_empty()),
        ("on_error", filled(&opts.on_error) && opts.on_error.as_deref() != Some("stop")),
        ("log_verbosity", filled(&opts.log_verbosity)),
        ("reject_limit", opts.reject_limit.is_some()),
    ] {
        if used {
            return invalid(field, "二進位格式不支援這個設定");
        }
    }
    Ok("FORMAT binary".into())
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
    let ext = match opts.format.as_str() {
        "text" => "txt",
        "binary" => "bin",
        _ => "csv",
    };
    format!("{display}.{ext}")
}

/// 匯出：資料表、檢視、具體化檢視、外部資料表
pub async fn export(client: &Client, oid: u32, opts: &CopyOptions) -> Result<Option<Prepared>> {
    let Some((name, kind, display)) = relation(client, oid).await? else { return Ok(None) };
    if !matches!(kind.as_str(), "r" | "p" | "v" | "m" | "f") {
        return invalid("oid", "只能匯出資料表、檢視、具體化檢視或外部資料表");
    }
    let columns = if opts.columns.is_empty() { "*".to_owned() } else { columns_ok(client, "columns", oid, &opts.columns).await? };
    let with = with_clause(client, Some(oid), opts, false).await?;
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
    let with = with_clause(client, None, opts, false).await?;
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
    let with = with_clause(client, Some(oid), opts, true).await?;
    Ok(Some(Prepared { sql: format!("COPY {name}{columns} FROM STDIN WITH ({with})"), file_name: file_name(&display, opts), name: display }))
}
