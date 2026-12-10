//! 呼叫後端 API

use gloo_net::http::{Request, Response};
use pgmote_shared::{ApiError, Empty};
use serde::{Serialize, de::DeserializeOwned};

use crate::ctx;

pub type ApiResult<T> = Result<T, ApiError>;

fn local_error(code: &str, message: &str) -> ApiError {
    ApiError { code: code.into(), message: message.into(), ..ApiError::default() }
}

/// 把非 2xx 的回應轉成錯誤；登入狀態失效時回到登入頁
pub async fn error_of(response: Response) -> ApiError {
    let status = response.status();
    let error = response
        .json::<ApiError>()
        .await
        .unwrap_or_else(|_| local_error("http_error", &format!("伺服器回應 {status}")));
    if status == 401 && error.code == "unauthenticated" {
        ctx::session_lost();
    }
    error
}

async fn finish<T: DeserializeOwned>(sent: Result<Response, gloo_net::Error>) -> ApiResult<T> {
    let response = sent.map_err(|_| local_error("network", "無法連到 pgMote 伺服器，請確認它還在執行"))?;
    if !response.ok() {
        return Err(error_of(response).await);
    }
    response.json::<T>().await.map_err(|_| local_error("bad_response", "伺服器的回應格式不符"))
}

pub async fn get<T: DeserializeOwned>(url: &str) -> ApiResult<T> {
    finish(Request::get(url).send().await).await
}

async fn with_body<B: Serialize, T: DeserializeOwned>(
    builder: gloo_net::http::RequestBuilder,
    body: &B,
) -> ApiResult<T> {
    let request = builder.json(body).map_err(|_| local_error("bad_request", "請求內容無法編碼"))?;
    finish(request.send().await).await
}

pub async fn post<B: Serialize, T: DeserializeOwned>(url: &str, body: &B) -> ApiResult<T> {
    with_body(Request::post(url), body).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(url: &str, body: &B) -> ApiResult<T> {
    with_body(Request::put(url), body).await
}

pub async fn delete<T: DeserializeOwned>(url: &str) -> ApiResult<T> {
    with_body(Request::delete(url), &Empty {}).await
}

/// 路徑片段的 URL 編碼
pub fn enc(text: &str) -> String {
    js_sys::encode_uri_component(text).into()
}

/// 送出請求並逐行讀取 NDJSON 回應；每行交給 `on_line`
pub async fn post_lines<B: Serialize>(
    url: &str,
    body: &B,
    signal: Option<&web_sys::AbortSignal>,
    mut on_line: impl FnMut(&str),
) -> ApiResult<()> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let network = || local_error("network", "無法連到 pgMote 伺服器，請確認它還在執行");
    let request = Request::post(url)
        .abort_signal(signal)
        .json(body)
        .map_err(|_| local_error("bad_request", "請求內容無法編碼"))?;
    let response = request.send().await.map_err(|_| network())?;
    if !response.ok() {
        return Err(error_of(response).await);
    }
    let stream = response.body().ok_or_else(network)?;
    let reader: web_sys::ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
    let mut buffer = Vec::<u8>::new();
    loop {
        let chunk = JsFuture::from(reader.read()).await.map_err(|_| network())?;
        let done = js_sys::Reflect::get(&chunk, &"done".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true);
        if done {
            break;
        }
        let value = js_sys::Reflect::get(&chunk, &"value".into()).map_err(|_| network())?;
        buffer.extend(js_sys::Uint8Array::new(&value).to_vec());
        while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
            let line = buffer.drain(..=end).collect::<Vec<_>>();
            on_line(String::from_utf8_lossy(&line[..end]).as_ref());
        }
    }
    Ok(())
}
