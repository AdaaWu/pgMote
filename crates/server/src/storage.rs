//! 本地儲存：SQLite 的開檔、權限、遷移，或改用設定檔指定的 PostgreSQL

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

use rusqlite::Connection as Sqlite;

use crate::{
    accounts, clock,
    config::{Config, storage::Storage},
    db::{self, Connection, postgres},
};

pub const FILE: &str = "pgmote.db";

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
    // 單一管理員改成多個帳號；既有資料都歸給 admin，還沒設定過就先放一筆沒有密碼的
    "
CREATE TABLE roles (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    builtin TEXT UNIQUE CHECK (builtin IN ('admin', 'developer', 'member')),
    permissions TEXT NOT NULL DEFAULT '[]'
);
INSERT INTO roles (id, name, builtin) VALUES (1, '管理員', 'admin'), (2, '開發者', 'developer'), (3, '一般使用者', 'member');

CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL COLLATE NOCASE UNIQUE,
    display_name TEXT NOT NULL,
    role_id INTEGER NOT NULL REFERENCES roles (id),
    disabled INTEGER NOT NULL DEFAULT 0,
    must_change_password INTEGER NOT NULL DEFAULT 0,
    password_hash TEXT,
    kdf_salt BLOB,
    wrapped_dek BLOB,
    created_at TEXT NOT NULL,
    password_changed_at TEXT NOT NULL,
    last_login_at TEXT
);
INSERT INTO users (id, username, display_name, role_id, password_hash, kdf_salt, wrapped_dek, created_at, password_changed_at)
SELECT 1, 'admin', 'admin', 1, password_hash, kdf_salt, wrapped_dek, created_at, password_changed_at FROM admin;
INSERT INTO users (id, username, display_name, role_id, created_at, password_changed_at)
SELECT 1, 'admin', 'admin', 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
WHERE NOT EXISTS (SELECT 1 FROM users);
DROP TABLE admin;

CREATE TABLE connections_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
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
    updated_at TEXT NOT NULL,
    service_file TEXT,
    service_name TEXT,
    connect_timeout INTEGER,
    role TEXT,
    params TEXT,
    UNIQUE (owner_user_id, name)
);
INSERT INTO connections_new
SELECT id, 1, name, host, port, database, username, password_mode, password_enc, passfile_path, ssl_mode, ssl_root_cert,
    ssl_client_cert, ssl_client_key_enc, created_at, updated_at, service_file, service_name, connect_timeout, role, params
FROM connections;
-- 密文綁定連線編號，用過的編號不可以再發出去
DELETE FROM sqlite_sequence WHERE name = 'connections_new';
INSERT INTO sqlite_sequence (name, seq) SELECT 'connections_new', seq FROM sqlite_sequence WHERE name = 'connections';
DROP TABLE connections;
ALTER TABLE connections_new RENAME TO connections;

CREATE TABLE preferences_new (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (user_id, key)
);
INSERT INTO preferences_new SELECT 1, key, value FROM preferences;
DROP TABLE preferences;
ALTER TABLE preferences_new RENAME TO preferences;

CREATE TABLE query_history_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    executed_at TEXT NOT NULL,
    connection_name TEXT NOT NULL,
    database TEXT NOT NULL,
    sql TEXT NOT NULL,
    ok INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL
);
INSERT INTO query_history_new SELECT id, 1, executed_at, connection_name, database, sql, ok, elapsed_ms FROM query_history;
DROP TABLE query_history;
ALTER TABLE query_history_new RENAME TO query_history;
CREATE INDEX query_history_user_id ON query_history (user_id, id);

CREATE TABLE snippets_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    sql TEXT NOT NULL,
    shortcut TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (user_id, shortcut)
);
INSERT INTO snippets_new SELECT id, 1, name, sql, shortcut, created_at, updated_at FROM snippets;
DROP TABLE snippets;
ALTER TABLE snippets_new RENAME TO snippets;

ALTER TABLE audit_log ADD COLUMN username TEXT;
",
    // 分組、標籤、顏色、連線時執行的語句，以及把連線共用給帳號或角色
    "
CREATE TABLE connection_groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    UNIQUE (user_id, name)
);
ALTER TABLE connections ADD COLUMN group_id INTEGER REFERENCES connection_groups (id) ON DELETE SET NULL;
ALTER TABLE connections ADD COLUMN tags TEXT;
ALTER TABLE connections ADD COLUMN color TEXT;
ALTER TABLE connections ADD COLUMN on_connect_sql TEXT;

CREATE TABLE connection_shares (
    connection_id INTEGER NOT NULL REFERENCES connections (id) ON DELETE CASCADE,
    user_id INTEGER REFERENCES users (id) ON DELETE CASCADE,
    role_id INTEGER REFERENCES roles (id) ON DELETE CASCADE,
    CHECK ((user_id IS NULL) <> (role_id IS NULL)),
    UNIQUE (connection_id, user_id),
    UNIQUE (connection_id, role_id)
);
CREATE TABLE shared_credentials (
    connection_id INTEGER NOT NULL REFERENCES connections (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    username TEXT NOT NULL,
    password_enc BLOB,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (connection_id, user_id)
);
",
    // 兩階段驗證與備用碼
    "
CREATE TABLE user_mfa (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    method TEXT NOT NULL,
    secret_enc BLOB,
    last_step INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    PRIMARY KEY (user_id, method)
);
CREATE TABLE recovery_codes (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code_hash BLOB NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);
",
    // AI 設定，整台一份
    "
CREATE TABLE ai_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    model TEXT NOT NULL,
    key_enc BLOB
);
",
    // 雲端帳戶
    "
