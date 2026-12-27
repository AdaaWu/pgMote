//! 對外的 HTTPS 請求；不跟隨轉址，只信任內建的公開憑證

use std::{sync::LazyLock, time::Duration};

use axum::{
    body::Bytes,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

pub enum Failure {
    /// 連不上，附原因
    Unreachable(String),
    /// 回應超過上限或中途斷線
    Broken,
}

pub async fn send(request: Request<Full<Bytes>>, limit: usize) -> Result<Reply, Failure> {
    let response = HTTP.request(request).await.map_err(|e| {
        Failure::Unreachable(std::error::Error::source(&e).map_or_else(|| e.to_string(), ToString::to_string))
    })?;
    let (head, body) = response.into_parts();
    let body = Limited::new(body, limit).collect().await.map_err(|_| Failure::Broken)?.to_bytes();
    Ok(Reply { status: head.status, headers: head.headers, body })
}
