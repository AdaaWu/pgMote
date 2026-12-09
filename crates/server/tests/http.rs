use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use pgmote_server::{Config, app};
use pgmote_shared::{ApiError, HealthResponse};
use tower::ServiceExt;

async fn get(path: &str) -> Response {
    app().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap()
}

async fn body_bytes(response: Response) -> Vec<u8> {
    response.into_body().collect().await.unwrap().to_bytes().to_vec()
}

fn content_type(response: &Response) -> String {
    response.headers().get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_owned()).unwrap_or_default()
}

#[test]
fn 預設只監聽本機位址() {
    let config = Config::default();

    assert!(config.bind.ip().is_loopback());
    assert_eq!(config.bind.port(), 8432);
}

#[tokio::test]
async fn 健康檢查回傳狀態與版本() {
    let response = get("/api/health").await;

    assert_eq!(response.status(), StatusCode::OK);
    let health: HealthResponse = serde_json::from_slice(&body_bytes(response).await).unwrap();
    assert_eq!(health, HealthResponse { status: "ok".into(), version: env!("CARGO_PKG_VERSION").into() });
}

#[tokio::test]
async fn 不存在的_api_路徑回傳_404_與錯誤碼() {
    let response = get("/api/nope").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(content_type(&response).starts_with("application/json"));
    let error: ApiError = serde_json::from_slice(&body_bytes(response).await).unwrap();
    assert_eq!(error.code, "not_found");
}

#[tokio::test]
async fn 根路徑送出內嵌的前端頁面() {
    let response = get("/").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(content_type(&response).starts_with("text/html"));
    assert!(String::from_utf8(body_bytes(response).await).unwrap().contains("<html"));
}

#[tokio::test]
async fn 非_api_的未知路徑改送前端頁面() {
    let response = get("/servers/1/query").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(content_type(&response).starts_with("text/html"));
}

#[tokio::test]
async fn 不存在的靜態檔回傳_404() {
    let response = get("/missing.wasm").await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
