//! 批次：對多條連線測試，或執行同一個唯讀查詢，每條連線完成就回報一行

use std::{collections::HashMap, convert::Infallible, sync::Arc, time::Instant};

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::State,
    http::header,
    response::Response,
};
use pgmote_core::{
    connect::{self, Canceller},
    query::{self, Limits},
};
use pgmote_ops::doctor;
use pgmote_shared::{BatchAction, BatchLine, BatchRequest};
use tokio::sync::{Semaphore, mpsc};

use crate::{
    audit,
    auth::{Account, Actor},
    connections::{self, Given},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

const CONNECTION_LIMIT: usize = 50;
const AT_ONCE: usize = 5;
const LIMITS: Limits = Limits { rows: 100, cell_bytes: 4096 };

/// 結束或中途離開時取消還在跑的查詢
pub struct CancelOnDrop(pub Canceller);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let canceller = self.0.clone();
        tokio::spawn(async move {
            let _ = canceller.cancel().await;
        });
    }
}

/// 錯誤只留一句最具體的說明
fn reason(error: ApiErr) -> String {
    let body = *error.body;
    if let Some(field) = body.fields.into_iter().next() {
        return field.message;
    }
    match (body.diagnosis, body.server_message) {
        (Some(diagnosis), _) => diagnosis.message,
        (None, Some(message)) => message,
        _ => body.message,
    }
}

async fn execute(
    state: &AppState,
    who: Actor,
    account: &Account,
    request: &BatchRequest,
    line: &mut BatchLine,
) -> ApiResult<()> {
    let resolved = connections::resolve_stored(state, account, line.connection_id, Given::default()).await?;
    connections::prepare_tunnel(state, &resolved, who).await?;
    let params = match &request.database {
        Some(database) => resolved.params.with_database(database),
        None => resolved.params,
    };
    let connected =
        connect::connect(&params).await.map_err(|failure| ApiErr::pg_connect_failed(doctor::diagnose(&failure, &params)))?;
    line.server_version = Some(connected.server_version.clone());
    if request.action == BatchAction::Query {
        let _guard = CancelOnDrop(connected.canceller());
        let table = query::read_only(&connected.client, &request.sql, LIMITS).await.map_err(|e| ApiErr::pg(&e))?;
        line.columns = table.columns;
        line.rows = table.rows;
        line.truncated = table.truncated;
    }
    Ok(())
}

pub async fn run(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(mut request): ApiJson<BatchRequest>,
) -> ApiResult<Response> {
    let mut ids = Vec::new();
    for id in &request.connection_ids {
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    request.database = request.database.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
    let mut fields = Fields::default();
    fields.check((1..=CONNECTION_LIMIT).contains(&ids.len()), "connection_ids", "請選 1 到 50 條連線");
    let database_ok = request.database.as_ref().is_none_or(|name| name.len() <= 63 && !name.contains('\0'));
    fields.check(database_ok, "database", "必須是 1 到 63 個位元組");
    let query = request.action == BatchAction::Query;
    fields.check(!query || !request.sql.trim().is_empty(), "sql", "請輸入要執行的 SQL");
    fields.finish()?;

    let user = account.id;
    let names = state.store.call(move |conn| connections::names(conn, user)).await?.into_iter().collect::<HashMap<_, _>>();
    if ids.iter().any(|id| !names.contains_key(id)) {
        return Err(ApiErr::not_found());
    }
    let what = if query { "query" } else { "test" };
    audit::record(&state, "batch.run", true, who, None, Some(format!("{what} · {}", ids.len()))).await;

    let (sender, mut receiver) = mpsc::channel::<BatchLine>(8);
    let (request, permits) = (Arc::new(request), Arc::new(Semaphore::new(AT_ONCE)));
    for id in ids {
        let name = names.get(&id).cloned().unwrap_or_default();
        let (state, account, request) = (state.clone(), account.clone(), request.clone());
        let (sender, permits) = (sender.clone(), permits.clone());
        tokio::spawn(async move {
            let work = async {
                let _permit = permits.acquire_owned().await;
                let started = Instant::now();
                let mut line = BatchLine { connection_id: id, name, ..BatchLine::default() };
                match execute(&state, who, &account, &request, &mut line).await {
                    Ok(()) => line.ok = true,
                    Err(error) => line.error = Some(reason(error)),
                }
                line.elapsed_ms = started.elapsed().as_millis() as u64;
                line
            };
            // 瀏覽器離開時丟掉整個工作，連線跟著關閉
            tokio::select! {
                line = work => { let _ = sender.send(line).await; }
                () = sender.closed() => {}
            }
        });
    }
    drop(sender);

    let stream = futures_util::stream::poll_fn(move |cx| {
        receiver.poll_recv(cx).map(|item| {
            item.map(|line| {
                let mut text = serde_json::to_vec(&line).unwrap_or_default();
                text.push(b'\n');
                Ok::<_, Infallible>(Bytes::from(text))
            })
        })
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .map_err(ApiErr::internal)
}
