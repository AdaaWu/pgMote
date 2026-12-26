//! SSH 通道：資料庫連線在程式內轉送，外部工具執行期間才在本機開臨時埠

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use pgmote_core::connect::{DialError, Dialer, Dialing, Stream};
use russh::{ChannelOpenFailure, client::Handle};
use tokio::{
    net::TcpListener,
    sync::Mutex,
    task::{JoinHandle, JoinSet},
};

use crate::ssh::{self, Checker, Profile, SshErr};

const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Tunnel {
    db_host: String,
    profile: Profile,
    handle: Mutex<Option<Arc<Handle<Checker>>>>,
}

impl Tunnel {
    pub fn new(profile: Profile, db_host: &str) -> Arc<Self> {
        Arc::new(Self { db_host: db_host.to_owned(), profile, handle: Mutex::new(None) })
    }

    /// 取得已登入的連線，斷了就重新登入；每次登入都比對主機金鑰
    async fn session(&self) -> Result<Arc<Handle<Checker>>, SshErr> {
        let mut slot = self.handle.lock().await;
        if let Some(handle) = slot.as_ref().filter(|handle| !handle.is_closed()) {
            return Ok(handle.clone());
        }
        let handle = Arc::new(ssh::login(&self.db_host, &self.profile).await?);
        *slot = Some(handle.clone());
        Ok(handle)
    }

    /// 先登入一次，讓主機金鑰與帳密的問題在開啟連線時就回報
    pub async fn ready(&self) -> Result<(), SshErr> {
        self.session().await.map(|_| ())
    }

    async fn open(&self, host: &str, port: u16) -> Result<Stream, DialError> {
        for _ in 0..2 {
            let handle = self.session().await.map_err(|e| DialError::Tunnel(e.text()))?;
            let opening = handle.channel_open_direct_tcpip(host, u32::from(port), Ipv4Addr::LOCALHOST.to_string(), 0);
            match tokio::time::timeout(OPEN_TIMEOUT, opening).await {
                Ok(Ok(channel)) => return Ok(Stream::new(channel.into_stream())),
                Ok(Err(russh::Error::ChannelOpenFailure(ChannelOpenFailure::AdministrativelyProhibited))) => {
                    return Err(DialError::Target("SSH 伺服器不允許轉送連線".into()));
                }
                Ok(Err(russh::Error::ChannelOpenFailure(reason))) => {
                    return Err(DialError::Target(format!("{host}:{port}：{reason:?}")));
                }
                // 其餘情況當作 SSH 已中斷，重新登入再試一次
                _ => {
                    let mut slot = self.handle.lock().await;
                    if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &handle)) {
                        *slot = None;
                    }
                }
            }
        }
        Err(DialError::Tunnel("SSH 連線中斷".into()))
    }
}

impl Dialer for Tunnel {
    fn dial<'a>(&'a self, host: &'a str, port: u16) -> Dialing<'a> {
        Box::pin(self.open(host, port))
    }
}

/// 外部工具用的本機臨時埠，放掉時立刻關閉
pub struct Forward {
    pub port: u16,
    task: JoinHandle<()>,
}

impl Forward {
    pub fn open(dialer: Arc<dyn Dialer>, host: String, port: u16) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let local = listener.local_addr()?.port();
        let task = tokio::spawn(async move {
            // 放在同一個集合，這個工作被中止時一起結束
            let mut active = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { continue };
                        let (dialer, host) = (dialer.clone(), host.clone());
                        active.spawn(async move {
                            if let Ok(mut stream) = dialer.dial(&host, port).await {
                                let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                            }
                        });
                    }
                    Some(_) = active.join_next() => {}
                }
            }
        });
        Ok(Self { port: local, task })
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}
