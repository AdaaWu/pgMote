//! SQL 分頁：每個分頁一條專屬連線，交易狀態跟著分頁

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{StatusCode, header},
    response::Response,
};
use pgmote_core::{
    connect::{self, Canceller, Notice},
    query::{self, Limits, Outcome, Sink},
    sqlscan,
    tokio_postgres::{
        Client,
        types::{FromSql, Type},
    },
};
use pgmote_ops::doctor;
use pgmote_shared::{
    AutocommitRequest, AutocommitResult, CancelResult, Empty, ExecEvent, ExecuteRequest, ExplainRequest, ExplainResult,
    IdResponse, Items, OpenTabRequest, TabInfo, TxRequest, TxResult,
};
use rusqlite::OptionalExtension;
use tokio::sync::mpsc;

use crate::{
    audit,
    auth::{ClientIp, Owner, SessionId},
    crypto,
    error::{ApiErr, ApiJson, ApiResult},
    history,
    state::AppState,
};

struct TabState {
    autocommit: bool,
    tx: &'static str,
}

pub struct Tab {
    id: String,
    pub owner: SessionId,
    pub link_id: String,
    link_name: String,
    database: String,
    client: Client,
    canceller: Canceller,
    notices: tokio::sync::Mutex<mpsc::Receiver<Notice>>,
    state: Mutex<TabState>,
    busy: AtomicBool,
}

impl Tab {
    fn state(&self) -> MutexGuard<'_, TabState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn info(&self) -> TabInfo {
        let state = self.state();
        TabInfo {
            id: self.id.clone(),
            link_id: self.link_id.clone(),
            database: self.database.clone(),
            autocommit: state.autocommit,
            tx: state.tx.into(),
        }
    }

    /// 佔用分頁；已在執行時回 409
    fn claim(self: &Arc<Self>) -> ApiResult<BusyGuard> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| BusyGuard(self.clone()))
            .map_err(|_| ApiErr::new(StatusCode::CONFLICT, "tab_busy", "這個分頁還在執行，請等它結束或先取消"))
    }

    async fn refresh_tx(&self) -> &'static str {
        let tx = query::tx_state(&self.client).await.unwrap_or("idle");
        self.state().tx = tx;
        tx
    }
}

