//! 網頁版 psql 終端機

// 端點接上前暫不使用
#[allow(dead_code)]
pub mod filter;

// 端點接上前暫不使用
#[cfg(unix)]
#[allow(dead_code)]
pub mod pty;

// 端點接上前暫不使用
#[cfg(unix)]
#[allow(unused_imports)]
pub use table::{OpenError, Terminals};

// 端點接上前暫不使用
#[cfg(unix)]
#[allow(dead_code)]
mod table {
    use std::{
        collections::HashMap,
        path::Path,
        sync::{Arc, Mutex, MutexGuard},
        time::{Duration, Instant},
    };

    use pgmote_shared::TerminalInfo;
    use tokio::sync::Notify;

    use super::pty::Terminal;
    use crate::{auth::SessionId, backup::ToolEnv, clock, crypto};

    /// 每個登入狀態同時開著的終端機上限
    const MAX_PER_OWNER: usize = 3;
    /// 沒有輸入就自動關閉的時間
    const IDLE: Duration = Duration::from_secs(30 * 60);
    /// 背景工作檢查 psql 是否結束與閒置的間隔
    const CHECK: Duration = Duration::from_secs(5);

    pub enum OpenError {
        /// 這個登入狀態已達上限
        Limit,
        Failed(String),
    }

    pub struct Entry {
        id: String,
        owner: SessionId,
        link_name: String,
        database: String,
        started_at: String,
        last_input: Mutex<Instant>,
        closed: Notify,
        pub terminal: Terminal,
    }

    impl Entry {
        pub fn id(&self) -> &str {
            &self.id
        }

        /// 記錄一次輸入，重新計算閒置時間
        pub fn touch(&self) {
            *self.last_input.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }

        fn idle(&self) -> Duration {
            self.last_input.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
        }

        pub fn info(&self) -> TerminalInfo {
            TerminalInfo {
                id: self.id.clone(),
                link_name: self.link_name.clone(),
                database: self.database.clone(),
                started_at: self.started_at.clone(),
                running: self.terminal.running(),
            }
        }

        fn close(&self) {
            self.closed.notify_one();
            self.terminal.shutdown();
        }
    }

    #[derive(Default)]
    pub struct Terminals {
        map: Mutex<HashMap<String, Arc<Entry>>>,
    }

    impl Terminals {
        fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Entry>>> {
            self.map.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// 開啟終端機；id 只含英數與底線，會當成目錄名。必須在 tokio 執行環境內呼叫
        pub fn open(
            &self,
            owner: SessionId,
            link_name: &str,
            database: &str,
            psql: &Path,
            data_dir: &Path,
            env: ToolEnv,
        ) -> Result<Arc<Entry>, OpenError> {
            let mut map = self.lock();
            if map.values().filter(|entry| entry.owner == owner).count() >= MAX_PER_OWNER {
                // 憑證暫存檔不會交給終端機，這裡要自己刪
                for temp in &env.1 {
                    let _ = std::fs::remove_file(temp);
                }
                return Err(OpenError::Limit);
            }
            let id = format!("t_{:016x}", u64::from_be_bytes(crypto::random_bytes::<8>()));
            let terminal = Terminal::open(psql, data_dir, &id, env, database).map_err(OpenError::Failed)?;
            let entry = Arc::new(Entry {
                id: id.clone(),
                owner,
                link_name: link_name.to_owned(),
                database: database.to_owned(),
                started_at: clock::now(),
                last_input: Mutex::new(Instant::now()),
                closed: Notify::new(),
                terminal,
            });
            map.insert(id, entry.clone());
            tokio::spawn(watch(entry.clone()));
            Ok(entry)
        }

        /// 這個登入狀態的終端機，依開啟時間排序
        pub fn list(&self, owner: &SessionId) -> Vec<TerminalInfo> {
            let mut items: Vec<TerminalInfo> =
                self.lock().values().filter(|entry| &entry.owner == owner).map(|entry| entry.info()).collect();
            items.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
            items
        }

        /// 依 id 取得；不屬於這個登入狀態就是 None
        pub fn get(&self, owner: &SessionId, id: &str) -> Option<Arc<Entry>> {
            self.lock().get(id).filter(|entry| &entry.owner == owner).cloned()
        }

        /// 關閉並移除；回傳是否有這個終端機
        pub fn close(&self, owner: &SessionId, id: &str) -> bool {
            let entry = {
                let mut map = self.lock();
                if !map.get(id).is_some_and(|entry| &entry.owner == owner) {
                    return false;
                }
                map.remove(id)
            };
            entry.inspect(|entry| entry.close()).is_some()
        }

        /// 登入狀態結束時關閉它的全部終端機
        pub fn remove_owners(&self, ended: &[SessionId]) {
            let removed: Vec<Arc<Entry>> = {
                let mut map = self.lock();
                let ids: Vec<String> =
                    map.values().filter(|entry| ended.contains(&entry.owner)).map(|entry| entry.id.clone()).collect();
                ids.iter().filter_map(|id| map.remove(id)).collect()
            };
            for entry in removed {
                entry.close();
            }
        }
    }

    /// 等 psql 結束或閒置逾時；psql 結束後保留輸出，由使用者關閉才移除
    async fn watch(entry: Arc<Entry>) {
        loop {
            tokio::select! {
                _ = entry.closed.notified() => return,
                _ = tokio::time::sleep(CHECK) => {}
            }
            if !entry.terminal.running() {
                return;
            }
            if entry.idle() >= IDLE {
                entry.terminal.shutdown();
                return;
            }
        }
    }
}
