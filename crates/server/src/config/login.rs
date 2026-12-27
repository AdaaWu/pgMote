//! 登入方式的設定：來源、角色對應、各個來源的連線資訊

use std::{fs, net::IpAddr, path::Path};

use axum::http::{HeaderName, Uri};
use pgmote_core::tls;
use pgmote_shared::AuthSource;
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{is_local, service_url};
use crate::ldap::Filter;

/// 誰都能申請帳號的身分提供者
const PUBLIC_ISSUERS: [&str; 5] = [
    "https://accounts.google.com",
    "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0",
    "https://gitlab.com",
    "https://appleid.apple.com",
    "https://slack.com",
];

/// 從檔案讀進來的祕密，除錯輸出不顯示內容
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRule {
    pub group: String,
    pub role: String,
}

#[derive(Debug, Clone)]
pub struct Login {
    pub require_mfa: bool,
    pub sources: Vec<AuthSource>,
    pub role_map: Vec<RoleRule>,
    pub default_role: Option<String>,
    /// 第一次用外部帳號登入，要等管理員啟用
    pub require_approval: bool,
    pub oidc: Option<Oidc>,
    pub ldap: Option<Ldap>,
    pub proxy: Option<Proxy>,
}

impl Login {
    pub fn enabled(&self, source: AuthSource) -> bool {
        self.sources.contains(&source)
    }

    /// 角色由群組決定，不能在帳號頁改
    pub fn role_locked(&self, source: AuthSource) -> bool {
        source != AuthSource::Local && !self.role_map.is_empty()
    }

    pub fn label(&self, source: AuthSource) -> &str {
        match source {
            AuthSource::Local => "",
            AuthSource::Oidc => self.oidc.as_ref().map_or("", |oidc| &oidc.label),
            AuthSource::Ldap => self.ldap.as_ref().map_or("", |ldap| &ldap.label),
            AuthSource::Proxy => self.proxy.as_ref().map_or("", |proxy| &proxy.label),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Oidc {
    label: String,
    /// 原樣保留，要和身分提供者回報的完全相同
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub redirect_url: String,
    pub scope: String,
    pub username_claim: String,
    pub groups_claim: String,
    pub allowed_domains: Vec<String>,
    pub ca: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Ldap {
    label: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub start_tls: bool,
    pub ca: Option<String>,
    pub bind_dn: String,
    pub bind_password: Option<Secret>,
    pub base_dn: String,
    pub user_filter: Filter,
    pub username_attribute: String,
    pub name_attribute: String,
    pub group_attribute: String,
    /// 伺服器沒有群組屬性時改用搜尋
    pub group_search: Option<(String, Filter)>,
}

#[derive(Debug, Clone)]
pub struct Proxy {
    label: String,
    trusted: Vec<Network>,
    pub secret: Secret,
    pub user_header: HeaderName,
    pub name_header: Option<HeaderName>,
    pub groups_header: Option<HeaderName>,
}

impl Proxy {
    pub fn trusts(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.trusted.iter().any(|network| network.contains(ip))
    }
}

#[derive(Debug, Clone, Copy)]
struct Network {
    address: IpAddr,
    prefix: u8,
}

impl Network {
    fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = match text.trim().split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse::<u8>().ok()?)),
            None => (text.trim(), None),
        };
        let address = address.parse::<IpAddr>().ok()?;
        let longest = if address.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(longest);
        // 0 等於誰都信任
        (1..=longest).contains(&prefix).then_some(Self { address, prefix })
    }

