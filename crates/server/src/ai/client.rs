//! 呼叫 Anthropic Messages API

use std::{sync::LazyLock, time::Duration};

use axum::{
    body::Bytes,
    http::{HeaderValue, Method, Request, StatusCode, header},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Value, json};

use crate::error::{ApiErr, ApiResult};

const TIMEOUT: Duration = Duration::from_secs(180);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 1024 * 1024;
const MAX_TOKENS: u32 = 16_000;

type Http = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

static HTTP: LazyLock<Http> = LazyLock::new(|| {
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let mut tcp = HttpConnector::new();
    tcp.enforce_http(false);
    tcp.set_connect_timeout(Some(CONNECT_TIMEOUT));
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .expect("內建的加密套件支援預設的 TLS 版本")
        .https_or_http()
        .enable_http1()
        .wrap_connector(tcp);
    Client::builder(TokioExecutor::new()).build(connector)
});

pub struct Ask<'a> {
    pub base_url: &'a str,
    pub key: &'a str,
    pub model: &'a str,
    pub system: &'a str,
    /// 結構資訊；同一份重複問時由服務端快取
    pub context: String,
    pub question: String,
    /// 回答的 JSON 結構
    pub format: Value,
}

fn failed(message: &str, detail: Option<String>) -> ApiErr {
    let mut error = ApiErr::new(StatusCode::BAD_GATEWAY, "ai_error", message);
    error.body.server_message = detail;
    error
}

/// 模型被安全分類擋下時，由服務端換一個模型重答；只有這幾代支援
fn has_fallback(model: &str) -> bool {
    ["claude-opus-5", "claude-fable-5", "claude-sonnet-5-"].iter().any(|prefix| model.starts_with(prefix))
}

fn status_message(status: StatusCode) -> &'static str {
    match status.as_u16() {
        300..=399 => "AI 服務要求轉址，請檢查設定檔的位址",
        401 | 403 => "AI 服務不接受這把金鑰",
        402 => "AI 服務的帳戶餘額或付款有問題",
        404 => "AI 服務找不到這個模型或位址",
        413 => "送出的內容太大，請少選幾個 schema",
        429 => "AI 服務的使用量已達上限，請稍後再試",
        500..=599 => "AI 服務忙碌或暫時無法使用，請稍後再試",
        _ => "AI 服務不接受這個請求",
    }
}

/// 服務回報的說明；去掉金鑰，最多 500 字
fn service_message(body: &[u8], key: &str) -> Option<String> {
    let body = serde_json::from_slice::<Value>(body).ok()?;
    let message = body.get("error")?.get("message")?.as_str()?.replace(key, "…");
    Some(message.chars().take(500).collect())
}

/// 取出回答；中途停止的回答不完整，一律不用
fn answer(body: &[u8]) -> ApiResult<Value> {
    let broken = || failed("AI 服務的回應不是預期的格式", None);
    let body = serde_json::from_slice::<Value>(body).map_err(|_| broken())?;
    match body.get("stop_reason").and_then(Value::as_str) {
        Some("end_turn") => {}
        Some("refusal") => return Err(ApiErr::new(StatusCode::BAD_GATEWAY, "ai_refused", "模型拒絕回答這個請求")),
        Some("max_tokens") => return Err(failed("回答太長被截斷，請把範圍縮小再試一次", None)),
        _ => return Err(failed("AI 沒有給出完整的回答，請再試一次", None)),
    }
    let blocks = body.get("content").and_then(Value::as_array).ok_or_else(broken)?;
    let is_text = |block: &&Value| block.get("type").and_then(Value::as_str) == Some("text");
    let text = blocks.iter().rev().find(is_text).and_then(|block| block.get("text")?.as_str()).ok_or_else(broken)?;
    serde_json::from_str(text).map_err(|_| broken())
}

pub async fn ask(ask: Ask<'_>) -> ApiResult<Value> {
    let mut body = json!({
        "model": ask.model,
        "max_tokens": MAX_TOKENS,
        "system": ask.system,
        "output_config": { "format": { "type": "json_schema", "schema": ask.format } },
        "messages": [{ "role": "user", "content": [
            { "type": "text", "text": ask.context, "cache_control": { "type": "ephemeral" } },
            { "type": "text", "text": ask.question },
        ] }],
    });
    let mut key = HeaderValue::from_str(ask.key).map_err(ApiErr::internal)?;
    key.set_sensitive(true);
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("{}/v1/messages", ask.base_url))
        .header(header::CONTENT_TYPE, "application/json")
        .header("anthropic-version", "2026-10-21")
        .header("x-api-key", key);
    if has_fallback(ask.model) {
        body["fallbacks"] = json!("default");
        request = request.header("anthropic-beta", "server-side-fallback-2026-07-01");
    }
    let request = request.body(Full::new(Bytes::from(body.to_string()))).map_err(ApiErr::internal)?;

    let work = async {
        let unreachable = |e: hyper_util::client::legacy::Error| {
            failed("連不上 AI 服務", Some(std::error::Error::source(&e).map_or_else(|| e.to_string(), ToString::to_string)))
        };
        let response = HTTP.request(request).await.map_err(unreachable)?;
        let status = response.status();
        let body = Limited::new(response.into_body(), MAX_ANSWER).collect().await;
        let body = body.map_err(|_| failed("AI 服務的回應太大或中途斷線", None))?.to_bytes();
        if !status.is_success() {
            return Err(failed(status_message(status), service_message(&body, ask.key)));
        }
        answer(&body)
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| ApiErr::new(StatusCode::GATEWAY_TIMEOUT, "ai_timeout", "AI 服務超過 180 秒沒有回應，請縮小範圍再試"))?
}
