//! 偏好設定：主題、語系與查詢結果列數上限

use axum::{Extension, Json, extract::State};
use pgmote_shared::{Preferences, TreeShown};

use crate::{
    db::{self, Optional, params},
    assets,
    auth::Account,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

pub const DEFAULT_ROW_LIMIT: i64 = 1000;

pub fn read(conn: &db::Connection, user: i64) -> db::Result<Preferences> {
    let value = |key: &str| {
        conn.query_row("SELECT value FROM preferences WHERE user_id = ?1 AND key = ?2", params![user, key], |row| row.get::<String>(0))
            .optional()
    };
    Ok(Preferences {
        theme: value("theme")?.unwrap_or_else(|| "system".into()),
        row_limit: value("row_limit")?.and_then(|text| text.parse().ok()).unwrap_or(DEFAULT_ROW_LIMIT),
        language: value("language")?.unwrap_or_else(|| "system".into()),
    })
}

pub async fn get(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<Preferences>> {
    Ok(Json(state.store.call(move |conn| read(conn, account.id)).await?))
}

pub async fn put(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<Preferences>,
) -> ApiResult<Json<Preferences>> {
    let mut fields = Fields::default();
    fields.check(
        matches!(request.theme.as_str(), "system" | "light" | "dark"),
        "theme",
        "主題只能是 system、light 或 dark",
    );
    fields.check((100..=100_000).contains(&request.row_limit), "row_limit", "列數上限必須是 100 到 100000 的整數");
    fields.check(request.language == "system" || assets::has_language(&request.language), "language", "沒有這個語系");
    fields.finish()?;

    let saved = state
        .store
        .call(move |conn| {
            let upsert = "INSERT INTO preferences (user_id, key, value) VALUES (?1, ?2, ?3)
                          ON CONFLICT (user_id, key) DO UPDATE SET value = excluded.value";
            // 三項一起成功或一起不寫
            let tx = conn.transaction()?;
            tx.execute(upsert, params![account.id, "theme", request.theme])?;
            tx.execute(upsert, params![account.id, "row_limit", request.row_limit.to_string()])?;
            tx.execute(upsert, params![account.id, "language", request.language])?;
            let saved = read(&tx, account.id)?;
            tx.commit()?;
            Ok(saved)
        })
        .await?;
    Ok(Json(saved))
}

fn tree_key(connection: i64, db: Option<&str>) -> String {
    match db {
        Some(db) => format!("tree/{connection}/{db}"),
        None => format!("tree/{connection}"),
    }
}

/// 物件樹只顯示哪些名稱，空的代表全部
pub async fn shown(state: &AppState, user: i64, connection: Option<i64>, db: Option<&str>) -> ApiResult<Vec<String>> {
    let Some(connection) = connection else { return Ok(Vec::new()) };
    let key = tree_key(connection, db);
    let sql = "SELECT value FROM preferences WHERE user_id = ?1 AND key = ?2";
    let found = state.store.call(move |conn| conn.query_row(sql, params![user, key], |row| row.get::<String>(0)).optional());
    Ok(found.await?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default())
}

pub async fn set_shown(state: &AppState, user: i64, connection: i64, request: TreeShown) -> ApiResult<()> {
    let key = tree_key(connection, request.database.as_deref());
    let value = serde_json::to_string(&request.names).map_err(ApiErr::internal)?;
    let save = move |conn: &mut db::Connection| {
        if request.names.is_empty() {
            return conn.execute("DELETE FROM preferences WHERE user_id = ?1 AND key = ?2", params![user, key]);
        }
        let upsert = "INSERT INTO preferences (user_id, key, value) VALUES (?1, ?2, ?3)
                      ON CONFLICT (user_id, key) DO UPDATE SET value = excluded.value";
        conn.execute(upsert, params![user, key, value])
    };
    state.store.call(save).await?;
    Ok(())
}

/// 連線刪除時，所有帳號對它的設定一起清掉
pub fn forget_connection(conn: &db::Connection, connection: i64) -> db::Result<usize> {
    let key = tree_key(connection, None);
    conn.execute("DELETE FROM preferences WHERE key = ?1 OR key LIKE ?2", params![key, format!("{key}/%")])
}
