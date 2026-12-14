//! 預存程序除錯器的端點 95 到 99

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use pgmote_core::debugger::{self as pldbg, Step};
use pgmote_shared::{
    DebugAction, DebugCommand, DebugInfo, DebugMode, DebugOpen, DebugParam, DebugPhase, DebugState, DebugTarget, DebuggerStatus,
    Empty, Items,
};
use serde::Deserialize;

use super::{Rejected, Start, StartKind};
use crate::{
    auth::{ClientIp, Owner},
    error::{ApiErr, ApiJson, ApiResult},
    jobs,
    state::AppState,
};

#[derive(Deserialize)]
pub struct StateQuery {
    after: Option<u64>,
}

#[derive(Deserialize)]
pub struct StatusQuery {
    oid: Option<u32>,
}

fn unprocessable(code: &str, message: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

fn rejected(rejected: Rejected) -> ApiErr {
    match rejected {
        Rejected::Conflict(message) => ApiErr::conflict(message),
        Rejected::Invalid(message) => unprocessable("debug_command_failed", message),
    }
}

/// 174
pub async fn list(State(state): State<AppState>, Extension(Owner(owner)): Extension<Owner>) -> Json<Items<DebugInfo>> {
    Json(Items { items: state.debuggers.list(&owner) })
}

/// 95
pub async fn status(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<StatusQuery>,
) -> ApiResult<Json<DebuggerStatus>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let status = pldbg::status(&client).await.map_err(|e| ApiErr::pg(&e))?;
    let function = match query.oid {
        Some(oid) => {
            let info = pldbg::function_info(&client, oid).await.map_err(|e| ApiErr::pg(&e))?.ok_or_else(ApiErr::not_found)?;
            let params = info
                .input_args()
                .into_iter()
                .map(|(arg, optional)| DebugParam { name: arg.name.clone(), type_name: arg.type_name.clone(), optional })
                .collect();
            Some(DebugTarget { signature: info.signature, language: info.language, procedure: info.is_procedure, params })
        }
        None => None,
    };
    Ok(Json(DebuggerStatus {
        installed: status.version.is_some(),
        preloaded: status.preloaded,
        superuser: status.superuser,
        version: status.version,
        function,
    }))
}

/// 96
pub async fn open(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<DebugOpen>,
) -> ApiResult<(StatusCode, Json<DebugInfo>)> {
    let link = state.links.get(&owner, &lid)?;
    let info = {
        let client = link.client(&db).await?;
        let status = pldbg::status(&client).await.map_err(|e| ApiErr::pg(&e))?;
        if status.version.is_none() {
            return Err(unprocessable(
                "debugger_not_installed",
                "這個資料庫還沒建立除錯擴充套件：請先執行 CREATE EXTENSION pldbgapi",
            ));
        }
        if !status.preloaded {
            return Err(unprocessable(
                "debugger_not_preloaded",
                "伺服器沒有預載 plugin_debugger：請把它加進 shared_preload_libraries 後重啟資料庫",
            ));
        }
        if !status.superuser {
            return Err(ApiErr::new(StatusCode::FORBIDDEN, "debugger_forbidden", "除錯需要超級使用者權限"));
        }
        pldbg::function_info(&client, request.oid).await.map_err(|e| ApiErr::pg(&e))?.ok_or_else(ApiErr::not_found)?
    };
    if info.language != "plpgsql" {
        return Err(unprocessable("debugger_language", "只能除錯 PL/pgSQL 函式或程序"));
    }
    let given = request.args.len();
    if request.mode == DebugMode::Direct {
        let max = info.inputs();
        let min = max.saturating_sub(info.defaults);
        if given < min || given > max {
            let range = if min == max { format!("{max}") } else { format!("{min} 到 {max}") };
            return Err(ApiErr::field("args", format!("這個函式要 {range} 個參數，收到 {given} 個")));
        }
    }
    let limit = || unprocessable("debugger_limit", "每個登入狀態最多 2 個除錯階段，請先結束一個");
    if state.debuggers.live(&owner) >= super::MAX_PER_OWNER {
        return Err(limit());
    }
    let proxy = jobs::dedicated(&link, &db).await?;
    let kind = match request.mode {
        DebugMode::Direct => {
            let target = jobs::dedicated(&link, &db).await?;
            pldbg::oid_debug(&target.client, request.oid).await.map_err(|e| ApiErr::pg(&e))?;
            StartKind::Direct {
                target: Box::new(target),
                sql: info.call_sql(given),
                args: request.args.into_iter().map(|arg| arg.value).collect(),
                procedure: info.is_procedure,
            }
        }
        DebugMode::Indirect => {
            let debug = pldbg::create_listener(&proxy.client).await.map_err(|e| ApiErr::pg(&e))?;
            let set = pldbg::set_global_breakpoint(&proxy.client, debug, request.oid).await.map_err(|e| ApiErr::pg(&e))?;
            if !set {
                return Err(unprocessable("debug_command_failed", "無法在這個函式設全域中斷點"));
            }
            StartKind::Indirect { debug }
        }
    };
    let mode = match request.mode {
        DebugMode::Direct => "直接模式",
        DebugMode::Indirect => "間接模式",
    };
    let detail = format!("{}（{mode}）", info.signature);
    let start = Start { owner, link_name: link.info.name.clone(), function: info.signature, proxy, kind };
    let session = state.debuggers.start(start).ok_or_else(limit)?;
    crate::audit::record(&state, "debug.started", true, ip, Some(session.link_name().to_owned()), Some(detail)).await;
    Ok((StatusCode::CREATED, Json(session.info())))
}

