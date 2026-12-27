//! 稽核紀錄：寫入、查詢、保留期清理

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Json,
    extract::{Query, State},
};
use pgmote_shared::{AuditEntry, AuditPage};
use serde::Deserialize;

use crate::{
    db::{self, Optional, params},
    auth::Actor,
    clock,
    error::{ApiErr, ApiResult},
    state::AppState,
    storage::Store,
};

/// 寫一筆稽核；寫入失敗時整筆印到程序日誌，不中斷原本的操作
pub async fn record(
    state: &AppState,
    event: &'static str,
    ok: bool,
    who: Actor,
    connection_name: Option<String>,
    target: Option<String>,
) {
    let entry = format!("{event} ok={ok} user={:?} ip={} {connection_name:?} {target:?}", who.user, who.ip);
    let result = state
        .store
        .call(move |conn| {
            // 工作做完時帳號可能已經刪除，至少留下編號
            let username = match who.user {
                Some(id) => {
                    let name = conn.query_row("SELECT username FROM users WHERE id = ?1", [id], |row| row.get(0)).optional()?;
                    Some(name.unwrap_or_else(|| format!("#{id}")))
                }
                None => None,
            };
            insert(conn, event, ok, &who.ip.to_string(), username.as_deref(), connection_name.as_deref(), target.as_deref())
        })
        .await;
    if let Err(error) = result {
        eprintln!("稽核紀錄寫入失敗：{error}；{entry}");
    }
}

pub fn insert(
    conn: &db::Connection,
    event: &str,
    ok: bool,
    client_ip: &str,
    username: Option<&str>,
    connection_name: Option<&str>,
    target: Option<&str>,
) -> db::Result<()> {
    conn.execute(
        "INSERT INTO audit_log (occurred_at, event, outcome, client_ip, username, connection_name, target)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![clock::now(), event, if ok { "ok" } else { "fail" }, client_ip, username, connection_name, target],
    )
    .map(|_| ())
}

/// 刪除早於保留期的紀錄
pub async fn purge(store: &Store, retention_days: u32) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let cutoff = clock::format(now.saturating_sub(u64::from(retention_days) * 86_400));
    let result = store.call(move |conn| conn.execute("DELETE FROM audit_log WHERE occurred_at < ?1", [cutoff])).await;
    if let Err(error) = result {
        eprintln!("稽核紀錄清理失敗：{error}");
    }
}

#[derive(Deserialize)]
pub struct AuditQuery {
    limit: Option<String>,
    before_id: Option<String>,
    event: Option<String>,
    username: Option<String>,
}

pub async fn list(State(state): State<AppState>, Query(query): Query<AuditQuery>) -> ApiResult<Json<AuditPage>> {
    let limit = match query.limit.as_deref() {
        None => 50,
        Some(text) => match text.parse::<i64>() {
            Ok(n) if (1..=200).contains(&n) => n,
            _ => return Err(ApiErr::field("limit", "必須是 1 到 200 的整數")),
        },
    };
    let before_id = match query.before_id.as_deref() {
        None => i64::MAX,
        Some(text) => text.parse::<i64>().map_err(|_| ApiErr::field("before_id", "必須是整數"))?,
    };
    // 空字串代表不篩選
    let event = query.event.unwrap_or_default();
    let username = query.username.unwrap_or_default().to_ascii_lowercase();

    let mut items = state
        .store
        .call(move |conn| {
            conn.query_map::<_, Vec<_>>(
                "SELECT id, occurred_at, event, outcome, client_ip, username, connection_name, target
                 FROM audit_log
                 WHERE id < ?1 AND (?2 = '' OR event = ?2) AND (?4 = '' OR lower(username) = ?4)
                 ORDER BY id DESC
                 LIMIT ?3",
                params![before_id, event, limit + 1, username],
                |row| {
                    Ok(AuditEntry {
                        id: row.get(0)?,
                        occurred_at: row.get(1)?,
                        event: row.get(2)?,
                        outcome: row.get(3)?,
                        client_ip: row.get(4)?,
                        username: row.get(5)?,
                        connection_name: row.get(6)?,
                        target: row.get(7)?,
                    })
                },
            )
        })
        .await?;

    let has_more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next_before_id = if has_more { items.last().map(|entry| entry.id) } else { None };

    Ok(Json(AuditPage { items, next_before_id }))
}
