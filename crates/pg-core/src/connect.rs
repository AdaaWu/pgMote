//! 分階段建立連線：DNS、TCP、TLS、認證，失敗時回報卡在哪一階段

use std::{net::SocketAddr, time::Duration};

use futures_util::StreamExt;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::mpsc,
};
use tokio_postgres::{
    AsyncMessage, CancelToken, Client, Connection, NoTls, config::SslMode as PgSslMode, tls::MakeTlsConnect,
};
use tokio_postgres_rustls::MakeRustlsConnect;
use zeroize::Zeroizing;

use crate::tls;

const TCP_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl SslMode {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "disable" => Self::Disable,
            "prefer" => Self::Prefer,
            "require" => Self::Require,
            "verify-ca" => Self::VerifyCa,
            "verify-full" => Self::VerifyFull,
            _ => return None,
        })
    }
}

/// 建立連線需要的全部參數
#[derive(Clone)]
pub struct ConnParams {
    /// 主機名稱、IP，或以 `/` 開頭的 socket 目錄
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<Zeroizing<String>>,
    pub ssl_mode: SslMode,
    pub root_cert: Option<String>,
    pub client_cert: Option<String>,
    pub client_key: Option<Zeroizing<String>>,
}

impl ConnParams {
    pub fn is_socket(&self) -> bool {
        self.host.starts_with('/')
    }

