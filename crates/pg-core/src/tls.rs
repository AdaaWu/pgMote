//! 連到 PostgreSQL 的 TLS 設定與 PEM 解析

use std::sync::Arc;

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
};

use crate::connect::{ConnParams, SslMode};

fn provider() -> Arc<CryptoProvider> {
    // 選用 ring：純 Rust 加組語，四個平台都不需要額外的建置工具
    #[allow(deprecated)]
    Arc::new(rustls::crypto::ring::default_provider())
}

/// 解析 PEM 憑證，至少要有一張
pub fn parse_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("憑證無法解析：{e}"))?;
    if certs.is_empty() {
        return Err("內容裡沒有 PEM 憑證".into());
    }
    Ok(certs)
}

/// 解析 PEM 私鑰
pub fn parse_key(pem: &str) -> Result<PrivateKeyDer<'static>, String> {
    PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(|e| format!("私鑰無法解析：{e}"))
}

/// 驗證方式：不驗證、只驗憑證鏈、憑證鏈加主機名稱
#[derive(Debug)]
struct Verifier {
    inner: Arc<WebPkiServerVerifier>,
    check_chain: bool,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if !self.check_chain {
            return Ok(ServerCertVerified::assertion());
        }
        match self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
            Err(Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// 依連線參數組出 TLS 用戶端設定
pub fn client_config(params: &ConnParams) -> Result<ClientConfig, String> {
    let mut roots = RootCertStore::empty();
    match &params.root_cert {
        Some(pem) => {
            for cert in parse_certs(pem)? {
                roots.add(cert).map_err(|e| format!("根憑證無法使用：{e}"))?;
            }
        }
        None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
    }

    let webpki = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .map_err(|e| format!("TLS 驗證設定失敗：{e}"))?;

    let builder = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 設定失敗：{e}"))?;
    let builder = match params.ssl_mode {
        SslMode::VerifyFull => builder.with_webpki_verifier(webpki),
        mode => builder.dangerous().with_custom_certificate_verifier(Arc::new(Verifier {
            inner: webpki,
            check_chain: mode == SslMode::VerifyCa,
        })),
    };

    match (&params.client_cert, &params.client_key) {
        (Some(cert), Some(key)) => builder
            .with_client_auth_cert(parse_certs(cert)?, parse_key(key)?)
            .map_err(|e| format!("用戶端憑證與私鑰不相符：{e}")),
        _ => Ok(builder.with_no_client_auth()),
    }
}
