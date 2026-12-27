//! 分階段建立連線：DNS、TCP、TLS、認證，失敗時回報卡在哪一階段

use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_util::StreamExt;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    sync::mpsc,
};
use tokio_postgres::{
    AsyncMessage, CancelToken, Client, Connection, NoTls, config::SslMode as PgSslMode, tls::MakeTlsConnect,
};
use tokio_postgres_rustls::MakeRustlsConnect;
use zeroize::Zeroizing;

use crate::{query::tx_state, tls};

const TCP_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

trait RawStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> RawStream for T {}

/// 已接通的位元組串流，不分 TCP、socket 或通道
pub struct Stream(Box<dyn RawStream>);

impl Stream {
    pub fn new(stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) -> Self {
        Self(Box::new(stream))
    }
}

impl AsyncRead for Stream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// 經由通道接通時的失敗
#[derive(Debug, Clone)]
pub enum DialError {
    /// 通道本身建立不起來
    Tunnel(String),
    /// 通道另一頭連不到資料庫主機
    Target(String),
}

pub type Dialing<'a> = Pin<Box<dyn Future<Output = Result<Stream, DialError>> + Send + 'a>>;

/// 代為接通資料庫主機，例如 SSH 通道；逾時由實作自己控制
pub trait Dialer: Send + Sync {
    fn dial<'a>(&'a self, host: &'a str, port: u16) -> Dialing<'a>;
}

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
    /// 沒設定時用預設的逾時
    pub connect_timeout: Option<Duration>,
    /// 連入後依序設定的參數，最後才切換角色
    pub settings: Vec<(String, String)>,
    pub role: Option<String>,
    /// 參數與角色都設定好之後執行一次
    pub on_connect_sql: Option<String>,
    /// 有值時主機與埠號是從通道另一頭看出去的位置
    pub dialer: Option<Arc<dyn Dialer>>,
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
    /// SSH 通道
    Tunnel,
    /// 連入後設定角色與參數
    Setup,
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
    Dialed(Arc<dyn Dialer>, String, u16),
}

/// 一條已建立的連線
pub struct Connected {
    pub client: Client,
    pub server_version: String,
    pub server_version_num: i32,
    /// EDB Postgres Advanced Server
    pub epas: bool,
    pub tls: bool,
    canceller: Canceller,
    /// 伺服器送來的通知，例如 RAISE NOTICE
    pub notices: mpsc::Receiver<Notice>,
    /// 其他連線以 NOTIFY 送來的通知
    pub notifications: mpsc::Receiver<Notification>,
}

/// 伺服器送來的一則通知
#[derive(Debug, Clone)]
pub struct Notice {
    pub severity: String,
    pub message: String,
}

/// 以 NOTIFY 送來的一則通知
#[derive(Debug, Clone)]
pub struct Notification {
    pub channel: String,
    pub payload: String,
    pub pid: i32,
}

/// 通知暫存上限，沒人讀時多出來的直接丟棄
const NOTICE_BUFFER: usize = 1000;

/// 在背景驅動連線，並把通知轉進通道
fn drive<S, T>(mut connection: Connection<S, T>) -> (mpsc::Receiver<Notice>, mpsc::Receiver<Notification>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(NOTICE_BUFFER);
    let (notify_sender, notify_receiver) = mpsc::channel(NOTICE_BUFFER);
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
                Ok(AsyncMessage::Notification(message)) => {
                    let _ = notify_sender.try_send(Notification {
                        channel: message.channel().to_owned(),
                        payload: message.payload().to_owned(),
                        pid: message.process_id(),
                    });
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    (receiver, notify_receiver)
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
        let stream = match &self.endpoint {
            Endpoint::Tcp(addr) => {
                let stream = tokio::time::timeout(TCP_TIMEOUT, TcpStream::connect(addr))
                    .await
                    .map_err(|_| "取消要求連線逾時".to_owned())?
                    .map_err(|e| e.to_string())?;
                Stream::new(stream)
            }
            Endpoint::Dialed(dialer, host, port) => match dialer.dial(host, *port).await {
                Ok(stream) => stream,
                Err(DialError::Tunnel(message) | DialError::Target(message)) => return Err(message),
            },
            #[cfg(unix)]
            Endpoint::Socket(path) => {
                Stream::new(tokio::net::UnixStream::connect(path).await.map_err(|e| e.to_string())?)
            }
            #[cfg(not(unix))]
            Endpoint::Socket(_) => return Err("這個平台不支援 socket 連線".into()),
        };
        match self.tls.clone() {
            Some(mut make) => {
                let Ok(connect) =
                    <MakeRustlsConnect as MakeTlsConnect<Stream>>::make_tls_connect(&mut make, &self.host);
                self.token.cancel_query_raw(stream, connect).await.map_err(|e| e.to_string())
            }
            None => self.token.cancel_query_raw(stream, NoTls).await.map_err(|e| e.to_string()),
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

async fn inspect(client: &Client) -> Result<(String, i32, bool, bool), ConnectFailure> {
    let row = client
        .query_one(
            "SELECT pg_catalog.current_setting('server_version'),
                    pg_catalog.current_setting('server_version_num')::int4,
                    COALESCE((SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()), false),
                    pg_catalog.version()",
            &[],
        )
        .await
        .map_err(|e| classify(&e))?;
    let version: String = row.get(0);
    let version = version.split_whitespace().next().unwrap_or("").to_owned();
    let epas = row.get::<_, &str>(3).contains("EnterpriseDB");
    Ok((version, row.get(1), row.get(2), epas))
}

/// 直接連到主機；每個位址分到的時間不超過總時間
async fn dial_tcp(params: &ConnParams) -> Result<(Stream, Endpoint), ConnectFailure> {
    let addrs = tokio::net::lookup_host((params.host.as_str(), params.port))
        .await
        .map_err(|e| ConnectFailure::new(Stage::Dns, Cause::DnsFailed, e.to_string()))?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(ConnectFailure::new(Stage::Dns, Cause::DnsFailed, "主機名稱沒有對應的位址"));
    }

    let limit = match params.connect_timeout {
        Some(total) => (total / addrs.len() as u32).max(Duration::from_secs(1)),
        None => TCP_TIMEOUT,
    };
    let mut last = ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, "無法連線");
    for addr in addrs {
        match tokio::time::timeout(limit, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok((Stream::new(stream), Endpoint::Tcp(addr)));
            }
            Ok(Err(e)) => {
                let cause =
                    if e.kind() == std::io::ErrorKind::TimedOut { Cause::TcpTimeout } else { Cause::TcpRefused };
                last = ConnectFailure::new(Stage::Tcp, cause, e.to_string());
            }
            Err(_) => last = ConnectFailure::new(Stage::Tcp, Cause::TcpTimeout, "連線逾時"),
        }
    }
    Err(last)
}

