//! 偏好設定：主題、語系與查詢結果列數上限

use axum::{Extension, Json, extract::State};
use pgmote_shared::Preferences;
use rusqlite::{OptionalExtension, params};

use crate::{
    assets,
    auth::Account,
    error::{ApiJson, ApiResult, Fields},
    state::AppState,
};

pub const DEFAULT_ROW_LIMIT: i64 = 1000;

pub fn read(conn: &rusqlite::Connection, user: i64) -> rusqlite::Result<Preferences> {
    let value = |key: &str| {
        conn.query_row("SELECT value FROM preferences WHERE user_id = ?1 AND key = ?2", params![user, key], |row| row.get::<_, String>(0))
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