    fn contains(self, ip: IpAddr) -> bool {
        match (self.address, ip) {
            (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()) >> (32 - self.prefix) == 0,
            (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()) >> (128 - self.prefix) == 0,
            _ => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RawLogin {
    require_mfa: bool,
    sources: Vec<String>,
    role_map: Vec<RoleRule>,
    default_role: String,
    require_approval: bool,
    oidc: RawOidc,
    ldap: RawLdap,
    proxy: RawProxy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawOidc {
    label: String,
    issuer: String,
    client_id: String,
    client_secret_file: String,
    public_url: String,
    scopes: Vec<String>,
    username_claim: String,
    groups_claim: String,
    allowed_domains: Vec<String>,
    ca_file: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawLdap {
    label: String,
    url: String,
    start_tls: bool,
    ca_file: String,
    bind_dn: String,
    bind_password_file: String,
    base_dn: String,
    user_filter: String,
    username_attribute: String,
    name_attribute: String,
    group_attribute: String,
    group_base_dn: String,
    group_filter: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawProxy {
    label: String,
    trusted_proxies: Vec<String>,
    secret_file: String,
    user_header: String,
    name_header: String,
    groups_header: String,
}

impl Default for RawLogin {
    fn default() -> Self {
        Self {
            require_mfa: false,
            sources: vec!["local".into()],
            role_map: Vec::new(),
            default_role: String::new(),
            require_approval: false,
            oidc: RawOidc::default(),
            ldap: RawLdap::default(),
            proxy: RawProxy::default(),
        }
    }
}

impl Default for RawOidc {
    fn default() -> Self {
        Self {
            label: String::new(),
            issuer: String::new(),
            client_id: String::new(),
            client_secret_file: String::new(),
            public_url: String::new(),
            scopes: ["openid", "profile", "email"].map(String::from).to_vec(),
            username_claim: "preferred_username".into(),
            groups_claim: "groups".into(),
            allowed_domains: Vec::new(),
            ca_file: String::new(),
        }
    }
}

impl Default for RawLdap {
    fn default() -> Self {
        Self {
            label: String::new(),
            url: String::new(),
            start_tls: false,
            ca_file: String::new(),
            bind_dn: String::new(),
            bind_password_file: String::new(),
            base_dn: String::new(),
            user_filter: "(uid={username})".into(),
            username_attribute: "uid".into(),
            name_attribute: "cn".into(),
            group_attribute: "memberOf".into(),
            group_base_dn: String::new(),
            group_filter: "(member={dn})".into(),
        }
    }
}

impl Default for RawProxy {
    fn default() -> Self {
        Self {
            label: String::new(),
            trusted_proxies: vec!["127.0.0.1".into()],
            secret_file: String::new(),
            user_header: "X-Remote-User".into(),
            name_header: String::new(),
            groups_header: String::new(),
        }
    }
}

pub fn required(key: &str, value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() { Err(format!("{key} 不能空白")) } else { Ok(value.to_owned()) }
}

pub fn optional(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|value| !value.is_empty())
}

/// 讀祕密檔；其他人也讀得到時提醒
pub fn secret(key: &str, path: &str) -> Result<Secret, String> {
    let path = Path::new(path);
    let text = fs::read_to_string(path).map_err(|e| format!("{key} 讀不到 {}：{e}", path.display()))?;
    let text = Zeroizing::new(text);
    let value = text.trim();
    if value.is_empty() {
        return Err(format!("{key} 指定的檔案 {} 是空的", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0) {
            eprintln!("警告：{} 是祕密檔，但主機上的其他人也讀得到", path.display());
        }
    }
    Ok(Secret(Zeroizing::new(value.to_owned())))
}

pub fn certificate(key: &str, path: &str) -> Result<Option<String>, String> {
    let Some(path) = optional(path) else { return Ok(None) };
    let pem = fs::read_to_string(path).map_err(|e| format!("{key} 讀不到 {path}：{e}"))?;
    tls::parse_certs(&pem).map_err(|e| format!("{key}：{e}"))?;
    Ok(Some(pem))
}

fn header(key: &str, name: &str) -> Result<Option<HeaderName>, String> {
    optional(name)
        .map(|name| HeaderName::from_bytes(name.as_bytes()).map_err(|_| format!("{key} 不是合法的標頭名稱：{name:?}")))
        .transpose()
}

impl RawOidc {
    fn check(self, open_to_all: bool, host_allowed: impl Fn(&str) -> bool) -> Result<Oidc, String> {
        let issuer = required("auth.oidc.issuer", &self.issuer)?;
        let plain = service_url("auth.oidc.issuer", &issuer)?;
        let public_url = service_url("auth.oidc.public_url", &required("auth.oidc.public_url", &self.public_url)?)?;
        let uri = public_url.parse::<Uri>().map_err(|_| "auth.oidc.public_url 不是合法的網址")?;
        if !matches!(uri.path(), "" | "/") {
            return Err("auth.oidc.public_url 只填到主機與埠號，不含路徑".into());
        }
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
        if !host_allowed(host) {
            return Err(format!("auth.oidc.public_url 的主機名稱 {host} 要加進 allowed_hosts"));
        }
        let domains = self.allowed_domains.iter().map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase());
        let allowed_domains = domains.filter(|domain| !domain.is_empty()).collect::<Vec<_>>();
        if open_to_all && allowed_domains.is_empty() && PUBLIC_ISSUERS.contains(&plain.as_str()) {
            return Err(format!(
                "{plain} 誰都能申請帳號，設了 default_role 就要設 auth.oidc.allowed_domains，否則任何人都能登入"
            ));
        }
        let mut scopes = self.scopes.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
        if !scopes.contains(&"openid") {
            scopes.insert(0, "openid");
        }
        Ok(Oidc {
            label: self.label.trim().to_owned(),
            client_id: required("auth.oidc.client_id", &self.client_id)?,
            client_secret: optional(&self.client_secret_file)
                .map(|path| secret("auth.oidc.client_secret_file", path))
                .transpose()?,
            redirect_url: format!("{public_url}/api/auth/oidc/callback"),
            scope: scopes.join(" "),
            username_claim: required("auth.oidc.username_claim", &self.username_claim)?,
            groups_claim: self.groups_claim.trim().to_owned(),
            allowed_domains,
            ca: certificate("auth.oidc.ca_file", &self.ca_file)?,
            issuer,
        })
    }
}

impl RawLdap {
    fn check(self) -> Result<Ldap, String> {
        let url = required("auth.ldap.url", &self.url)?;
        let uri = url.parse::<Uri>().map_err(|_| format!("auth.ldap.url 不是合法的網址：{url:?}"))?;
        let tls = match uri.scheme_str() {
            Some("ldaps") => true,
            Some("ldap") => false,
            _ => return Err("auth.ldap.url 要用 ldaps:// 或 ldap:// 開頭".into()),
        };
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']).to_owned();
        if host.is_empty() || !matches!(uri.path(), "" | "/") {
            return Err("auth.ldap.url 只填到主機與埠號".into());
        }
        if tls && self.start_tls {
            return Err("auth.ldap.url 已經是 ldaps://，不用再開 start_tls".into());
        }
        if !tls && !self.start_tls && !is_local(&host) {
            return Err("LDAP 會送出密碼，要用 ldaps:// 或把 auth.ldap.start_tls 設為 true；只有本機位址例外".into());
        }
        let bind_password = optional(&self.bind_password_file)
            .map(|path| secret("auth.ldap.bind_password_file", path))
            .transpose()?;
        let bind_dn = self.bind_dn.trim().to_owned();
        if bind_dn.is_empty() != bind_password.is_none() {
            return Err("auth.ldap.bind_dn 與 bind_password_file 要一起填，或一起空白".into());
        }
        let user_filter = Filter::parse(&self.user_filter).map_err(|e| format!("auth.ldap.user_filter {e}"))?;
        if !user_filter.mentions("{username}") {
            return Err("auth.ldap.user_filter 要包含 {username}".into());
        }
        let group_search = match optional(&self.group_base_dn) {
            Some(base) => {
                let filter = Filter::parse(&self.group_filter).map_err(|e| format!("auth.ldap.group_filter {e}"))?;
                if !filter.mentions("{dn}") && !filter.mentions("{username}") {
                    return Err("auth.ldap.group_filter 要包含 {dn} 或 {username}".into());
                }
                Some((base.to_owned(), filter))
            }
            None => None,
        };
        Ok(Ldap {
            label: self.label.trim().to_owned(),
            port: uri.port_u16().unwrap_or(if tls { 636 } else { 389 }),
            host,
            tls,
            start_tls: self.start_tls,
            ca: certificate("auth.ldap.ca_file", &self.ca_file)?,
            bind_dn,
            bind_password,
            base_dn: required("auth.ldap.base_dn", &self.base_dn)?,
            user_filter,
            username_attribute: required("auth.ldap.username_attribute", &self.username_attribute)?,
            name_attribute: required("auth.ldap.name_attribute", &self.name_attribute)?,
            group_attribute: required("auth.ldap.group_attribute", &self.group_attribute)?,
            group_search,
        })
    }
}

impl RawProxy {
    fn check(self) -> Result<Proxy, String> {
        let trusted = self
            .trusted_proxies
            .iter()
            .map(|text| {
                Network::parse(text).ok_or(format!("auth.proxy.trusted_proxies 的 {text:?} 不是位址或網段"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if trusted.is_empty() {
            return Err("auth.proxy.trusted_proxies 至少要有一個位址".into());
        }
        let path = required("auth.proxy.secret_file", &self.secret_file)?;
        let secret = secret("auth.proxy.secret_file", &path)?;
        if secret.expose().len() < 32 {
            return Err("auth.proxy.secret_file 的內容至少要 32 個字元，可以用 openssl rand -hex 32 產生".into());
        }
        Ok(Proxy {
            label: self.label.trim().to_owned(),
            trusted,
            secret,
            user_header: header("auth.proxy.user_header", &self.user_header)?.ok_or("auth.proxy.user_header 不能空白")?,
            name_header: header("auth.proxy.name_header", &self.name_header)?,
            groups_header: header("auth.proxy.groups_header", &self.groups_header)?,
        })
    }
}

impl RawLogin {
    pub fn check(self, key_file: bool, host_allowed: impl Fn(&str) -> bool) -> Result<Login, String> {
        let mut sources = Vec::new();
        for name in &self.sources {
            let source = AuthSource::from_key(name)
                .ok_or(format!("auth.sources 的 {name:?} 不支援，可用 local、oidc、ldap、proxy"))?;
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        if sources.is_empty() {
            return Err("auth.sources 至少要有一種登入方式".into());
        }
        let default_role = optional(&self.default_role).map(str::to_owned);
        if sources.iter().any(|source| *source != AuthSource::Local) {
            if !key_file {
                return Err("外部帳號沒有 pgMote 密碼，解不開已存的連線密碼。請在 [security] 設 key_source = \"file\"，\
                            已經有資料的話再執行 pgmote export-key"
                    .into());
            }
            if self.role_map.is_empty() && default_role.is_none() {
                return Err("開了外部登入，要用 auth.role_map 或 auth.default_role 指定角色，否則沒有人登得進來".into());
            }
        }
        if self.role_map.iter().any(|rule| rule.group.trim().is_empty() || rule.role.trim().is_empty()) {
            return Err("auth.role_map 的 group 與 role 都要填".into());
        }

        let on = |source| sources.contains(&source);
        let oidc = on(AuthSource::Oidc).then(|| self.oidc.check(default_role.is_some(), host_allowed)).transpose()?;
        let ldap = on(AuthSource::Ldap).then(|| self.ldap.check()).transpose()?;
        let proxy = on(AuthSource::Proxy).then(|| self.proxy.check()).transpose()?;
        Ok(Login {
            require_mfa: self.require_mfa,
            sources,
            role_map: self.role_map,
            default_role,
            require_approval: self.require_approval,
            oidc,
            ldap,
            proxy,
        })
    }
}
