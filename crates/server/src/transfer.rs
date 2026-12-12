//! 資料表匯入與匯出端點：以 COPY 串流，不把整份檔案放進記憶體

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt, pin_mut};
use pgmote_core::{
    ops::OpError,
    transfer::{self, CopyOptions},
};
use serde::{Deserialize, Serialize};

use crate::{
    audit,
    jobs::{self, Job, pg_text},
    auth::{ClientIp, Owner},
    error::{ApiErr, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
pub struct CopyQuery {
    format: Option<String>,
    header: Option<bool>,
    delimiter: Option<String>,
    quote: Option<String>,
    null: Option<String>,
    encoding: Option<String>,
    /// 逗號分隔的欄位名稱
    columns: Option<String>,
    on_error: Option<String>,
}

impl CopyQuery {
    fn options(self) -> CopyOptions {
        CopyOptions {
            format: self.format.unwrap_or_default(),
            header: self.header.unwrap_or(false),
            delimiter: self.delimiter,
            quote: self.quote,
            null: self.null,
            encoding: self.encoding,
            columns: self
                .columns
                .unwrap_or_default()
                .split(',')
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect(),
            on_error: self.on_error,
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
    let options = query.options();
    let prepared = transfer::export(&client, oid, &options).await.map_err(op_error)?.ok_or_else(ApiErr::not_found)?;
    let format = if options.format == "text" { "text" } else { "csv" };
    let job = state.jobs.start(owner, "export", format!("匯出 {} · {format}", prepared.name), &link, &db, jobs::Stop::Pg(Box::new(canceller)))?;
    job.pump(notices);
    let started = client.copy_out(prepared.sql.as_str()).await;
    let target = format!("{} · {format} @ {db}", prepared.name);
    audit::record(&state, "data.exported", started.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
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
    let mime = if format == "csv" { "text/csv" } else { "text/plain" };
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
