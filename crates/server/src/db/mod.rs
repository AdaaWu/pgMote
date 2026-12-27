//! 存取本地儲存的介面；同一套語句可以在 SQLite 與 PostgreSQL 執行

use std::{fmt, ops::Deref};

pub mod postgres;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    NoRows,
    /// 違反唯一、外鍵或檢查限制
    Constraint(String),
    /// 連不到存放設定的 PostgreSQL
    Unavailable(String),
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRows => f.write_str("查不到資料"),
            Self::Unavailable(message) => write!(f, "連不到設定資料庫：{message}"),
            Self::Constraint(message) | Self::Other(message) => f.write_str(message),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => Self::Constraint(error.to_string()),
            _ => Self::Other(error.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Int(i64),
    Text(String),
    Blob(Vec<u8>),
}

impl rusqlite::ToSql for Value {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, ValueRef};

        Ok(ToSqlOutput::Borrowed(match self {
            Self::Null => ValueRef::Null,
            Self::Int(number) => ValueRef::Integer(*number),
            Self::Text(text) => ValueRef::Text(text.as_bytes()),
            Self::Blob(bytes) => ValueRef::Blob(bytes),
        }))
    }
}

/// 可以當參數的型別
pub trait Param {
    fn value(&self) -> Value;
}

macro_rules! int_param {
    ($($kind:ty),*) => {$(
        impl Param for $kind {
            fn value(&self) -> Value {
                Value::Int(i64::from(*self))
            }
        }
    )*};
}
int_param!(i64, i32, u32, u16, bool);

impl Param for str {
    fn value(&self) -> Value {
        Value::Text(self.to_owned())
    }
}

impl Param for String {
    fn value(&self) -> Value {
        Value::Text(self.clone())
    }
}

impl Param for Vec<u8> {
    fn value(&self) -> Value {
        Value::Blob(self.clone())
    }
}

impl<const N: usize> Param for [u8; N] {
    fn value(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}

impl<T: Param> Param for Option<T> {
    fn value(&self) -> Value {
        self.as_ref().map_or(Value::Null, Param::value)
    }
}

impl<T: Param + ?Sized> Param for &T {
    fn value(&self) -> Value {
        (**self).value()
    }
}

/// 一個語句的全部參數
pub trait Params {
    fn values(self) -> Vec<Value>;
}

impl Params for &[&dyn Param] {
    fn values(self) -> Vec<Value> {
        self.iter().map(|param| param.value()).collect()
    }
}

impl Params for [&dyn Param; 0] {
    fn values(self) -> Vec<Value> {
        Vec::new()
    }
}

macro_rules! array_params {
    ($($count:literal),*) => {$(
        impl<T: Param> Params for [T; $count] {
            fn values(self) -> Vec<Value> {
                self.iter().map(Param::value).collect()
            }
        }
    )*};
}
array_params!(1, 2, 3);

macro_rules! params {
    ($($param:expr),* $(,)?) => {
        &[$(&$param as &dyn $crate::db::Param),*] as &[&dyn $crate::db::Param]
    };
}
pub(crate) use params;

/// 可以從欄位讀出的型別
pub trait Column: Sized {
    fn read(value: &Value) -> Option<Self>;
}

macro_rules! int_column {
    ($($kind:ty),*) => {$(
        impl Column for $kind {
            fn read(value: &Value) -> Option<Self> {
                match value {
                    Value::Int(number) => (*number).try_into().ok(),
                    _ => None,
                }
            }
        }
    )*};
}
int_column!(i64, i32, u32, u16);

impl Column for bool {
    fn read(value: &Value) -> Option<Self> {
        i64::read(value).map(|number| number != 0)
    }
}

impl Column for String {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Text(text) => Some(text.clone()),
            _ => None,
        }
    }
}

impl Column for Vec<u8> {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Blob(bytes) => Some(bytes.clone()),
            _ => None,
        }
    }
}

impl<T: Column> Column for Option<T> {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            _ => T::read(value).map(Some),
        }
    }
}

pub struct Row(Vec<Value>);

