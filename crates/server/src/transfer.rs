//! 資料表匯入與匯出端點：以 COPY 串流，不把整份檔案放進記憶體

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt, pin_mut};
use pgmote_core::{
    connect::{Canceller, Notice},
    ops::OpError,
    tokio_postgres::Client,
    transfer::{self, CopyOptions, Prepared},
};
use pgmote_shared::{Empty, QueryExportRequest, QueryExportTicket};
use tokio::sync::mpsc;
use serde::{Deserialize, Serialize};

use crate::{
    audit,
    jobs::{self, Job, pg_text},
    auth::{ClientIp, Owner, SessionId},
    crypto,
    error::{ApiErr, ApiJson, ApiResult},
    links::Link,
    state::AppState,
};

/// 準備好的匯出多久沒下載就失效
const TICKET_LIFE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
pub struct CopyQuery {
    format: Option<String>,
    header: Option<bool>,
    delimiter: Option<String>,
    quote: Option<String>,
    escape: Option<String>,
    null: Option<String>,
    encoding: Option<String>,
    /// 逗號分隔的欄位名稱
    columns: Option<String>,
    on_error: Option<String>,
    default: Option<String>,
    /// 以下三個都是逗號分隔的欄位名稱
    force_quote: Option<String>,
    force_not_null: Option<String>,
    force_null: Option<String>,
    log_verbosity: Option<String>,
    reject_limit: Option<i64>,
    /// 只檢查設定，不開始匯出
    #[serde(default)]
    check: bool,
}

fn names(list: Option<String>) -> Vec<String> {
    list.unwrap_or_default().split(',').map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect()
}

impl CopyQuery {
    fn options(self) -> CopyOptions {
        CopyOptions {
            format: self.format.unwrap_or_default(),
            header: self.header.unwrap_or(false),
            delimiter: self.delimiter,
            quote: self.quote,
            escape: self.escape,
            null: self.null,
            encoding: self.encoding,
            columns: names(self.columns),
            on_error: self.on_error,
            default: self.default,
            force_quote: names(self.force_quote),
            force_not_null: names(self.force_not_null),
            force_null: names(self.force_null),
            log_verbosity: self.log_verbosity,
            reject_limit: self.reject_limit,
        }
    }
}

#[derive(Serialize)]
pub struct Imported {
    rows: u64,
}

fn op_error(error: OpError) -> ApiErr {
    match error {
        OpError::Field(field, message) => ApiErr::field(field, message),
        OpError::Pg(error) => ApiErr::pg(&error),
    }
}

/// 錯誤訊息加上資料庫回報的位置，例如第幾列
fn copy_error(error: &pgmote_core::tokio_postgres::Error) -> ApiErr {
    match error.as_db_error() {
        Some(db) => {
            let message = match db.where_() {
                Some(place) => format!("{}（{place}）", db.message()),
                None => db.message().to_owned(),
            };
            ApiErr::pg_error(Some(db.code().code().to_owned()), message)
        }
        None => ApiErr::pg(error),
    }
}

/// 附件檔名：ASCII 備用名加上 UTF-8 原名
fn disposition(name: &str) -> HeaderValue {
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
    let encoded: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b".-_".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

pub async fn export(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
    Query(query): Query<CopyQuery>,
) -> ApiResult<Response> {
    let link = state.links.get(&owner, &lid)?;
    let connected = jobs::dedicated(&link, &db).await?;
    let canceller = connected.canceller();
    let notices = connected.notices;
    let client = connected.client;
    let check = query.check;
    let options = query.options();
    let prepared = transfer::export(&client, oid, &options).await.map_err(op_error)?.ok_or_else(ApiErr::not_found)?;
    if check {
        // 語句先交給資料庫解析，權限與選項的錯誤在下載前就看得到
        client.prepare(&prepared.sql).await.map_err(|e| ApiErr::pg(&e))?;
        return Ok(Json(Empty {}).into_response());
    }
    let format = format_name(&options);
    download(&state, owner, ip, &link, &db, Source { client, notices, canceller }, prepared, format).await
}

/// 等待下載的查詢匯出
pub struct Ticket {
    owner: SessionId,
    link_id: String,
    db: String,
    sql: String,
    options: CopyOptions,
    created: Instant,
}

#[derive(Default)]
pub struct QueryExports(Mutex<HashMap<String, Ticket>>);

impl QueryExports {
    fn list(&self) -> MutexGuard<'_, HashMap<String, Ticket>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn add(&self, ticket: Ticket) -> String {
        let id = crypto::b64url(&crypto::random_bytes::<16>());
        let mut list = self.list();
        list.retain(|_, ticket| ticket.created.elapsed() < TICKET_LIFE);
        list.insert(id.clone(), ticket);
        id
    }

    /// 取出後就失效；不是自己的當作不存在
    fn take(&self, owner: &SessionId, id: &str) -> Option<Ticket> {
        let mut list = self.list();
        if list.get(id).is_none_or(|ticket| ticket.owner != *owner) {
            return None;
        }
        list.remove(id).filter(|ticket| ticket.created.elapsed() < TICKET_LIFE)
    }

    pub fn remove_owners(&self, owners: &[SessionId]) {
        self.list().retain(|_, ticket| !owners.contains(&ticket.owner));
    }
}

/// 開一條唯讀的專用連線並準備好匯出語句
async fn prepare_query(link: &Link, db: &str, sql: &str, options: &CopyOptions) -> ApiResult<(Source, Prepared)> {
    let connected = jobs::dedicated(link, db).await?;
    let canceller = connected.canceller();
    let source = Source { notices: connected.notices, client: connected.client, canceller };
    source
        .client
        .batch_execute("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY")
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let prepared = transfer::export_query(&source.client, sql, options).await.map_err(op_error)?;
    Ok((source, prepared))
}

