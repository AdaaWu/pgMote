//! 對外的 HTTPS 請求與 TLS 連線；不跟隨轉址，預設只信任內建的公開憑證

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use axum::{
    body::Bytes,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper_rustls::{ConfigBuilderExt, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use pgmote_core::tls;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

static PUBLIC: LazyLock<Http> = LazyLock::new(|| Http::new(tls_config(None).expect("內建的憑證可以使用")));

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

/// 用戶端的 TLS 設定；指定了根憑證就只信任它
pub fn tls_config(ca: Option<&str>) -> Result<ClientConfig, String> {
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let builder = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 設定失敗：{e}"))?;
    let builder = match ca {
        None => builder.with_webpki_roots(),
        Some(pem) => {
            let mut roots = RootCertStore::empty();
            for cert in tls::parse_certs(pem)? {
                roots.add(cert).map_err(|e| format!("根憑證無法使用：{e}"))?;
            }
            builder.with_root_certificates(roots)
        }
    };
    Ok(builder.with_no_client_auth())
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// 把既有的連線升級成 TLS，並驗證主機名稱
pub async fn secure(stream: Box<dyn Stream>, host: &str, ca: Option<&str>) -> Result<Box<dyn Stream>, String> {
    let name = ServerName::try_from(host.to_owned()).map_err(|_| "主機名稱不能用來驗證憑證")?;
    let secured = TlsConnector::from(Arc::new(tls_config(ca)?)).connect(name, stream).await;
    Ok(Box::new(secured.map_err(|e| format!("TLS 連線失敗：{e}"))?))
}

pub struct Http(Client<HttpsConnector<HttpConnector>, Full<Bytes>>);

impl Http {
    pub fn new(tls: ClientConfig) -> Self {
        let mut tcp = HttpConnector::new();
        tcp.enforce_http(false);
        tcp.set_connect_timeout(Some(CONNECT_TIMEOUT));
        let connector =
            HttpsConnectorBuilder::new().with_tls_config(tls).https_or_http().enable_http1().wrap_connector(tcp);
        Self(Client::builder(TokioExecutor::new()).build(connector))
    }

    pub async fn send(&self, request: Request<Full<Bytes>>, limit: usize) -> Result<Reply, Failure> {
        let response = self.0.request(request).await.map_err(|e| {
            Failure::Unreachable(std::error::Error::source(&e).map_or_else(|| e.to_string(), ToString::to_string))
        })?;
        let (head, body) = response.into_parts();
        let body = Limited::new(body, limit).collect().await.map_err(|_| Failure::Broken)?.to_bytes();
        Ok(Reply { status: head.status, headers: head.headers, body })
    }
}

pub async fn send(request: Request<Full<Bytes>>, limit: usize) -> Result<Reply, Failure> {
    PUBLIC.send(request, limit).await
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