/// 整列原樣寫進另一張表
impl Params for &Row {
    fn values(self) -> Vec<Value> {
        self.0.clone()
    }
}

impl Row {
    pub fn get<T: Column>(&self, column: usize) -> Result<T> {
        let value = self.0.get(column).ok_or_else(|| Error::Other(format!("沒有第 {column} 欄")))?;
        T::read(value).ok_or_else(|| Error::Other(format!("第 {column} 欄的型別不符")))
    }
}

/// 查不到資料時當作沒有值
pub trait Optional<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> Optional<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

enum Backend {
    Sqlite(rusqlite::Connection),
    Postgres(Box<postgres::Postgres>),
}

pub struct Connection(Backend);

impl Connection {
    pub fn sqlite(conn: rusqlite::Connection) -> Self {
        Self(Backend::Sqlite(conn))
    }

    /// 使用前確認連線可用，斷線時重連
    pub fn ready(&mut self) -> Result<()> {
        match &mut self.0 {
            Backend::Sqlite(_) => Ok(()),
            Backend::Postgres(conn) => conn.ready(),
        }
    }

    /// 回傳異動的列數
    pub fn execute(&self, sql: &str, params: impl Params) -> Result<usize> {
        let values = params.values();
        match &self.0 {
            Backend::Sqlite(conn) => Ok(conn.execute(sql, rusqlite::params_from_iter(values))?),
            Backend::Postgres(conn) => conn.execute(sql, &values),
        }
    }

    pub fn query(&self, sql: &str, params: impl Params) -> Result<Vec<Row>> {
        let values = params.values();
        match &self.0 {
            Backend::Sqlite(conn) => query_sqlite(conn, sql, values),
            Backend::Postgres(conn) => conn.query(sql, &values),
        }
    }

    /// 每一列交給 `read` 轉換
    pub fn query_map<T, C: FromIterator<T>>(
        &self,
        sql: &str,
        params: impl Params,
        read: impl FnMut(&Row) -> Result<T>,
    ) -> Result<C> {
        self.query(sql, params)?.iter().map(read).collect()
    }

    /// 只取第一列；沒有時回傳 `NoRows`
    pub fn query_row<T>(&self, sql: &str, params: impl Params, read: impl FnOnce(&Row) -> Result<T>) -> Result<T> {
        self.query(sql, params)?.first().ok_or(Error::NoRows).and_then(read)
    }

    fn batch(&self, sql: &str) -> Result<()> {
        match &self.0 {
            Backend::Sqlite(conn) => Ok(conn.execute_batch(sql)?),
            Backend::Postgres(conn) => conn.batch(sql),
        }
    }

    pub fn transaction(&mut self) -> Result<Transaction<'_>> {
        self.batch("BEGIN")?;
        Ok(Transaction { conn: self, open: true })
    }
}

fn query_sqlite(conn: &rusqlite::Connection, sql: &str, values: Vec<Value>) -> Result<Vec<Row>> {
    let mut statement = conn.prepare(sql)?;
    let width = statement.column_count();
    let mut rows = statement.query(rusqlite::params_from_iter(values))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(Row((0..width).map(|at| read_sqlite(row, at)).collect::<Result<_>>()?));
    }
    Ok(found)
}

fn read_sqlite(row: &rusqlite::Row<'_>, at: usize) -> Result<Value> {
    use rusqlite::types::ValueRef;

    Ok(match row.get_ref(at)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => Value::Int(number),
        ValueRef::Text(text) => Value::Text(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
        ValueRef::Real(_) => return Err(Error::Other(format!("第 {at} 欄是小數，本地儲存不使用這種型別"))),
    })
}

/// 沒有提交就結束時自動復原
pub struct Transaction<'c> {
    conn: &'c Connection,
    open: bool,
}

impl Transaction<'_> {
    pub fn commit(mut self) -> Result<()> {
        self.conn.batch("COMMIT")?;
        self.open = false;
        Ok(())
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.open {
            let _ = self.conn.batch("ROLLBACK");
        }
    }
}