#[cfg(unix)]
async fn dial_socket(params: &ConnParams) -> Result<(Stream, Endpoint), ConnectFailure> {
    let path = format!("{}/.s.PGSQL.{}", params.host.trim_end_matches('/'), params.port);
    let stream = tokio::net::UnixStream::connect(&path)
        .await
        .map_err(|e| ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, format!("{path}: {e}")))?;
    Ok((Stream::new(stream), Endpoint::Socket(path)))
}

#[cfg(not(unix))]
async fn dial_socket(_: &ConnParams) -> Result<(Stream, Endpoint), ConnectFailure> {
    Err(ConnectFailure::new(Stage::Tcp, Cause::TcpRefused, "這個平台不支援 socket 連線"))
}

/// 在接通的串流上完成 TLS、認證，再設定參數與角色
async fn start(params: &ConnParams, stream: Stream, endpoint: Endpoint) -> Result<Connected, ConnectFailure> {
    let mut config = pg_config(params);
    let socket = matches!(endpoint, Endpoint::Socket(_));
    if socket {
        config.ssl_mode(PgSslMode::Disable);
    }
    let (client, make, (notices, notifications)) = if socket || params.ssl_mode == SslMode::Disable {
        let (client, connection) = config.connect_raw(stream, NoTls).await.map_err(|e| classify(&e))?;
        (client, None, drive(connection))
    } else {
        let tls_config =
            tls::client_config(params).map_err(|message| ConnectFailure::new(Stage::Tls, Cause::TlsConfig, message))?;
        let mut make = MakeRustlsConnect::new(tls_config);
        let Ok(connect) = <MakeRustlsConnect as MakeTlsConnect<Stream>>::make_tls_connect(&mut make, &params.host);
        let (client, connection) = config.connect_raw(stream, connect).await.map_err(|e| classify(&e))?;
        (client, Some(make), drive(connection))
    };

    let (server_version, server_version_num, tls, epas) = inspect(&client).await?;
    let role = params.role.iter().map(|role| ("role", role.as_str()));
    for (name, value) in params.settings.iter().map(|(name, value)| (name.as_str(), value.as_str())).chain(role) {
        client.query_one("SELECT pg_catalog.set_config($1, $2, false)", &[&name, &value]).await.map_err(|e| {
            let failure = classify(&e);
            ConnectFailure { stage: Stage::Setup, message: format!("{name}: {}", failure.message), ..failure }
        })?;
    }
    if let Some(sql) = &params.on_connect_sql {
        let failed = |message: String| ConnectFailure::new(Stage::Setup, Cause::Server, format!("連入後執行的語句：{message}"));
        client.batch_execute(sql).await.map_err(|e| failed(classify(&e).message))?;
        if tx_state(&client).await.map_err(|e| classify(&e))? != "idle" {
            return Err(failed("不可以留下還沒結束的交易".into()));
        }
    }
    let canceller = Canceller {
        token: client.cancel_token(),
        endpoint,
        tls: if tls { make } else { None },
        host: params.host.clone(),
    };
    Ok(Connected { client, server_version, server_version_num, epas, tls, canceller, notices, notifications })
}

/// 建立連線；失敗時回報卡住的階段
pub async fn connect(params: &ConnParams) -> Result<Connected, ConnectFailure> {
    let limit = params.connect_timeout.unwrap_or(STARTUP_TIMEOUT);
    let mut deadline = tokio::time::Instant::now() + limit;
    let (stream, endpoint) = if let Some(dialer) = &params.dialer {
        let stream = dialer.dial(&params.host, params.port).await.map_err(|e| match e {
            DialError::Tunnel(message) => ConnectFailure::new(Stage::Tunnel, Cause::Other, message),
            DialError::Target(message) => ConnectFailure::new(Stage::Tunnel, Cause::TcpRefused, message),
        })?;
        deadline = tokio::time::Instant::now() + limit;
        (stream, Endpoint::Dialed(dialer.clone(), params.host.clone(), params.port))
    } else {
        let dial = async { if params.is_socket() { dial_socket(params).await } else { dial_tcp(params).await } };
        tokio::time::timeout_at(deadline, dial)
            .await
            .unwrap_or_else(|_| Err(ConnectFailure::new(Stage::Tcp, Cause::TcpTimeout, "連線逾時")))?
    };
    match tokio::time::timeout_at(deadline, start(params, stream, endpoint)).await {
        Ok(result) => result,
        Err(_) => Err(ConnectFailure::new(Stage::Server, Cause::Timeout, "伺服器在時限內沒有完成連線")),
    }
}
