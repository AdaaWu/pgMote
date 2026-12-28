//! 內嵌的前端檔案與首頁的政策標頭

use axum::{
    http::{
        HeaderValue, StatusCode, Uri,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

use crate::{crypto, guard::StyleNonce};

/// 內嵌的前端建置產物
#[derive(RustEmbed)]
#[folder = "web"]
struct Assets;

/// 內嵌的文字檔
pub fn text(path: &str) -> Option<String> {
    Assets::get(path).map(|file| String::from_utf8_lossy(&file.data).into_owned())
}

fn index_html() -> Option<String> {
    text("index.html")
}

/// 算出首頁每段行內腳本的雜湊，組成內容安全政策的來源清單
pub fn inline_script_hashes() -> String {
    let Some(html) = index_html() else { return String::new() };
    let mut sources = String::new();
    let mut rest = html.as_str();
    while let Some(start) = rest.find("<script") {
        let after = &rest[start..];
        let Some(tag_end) = after.find('>') else { break };
        let tag = &after[..tag_end];
        let body = &after[tag_end + 1..];
        let Some(close) = body.find("</script>") else { break };
        if !tag.contains(" src=") {
            sources.push_str(&format!(" 'sha256-{}'", crypto::b64(&crypto::sha256(&body.as_bytes()[..close]))));
        }
        rest = &body[close..];
    }
    sources
}

/// 有沒有這個語系的翻譯檔
pub fn has_language(code: &str) -> bool {
    code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && Assets::get(&format!("i18n/{code}.json")).is_some()
}

/// 送出首頁，每次帶新的樣式 nonce
fn index() -> Response {
    let Some(html) = index_html() else {
        return (StatusCode::NOT_FOUND, "前端尚未建置").into_response();
    };
    let nonce = crypto::b64(&crypto::random_bytes::<16>());
    let html = html.replacen("<head>", &format!("<head>\n    <meta name=\"csp-nonce\" content=\"{nonce}\" />"), 1);

    let mut response = (
        [
            (CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        html,
    )
        .into_response();
    response.extensions_mut().insert(StyleNonce(nonce));
    response
}

/// 送出內嵌檔案，前端路由的路徑改送首頁
pub async fn static_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let is_file = path.rsplit('/').next().is_some_and(|name| name.contains('.'));
    if !is_file || path == "index.html" {
        return index();
    }

    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(CONTENT_TYPE, mime.as_ref().to_owned())], file.data).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
