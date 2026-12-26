//! 查詢歷史與常用語句

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use pgmote_shared::{HistoryItem, IdResponse, Items, Snippet, SnippetInput};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;

use crate::{
    auth::Account,
    clock,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

/// 每個帳號最多保留的歷史筆數，超過就刪最舊的
const HISTORY_KEEP: i64 = 1000;
/// 單筆歷史保存的語句上限
const HISTORY_SQL_BYTES: usize = 100_000;
pub const REDACTED: &str = "-- 含密碼，內容未保存";

/// 語句裡有 PASSWORD 關鍵字就不保存原文
fn redact(sql: &str) -> String {
    let has_password =
        sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|word| word.eq_ignore_ascii_case("password"));
    if has_password {
        return REDACTED.into();
    }
    if sql.len() <= HISTORY_SQL_BYTES {
        return sql.into();
    }
    let mut end = HISTORY_SQL_BYTES;
    while !sql.is_char_boundary(end) {
        end -= 1;
    }
    sql[..end].into()
}

/// 記一筆執行紀錄；寫入失敗只記在程序日誌
pub async fn record(state: &AppState, user: i64, connection_name: &str, database: &str, sql: &str, ok: bool, elapsed_ms: u64) {
    let (name, database, sql) = (connection_name.to_owned(), database.to_owned(), redact(sql));
    let result = state
        .store
        .call(move |conn| {
            conn.execute(
                "INSERT INTO query_history (user_id, executed_at, connection_name, database, sql, ok, elapsed_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![user, clock::now(), name, database, sql, ok, elapsed_ms as i64],
            )?;
            conn.execute(
                "DELETE FROM query_history WHERE user_id = ?1 AND id <=
                    (SELECT id FROM query_history WHERE user_id = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                [user, HISTORY_KEEP],
            )
        })
        .await;
    if let Err(error) = result {
        eprintln!("查詢歷史寫入失敗：{error}");
    }
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    q: Option<String>,
    limit: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult<Json<Items<HistoryItem>>> {
    let limit = match query.limit.as_deref() {
        None => 100,
        Some(text) => match text.parse::<i64>() {
            Ok(n) if (1..=500).contains(&n) => n,
            _ => return Err(ApiErr::field("limit", "必須是 1 到 500 的整數")),
        },
    };
    let pattern =
        format!("%{}%", query.q.unwrap_or_default().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let items = state
        .store
        .call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT id, connection_name, database, sql, ok, elapsed_ms, executed_at FROM query_history
                 WHERE user_id = ?3 AND sql LIKE ?1 ESCAPE '\\' ORDER BY id DESC LIMIT ?2",
            )?;
            statement
                .query_map(params![pattern, limit, account.id], |row| {
                    Ok(HistoryItem {
                        id: row.get(0)?,
                        connection_name: row.get(1)?,
                        database: row.get(2)?,
                        sql: row.get(3)?,
                        ok: row.get(4)?,
                        elapsed_ms: row.get(5)?,
                        executed_at: row.get(6)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

pub async fn clear(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let removed =
        state.store.call(move |conn| conn.execute("DELETE FROM query_history WHERE user_id = ?1", [account.id])).await?;
    Ok(Json(IdResponse { id: removed as i64 }))
}

fn check(input: &SnippetInput) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check((1..=100).contains(&input.name.trim().chars().count()), "name", "名稱必須是 1 到 100 個字元");
    fields.check(!input.sql.trim().is_empty() && input.sql.len() <= 100_000, "sql", "語句必須是 1 到 100000 位元組");
    let shortcut_ok = input.shortcut.as_deref().is_none_or(|s| {
        s.strip_prefix("Alt+").is_some_and(|n| n.len() == 1 && ('1'..='9').contains(&n.chars().next().unwrap_or('0')))
    });
    fields.check(shortcut_ok, "shortcut", "快捷鍵只能是 Alt+1 到 Alt+9");
    fields.finish()
}

fn shortcut_taken() -> ApiErr {
    ApiErr::new(StatusCode::CONFLICT, "shortcut_taken", "這個快捷鍵已經綁給其他常用語句")
}

fn snippet_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Snippet> {
    Ok(Snippet { id: row.get(0)?, name: row.get(1)?, sql: row.get(2)?, shortcut: row.get(3)? })
}

pub async fn snippets(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<Items<Snippet>>> {
    let items = state
        .store
        .call(move |conn| {
            let mut statement =
                conn.prepare("SELECT id, name, sql, shortcut FROM snippets WHERE user_id = ?1 ORDER BY name, id")?;
            statement.query_map([account.id], snippet_of)?.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

/// 唯一限制衝突代表快捷鍵重複
fn conflict_or(error: rusqlite::Error) -> ApiErr {
    match error {
        rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::ConstraintViolation => shortcut_taken(),
        other => ApiErr::internal(other),
    }
}

pub async fn create_snippet(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    ApiJson(input): ApiJson<SnippetInput>,
) -> ApiResult<Json<Snippet>> {
    check(&input)?;
    let saved = state
        .store
        .call(move |conn| {
            let now = clock::now();
            conn.execute(
                "INSERT INTO snippets (user_id, name, sql, shortcut, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![account.id, input.name.trim(), input.sql, input.shortcut, now],
            )?;
            conn.query_row(
                "SELECT id, name, sql, shortcut FROM snippets WHERE id = ?1",
                [conn.last_insert_rowid()],
                snippet_of,
            )
        })
        .await
        .map_err(conflict_or)?;
    Ok(Json(saved))
}

pub async fn update_snippet(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<SnippetInput>,
) -> ApiResult<Json<Snippet>> {
    check(&input)?;
    let saved = state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE snippets SET name = ?1, sql = ?2, shortcut = ?3, updated_at = ?4 WHERE id = ?5 AND user_id = ?6",
                params![input.name.trim(), input.sql, input.shortcut, clock::now(), id, account.id],
            )?;
            conn.query_row(
                "SELECT id, name, sql, shortcut FROM snippets WHERE id = ?1 AND user_id = ?2",
                [id, account.id],
                snippet_of,
            )
            .optional()
        })
        .await
        .map_err(conflict_or)?;
    saved.map(Json).ok_or_else(ApiErr::not_found)
}

pub async fn delete_snippet(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<IdResponse<i64>>> {
    let removed = state
        .store
        .call(move |conn| conn.execute("DELETE FROM snippets WHERE id = ?1 AND user_id = ?2", [id, account.id]))
        .await?;
    if removed == 0 {
        return Err(ApiErr::not_found());
    }
    Ok(Json(IdResponse { id }))
}
