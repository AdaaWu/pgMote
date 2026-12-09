//! 背景查詢用的小型連線池：每個資料庫最多兩條，閒置五分鐘回收

use std::{
    ops::Deref,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_postgres::Client;

use crate::connect::{ConnParams, ConnectFailure, connect};

const MAX_CONNECTIONS: usize = 2;
const IDLE_LIMIT: Duration = Duration::from_secs(300);

pub struct Pool {
    params: ConnParams,
    idle: Mutex<Vec<(Client, i32, Instant)>>,
    permits: Arc<Semaphore>,
}

/// 借出的連線，歸還時放回池中
pub struct Pooled {
    client: Option<Client>,
    version_num: i32,
    pool: Arc<Pool>,
    _permit: OwnedSemaphorePermit,
}

impl Pooled {
    /// 伺服器版本號，例如 180001
    pub fn version_num(&self) -> i32 {
        self.version_num
    }
}

impl Deref for Pooled {
    type Target = Client;

    fn deref(&self) -> &Client {
        self.client.as_ref().expect("歸還前連線一定存在")
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(client) = self.client.take().filter(|client| !client.is_closed()) {
            self.pool.lock_idle().push((client, self.version_num, Instant::now()));
        }
    }
}

impl Pool {
    pub fn new(params: ConnParams) -> Arc<Self> {
        Arc::new(Self { params, idle: Mutex::new(Vec::new()), permits: Arc::new(Semaphore::new(MAX_CONNECTIONS)) })
    }

    fn lock_idle(&self) -> std::sync::MutexGuard<'_, Vec<(Client, i32, Instant)>> {
        self.idle.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 把一條已建立的連線放進池中
    pub fn seed(&self, client: Client, version_num: i32) {
        self.lock_idle().push((client, version_num, Instant::now()));
    }

    /// 借一條連線，沒有閒置的就新建
    pub async fn get(self: &Arc<Self>) -> Result<Pooled, ConnectFailure> {
        let permit = self.permits.clone().acquire_owned().await.expect("連線池不會關閉名額");
        let reused = {
            let mut idle = self.lock_idle();
            idle.retain(|(client, _, _)| !client.is_closed());
            idle.pop()
        };
        let (client, version_num) = match reused {
            Some((client, version_num, _)) => (client, version_num),
            None => {
                let connected = connect(&self.params).await?;
                (connected.client, connected.server_version_num)
            }
        };
        Ok(Pooled { client: Some(client), version_num, pool: self.clone(), _permit: permit })
    }

    /// 關閉閒置過久的連線
    pub fn reap(&self) {
        let now = Instant::now();
        self.lock_idle().retain(|(_, _, since)| now.duration_since(*since) < IDLE_LIMIT);
    }
}
