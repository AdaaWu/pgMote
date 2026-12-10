//! 偏好設定：主題與查詢結果列數上限

use axum::{Json, extract::State};
use pgmote_shared::Preferences;
use rusqlite::{OptionalExtension, params};

use crate::{
    error::{ApiJson, ApiResult, Fields},
    state::AppState,
};

pub const DEFAULT_ROW_LIMIT: i64 = 1000;

fn read(conn: &rusqlite::Connection) -> rusqlite::Result<Preferences> {
    let value = |key: &str| {
        conn.query_row("SELECT value FROM preferences WHERE key = ?1", [key], |row| row.get::<_, String>(0)).optional()
    };
    Ok(Preferences {
        theme: value("theme")?.unwrap_or_else(|| "system".into()),
        row_limit: value("row_limit")?.and_then(|text| text.parse().ok()).unwrap_or(DEFAULT_ROW_LIMIT),
    })
}

pub async fn get(State(state): State<AppState>) -> ApiResult<Json<Preferences>> {
    Ok(Json(state.store.call(|conn| read(conn)).await?))
}

pub async fn put(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<Preferences>,
) -> ApiResult<Json<Preferences>> {
    let mut fields = Fields::default();
    fields.check(
        matches!(request.theme.as_str(), "system" | "light" | "dark"),
        "theme",
        "主題只能是 system、light 或 dark",
    );
    fields.check((100..=100_000).contains(&request.row_limit), "row_limit", "列數上限必須是 100 到 100000 的整數");
    fields.finish()?;

    let saved = state
        .store
        .call(move |conn| {
            let upsert = "INSERT INTO preferences (key, value) VALUES (?1, ?2)
                          ON CONFLICT (key) DO UPDATE SET value = excluded.value";
            conn.execute(upsert, params!["theme", request.theme])?;
            conn.execute(upsert, params!["row_limit", request.row_limit.to_string()])?;
            read(conn)
        })
        .await?;
    Ok(Json(saved))
}
