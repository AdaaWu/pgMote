//! HTTP 伺服器與靜態資源

use std::net::SocketAddr;

use axum::{
    Json, Router,
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use pgmote_shared::{ApiError, HealthResponse};
use rust_embed::RustEmbed;

/// 內嵌的前端建置產物
#[derive(RustEmbed)]
#[folder = "../frontend/dist"]
struct Assets;

/// 伺服器啟動設定
#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
}

impl Default for Config {
    fn default() -> Self {
        Self { bind: SocketAddr::from(([127, 0, 0, 1], 8432)) }
    }
}

/// 組出完整的路由
pub fn app() -> Router {
    let api = Router::new().route("/health", get(health)).fallback(api_not_found);

    Router::new().nest("/api", api).fallback(static_asset)
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok".into(), version: env!("CARGO_PKG_VERSION").into() })
}

async fn api_not_found() -> Response {
    let error = ApiError { code: "not_found".into(), message: "找不到這個 API".into() };

    (StatusCode::NOT_FOUND, Json(error)).into_response()
}

/// 送出內嵌檔案，前端路由的路徑改送首頁
async fn static_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let is_file = path.rsplit('/').next().is_some_and(|name| name.contains('.'));
    let path = if is_file { path } else { "index.html" };

    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.as_ref().to_owned())], file.data).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
