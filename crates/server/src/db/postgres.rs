//! 改存 PostgreSQL：一條連線、一個諮詢鎖，斷線後由下一個請求重連

use std::{
    cell::Cell,
    future::Future,
    io,
    sync::OnceLock,
    time::{Duration, Instant},
};

use pgmote_core::{
    connect::{self, ConnParams, SslMode},
    tokio_postgres::{
        self, Client,
        types::{ToSql, Type},
    },
};
use tokio::runtime::{Builder, Runtime};

use super::{Backend, Connection, Error, Result, Row, Value};
use crate::{config::storage::Storage, crypto};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(15);
/// 連續失敗時兩次嘗試的間隔
const RETRY: Duration = Duration::from_secs(2);
/// 同一個資料庫只讓一個 pgMote 使用；「pgMote」的位元組
const LOCK: i64 = 0x7067_4d6f_7465;
/// 依序套用的結構遷移，序號存在 `store_state`
const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];

/// 呼叫端都在同步的執行緒，連線由這個執行環境驅動
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let built = Builder::new_multi_thread().worker_threads(1).thread_name("store").enable_all().build();
        built.expect("無法建立設定資料庫的執行環境")
    })
}

pub struct Postgres {
    params: ConnParams,
    /// 這次啟動的代號；重連時不同，代表中間換過別人
    holder: String,
    client: Option<Client>,
    broken: Cell<bool>,
    failed_at: Option<Instant>,
}

/// 連線、建立或升級結構
pub fn open(storage: &Storage) -> std::result::Result<Connection, String> {
    let text = |(name, value): (&str, &str)| (name.to_owned(), value.to_owned());
    let settings = [
        ("search_path", "pgmote, pg_temp"),
        ("statement_timeout", "15s"),
        // 斷線時讓伺服器早點放掉鎖
        ("tcp_keepalives_idle", "30"),
        ("tcp_keepalives_interval", "10"),
        ("tcp_keepalives_count", "3"),
    ];
    let params = ConnParams {
        host: storage.host.clone(),
        port: storage.port,
        database: storage.database.clone(),
        username: storage.username.clone(),
        password: storage.password.as_ref().map(|secret| secret.expose().to_owned().into()),
        ssl_mode: if storage.tls { SslMode::VerifyFull } else { SslMode::Disable },
        root_cert: storage.ca.clone(),
        client_cert: None,
        client_key: None,
        connect_timeout: Some(CONNECT_TIMEOUT),
        settings: settings.map(text).to_vec(),
        role: None,
        on_connect_sql: None,
        dialer: None,
    };
    let client = Some(runtime().block_on(connect(&params))?);
    let holder = crypto::b64url(&crypto::random_bytes::<16>());
    let postgres = Postgres { params, holder: holder.clone(), client, broken: Cell::new(false), failed_at: None };
    let mut conn = Connection(Backend::Postgres(Box::new(postgres)));
    upgrade(&mut conn)?;
    conn.execute("UPDATE store_state SET holder = ?1", [holder]).map_err(|e| e.to_string())?;
    Ok(conn)
}

async fn connect(params: &ConnParams) -> std::result::Result<Client, String> {
    let client = connect::connect(params).await.map_err(|failure| failure.message)?.client;
    let locked = client.query_one("SELECT pg_catalog.pg_try_advisory_lock($1)", &[&LOCK]).await;
    match locked.map(|row| row.get(0)) {
        Ok(true) => Ok(client),
        Ok(false) => Err("已經有另一個 pgMote 在用這個資料庫".into()),
        Err(error) => Err(describe(&error)),
    }
}

/// 中間換過別的 pgMote 時不能接著用：記憶體裡的登入狀態可能已經過期
async fn reconnect(params: &ConnParams, holder: &str) -> std::result::Result<Client, String> {
    let client = connect(params).await?;
    let last = client.query_one("SELECT holder FROM store_state", &[]).await.map_err(|e| describe(&e))?;
    if last.get::<_, Option<&str>>(0) == Some(holder) {
        Ok(client)
    } else {
        Err("斷線期間有另一個 pgMote 用過這個資料庫，請重新啟動這一個".into())
    }
}

fn upgrade(conn: &mut Connection) -> std::result::Result<(), String> {
    let failed = |error: Error| error.to_string();
    let tx = conn.transaction().map_err(failed)?;
    let encoding: String =
        tx.query_row("SELECT current_setting('server_encoding')", [], |row| row.get(0)).map_err(failed)?;
    if encoding != "UTF8" {
        return Err(format!("資料庫的編碼是 {encoding}，必須是 UTF8"));
    }
    let owned = "SELECT pg_get_userbyid(nspowner) = current_user FROM pg_namespace WHERE nspname = 'pgmote'";
    match tx.query_map::<bool, Vec<_>>(owned, [], |row| row.get(0)).map_err(failed)?.first() {
        None => tx.batch("CREATE SCHEMA pgmote").map_err(failed)?,
        Some(true) => {}
        Some(false) => return Err("pgmote 結構描述的擁有者是別的角色，請改用那個角色連線，或換一個資料庫".into()),
    }
    tx.batch("CREATE TABLE IF NOT EXISTS store_state (version BIGINT NOT NULL, holder TEXT)").map_err(failed)?;
    let version = tx.query_row("SELECT COALESCE(max(version), 0) FROM store_state", [], |row| row.get::<i64>(0));
    let version = version.map_err(failed)? as usize;
    let pending = MIGRATIONS.get(version..).ok_or("資料由較新版本的 pgMote 建立，請更新 pgMote")?;
    if pending.is_empty() {
        return Ok(());
    }
    for sql in pending {
        tx.batch(sql).map_err(failed)?;
    }
    tx.execute("DELETE FROM store_state", []).map_err(failed)?;
    tx.execute("INSERT INTO store_state (version) VALUES (?1)", [MIGRATIONS.len() as i64]).map_err(failed)?;
    tx.commit().map_err(failed)
}

