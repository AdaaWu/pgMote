//! SQLite 本地儲存：開檔、權限、遷移

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

use rusqlite::Connection;

/// 依序套用的結構遷移，序號即 `user_version`
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE admin (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL,
    kdf_salt BLOB NOT NULL,
    wrapped_dek BLOB NOT NULL,
    created_at TEXT NOT NULL,
    password_changed_at TEXT NOT NULL
);

CREATE TABLE connections (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    database TEXT NOT NULL,
    username TEXT NOT NULL,
    password_mode TEXT NOT NULL CHECK (password_mode IN ('stored', 'prompt', 'passfile')),
    password_enc BLOB,
    passfile_path TEXT,
    ssl_mode TEXT NOT NULL,
    ssl_root_cert TEXT,
    ssl_client_cert TEXT,
    ssl_client_key_enc BLOB,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    occurred_at TEXT NOT NULL,
    event TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('ok', 'fail')),
    client_ip TEXT NOT NULL,
    connection_name TEXT,
    target TEXT
);
CREATE INDEX audit_log_occurred_at ON audit_log (occurred_at);
CREATE INDEX audit_log_event_id ON audit_log (event, id);

CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'audit_log is append-only');
END;

CREATE TRIGGER audit_log_no_recent_delete BEFORE DELETE ON audit_log
WHEN OLD.occurred_at > strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-30 days')
BEGIN
    SELECT RAISE(ABORT, 'audit_log rows newer than 30 days cannot be deleted');
END;

CREATE TABLE preferences (
    key TEXT PRIMARY KEY CHECK (key IN ('theme', 'row_limit')),
    value TEXT NOT NULL
);
",
    "
CREATE TABLE query_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    executed_at TEXT NOT NULL,
    connection_name TEXT NOT NULL,
    database TEXT NOT NULL,
    sql TEXT NOT NULL,
    ok INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL
);

CREATE TABLE snippets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    sql TEXT NOT NULL,
    shortcut TEXT UNIQUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
",
    "
CREATE TABLE ssh_profiles (
    connection_id INTEGER PRIMARY KEY REFERENCES connections (id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    username TEXT NOT NULL,
    auth TEXT NOT NULL CHECK (auth IN ('key', 'password')),
    secret_enc BLOB NOT NULL,
    fingerprint TEXT,
    updated_at TEXT NOT NULL
);
",
    // 偏好設定的鍵由程式檢查，之後加設定不用再改表
    "
CREATE TABLE preferences_new (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO preferences_new SELECT key, value FROM preferences;
DROP TABLE preferences;
ALTER TABLE preferences_new RENAME TO preferences;
",
    "
ALTER TABLE connections ADD COLUMN service_file TEXT;
ALTER TABLE connections ADD COLUMN service_name TEXT;
ALTER TABLE connections ADD COLUMN connect_timeout INTEGER;
ALTER TABLE connections ADD COLUMN role TEXT;
ALTER TABLE connections ADD COLUMN params TEXT;
ALTER TABLE ssh_profiles ADD COLUMN tunnel INTEGER NOT NULL DEFAULT 0;
",
];

/// 單一連線加互斥鎖，在阻塞執行緒池執行
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

/// 把目錄或檔案的權限收緊到只有擁有者可用
pub fn tighten(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let meta = fs::metadata(path).map_err(|e| format!("讀不到 {}：{e}", path.display()))?;
        let current = meta.permissions().mode() & 0o777;
        if current != mode {
            if current & !mode != 0 {
                eprintln!("警告：{} 的權限是 {current:o}，已收緊為 {mode:o}", path.display());
            }
            fs::set_permissions(path, fs::Permissions::from_mode(mode))
                .map_err(|e| format!("無法設定 {} 的權限：{e}", path.display()))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// 建立只有擁有者可讀寫的檔案
pub fn write_private(path: &Path, content: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| format!("無法寫入 {}：{e}", path.display()))?;
    file.write_all(content).map_err(|e| format!("無法寫入 {}：{e}", path.display()))?;
    tighten(path, 0o600)
}

impl Store {
    /// 開啟資料目錄下的本地儲存檔，並套用尚未執行的遷移
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir).map_err(|e| format!("無法建立資料目錄 {}：{e}", data_dir.display()))?;
        tighten(data_dir, 0o700)?;

        let path = data_dir.join("pgmote.db");
        if !path.exists() {
            write_private(&path, b"")?;
        }
        let mut conn = Connection::open(&path).map_err(|e| format!("無法開啟 {}：{e}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
        conn.pragma_update(None, "foreign_keys", "ON").map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(5000)).map_err(|e| e.to_string())?;

        Self::migrate(&mut conn).map_err(|e| format!("本地儲存的結構升級失敗：{e}"))?;

        for name in ["pgmote.db", "pgmote.db-wal", "pgmote.db-shm"] {
            let file = data_dir.join(name);
            if file.exists() {
                tighten(&file, 0o600)?;
            }
        }

        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
        let version = conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? as usize;
        if version >= MIGRATIONS.len() {
            return Ok(());
        }
        let tx = conn.transaction()?;
        for sql in &MIGRATIONS[version..] {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
        tx.commit()
    }

    /// 在阻塞執行緒池上執行一段存取
    pub async fn call<T, F>(&self, work: F) -> rusqlite::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            work(&mut guard)
        })
        .await
        .expect("本地儲存的工作不應中止")
    }

    /// 同步執行一段存取，只給啟動階段與指令使用
    pub fn call_blocking<T>(&self, work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let mut guard = self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work(&mut guard)
    }
}