/// 97：沒有變化且還沒結束時最多等 25 秒
pub async fn state(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
    Query(query): Query<StateQuery>,
) -> ApiResult<Json<DebugState>> {
    let session = state.debuggers.get(&owner, &id).ok_or_else(ApiErr::not_found)?;
    let after = query.after.unwrap_or(0);
    // 先登記等待再讀，避免漏掉兩者之間的變化
    let changed = session.changed.notified();
    let mut current = session.state();
    let ended = matches!(current.status, DebugPhase::Finished | DebugPhase::Failed);
    if current.version <= after && !ended {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(25), changed).await;
        current = session.state();
    }
    Ok(Json(current))
}

/// 98
pub async fn command(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<DebugCommand>,
) -> ApiResult<Json<Empty>> {
    let session = state.debuggers.get(&owner, &id).ok_or_else(ApiErr::not_found)?;
    session.touch();
    match request.action {
        DebugAction::StepInto => session.step(Step::Into).map_err(rejected)?,
        DebugAction::StepOver => session.step(Step::Over).map_err(rejected)?,
        DebugAction::Continue => session.step(Step::Continue).map_err(rejected)?,
        DebugAction::Stop => {
            session.shutdown("已停止除錯").await;
            let detail = Some(session.function().to_owned());
            crate::audit::record(&state, "debug.stopped", true, ip, Some(session.link_name().to_owned()), detail).await;
        }
        DebugAction::ToggleBreakpoint => {
            let oid = request.oid.ok_or_else(|| ApiErr::field("oid", "必須提供 oid"))?;
            let line = request.line.filter(|line| *line > 0).ok_or_else(|| ApiErr::field("line", "必須是正整數"))?;
            session.toggle_breakpoint(oid, line).await.map_err(rejected)?;
        }
        DebugAction::Deposit => {
            let name = request.name.filter(|name| !name.is_empty()).ok_or_else(|| ApiErr::field("name", "必須提供變數名稱"))?;
            let value = request.value.ok_or_else(|| ApiErr::field("value", "必須提供新的值"))?;
            session.deposit(&name, &value).await.map_err(rejected)?;
        }
        DebugAction::SelectFrame => {
            let frame = request.frame.filter(|frame| *frame >= 0).ok_or_else(|| ApiErr::field("frame", "必須是 0 以上的整數"))?;
            session.select_frame(frame).await.map_err(rejected)?;
        }
    }
    Ok(Json(Empty {}))
}

/// 99
pub async fn close(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<String>,
) -> ApiResult<Json<Empty>> {
    let session = state.debuggers.remove(&owner, &id).ok_or_else(ApiErr::not_found)?;
    session.shutdown("已結束除錯").await;
    let detail = Some(session.function().to_owned());
    crate::audit::record(&state, "debug.stopped", true, ip, Some(session.link_name().to_owned()), detail).await;
    Ok(Json(Empty {}))
}
