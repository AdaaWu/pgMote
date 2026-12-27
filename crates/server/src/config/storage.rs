//! 把設定改存到 PostgreSQL 的設定

use serde::Deserialize;

use super::{
    is_local,
    login::{Secret, certificate, optional, required, secret},
};

#[derive(Debug, Clone)]
pub struct Storage {
    /// 主機名稱、IP，或以 `/` 開頭的 socket 目錄
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<Secret>,
    pub tls: bool,
    pub ca: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Tls {
    VerifyFull,
    Off,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RawStorage {
    host: String,
    port: u16,
    database: String,
    username: String,
    password_file: String,
    tls: Tls,
    ca_file: String,
}

impl Default for RawStorage {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 5432,
            database: "pgmote".into(),
            username: "pgmote".into(),
            password_file: String::new(),
            tls: Tls::VerifyFull,
            ca_file: String::new(),
        }
    }
}

impl RawStorage {
    /// 沒填 host 表示用資料目錄裡的 SQLite
    pub fn check(self) -> Result<Option<Storage>, String> {
        let Some(host) = optional(&self.host) else { return Ok(None) };
        let socket = host.starts_with('/');
        if !socket && host.contains(['/', ' ', '@']) {
            return Err("storage.host 只填主機名稱或 / 開頭的 socket 目錄，埠號填在 storage.port".into());
        }
        if self.tls == Tls::Off && !socket && !is_local(host) {
            return Err("storage.tls 只有本機位址可以設為 off，帳號與連線設定才不會用明文送出去".into());
        }
        Ok(Some(Storage {
            host: host.to_owned(),
            port: self.port,
            database: required("storage.database", &self.database)?,
            username: required("storage.username", &self.username)?,
            password: optional(&self.password_file).map(|path| secret("storage.password_file", path)).transpose()?,
            tls: self.tls == Tls::VerifyFull,
            ca: certificate("storage.ca_file", &self.ca_file)?,
        }))
    }
}
