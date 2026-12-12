//! 網頁版 psql 終端機的端點 90 到 94

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use pgmote_shared::{Empty, TerminalInfo, TerminalInput, TerminalList, TerminalOpen, TerminalOutput};
use serde::Deserialize;

use crate::{
    auth::{ClientIp, Owner},
    backup,
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
pub struct OutputQuery {
    after: Option<u64>,
}

fn require_enabled(state: &AppState) -> ApiResult<()> {
    if state.config.terminal_enabled {
        Ok(())
    } else {
        Err(ApiErr::new(StatusCode::FORBIDDEN, "terminal_disabled", "設定檔沒有開啟終端機，請在 [terminal] 設定 enabled = true"))
    }
}

#[cfg(not(unix))]
fn unsupported() -> ApiErr {
    ApiErr::new(StatusCode::UNPROCESSABLE_ENTITY, "terminal_unsupported", "這個平台不支援網頁版終端機")
}

/// 90：永遠可用
pub async fn list(State(state): State<AppState>, Extension(Owner(owner)): Extension<Owner>) -> Json<TerminalList> {
    let psql = backup::locate(&state.config, "psql").map(|p| p.display().to_string());
    #[cfg(unix)]
    let items = state.terminals.list(&owner);
    #[cfg(not(unix))]
    let items = {
        let _ = owner;
        Vec::new()
    };
    Json(TerminalList { enabled: state.config.terminal_enabled, supported: cfg!(unix), psql, items })
}

/// 91
#[cfg(unix)]
pub async fn open(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<TerminalOpen>,
) -> ApiResult<(StatusCode, Json<TerminalInfo>)> {
    use super::OpenError;

    require_enabled(&state)?;
    let link = state.links.get(&owner, &lid)?;
    let database = request.database.unwrap_or_else(|| link.params.database.clone());
    if database.is_empty() || database.len() > 63 || database.contains('\0') {
        return Err(ApiErr::field("database", "資料庫名稱必須是 1 到 63 位元組"));
    }
    let Some(psql) = backup::locate(&state.config, "psql") else {
        return Err(ApiErr::field("psql", "找不到 psql：請安裝 PostgreSQL 用戶端工具，或在設定檔 [tools] bin_dir 指定目錄"));
    };
    let dir = state.config.data_dir.join("terminals");
    std::fs::create_dir_all(&dir).map_err(ApiErr::internal)?;
    crate::storage::tighten(&dir, 0o700).map_err(ApiErr::internal)?;
    let env = backup::tool_env(&link.params.with_database(&database), &dir)?;
    let link_name = link.info.name.clone();
    let entry = match state.terminals.open(owner, &link_name, &database, &psql, &state.config.data_dir, env) {
        Ok(entry) => entry,
        Err(OpenError::Limit) => return Err(ApiErr::field("terminal", "每個登入狀態最多開 3 個終端機，請先關閉一個")),
        Err(OpenError::Failed(message)) => {
            crate::audit::record(&state, "terminal.opened", false, ip, Some(link_name), Some(database)).await;
            return Err(ApiErr::internal(message));
        }
    };
    crate::audit::record(&state, "terminal.opened", true, ip, Some(link_name), Some(database)).await;
    Ok((StatusCode::CREATED, Json(entry.info())))
}

#[cfg(not(unix))]
pub async fn open(State(state): State<AppState>) -> ApiResult<(StatusCode, Json<TerminalInfo>)> {
    require_enabled(&state)?;
    Err(unsupported())
}

/// 92：沒有新輸出且 psql 還在執行時最多等 25 秒
#[cfg(unix)]
pub async fn output(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
    Query(query): Query<OutputQuery>,
) -> ApiResult<Json<TerminalOutput>> {
    require_enabled(&state)?;
    let entry = state.terminals.get(&owner, &id).ok_or_else(ApiErr::not_found)?;
    let after = query.after.unwrap_or(0);
    // 先登記等待再讀，避免漏掉兩者之間的新輸出
    let notified = entry.terminal.notify().notified();
    let mut out = entry.terminal.read(after);
    if out.data.is_empty() && out.running {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(25), notified).await;
        out = entry.terminal.read(after);
    }
    Ok(Json(out))
}

#[cfg(not(unix))]
pub async fn output(State(state): State<AppState>) -> ApiResult<Json<TerminalOutput>> {
    require_enabled(&state)?;
    Err(unsupported())
}

/// 93
#[cfg(unix)]
pub async fn input(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<TerminalInput>,
) -> ApiResult<Json<Empty>> {
    require_enabled(&state)?;
    let entry = state.terminals.get(&owner, &id).ok_or_else(ApiErr::not_found)?;
    if !request.interrupt && request.line.is_none() {
        return Err(ApiErr::field("line", "必須提供 line 或 interrupt"));
    }
    // 要在寫入前判斷：寫入後輸出可能已變
    let secret = entry.terminal.read(u64::MAX).secret;
    if let Some(line) = request.line.as_deref().filter(|_| !request.interrupt)
        && let Err(blocked) = super::filter::check_line(line)
    {
        // 密碼提示時被擋的內容是密碼片段，稽核與訊息都不帶原文
        let (command, message) = if secret {
            ("密碼輸入".to_owned(), "已擋下密碼輸入：網頁終端機的密碼不能含反斜線、反引號或控制字元".to_owned())
        } else {
            (blocked.command.clone(), blocked.to_string())
        };
        crate::audit::record(&state, "terminal.blocked", false, ip, Some(entry.link_name().to_owned()), Some(command)).await;
        return Err(ApiErr::field("line", message));
    }
    if !entry.terminal.running() {
        return Err(ApiErr::conflict("psql 已結束，請關閉這個終端機後重新開啟"));
    }
    entry.touch();
    if request.interrupt {
        entry.terminal.interrupt().map_err(ApiErr::internal)?;
        return Ok(Json(Empty {}));
    }
    let line = request.line.unwrap_or_default();
    let writer = entry.clone();
    let text = line.clone();
    tokio::task::spawn_blocking(move || writer.terminal.write_line(&text))
        .await
        .map_err(ApiErr::internal)?
        .map_err(ApiErr::internal)?;
    let echo = if secret { "\n".to_owned() } else { format!("{line}\n") };
    entry.terminal.append(&echo);
    Ok(Json(Empty {}))
}

#[cfg(not(unix))]
pub async fn input(State(state): State<AppState>) -> ApiResult<Json<Empty>> {
    require_enabled(&state)?;
    Err(unsupported())
}

/// 94
#[cfg(unix)]
pub async fn close(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<String>,
) -> ApiResult<Json<Empty>> {
    require_enabled(&state)?;
    let entry = state.terminals.get(&owner, &id).ok_or_else(ApiErr::not_found)?;
    let link_name = entry.link_name().to_owned();
    if !state.terminals.close(&owner, &id) {
        return Err(ApiErr::not_found());
    }
    crate::audit::record(&state, "terminal.closed", true, ip, Some(link_name), Some(id)).await;
    Ok(Json(Empty {}))
}

#[cfg(not(unix))]
pub async fn close(State(state): State<AppState>) -> ApiResult<Json<Empty>> {
    require_enabled(&state)?;
    Err(unsupported())
}
