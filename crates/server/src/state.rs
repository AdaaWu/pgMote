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
    oidc,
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
    pub oidc: Option<oidc::Client>,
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
    pub fn new(config: Config, store: Store, auth: Auth, script_hashes: String) -> Result<Self, String> {
        let oidc = config.login.oidc.as_ref().map(oidc::Client::new).transpose()?;
        Ok(Self(Arc::new(Inner {
            config,
            store,
            auth: Mutex::new(auth),
            oidc,
            argon: Semaphore::new(1),
            script_hashes,
            links: Links::default(),
            tabs: Tabs::default(),
            jobs: Jobs::default(),
            #[cfg(unix)]
            terminals: Terminals::default(),
            debuggers: Debuggers::default(),
            query_exports: QueryExports::default(),
        })))
    }

    pub fn auth(&self) -> MutexGuard<'_, Auth> {
        self.auth.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 登入狀態結束後的收尾
    pub fn sessions_ended(&self, ended: &[SessionId]) {
        if !ended.is_empty() {
            self.jobs.remove_where(|owner, _| ended.contains(owner));
            #[cfg(unix)]
            self.terminals.remove_where(|owner, _| ended.contains(owner));
            self.debuggers.remove_where(|owner, _| ended.contains(owner), "登入狀態已結束");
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

    /// 關閉失去使用權的人從這條連線開的 link、終端機、除錯與背景程序
    pub fn revoke_connection(&self, connection_id: i64, name: &str, allowed: impl Fn(i64) -> bool) {
        self.close_links(|link| link.info.connection_id == Some(connection_id) && !allowed(link.user));
        let sessions = self.auth().sessions_where(|user| !allowed(user));
        let lost = |owner: &SessionId, link_name: &str| link_name == name && sessions.contains(owner);
        self.jobs.remove_where(lost);
        #[cfg(unix)]
        self.terminals.remove_where(lost);
        self.debuggers.remove_where(lost, "這條連線已取消共用");
    }

    pub fn close_links_of_connection(&self, connection_id: i64) {
        self.close_links(|link| link.info.connection_id == Some(connection_id));
    }
}
