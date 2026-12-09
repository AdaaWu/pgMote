//! 監聽：明文與 TLS 共用的連線接收，以及憑證載入

use std::{
    io,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    extract::connect_info::Connected,
    serve::{IncomingStream, Listener},
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{
    config::{Config, TlsMode},
    crypto,
    storage::write_private,
};

/// 用戶端位址，只取 TCP 對端
#[derive(Debug, Clone, Copy)]
pub struct ClientAddr(pub SocketAddr);

impl Connected<IncomingStream<'_, Incoming>> for ClientAddr {
    fn connect_info(stream: IncomingStream<'_, Incoming>) -> Self {
        Self(*stream.remote_addr())
    }
}

pub enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Conn {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// 背景接收連線；TLS 交握在各自的工作中完成，不擋住其他連線
pub struct Incoming {
    receiver: mpsc::Receiver<(Conn, SocketAddr)>,
    local: SocketAddr,
}

impl Incoming {
    pub fn spawn(listener: TcpListener, tls: Option<TlsAcceptor>) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let (sender, receiver) = mpsc::channel(64);

        tokio::spawn(async move {
            loop {
                let (stream, addr) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                match &tls {
                    None => {
                        if sender.send((Conn::Plain(stream), addr)).await.is_err() {
                            return;
                        }
                    }
                    Some(acceptor) => {
                        let (acceptor, sender) = (acceptor.clone(), sender.clone());
                        tokio::spawn(async move {
                            let handshake = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream));
                            if let Ok(Ok(stream)) = handshake.await {
                                let _ = sender.send((Conn::Tls(Box::new(stream)), addr)).await;
                            }
                        });
                    }
                }
            }
        });

        Ok(Self { receiver, local })
    }
}

impl Listener for Incoming {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        match self.receiver.recv().await {
            Some(pair) => pair,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

fn load_pem(cert: &Path, key: &Path) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("憑證檔 {} 無法解析：{e}", cert.display()))?;
    if certs.is_empty() {
        return Err(format!("憑證檔 {} 裡沒有憑證", cert.display()));
    }
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("私鑰檔 {} 無法解析：{e}", key.display()))?;
    Ok((certs, key))
}

/// 產生自簽憑證並存進資料目錄
fn generate_self_signed(config: &Config, cert: &Path, key: &Path) -> Result<(), String> {
    let mut names = vec!["localhost".to_owned(), "127.0.0.1".to_owned(), "::1".to_owned()];
    if !config.bind.ip().is_unspecified() {
        names.push(config.bind.ip().to_string());
    }
    names.extend(config.allowed_hosts.iter().cloned());
    names.sort();
    names.dedup();

    let generated = rcgen::generate_simple_self_signed(names).map_err(|e| format!("無法產生自簽憑證：{e}"))?;
    write_private(cert, generated.cert.pem().as_bytes())?;
    write_private(key, generated.signing_key.serialize_pem().as_bytes())
}

/// 依設定建立 TLS 接收器；未啟用時回傳 None
pub fn tls_acceptor(config: &Config) -> Result<Option<TlsAcceptor>, String> {
    let (cert_path, key_path) = match config.tls_mode {
        TlsMode::Off => return Ok(None),
        TlsMode::Files => (config.tls_cert_file.clone(), config.tls_key_file.clone()),
        TlsMode::SelfSigned => {
            let (cert, key) = (config.data_dir.join("tls-cert.pem"), config.data_dir.join("tls-key.pem"));
            if !cert.exists() || !key.exists() {
                generate_self_signed(config, &cert, &key)?;
            }
            (cert, key)
        }
    };

    let (certs, key) = load_pem(&cert_path, &key_path)?;
    if config.tls_mode == TlsMode::SelfSigned {
        println!("自簽憑證的 SHA-256 指紋：{}", crypto::hex(&crypto::sha256(&certs[0])));
    }

    // 選用 ring：純 Rust 加組語，四個平台都不需要額外的建置工具
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 設定失敗：{e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("憑證與私鑰不相符：{e}"))?;

    Ok(Some(TlsAcceptor::from(Arc::new(server_config))))
}