/// 執行結束時釋放分頁
struct BusyGuard(Arc<Tab>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Tabs {
    map: Mutex<HashMap<String, Arc<Tab>>>,
}

impl Tabs {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Tab>>> {
        self.map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn get(&self, owner: &SessionId, id: &str) -> ApiResult<Arc<Tab>> {
        self.lock().get(id).filter(|tab| &tab.owner == owner).cloned().ok_or_else(ApiErr::not_found)
    }

    /// 移除符合條件的分頁；執行中的先送取消，連線在最後一個參照放掉時關閉
    pub fn remove_where(&self, matches: impl Fn(&Tab) -> bool) {
        let removed = {
            let mut map = self.lock();
            let ids = map.iter().filter(|(_, tab)| matches(tab)).map(|(id, _)| id.clone()).collect::<Vec<_>>();
            ids.iter().filter_map(|id| map.remove(id)).collect::<Vec<_>>()
        };
        for tab in removed {
            if tab.busy.load(Ordering::Acquire) {
                let canceller = tab.canceller.clone();
                tokio::spawn(async move {
                    let _ = canceller.cancel().await;
                });
            }
        }
    }
}

async fn row_limit(state: &AppState) -> u64 {
    let value = state
        .store
        .call(|conn| {
            conn.query_row("SELECT value FROM preferences WHERE key = 'row_limit'", [], |row| row.get::<_, String>(0))
                .optional()
        })
        .await;
    value.ok().flatten().and_then(|text| text.parse().ok()).unwrap_or(crate::preferences::DEFAULT_ROW_LIMIT as u64)
}

pub async fn open(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<OpenTabRequest>,
) -> ApiResult<(StatusCode, Json<TabInfo>)> {
    let link = state.links.get(&owner, &lid)?;
    let database = request.database;
    if database.is_empty() || database.len() > 63 || database.contains('\0') {
        return Err(ApiErr::field("database", "資料庫名稱必須是 1 到 63 位元組"));
    }
    if state.tabs.lock().values().filter(|tab| tab.owner == owner).count() >= state.config.max_query_tabs {
        return Err(ApiErr::limit_reached("SQL 分頁數達到上限，請先關閉不用的分頁"));
    }

    let params = link.params.with_database(&database);
    let connected = connect::connect(&params)
        .await
        .map_err(|failure| ApiErr::pg_connect_failed(doctor::diagnose(&failure, &params)))?;
    let tab = Arc::new(Tab {
        id: crypto::b64url(&crypto::random_bytes::<16>()),
        owner,
        link_id: lid,
        link_name: link.info.name.clone(),
        database,
        canceller: connected.canceller(),
        client: connected.client,
        notices: tokio::sync::Mutex::new(connected.notices),
        state: Mutex::new(TabState { autocommit: true, tx: "idle" }),
        busy: AtomicBool::new(false),
    });
    let info = tab.info();

    // 連線開好時 link 可能已被關閉，這時不登記分頁
    state.links.get(&tab.owner, &tab.link_id)?;
    state.tabs.lock().insert(info.id.clone(), tab);
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn list(State(state): State<AppState>, Extension(Owner(owner)): Extension<Owner>) -> Json<Items<TabInfo>> {
    let items = state.tabs.lock().values().filter(|tab| tab.owner == owner).map(|tab| tab.info()).collect();
    Json(Items { items })
}

pub async fn close(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
) -> ApiResult<Json<IdResponse<String>>> {
    state.tabs.get(&owner, &tid)?;
    state.tabs.remove_where(|tab| tab.id == tid);
    Ok(Json(IdResponse { id: tid }))
}

fn line(event: &ExecEvent) -> Bytes {
    let mut text = serde_json::to_vec(event).unwrap_or_default();
    text.push(b'\n');
    Bytes::from(text)
}

pub async fn execute(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
    ApiJson(request): ApiJson<ExecuteRequest>,
) -> ApiResult<Response> {
    let tab = state.tabs.get(&owner, &tid)?;
    if request.sql.trim().is_empty() {
        return Err(ApiErr::field("sql", "請輸入要執行的 SQL"));
    }
    let guard = tab.claim()?;

    for statement in sqlscan::split(&request.sql) {
        let words = sqlscan::keywords(statement, 2);
        if words.first().is_some_and(|word| sqlscan::is_audited(word)) {
            let target = format!("{} · {}", words.join(" "), tab.database);
            audit::record(&state, "sql.statement", true, ip, Some(tab.link_name.clone()), Some(target)).await;
        }
    }

    let limits = Limits { rows: row_limit(&state).await, cell_bytes: state.config.cell_limit };
    let (sender, mut receiver) = mpsc::channel::<ExecEvent>(64);
    let tabs_state = state.clone();
    tokio::spawn(async move {
        let tab = guard.0.clone();
        let started = Instant::now();
        // 瀏覽器斷線時立即取消，不必等到下一筆結果才發現
        let watcher = {
            let (sender, canceller) = (sender.clone(), tab.canceller.clone());
            tokio::spawn(async move {
                sender.closed().await;
                let _ = canceller.cancel().await;
            })
        };
        let mut sink = Sink::new(&sender, &tab.canceller);

        let begin_needed = {
            let tab_state = tab.state();
            !tab_state.autocommit && tab_state.tx == "idle"
        };
        let outcome = match begin_needed {
            true => match tab.client.simple_query("BEGIN").await {
                Ok(_) => Outcome::Finished,
                Err(error) => {
                    sink.send(query::error_event(&error)).await;
                    if error.as_db_error().is_some() { Outcome::Failed } else { Outcome::ConnectionLost }
                }
            },
            false => Outcome::Finished,
        };
        let outcome = match outcome {
            Outcome::Finished => {
                let mut notices = tab.notices.lock().await;
                query::run(&tab.client, &request.sql, limits, &mut sink, &mut notices).await
            }
            other => other,
        };

        watcher.abort();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        history::record(
            &tabs_state,
            &tab.link_name,
            &tab.database,
            &request.sql,
            outcome == Outcome::Finished,
            elapsed_ms,
        )
        .await;
        let tx = if outcome == Outcome::ConnectionLost || tab.client.is_closed() {
            tabs_state.tabs.remove_where(|candidate| candidate.id == tab.id);
            "idle"
        } else {
            tab.refresh_tx().await
        };
        sink.send(ExecEvent::End { elapsed_ms: started.elapsed().as_millis() as u64, tx: tx.into() }).await;
        drop(guard);
    });

    let stream = futures_util::stream::poll_fn(move |cx| {
        receiver.poll_recv(cx).map(|item| item.map(|event| Ok::<_, Infallible>(line(&event))))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .map_err(ApiErr::internal)
}

/// json 型別的欄位原文
struct JsonText(String);

impl<'a> FromSql<'a> for JsonText {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(String::from_utf8(raw.to_vec())?))
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::JSON
    }
}

pub async fn explain(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
    ApiJson(request): ApiJson<ExplainRequest>,
) -> ApiResult<Json<ExplainResult>> {
    let tab = state.tabs.get(&owner, &tid)?;
    let statements = sqlscan::split(&request.sql);
    let [statement] = statements.as_slice() else {
        return Err(ApiErr::field("sql", "一次只能看一個語句的執行計畫"));
    };
    let guard = tab.claim()?;
    if request.analyze && tab.state().tx != "idle" {
        return Err(ApiErr::new(StatusCode::CONFLICT, "tab_in_tx", "交易進行中不能實際執行，請先提交或復原"));
    }
    let options = if request.analyze { "ANALYZE, BUFFERS, FORMAT JSON" } else { "FORMAT JSON" };
    let sql = format!("EXPLAIN ({options}) {}", statement.trim().trim_end_matches(';'));
    let analyze = request.analyze;

    // 獨立執行，請求中斷時仍會復原實際執行的變更
    tokio::spawn(async move {
        let tab = guard.0.clone();
        if analyze {
            tab.client.batch_execute("BEGIN").await.map_err(|e| ApiErr::pg(&e))?;
        }
        // 延伸查詢協定只接受單一語句
        let result = tab.client.query_one(sql.as_str(), &[]).await;
        if analyze {
            let _ = tab.client.batch_execute("ROLLBACK").await;
        }
        let tx = tab.refresh_tx().await;
        drop(guard);
        let plan = result.map_err(|e| ApiErr::pg(&e))?.try_get::<_, JsonText>(0).map_err(ApiErr::internal)?.0;
        Ok(Json(ExplainResult { plan, analyze, tx: tx.into() }))
    })
    .await
    .map_err(ApiErr::internal)?
}

pub async fn cancel(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
    ApiJson(_): ApiJson<Empty>,
) -> ApiResult<Json<CancelResult>> {
    let tab = state.tabs.get(&owner, &tid)?;
    if !tab.busy.load(Ordering::Acquire) {
        return Ok(Json(CancelResult { sent: false }));
    }
    tab.canceller.cancel().await.map_err(|message| ApiErr::pg_error(None, message))?;
    Ok(Json(CancelResult { sent: true }))
}

pub async fn tx(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
    ApiJson(request): ApiJson<TxRequest>,
) -> ApiResult<Json<TxResult>> {
    let tab = state.tabs.get(&owner, &tid)?;
    let statement = match request.action.as_str() {
        "commit" => "COMMIT",
        "rollback" => "ROLLBACK",
        _ => return Err(ApiErr::field("action", "必須是 commit 或 rollback")),
    };
    let _guard = tab.claim()?;
    if tab.state().tx == "idle" {
        return Err(ApiErr::conflict("目前沒有進行中的交易"));
    }
    let result = tab.client.simple_query(statement).await;
    let tx = tab.refresh_tx().await;
    result.map_err(|e| ApiErr::pg(&e))?;
    Ok(Json(TxResult { tx: tx.into() }))
}

pub async fn autocommit(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(tid): Path<String>,
    ApiJson(request): ApiJson<AutocommitRequest>,
) -> ApiResult<Json<AutocommitResult>> {
    let tab = state.tabs.get(&owner, &tid)?;
    let _guard = tab.claim()?;
    let mut tab_state = tab.state();
    if tab_state.tx != "idle" {
        return Err(ApiErr::conflict("交易進行中不能切換自動提交，請先提交或復原"));
    }
    tab_state.autocommit = request.enabled;
    Ok(Json(AutocommitResult { autocommit: tab_state.autocommit, tx: tab_state.tx.into() }))
}
