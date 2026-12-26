//! 全域共用狀態

use std::{
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::sync::Semaphore;

use crate::{
    auth::{Auth, SessionId},
    config::Config,
    jobs::Jobs,
    links::{Link, Links},
    storage::Store,
    tabs::Tabs,
    transfer::QueryExports,
};
use crate::debugger::Debuggers;
#[cfg(unix)]
use crate::terminal::Terminals;

pub struct Inner {
    pub config: Config,
    pub store: Store,
    pub auth: Mutex<Auth>,
    /// 同時只跑一個 argon2 運算
    pub argon: Semaphore,
    /// 首頁行內腳本的雜湊，已組成內容安全政策的來源清單
    pub script_hashes: String,
    pub links: Links,
    pub tabs: Tabs,
    pub jobs: Jobs,
    #[cfg(unix)]
    pub terminals: Terminals,
    pub debuggers: Debuggers,
    pub query_exports: QueryExports,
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
        Self(Arc::new(Inner {
            config,
            store,
            auth: Mutex::new(auth),
            argon: Semaphore::new(1),
            script_hashes,
            links: Links::default(),
            tabs: Tabs::default(),
            jobs: Jobs::default(),
            #[cfg(unix)]
            terminals: Terminals::default(),
            debuggers: Debuggers::default(),
            query_exports: QueryExports::default(),
        }))
    }

    pub fn auth(&self) -> MutexGuard<'_, Auth> {
        self.auth.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 登入狀態結束後的收尾
    pub fn sessions_ended(&self, ended: &[SessionId]) {
        if !ended.is_empty() {
            self.jobs.remove_owners(ended);
            #[cfg(unix)]
            self.terminals.remove_owners(ended);
            self.debuggers.remove_owners(ended);
            self.query_exports.remove_owners(ended);
            self.close_links(|link| ended.contains(&link.owner));
        }
    }

    /// 關閉符合條件的 link 與它的連線
    pub fn close_links(&self, matches: impl Fn(&Link) -> bool) {
        let closed = self.links.remove_where(matches);
        if !closed.is_empty() {
            self.tabs.remove_where(|tab| closed.contains(&tab.link_id));
        }
    }

    pub fn close_links_of_connection(&self, connection_id: i64) {
        self.close_links(|link| link.info.connection_id == Some(connection_id));
    }
}
