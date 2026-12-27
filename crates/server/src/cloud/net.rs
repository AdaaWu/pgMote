//! 對雲端服務送請求、整理錯誤、檢查會組進網址的值

use std::{net::Ipv4Addr, time::Duration};

use axum::{
    body::Bytes,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
};
use http_body_util::Full;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    error::ApiErr,
    https::{self, Failure},
};

const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REPLY: usize = 16 * 1024 * 1024;

/// `Fault::conflict` 的代碼
const CONFLICT: &str = "pgmote:conflict";

/// 雲端服務的錯誤
#[derive(Debug)]
pub struct Fault {
    /// 服務有回應時的狀態碼
    pub status: Option<StatusCode>,
    /// 服務自己的錯誤代碼
    pub code: String,
    pub message: &'static str,
    pub detail: Option<String>,
}

pub type CloudResult<T> = Result<T, Fault>;

impl Fault {
    pub fn new(message: &'static str) -> Self {
        Self { status: None, code: String::new(), message, detail: None }
    }

    /// 目前的狀態不能做這件事
    pub fn conflict(message: &'static str) -> Self {
        Self { code: CONFLICT.into(), ..Self::new(message) }
    }

    pub fn unexpected() -> Self {
        Self::new("雲端服務的回應不是預期的格式")
    }

    pub fn missing() -> Self {
        Self { status: Some(StatusCode::NOT_FOUND), ..Self::new("雲端找不到這個執行個體") }
    }

    pub fn is_missing(&self) -> bool {
        self.status == Some(StatusCode::NOT_FOUND)
    }

    /// 再試也不會成功：服務明確拒絕，而且不是要求放慢
    pub fn is_final(&self) -> bool {
        self.status.is_some_and(|status| status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS)
    }

    fn from_status(status: StatusCode, code: String, detail: Option<String>) -> Self {
        let message = match status.as_u16() {
            401 => "雲端服務不接受這組憑證",
            403 => "雲端服務不接受這組憑證，或憑證沒有做這件事的權限",
            404 => "雲端找不到這個資源",
            409 => "雲端回報衝突，可能已經有同名的資源或正在變更",
            429 => "雲端服務要求放慢速度，請稍後再試",
            500..=599 => "雲端服務暫時無法使用，請稍後再試",
            _ => "雲端服務不接受這個請求",
        };
        Self { status: Some(status), code, message, detail }
    }

    /// 不分原因都算服務的錯誤
    pub fn into_gateway(self) -> ApiErr {
        let mut error = ApiErr::new(StatusCode::BAD_GATEWAY, "cloud_error", self.message);
        error.body.server_message = self.detail;
        error
    }
}

impl From<Fault> for ApiErr {
    fn from(fault: Fault) -> Self {
        if fault.code == CONFLICT {
            ApiErr::conflict(fault.message)
        } else if fault.is_missing() {
            let mut error = ApiErr::new(StatusCode::NOT_FOUND, "not_found", fault.message);
            error.body.server_message = fault.detail;
            error
        } else {
            fault.into_gateway()
        }
    }
}

/// 送請求的共用部分；記住憑證，錯誤說明裡出現時遮掉
pub struct Net {
    test_url: Option<String>,
    secrets: Vec<Zeroizing<String>>,
}

pub struct Reply {
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Net {
    pub fn new(test_url: Option<String>, secrets: &[&str]) -> Self {
        let secrets = secrets.iter().filter(|s| s.len() >= 4).map(|s| Zeroizing::new((*s).to_owned())).collect();
        Self { test_url, secrets }
    }

    /// 用假服務時輪詢可以快一點
    pub fn is_test(&self) -> bool {
        self.test_url.is_some()
    }

    fn scrub(&self, text: &str) -> String {
        let line = text.lines().next().unwrap_or_default();
        let line = self.secrets.iter().fold(line.to_owned(), |line, secret| line.replace(secret.as_str(), "…"));
        line.chars().filter(|c| !c.is_control()).take(500).collect()
    }

    /// `url` 一律寫官方的 https 位址；`reason` 從錯誤回應取出代碼與說明
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: String,
        reason: impl Fn(&[u8]) -> Option<(String, String)>,
    ) -> CloudResult<Reply> {
        let target = match &self.test_url {
            Some(base) => url.replacen("https:/", base, 1),
            None => url.to_owned(),
        };
        let mut request = Request::builder().method(method).uri(target).header(header::USER_AGENT, "pgMote");
        for (name, value) in headers {
            let mut value = HeaderValue::from_str(value).map_err(|_| Fault::new("憑證含有不能送出的字元"))?;
            value.set_sensitive(true);
            request = request.header(*name, value);
        }
        let request =
            request.body(Full::new(Bytes::from(body))).map_err(|_| Fault::new("內容含有不能放進網址的字元"))?;
        let reply = tokio::time::timeout(TIMEOUT, https::send(request, MAX_REPLY))
            .await
            .map_err(|_| Fault::new("雲端服務超過 60 秒沒有回應"))?
            .map_err(|failure| match failure {
                Failure::Unreachable(cause) => Fault { detail: Some(cause), ..Fault::new("連不上雲端服務") },
                Failure::Broken => Fault::new("雲端服務的回應太大或中途斷線"),
            })?;
        if !reply.status.is_success() {
            let (code, detail) = reason(&reply.body).unwrap_or_default();
            let detail = Some(self.scrub(&detail)).filter(|text| !text.is_empty());
            return Err(Fault::from_status(reply.status, code, detail));
        }
        Ok(Reply { headers: reply.headers, body: reply.body })
    }