    /// 主機是本機位址或 socket 目錄
    pub fn is_local(&self) -> bool {
        self.is_socket()
            || self.host.eq_ignore_ascii_case("localhost")
            || self.host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    pub fn with_database(&self, database: &str) -> Self {
        Self { database: database.to_owned(), ..self.clone() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Dns,
    Tcp,
    Tls,
    /// 啟動與認證，由伺服器回報錯誤
    Server,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    DnsFailed,
    TcpRefused,
    TcpTimeout,
    TlsNotSupported,
    TlsCertInvalid,
    TlsConfig,
    /// 伺服器回報的錯誤，細節看 SQLSTATE 與訊息
    Server,
    Timeout,
    Other,
}

/// 連線失敗的原始資訊
#[derive(Debug, Clone)]
pub struct ConnectFailure {
    pub stage: Stage,
    pub cause: Cause,
    pub sqlstate: Option<String>,
    /// 伺服器或系統回報的原始訊息
    pub message: String,
}

impl ConnectFailure {
    fn new(stage: Stage, cause: Cause, message: impl Into<String>) -> Self {
        Self { stage, cause, sqlstate: None, message: message.into() }
    }
}

/// 連線實際接到的位置，取消查詢時要再連一次
#[derive(Clone)]
enum Endpoint {
    Tcp(SocketAddr),
    Socket(String),
}

/// 一條已建立的連線
pub struct Connected {
    pub client: Client,
    pub server_version: String,
    pub server_version_num: i32,
    pub tls: bool,
    canceller: Canceller,
    /// 伺服器送來的通知，例如 RAISE NOTICE
    pub notices: mpsc::Receiver<Notice>,
}

/// 伺服器送來的一則通知
#[derive(Debug, Clone)]
pub struct Notice {
    pub severity: String,
    pub message: String,
}

/// 通知暫存上限，沒人讀時多出來的直接丟棄
const NOTICE_BUFFER: usize = 1000;

/// 在背景驅動連線，並把通知轉進通道
fn drive<S, T>(mut connection: Connection<S, T>) -> mpsc::Receiver<Notice>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(NOTICE_BUFFER);
    tokio::spawn(async move {
        let mut messages = futures_util::stream::poll_fn(move |cx| connection.poll_message(cx));
        while let Some(message) = messages.next().await {
            match message {
                Ok(AsyncMessage::Notice(notice)) => {
                    let _ = sender.try_send(Notice {
                        severity: notice.severity().to_owned(),
                        message: notice.message().to_owned(),
                    });
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    receiver
}

/// 對某條連線送出取消要求
#[derive(Clone)]
pub struct Canceller {
    token: CancelToken,
    endpoint: Endpoint,
    tls: Option<MakeRustlsConnect>,
    host: String,
}

impl Connected {
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }
}

impl Canceller {
    /// 取消這條連線上執行中的語句
    pub async fn cancel(&self) -> Result<(), String> {
        match &self.endpoint {
            Endpoint::Tcp(addr) => {
                let stream = tokio::time::timeout(TCP_TIMEOUT, TcpStream::connect(addr))
                    .await
                    .map_err(|_| "取消要求連線逾時".to_owned())?
                    .map_err(|e| e.to_string())?;
                match self.tls.clone() {
                    Some(mut make) => {
                        let Ok(connect) =
                            <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(&mut make, &self.host);
                        self.token.cancel_query_raw(stream, connect).await.map_err(|e| e.to_string())
                    }
                    None => self.token.cancel_query_raw(stream, NoTls).await.map_err(|e| e.to_string()),
                }
            }
            #[cfg(unix)]
            Endpoint::Socket(path) => {
                let stream = tokio::net::UnixStream::connect(path).await.map_err(|e| e.to_string())?;
                self.token.cancel_query_raw(stream, NoTls).await.map_err(|e| e.to_string())
            }
            #[cfg(not(unix))]
            Endpoint::Socket(_) => Err("這個平台不支援 socket 連線".into()),
        }
    }
}

fn pg_config(params: &ConnParams) -> tokio_postgres::Config {
    let mut config = tokio_postgres::Config::new();
    config.user(&params.username).dbname(&params.database).application_name("pgMote");
    if let Some(password) = &params.password {
        config.password(password.as_bytes());
    }
    config.ssl_mode(match params.ssl_mode {
        SslMode::Disable => PgSslMode::Disable,
        SslMode::Prefer => PgSslMode::Prefer,
        _ => PgSslMode::Require,
    });
    config
}

/// 把驅動回報的錯誤歸到階段與原因
fn classify(error: &tokio_postgres::Error) -> ConnectFailure {
    if let Some(db) = error.as_db_error() {
        return ConnectFailure {
            stage: Stage::Server,
            cause: Cause::Server,
            sqlstate: Some(db.code().code().to_owned()),
            message: db.message().to_owned(),
        };
    }
    let text = error.to_string();
    let detail = std::error::Error::source(error).map(|source| source.to_string()).unwrap_or_default();
    let message = if detail.is_empty() { text.clone() } else { format!("{text}: {detail}") };
    if message.contains("server does not support TLS") {
        ConnectFailure::new(Stage::Tls, Cause::TlsNotSupported, message)
    } else if message.contains("TLS handshake") {
        ConnectFailure::new(Stage::Tls, Cause::TlsCertInvalid, message)
    } else {
        ConnectFailure::new(Stage::Server, Cause::Other, message)
    }
}

async fn inspect(client: &Client) -> Result<(String, i32, bool), ConnectFailure> {
    let row = client
        .query_one(
            "SELECT pg_catalog.current_setting('server_version'),
                    pg_catalog.current_setting('server_version_num')::int4,
                    COALESCE((SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()), false)",
            &[],
        )
        .await
        .map_err(|e| classify(&e))?;
    let version: String = row.get(0);
    let version = version.split_whitespace().next().unwrap_or("").to_owned();
    Ok((version, row.get(1), row.get(2)))
}

async fn connect_tcp(params: &ConnParams) -> Result<Connected, ConnectFailure> {
    let addrs = tokio::net::lookup_host((params.host.as_str(), params.port))
        .await
        .map_err(|e| ConnectFailure::new(Stage::Dns, Cause::DnsFailed, e.to_string()))?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(ConnectFailure::new(Stage::Dns, Cause::DnsFailed, "主機名稱沒有對應的位址"));
    }

    let mut last = ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, "無法連線");
    let mut connected = None;
    for addr in addrs {
        match tokio::time::timeout(TCP_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                connected = Some((stream, addr));
                break;
            }
            Ok(Err(e)) => {
                let cause =
                    if e.kind() == std::io::ErrorKind::TimedOut { Cause::TcpTimeout } else { Cause::TcpRefused };
                last = ConnectFailure::new(Stage::Tcp, cause, e.to_string());
            }
            Err(_) => last = ConnectFailure::new(Stage::Tcp, Cause::TcpTimeout, "連線逾時"),
        }
    }
    let Some((stream, addr)) = connected else { return Err(last) };
    let _ = stream.set_nodelay(true);

    let config = pg_config(params);
    let (client, make, notices) = if params.ssl_mode == SslMode::Disable {
        let (client, connection) = config.connect_raw(stream, NoTls).await.map_err(|e| classify(&e))?;
        (client, None, drive(connection))
    } else {
        let tls_config =
            tls::client_config(params).map_err(|message| ConnectFailure::new(Stage::Tls, Cause::TlsConfig, message))?;
        let mut make = MakeRustlsConnect::new(tls_config);
        let Ok(connect) = <MakeRustlsConnect as MakeTlsConnect<TcpStream>>::make_tls_connect(&mut make, &params.host);
        let (client, connection) = config.connect_raw(stream, connect).await.map_err(|e| classify(&e))?;
        (client, Some(make), drive(connection))
    };

    let (server_version, server_version_num, tls) = inspect(&client).await?;
    let canceller = Canceller {
        token: client.cancel_token(),
        endpoint: Endpoint::Tcp(addr),
        tls: if tls { make } else { None },
        host: params.host.clone(),
    };
    Ok(Connected { client, server_version, server_version_num, tls, canceller, notices })
}

#[cfg(unix)]
async fn connect_socket(params: &ConnParams) -> Result<Connected, ConnectFailure> {
    let path = format!("{}/.s.PGSQL.{}", params.host.trim_end_matches('/'), params.port);
    let stream = tokio::net::UnixStream::connect(&path)
        .await
        .map_err(|e| ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, format!("{path}: {e}")))?;
    let mut config = pg_config(params);
    config.ssl_mode(PgSslMode::Disable);
    let (client, connection) = config.connect_raw(stream, NoTls).await.map_err(|e| classify(&e))?;
    let notices = drive(connection);

    let (server_version, server_version_num, tls) = inspect(&client).await?;
    let canceller =
        Canceller { token: client.cancel_token(), endpoint: Endpoint::Socket(path), tls: None, host: String::new() };
    Ok(Connected { client, server_version, server_version_num, tls, canceller, notices })
}

#[cfg(not(unix))]
async fn connect_socket(_: &ConnParams) -> Result<Connected, ConnectFailure> {
    Err(ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, "這個平台不支援 socket 連線"))
}

/// 建立連線；失敗時回報卡住的階段
pub async fn connect(params: &ConnParams) -> Result<Connected, ConnectFailure> {
    let attempt = async { if params.is_socket() { connect_socket(params).await } else { connect_tcp(params).await } };
    match tokio::time::timeout(STARTUP_TIMEOUT, attempt).await {
        Ok(result) => result,
        Err(_) => Err(ConnectFailure::new(Stage::Server, Cause::Timeout, "伺服器在時限內沒有完成連線")),
    }
}
