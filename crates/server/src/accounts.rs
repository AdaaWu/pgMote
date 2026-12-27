//! 帳號與角色的資料存取：讀取帳號、算出權限、清除已存密文

use pgmote_shared::{AuthSource, CurrentUser, Permission};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::clock;

/// 首次設定與 reset-admin 使用的帳號名稱
pub const ADMIN: &str = "admin";

const DEVELOPER: [Permission; 7] = [
    Permission::ConnectionsManage,
    Permission::ConnectionsShare,
    Permission::Backup,
    Permission::Files,
    Permission::Terminal,
    Permission::Debugger,
    Permission::Ai,
];

/// 驗證登入需要的帳號資料
pub struct Account {
    pub user: CurrentUser,
    pub disabled: bool,
    pub password_hash: Option<String>,
    pub kdf_salt: Option<Vec<u8>>,
    pub wrapped_dek: Option<Vec<u8>>,
    /// 啟用了兩階段驗證
    pub mfa: bool,
    /// 外部來源的固定識別
    pub external_id: Option<String>,
    /// 登入過
    pub seen: bool,
}

/// 帳號的來源；資料表的限制已經保證是認得的值
pub fn read_source(row: &Row<'_>, column: usize) -> rusqlite::Result<AuthSource> {
    Ok(AuthSource::from_key(&row.get::<_, String>(column)?).unwrap_or(AuthSource::Local))
}

/// 角色的權限；內建角色由程式決定，自訂角色讀儲存的清單
pub fn permissions_of(builtin: Option<&str>, stored: &str) -> Vec<Permission> {
    match builtin {
        Some("admin") => Permission::ALL.to_vec(),
        Some("developer") => DEVELOPER.to_vec(),
        Some(_) => Vec::new(),
        None => serde_json::from_str(stored).unwrap_or_default(),
    }
}

const COLUMNS: &str = "u.id, u.username, u.display_name, r.name, r.builtin, r.permissions, u.must_change_password,
    u.disabled, u.password_hash, u.kdf_salt, u.wrapped_dek,
    EXISTS (SELECT 1 FROM user_mfa m WHERE m.user_id = u.id), u.source, u.external_id, u.last_login_at IS NOT NULL
    FROM users u JOIN roles r ON r.id = u.role_id";

fn read(row: &Row<'_>) -> rusqlite::Result<Account> {
    let builtin: Option<String> = row.get(4)?;
    Ok(Account {
        user: CurrentUser {
            id: row.get(0)?,
            username: row.get(1)?,
            display_name: row.get(2)?,
            role_name: row.get(3)?,
            permissions: permissions_of(builtin.as_deref(), &row.get::<_, String>(5)?),
            must_change_password: row.get(6)?,
            source: read_source(row, 12)?,
            mfa_setup_required: false,
        },
        disabled: row.get(7)?,
        password_hash: row.get(8)?,
        kdf_salt: row.get(9)?,
        wrapped_dek: row.get(10)?,
        mfa: row.get(11)?,
        external_id: row.get(13)?,
        seen: row.get(14)?,
    })
}

pub fn by_name(conn: &Connection, username: &str) -> rusqlite::Result<Option<Account>> {
    conn.query_row(&format!("SELECT {COLUMNS} WHERE u.username = ?1"), [username], read).optional()
}

pub fn by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<Account>> {
    conn.query_row(&format!("SELECT {COLUMNS} WHERE u.id = ?1"), [id], read).optional()
}

/// admin 還沒有密碼：剛安裝，或以指令重設過
pub fn needs_setup(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1 AND password_hash IS NULL)",
        [ADMIN],
        |row| row.get(0),
    )
}

/// 還有沒有帳號能解開資料金鑰
pub fn vault_exists(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE wrapped_dek IS NOT NULL)", [], |row| row.get(0))
}

/// 資料金鑰已經找不回來時，清掉所有用它加密的內容
pub fn clear_secrets(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE connections
         SET password_mode = CASE password_mode WHEN 'stored' THEN 'prompt' ELSE password_mode END,
             password_enc = NULL,
             ssl_client_cert = CASE WHEN ssl_client_key_enc IS NULL THEN ssl_client_cert END,
             ssl_client_key_enc = NULL",
        [],
    )?;
    conn.execute("UPDATE shared_credentials SET password_enc = NULL", [])?;
    // 留下 SSH 設定只清憑證；整筆刪掉的話，走通道的連線會改成直接連
    conn.execute("UPDATE ssh_profiles SET secret_enc = x''", [])?;
    conn.execute("UPDATE ai_settings SET key_enc = NULL", [])?;
    conn.execute("DELETE FROM cloud_accounts", [])?;
    conn.execute("DELETE FROM user_mfa WHERE method = 'totp'", [])?;
    conn.execute("DELETE FROM recovery_codes WHERE user_id NOT IN (SELECT user_id FROM user_mfa)", [])?;
    Ok(())
}

/// 清掉這個帳號的兩階段驗證
pub fn clear_mfa(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM user_mfa WHERE user_id = ?1", [id])?;
    conn.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [id])?;
    Ok(())
}

/// 首次設定的管理員；已經改名或刪除時用編號最小的管理員
pub fn admin_id(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT u.id FROM users u JOIN roles r ON r.id = u.role_id WHERE u.username = ?1 OR r.builtin = 'admin'
         ORDER BY u.username = ?1 DESC, u.id LIMIT 1",
        [ADMIN],
        |row| row.get(0),
    )
}

pub fn by_external_id(conn: &Connection, source: AuthSource, id: &str) -> rusqlite::Result<Option<Account>> {
    let sql = format!("SELECT {COLUMNS} WHERE u.source = ?1 AND u.external_id = ?2");
    conn.query_row(&sql, [source.key(), id], read).optional()
}

/// 清掉 admin 的密碼並恢復成啟用中的管理員，帳號不在就重建；回傳是否一併清除了已存密文
/// 有金鑰檔時密文還解得開，全部保留
pub fn reset_admin(conn: &Connection, key_file: bool) -> rusqlite::Result<bool> {
    let now = clock::now();
    conn.execute(
        "INSERT INTO users (username, display_name, role_id, created_at, password_changed_at)
         SELECT ?1, ?1, id, ?2, ?2 FROM roles WHERE builtin = 'admin'
         ON CONFLICT (username) DO NOTHING",
        params![ADMIN, now],
    )?;
    conn.execute(
        "UPDATE users
         SET password_hash = NULL, kdf_salt = NULL, wrapped_dek = NULL, disabled = 0, must_change_password = 0,
             role_id = (SELECT id FROM roles WHERE builtin = 'admin')
         WHERE username = ?1",
        [ADMIN],
    )?;
    let id = conn.query_row("SELECT id FROM users WHERE username = ?1", [ADMIN], |row| row.get(0))?;
    clear_mfa(conn, id)?;
    let cleared = !key_file && !vault_exists(conn)?;
    if cleared {
        clear_secrets(conn)?;
    }
    Ok(cleared)
}