    /// 送出並收 JSON
    pub async fn json(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> CloudResult<Value> {
        let mut headers = headers.to_vec();
        if body.is_some() {
            headers.push(("content-type", "application/json"));
        }
        let text = body.map(Value::to_string).unwrap_or_default();
        let reply = self.send(method, url, &headers, text, json_reason).await?;
        parse(&reply.body)
    }

    /// 用表單換一把存取憑證，回傳內容與有效秒數
    pub async fn token(&self, url: &str, form: &[(&str, &str)]) -> CloudResult<(Zeroizing<String>, u64)> {
        let headers = [("content-type", "application/x-www-form-urlencoded")];
        let reply = self.send(Method::POST, url, &headers, form_body(form), json_reason).await.map_err(|mut fault| {
            // 換憑證時的 400 就是憑證不對
            if fault.status == Some(StatusCode::BAD_REQUEST) {
                fault.message = "雲端服務不接受這組憑證";
            }
            fault
        })?;
        token_of(&parse(&reply.body)?)
    }
}

pub fn token_of(value: &Value) -> CloudResult<(Zeroizing<String>, u64)> {
    let token = value["access_token"].as_str().filter(|t| !t.is_empty()).ok_or_else(Fault::unexpected)?;
    let seconds = value["expires_in"].as_u64().or_else(|| value["expires_in"].as_str()?.parse().ok()).unwrap_or(3600);
    Ok((Zeroizing::new(token.to_owned()), seconds))
}

pub fn parse(body: &[u8]) -> CloudResult<Value> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|_| Fault::unexpected())
}

/// 三種 JSON 錯誤形狀：`error.message`、`error_description`、`message`
pub fn json_reason(body: &[u8]) -> Option<(String, String)> {
    let body = serde_json::from_slice::<Value>(body).ok()?;
    let error = &body["error"];
    let message = error["message"].as_str().or(body["error_description"].as_str()).or(body["message"].as_str())?;
    let code = error["code"].as_str().or(error.as_str()).unwrap_or_default();
    Some((code.to_owned(), message.to_owned()))
}

/// 照 RFC 3986 編碼，斜線也編
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn form_body(fields: &[(&str, &str)]) -> String {
    fields.iter().map(|(name, value)| format!("{}={}", encode(name), encode(value))).collect::<Vec<_>>().join("&")
}

/// 識別碼的一段，編碼後放進路徑
pub fn segment(text: &str) -> CloudResult<String> {
    if text.is_empty() || text == "." || text == ".." || text.len() > 200 {
        return Err(Fault::missing());
    }
    Ok(encode(text))
}

/// 地區會組進主機名稱，只收小寫英數與連字號
pub fn is_region(text: &str) -> bool {
    (2..=40).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

pub fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// 一段 IPv4 位址
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    pub first: Ipv4Addr,
    pub prefix: u32,
}

impl Cidr {
    /// 收單一位址或 `位址/長度`，主機部分歸零
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let (address, prefix) = text.trim().split_once('/').unwrap_or((text.trim(), "32"));
        let address = address.parse::<Ipv4Addr>().map_err(|_| "要寫成 IPv4 位址或 203.0.113.0/24 這種範圍")?;
        let prefix = prefix.parse::<u32>().ok().filter(|n| *n <= 32).ok_or("範圍長度必須在 1 到 32 之間")?;
        if prefix == 0 {
            return Err("不能對所有位址開放，請填實際使用的範圍");
        }
        Ok(Self { first: Ipv4Addr::from(u32::from(address) & (u32::MAX << (32 - prefix))), prefix })
    }

    pub fn last(self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.first) | u32::MAX.checked_shr(self.prefix).unwrap_or(0))
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.first, self.prefix)
    }
}