CREATE TABLE cloud_accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    name TEXT NOT NULL COLLATE NOCASE,
    identity TEXT NOT NULL,
    credentials_enc BLOB NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (user_id, name)
);
",
    // 外部登入的帳號
    "
ALTER TABLE users ADD COLUMN source TEXT NOT NULL DEFAULT 'local' CHECK (source IN ('local', 'oidc', 'ldap', 'proxy'));
ALTER TABLE users ADD COLUMN external_id TEXT;
CREATE UNIQUE INDEX users_external ON users (source, external_id);
",
];

/// 單一連線加互斥鎖，在阻塞執行緒池執行
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    remote: bool,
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

fn prepare_dir(data_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("無法建立資料目錄 {}：{e}", data_dir.display()))?;
    tighten(data_dir, 0o700)
}

/// 建好之後還沒有人用過
pub fn is_unused(conn: &Connection) -> db::Result<bool> {
    let logged = conn.query_row("SELECT EXISTS (SELECT 1 FROM audit_log)", [], |row| row.get::<bool>(0))?;
    Ok(!logged && accounts::needs_setup(conn)?)
}

/// 開啟資料目錄下的 SQLite 檔，並套用尚未執行的遷移
pub fn open_file(data_dir: &Path) -> Result<Connection, String> {
    prepare_dir(data_dir)?;
    let path = data_dir.join(FILE);
    if !path.exists() {
        write_private(&path, b"")?;
    }
    let mut conn = Sqlite::open(&path).map_err(|e| format!("無法開啟 {}：{e}", path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_millis(5000)).map_err(|e| e.to_string())?;

    // 升級會重建被參照的表，外鍵開著時會連帶刪掉子表的資料；交易裡不能切換，要先關
    conn.pragma_update(None, "foreign_keys", "OFF").map_err(|e| e.to_string())?;
    migrate(&mut conn, data_dir).map_err(|e| format!("本地儲存的結構升級失敗：{e}"))?;
    conn.pragma_update(None, "foreign_keys", "ON").map_err(|e| e.to_string())?;

    for name in [FILE, "pgmote.db-wal", "pgmote.db-shm"] {
        let file = data_dir.join(name);
        if file.exists() {
            tighten(&file, 0o600)?;
        }
    }

    Ok(Connection::sqlite(conn))
}

fn migrate(conn: &mut Sqlite, data_dir: &Path) -> Result<(), String> {
    let sql_error = |e: rusqlite::Error| e.to_string();
    let version =
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).map_err(sql_error)? as usize;
    if version >= MIGRATIONS.len() {
        return Ok(());
    }
    if version > 0 {
        back_up(conn, data_dir, version)?;
    }
    let tx = conn.transaction().map_err(sql_error)?;
    for sql in &MIGRATIONS[version..] {
        tx.execute_batch(sql).map_err(sql_error)?;
    }
    let broken = tx
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get::<_, i64>(0))
        .map_err(sql_error)?;
    if broken > 0 {
        return Err(format!("有 {broken} 筆資料的參照不完整，已放棄升級，原本的資料沒有變動"));
    }
    tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64).map_err(sql_error)?;
    tx.commit().map_err(sql_error)
}

/// 升級前先存一份完整的副本
fn back_up(conn: &Sqlite, data_dir: &Path, version: usize) -> Result<(), String> {
    let stamp = clock::now().chars().filter(char::is_ascii_digit).collect::<String>();
    let path = data_dir.join(format!("pgmote.db.bak-{version}-{stamp}"));
    write_private(&path, b"")?;
    let target = path.to_str().ok_or("資料目錄的路徑不是 UTF-8，無法備份")?;
    conn.execute("VACUUM INTO ?1", [target]).map_err(|e| format!("無法備份到 {}：{e}", path.display()))?;
    println!("本地儲存升級前已備份到 {}", path.display());
    Ok(())
}

/// 另開執行緒等待結果；非同步的執行環境裡不能直接等
fn wait<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| scope.spawn(work).join().expect("本地儲存的工作不應中止"))
}

fn open_postgres(storage: &Storage, data_dir: &Path) -> Result<Connection, String> {
    prepare_dir(data_dir)?;
    let conn = postgres::open(storage).map_err(|e| format!("無法使用 [storage] 指定的資料庫：{e}"))?;
    let old = data_dir.join(FILE);
    if old.exists() && is_unused(&conn).map_err(|e| e.to_string())? {
        return Err(format!(
            "資料目錄裡有舊的資料，[storage] 指定的資料庫還是空的。要沿用請先執行 pgmote copy-store；要重新開始請把 {} 移到別的地方",
            old.display()
        ));
    }
    Ok(conn)
}

impl Store {
    pub fn open(config: &Config) -> Result<Self, String> {
        let conn = match &config.storage {
            None => open_file(&config.data_dir)?,
            Some(storage) => wait(|| open_postgres(storage, &config.data_dir))?,
        };
        Ok(Self { conn: Arc::new(Mutex::new(conn)), remote: config.storage.is_some() })
    }

    /// 存放設定的資料庫連得上；本機檔案不必檢查
    pub async fn available(&self) -> db::Result<()> {
        if self.remote { self.call(|_| Ok(())).await } else { Ok(()) }
    }

    /// 在阻塞執行緒池上執行一段存取
    pub async fn call<T, F>(&self, work: F) -> db::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> db::Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.ready()?;
            work(&mut guard)
        })
        .await
        .expect("本地儲存的工作不應中止")
    }

    /// 同步執行一段存取，只給啟動階段與指令使用
    pub fn call_blocking<T: Send>(&self, work: impl FnOnce(&mut Connection) -> db::Result<T> + Send) -> db::Result<T> {
        wait(|| {
            let mut guard = self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.ready()?;
            work(&mut guard)
        })
    }
}