fn describe(error: &tokio_postgres::Error) -> String {
    match error.as_db_error() {
        Some(db) => format!("{}（{}）", db.message(), db.code().code()),
        None => error.to_string(),
    }
}

/// 連線已經不能再用，不是單一語句的問題
fn is_fatal(error: &tokio_postgres::Error) -> bool {
    match error.as_db_error() {
        Some(db) => db.code().code().starts_with("57P") || matches!(db.severity(), "FATAL" | "PANIC"),
        None => error.is_closed() || std::error::Error::source(error).is_some_and(|source| source.is::<io::Error>()),
    }
}

impl Postgres {
    /// 斷線時重新連線並重新拿鎖
    pub fn ready(&mut self) -> Result<()> {
        if !self.broken.get() && self.client.as_ref().is_some_and(|client| !client.is_closed()) {
            return Ok(());
        }
        // 先放掉舊的連線，鎖才拿得回來
        self.client = None;
        if self.failed_at.is_some_and(|at| at.elapsed() < RETRY) {
            return Err(Error::Unavailable("剛剛連線失敗，稍後再試".into()));
        }
        match runtime().block_on(reconnect(&self.params, &self.holder)) {
            Ok(client) => {
                println!("已重新連上設定資料庫");
                self.client = Some(client);
                self.broken.set(false);
                self.failed_at = None;
                Ok(())
            }
            Err(message) => {
                eprintln!("連不到設定資料庫：{message}");
                self.failed_at = Some(Instant::now());
                Err(Error::Unavailable(message))
            }
        }
    }

    fn run<'c, T, F>(&'c self, work: impl FnOnce(&'c Client) -> F) -> Result<T>
    where
        F: Future<Output = std::result::Result<T, tokio_postgres::Error>>,
    {
        let client = self.client.as_ref().filter(|_| !self.broken.get());
        let client = client.ok_or_else(|| Error::Unavailable("連線已經中斷".into()))?;
        match runtime().block_on(async { tokio::time::timeout(STATEMENT_TIMEOUT, work(client)).await }) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) if is_fatal(&error) => {
                self.broken.set(true);
                Err(Error::Unavailable(describe(&error)))
            }
            Ok(Err(error)) => {
                let message = describe(&error);
                let constraint = error.code().is_some_and(|code| code.code().starts_with("23"));
                Err(if constraint { Error::Constraint(message) } else { Error::Other(message) })
            }
            Err(_) => {
                self.broken.set(true);
                Err(Error::Unavailable("資料庫沒有在時限內回應".into()))
            }
        }
    }

    pub fn execute(&self, sql: &str, values: &[Value]) -> Result<usize> {
        let (sql, params) = (numbered(sql), bind(values));
        self.run(|client| async move { client.execute_typed(&sql, &borrow(&params)).await }).map(|count| count as usize)
    }

    pub fn query(&self, sql: &str, values: &[Value]) -> Result<Vec<Row>> {
        let (sql, params) = (numbered(sql), bind(values));
        let rows = self.run(|client| async move { client.query_typed(&sql, &borrow(&params)).await })?;
        rows.iter().map(read).collect()
    }

    /// 失敗時不知道交易停在哪裡，整條連線作廢
    pub fn batch(&self, sql: &str) -> Result<()> {
        self.run(|client| client.batch_execute(sql)).inspect_err(|_| self.broken.set(true))
    }
}

/// 參數寫法從 `?1` 換成 `$1`
fn numbered(sql: &str) -> String {
    sql.replace('?', "$")
}

type Bound = (Box<dyn ToSql + Sync + Send>, Type);

fn bind(values: &[Value]) -> Vec<Bound> {
    let bound = |value: &Value| -> Bound {
        match value {
            // 型別由用到的欄位決定，所以語句裡不能拿它判斷 IS NULL
            Value::Null => (Box::new(None::<String>), Type::UNKNOWN),
            Value::Int(number) => (Box::new(*number), Type::INT8),
            // PostgreSQL 的文字存不了 NUL
            Value::Text(text) => (Box::new(text.replace('\0', "\u{FFFD}")), Type::TEXT),
            Value::Blob(bytes) => (Box::new(bytes.clone()), Type::BYTEA),
        }
    };
    values.iter().map(bound).collect()
}

fn borrow(params: &[Bound]) -> Vec<(&(dyn ToSql + Sync), Type)> {
    params.iter().map(|(value, kind)| (&**value as &(dyn ToSql + Sync), kind.clone())).collect()
}

fn read(row: &tokio_postgres::Row) -> Result<Row> {
    let value = |at: usize| {
        let kind = row.columns()[at].type_();
        let value = match *kind {
            Type::BOOL => row.try_get::<_, Option<bool>>(at).map(|value| value.map(|yes| Value::Int(yes.into()))),
            Type::INT8 => row.try_get::<_, Option<i64>>(at).map(|value| value.map(Value::Int)),
            Type::BYTEA => row.try_get::<_, Option<Vec<u8>>>(at).map(|value| value.map(Value::Blob)),
            _ => row.try_get::<_, Option<String>>(at).map(|value| value.map(Value::Text)),
        };
        value.map(|value| value.unwrap_or(Value::Null)).map_err(|error| Error::Other(error.to_string()))
    };
    (0..row.len()).map(value).collect::<Result<_>>().map(Row)
}
