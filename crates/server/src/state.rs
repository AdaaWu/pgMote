//! 全域共用狀態

use std::{
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::sync::Semaphore;

use crate::{
    auth::{Auth, SessionId},
    config::Config,
    storage::Store,
};

pub struct Inner {
    pub config: Config,
    pub store: Store,
    pub auth: Mutex<Auth>,
    /// 同時只跑一個 argon2 運算
    pub argon: Semaphore,
    /// 首頁行內腳本的雜湊，已組成內容安全政策的來源清單
    pub script_hashes: String,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(config: Config, store: Store, auth: Auth, script_hashes: String) -> Self {
        Self(Arc::new(Inner { config, store, auth: Mutex::new(auth), argon: Semaphore::new(1), script_hashes }))
    }

    pub fn auth(&self) -> MutexGuard<'_, Auth> {
        self.auth.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 登入狀態結束後的收尾
    pub fn sessions_ended(&self, ended: &[SessionId]) {
        let _ = ended;
    }
}