pub async fn prepare_query_export(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<QueryExportRequest>,
) -> ApiResult<Json<QueryExportTicket>> {
    let link = state.links.get(&owner, &lid)?;
    let options = CopyOptions {
        format: request.format,
        header: request.header,
        delimiter: request.delimiter,
        null: request.null,
        encoding: request.encoding,
        ..CopyOptions::default()
    };
    prepare_query(&link, &db, &request.sql, &options).await?;
    let ticket = Ticket { owner, link_id: lid, db, sql: request.sql, options, created: Instant::now() };
    Ok(Json(QueryExportTicket { id: state.query_exports.add(ticket) }))
}

pub async fn query_export(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let ticket = state.query_exports.take(&owner, &id).ok_or_else(ApiErr::not_found)?;
    let link = state.links.get(&owner, &ticket.link_id)?;
    let (source, prepared) = prepare_query(&link, &ticket.db, &ticket.sql, &ticket.options).await?;
    let format = format_name(&ticket.options);
    download(&state, owner, ip, &link, &ticket.db, source, prepared, format).await
}

fn format_name(options: &CopyOptions) -> &'static str {
    match options.format.as_str() {
        "text" => "text",
        "binary" => "binary",
        _ => "csv",
    }
}

/// 匯出用的專用連線
struct Source {
    client: Client,
    notices: mpsc::Receiver<Notice>,
    canceller: Canceller,
}

/// 登記成背景程序並把 COPY 的輸出串流成附件
#[allow(clippy::too_many_arguments)]
async fn download(
    state: &AppState,
    owner: SessionId,
    ip: IpAddr,
    link: &Link,
    db: &str,
    source: Source,
    prepared: Prepared,
    format: &str,
) -> ApiResult<Response> {
    let Source { client, notices, canceller } = source;
    let job = state.jobs.start(owner, "export", format!("匯出 {} · {format}", prepared.name), link, db, jobs::Stop::Pg(Box::new(canceller)))?;
    job.pump(notices);
    let started = client.copy_out(prepared.sql.as_str()).await;
    let target = format!("{} · {format} @ {db}", prepared.name);
    audit::record(state, "data.exported", started.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
    let stream = match started {
        Ok(stream) => stream,
        Err(e) => {
            job.finish(Err(pg_text(&e)));
            return Err(copy_error(&e));
        }
    };
    // 串流結束前都要留住連線；下載中斷時記為失敗
    let guard = Unfinished(job.clone());
    let bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = bytes.clone();
    let failed = job.clone();
    let body = stream
        .map(move |chunk| {
            let _keep = &client;
            match &chunk {
                Ok(data) => {
                    counted.fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => failed.finish(Err(pg_text(e))),
            }
            chunk.map_err(std::io::Error::other)
        })
        .chain(futures_util::stream::once(async move {
            // 留到最後才丟棄，串流提早被丟棄時才會記為中斷
            let _guard = guard;
            if job.is_running() {
                job.finish(Ok(format!("已匯出 {} 位元組", bytes.load(std::sync::atomic::Ordering::Relaxed))));
            }
            Ok::<Bytes, std::io::Error>(Bytes::new())
        }));
    let mut response = Body::from_stream(body).into_response();
    let headers = response.headers_mut();
    let mime = match format {
        "csv" => "text/csv",
        "binary" => "application/octet-stream",
        _ => "text/plain",
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CONTENT_DISPOSITION, disposition(&prepared.file_name));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub async fn import(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db, oid)): Path<(String, String, u32)>,
    Query(query): Query<CopyQuery>,
    body: Body,
) -> ApiResult<Json<Imported>> {
    let link = state.links.get(&owner, &lid)?;
    let connected = jobs::dedicated(&link, &db).await?;
    let canceller = connected.canceller();
    let notices = connected.notices;
    let client = connected.client;
    let prepared = transfer::import(&client, oid, &query.options()).await.map_err(op_error)?.ok_or_else(ApiErr::not_found)?;
    let job = state.jobs.start(owner, "import", format!("匯入 {}", prepared.name), &link, &db, jobs::Stop::Pg(Box::new(canceller)))?;
    job.pump(notices);
    let limit = state.config.import_body_limit;
    let result: Result<u64, ApiErr> = async {
        let sink = client.copy_in::<_, Bytes>(prepared.sql.as_str()).await.map_err(|e| copy_error(&e))?;
        pin_mut!(sink);
        let mut stream = body.into_data_stream();
        let mut total = 0_usize;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ApiErr::new(StatusCode::BAD_REQUEST, "upload_failed", "檔案上傳中斷"))?;
            total += chunk.len();
            if total > limit {
                // 不呼叫 finish 就丟棄，COPY 會被中止，整批不寫入
                return Err(ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "檔案超過匯入上限"));
            }
            sink.send(chunk).await.map_err(|e| copy_error(&e))?;
        }
        sink.as_mut().finish().await.map_err(|e| copy_error(&e))
    }
    .await;
    match &result {
        Ok(rows) => job.finish(Ok(format!("已匯入 {rows} 列"))),
        Err(e) => job.finish(Err(e.body.message.clone() + e.body.server_message.as_deref().map(|m| format!("：{m}")).unwrap_or_default().as_str())),
    }
    let target = match &result {
        Ok(rows) => format!("{} · {rows} 列 @ {db}", prepared.name),
        Err(_) => format!("{} @ {db}", prepared.name),
    };
    audit::record(&state, "data.imported", result.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
    Ok(Json(Imported { rows: result? }))
}

/// 下載串流被丟棄時，還沒結束的程序記為中斷
struct Unfinished(std::sync::Arc<Job>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if self.0.is_running() {
            self.0.finish(Err("下載中斷".into()));
        }
    }
}
