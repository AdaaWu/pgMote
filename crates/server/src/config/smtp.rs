//! 寄信的設定

use serde::Deserialize;

use super::{
    is_local,
    login::{Secret, certificate, optional, required, secret},
};
use crate::mail;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Starttls,
    Tls,
    None,
}

#[derive(Debug, Clone)]
pub struct Smtp {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub login: Option<(String, Secret)>,
    pub from: String,
    pub ca: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RawSmtp {
    host: String,
    port: Option<u16>,
    security: Security,
    username: String,
    password_file: String,
    from: String,
    ca_file: String,
}

impl Default for RawSmtp {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: None,
            security: Security::Starttls,
            username: String::new(),
            password_file: String::new(),
            from: String::new(),
            ca_file: String::new(),
        }
    }
}

impl RawSmtp {
    /// 沒填 host 表示不寄信
    pub fn check(self) -> Result<Option<Smtp>, String> {
        let Some(host) = optional(&self.host) else { return Ok(None) };
        if host.contains(['/', ' ', '@']) {
            return Err("smtp.host 只填主機名稱，埠號填在 smtp.port".into());
        }
        if self.security == Security::None && !is_local(host) {
            return Err("smtp.security 只有本機位址可以設為 none，驗證碼才不會用明文送出去".into());
        }
        let from = required("smtp.from", &self.from)?;
        if !mail::valid_address(&from) {
            return Err(format!("smtp.from 不是合法的信箱：{from:?}"));
        }
        let password = optional(&self.password_file).map(|path| secret("smtp.password_file", path)).transpose()?;
        let login = match (optional(&self.username), password) {
            (Some(username), Some(password)) => Some((username.to_owned(), password)),
            (None, None) => None,
            _ => return Err("smtp.username 與 smtp.password_file 要一起填，或一起空白".into()),
        };
        Ok(Some(Smtp {
            host: host.to_owned(),
            port: self.port.unwrap_or(match self.security {
                Security::Starttls => 587,
                Security::Tls => 465,
                Security::None => 25,
            }),
            security: self.security,
            login,
            from,
            ca: certificate("smtp.ca_file", &self.ca_file)?,
        }))
    }
}
