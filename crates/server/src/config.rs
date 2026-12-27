//! 設定載入與啟動前檢查

use std::{
    env, fs,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use serde::Deserialize;

pub mod login;
mod network;
pub mod smtp;
pub mod storage;

use login::{Login, RawLogin};
use network::Networks;
use smtp::{RawSmtp, Smtp};
use storage::{RawStorage, Storage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    Off,
    Files,
    SelfSigned,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
    /// 前面的反向代理；空白時不採信轉送標頭
    pub trusted_proxies: Networks,
    pub session_idle: Duration,
    pub session_absolute: Duration,
    pub audit_retention_days: u32,
    pub request_body_limit: usize,
    /// 資料匯入的檔案上限
    pub import_body_limit: usize,
    pub cell_limit: usize,
    pub max_query_tabs: usize,
    pub tls_mode: TlsMode,
    pub tls_cert_file: PathBuf,
    pub tls_key_file: PathBuf,
    pub data_dir: PathBuf,
    /// 備份還原工具所在目錄；空白時自動偵測
    pub tools_dir: Option<PathBuf>,
    /// 網頁版 psql 終端機開關，預設關閉
    pub terminal_enabled: bool,
    pub files_quota: u64,
    /// 資料金鑰存在資料目錄的檔案
    pub key_file: bool,
    pub login: Login,
    /// 沒設定就不能寄驗證碼
    pub smtp: Option<Smtp>,
    /// 沒設定就用資料目錄裡的 SQLite
    pub storage: Option<Storage>,
    /// AI 功能開關，預設關閉
    pub ai_enabled: bool,
    /// AI 服務的位址，結尾沒有斜線
    pub ai_base_url: String,
    /// 驗收用：雲端請求改送到本機的假服務
    pub cloud_test_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawConfig {
    bind: String,
    allowed_hosts: Vec<String>,
    trusted_proxies: Vec<String>,
    session_idle_minutes: u64,
    session_absolute_hours: u64,
    audit_retention_days: u32,
    request_body_limit: String,
    import_body_limit: String,
    cell_limit: String,
    max_query_tabs: usize,
    tls: RawTls,
    tools: RawTools,
    terminal: RawTerminal,
    files: RawFiles,
    security: RawSecurity,
    auth: RawLogin,
    smtp: RawSmtp,
    storage: RawStorage,
    ai: RawAi,
    cloud: RawCloud,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawCloud {
    test_url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawAi {
    enabled: bool,
    base_url: String,
}

impl Default for RawAi {
    fn default() -> Self {
        Self { enabled: false, base_url: "https://api.anthropic.com".into() }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum KeySource {
    #[default]
    Password,
    File,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawSecurity {
    key_source: KeySource,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawTools {
    bin_dir: String,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct RawTerminal {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawFiles {
    quota: String,
}

impl Default for RawFiles {
    fn default() -> Self {
        Self { quota: "50GiB".into() }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawTls {
    mode: TlsMode,
    cert_file: String,
    key_file: String,
}

impl Default for RawConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8432".into(),
            allowed_hosts: Vec::new(),
            trusted_proxies: Vec::new(),
            session_idle_minutes: 30,
            session_absolute_hours: 12,
            audit_retention_days: 180,
            request_body_limit: "2MiB".into(),
            import_body_limit: "1GiB".into(),
            cell_limit: "1MiB".into(),
            max_query_tabs: 10,
            tls: RawTls::default(),
            tools: RawTools::default(),
            terminal: RawTerminal::default(),
            files: RawFiles::default(),
            security: RawSecurity::default(),
            auth: RawLogin::default(),
            smtp: RawSmtp::default(),
            storage: RawStorage::default(),
            ai: RawAi::default(),
            cloud: RawCloud::default(),
        }
    }
}

impl Default for RawTls {
    fn default() -> Self {
        Self { mode: TlsMode::Off, cert_file: String::new(), key_file: String::new() }
    }
}

/// 各平台的預設資料目錄
fn default_data_dir() -> Result<PathBuf, String> {
    let home = || env::var_os("HOME").map(PathBuf::from).ok_or("找不到家目錄，請設定 PGMOTE_DATA_DIR");

    if cfg!(target_os = "macos") {
        Ok(home()?.join("Library/Application Support/pgmote"))
    } else if cfg!(windows) {
        let appdata = env::var_os("APPDATA").ok_or("找不到 APPDATA，請設定 PGMOTE_DATA_DIR")?;
        Ok(PathBuf::from(appdata).join("pgmote"))
    } else {
        match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(dir) => Ok(PathBuf::from(dir).join("pgmote")),
            None => Ok(home()?.join(".local/share/pgmote")),
        }
    }
}

/// 解析 `2MiB` 這類大小
fn parse_size(key: &str, text: &str) -> Result<usize, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let multiplier: usize = match unit.trim() {
        "" | "B" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        other => return Err(format!("{key} 的單位 {other:?} 不支援，可用 B、KiB、MiB、GiB")),
    };
    let number: usize = number.parse().map_err(|_| format!("{key} 不是合法的大小：{text:?}"))?;
    let value = number.checked_mul(multiplier).ok_or(format!("{key} 太大"))?;
    if value == 0 {
        return Err(format!("{key} 必須是正數"));
    }
    Ok(value)
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn host_allowed(host: &str, bind: SocketAddr, allowed: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    if host == "localhost" || allowed.contains(&host) {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || (!bind.ip().is_unspecified() && ip == bind.ip()),
        Err(_) => false,
    }
}

/// 外部服務的位址：只收 https，本機位址可以用 http
pub fn service_url(key: &str, text: &str) -> Result<String, String> {
    let text = text.trim().trim_end_matches('/');
    let uri = text.parse::<axum::http::Uri>().map_err(|_| format!("{key} 不是合法的網址：{text:?}"))?;
    let local = is_local(uri.host().unwrap_or_default().trim_matches(['[', ']']));
    let plain = uri.authority().is_some_and(|a| !a.as_str().contains('@')) && uri.query().is_none();
    match uri.scheme_str() {
        Some("https") if plain => Ok(text.to_owned()),
        Some("http") if plain && local => Ok(text.to_owned()),
        _ => Err(format!("{key} 必須是 https 開頭的網址，不含帳號與參數；只有本機位址可以用 http")),
    }
}

/// 憑證會送過去，只收本機的 http 位址
fn local_url(key: &str, text: &str) -> Result<Option<String>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let url = service_url(key, text)?;
    if url.starts_with("http://") { Ok(Some(url)) } else { Err(format!("{key} 只能是 http 開頭的本機位址")) }
}

impl Config {
    /// 讀設定檔與環境變數並檢查，任何一項不過就回傳原因
    pub fn load() -> Result<Self, String> {
        let data_dir = match env::var_os("PGMOTE_DATA_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => default_data_dir()?,
        };
        let explicit = env::var_os("PGMOTE_CONFIG").filter(|v| !v.is_empty()).map(PathBuf::from);
        let path = explicit.clone().unwrap_or_else(|| data_dir.join("pgmote.toml"));

        let raw = match fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str::<RawConfig>(&text).map_err(|e| format!("設定檔 {} 有誤：{e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && explicit.is_none() => RawConfig::default(),
            Err(e) => return Err(format!("讀不到設定檔 {}：{e}", path.display())),
        };

        Self::from_raw(raw, data_dir)
    }

    fn from_raw(raw: RawConfig, data_dir: PathBuf) -> Result<Self, String> {
        let bind: SocketAddr = raw.bind.parse().map_err(|_| format!("bind 不是合法的位址：{:?}", raw.bind))?;

        if !bind.ip().is_loopback() && raw.tls.mode == TlsMode::Off {
            return Err(format!("bind 為 {bind} 會對外監聽，必須啟用 TLS：請把 [tls] mode 設為 files 或 self_signed"));
        }
        if raw.tls.mode == TlsMode::Files && (raw.tls.cert_file.is_empty() || raw.tls.key_file.is_empty()) {
            return Err("tls.mode 為 files 時必須設定 cert_file 與 key_file".into());
        }
        if raw.audit_retention_days < 30 {
            return Err("audit_retention_days 最小為 30".into());
        }
        if raw.session_idle_minutes == 0 || raw.session_absolute_hours == 0 || raw.max_query_tabs == 0 {
            return Err("session_idle_minutes、session_absolute_hours、max_query_tabs 必須是正數".into());
        }
        let allowed_hosts = raw.allowed_hosts.iter().map(|h| h.trim().to_ascii_lowercase()).collect::<Vec<_>>();
        if allowed_hosts.iter().any(|h| h.is_empty() || h.contains(['/', ' ', ':'])) {
            return Err("allowed_hosts 只能填主機名稱，不含通訊協定與埠號".into());
        }

        let key_file = matches!(raw.security.key_source, KeySource::File);
        let login = raw.auth.check(key_file, |host| host_allowed(host, bind, &allowed_hosts))?;

        Ok(Self {
            bind,
            allowed_hosts,
            trusted_proxies: Networks::parse("trusted_proxies", &raw.trusted_proxies)?,
            session_idle: Duration::from_secs(raw.session_idle_minutes * 60),
            session_absolute: Duration::from_secs(raw.session_absolute_hours * 3600),
            audit_retention_days: raw.audit_retention_days,
            request_body_limit: parse_size("request_body_limit", &raw.request_body_limit)?,
            import_body_limit: parse_size("import_body_limit", &raw.import_body_limit)?,
            cell_limit: parse_size("cell_limit", &raw.cell_limit)?,
            max_query_tabs: raw.max_query_tabs,
            tls_mode: raw.tls.mode,
            tls_cert_file: PathBuf::from(raw.tls.cert_file),
            tls_key_file: PathBuf::from(raw.tls.key_file),
            data_dir,
            tools_dir: Some(raw.tools.bin_dir.trim()).filter(|d| !d.is_empty()).map(PathBuf::from),
            terminal_enabled: raw.terminal.enabled,
            files_quota: parse_size("files.quota", &raw.files.quota)? as u64,
            key_file,
            login,
            smtp: raw.smtp.check()?,
            storage: raw.storage.check()?,
            ai_enabled: raw.ai.enabled,
            ai_base_url: service_url("ai.base_url", &raw.ai.base_url)?,
            cloud_test_url: local_url("cloud.test_url", &raw.cloud.test_url)?,
        })
    }

    pub fn tls_enabled(&self) -> bool {
        self.tls_mode != TlsMode::Off
    }

    /// 主機名稱是否在允許清單
    pub fn host_allowed(&self, host: &str) -> bool {
        host_allowed(host, self.bind, &self.allowed_hosts)
    }
}

/// 以 root 執行時拒絕啟動
pub fn refuse_root() -> Result<(), String> {
    #[cfg(unix)]
    {
        // SAFETY: geteuid 沒有前置條件，也不會失敗
        if unsafe { libc::geteuid() } == 0 {
            return Err("pgMote 不可用 root 執行，請改用一般帳號".into());
        }
    }
    Ok(())
}
