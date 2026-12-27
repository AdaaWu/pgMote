//! SSH 設定檔：儲存、主機金鑰確認、建立只用 SFTP 的連線

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use russh::{
    client::{self, Handle},
    keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key},
};
use russh_sftp::client::SftpSession;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::{
    db::{self, Connection, Optional, params},
    audit,
    auth::{Account, Actor},
    clock, connections,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    shares,
    state::AppState,
};

const TIMEOUT: Duration = Duration::from_secs(10);
const KEEPALIVE: Duration = Duration::from_secs(20);
const KEY_LIMIT: usize = 64 * 1024;

/// 加密儲存的憑證，離開作用域時清掉記憶體
#[derive(Default, Serialize, Deserialize)]
pub struct Secret {
    private_key: Option<String>,
    passphrase: Option<String>,
    password: Option<String>,
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.private_key.zeroize();
        self.passphrase.zeroize();
        self.password.zeroize();
    }
}

/// 一個連線的 SSH 設定
pub struct Profile {
    host: String,
    port: u16,
    username: String,
    auth: String,
    secret: Secret,
    fingerprint: Option<String>,
    /// 資料庫連線也走這條 SSH
    pub tunnel: bool,
}

#[derive(Serialize)]
pub struct SshInfo {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: String,
    has_private_key: bool,
    has_passphrase: bool,
    has_password: bool,
    fingerprint: Option<String>,
    tunnel: bool,
}

#[derive(Deserialize)]
pub struct SshInput {
    #[serde(default)]
    host: String,
    port: Option<i64>,
    username: String,
    auth: String,
    private_key: Option<String>,
    passphrase: Option<String>,
    password: Option<String>,
    #[serde(default)]
    tunnel: bool,
}

#[derive(Serialize)]
pub struct Probe {
    fingerprint: String,
    key_type: String,
    trusted: bool,
}

#[derive(Deserialize)]
pub struct TrustRequest {
    fingerprint: String,
}

#[derive(Serialize)]
pub struct Done {
    ok: bool,
}

fn aad(id: i64) -> Vec<u8> {
    format!("pgmote:ssh:{id}:secret").into_bytes()
}

fn dek(state: &AppState) -> ApiResult<Key> {
    state.auth().dek().ok_or_else(ApiErr::vault_locked)
}

struct Raw {
    host: String,
    port: u16,
    username: String,
    auth: String,
    secret_enc: Vec<u8>,
    fingerprint: Option<String>,
    tunnel: bool,
}

/// 只清憑證，保留通道設定；整筆刪掉的話，走通道的連線會改成直接連
pub fn clear_secret(conn: &Connection, id: i64) -> db::Result<usize> {
    conn.execute("UPDATE ssh_profiles SET secret_enc = ?1 WHERE connection_id = ?2", params![Vec::<u8>::new(), id])
}

fn find(conn: &Connection, id: i64) -> db::Result<Option<Raw>> {
    conn.query_row(
        "SELECT host, port, username, auth, secret_enc, fingerprint, tunnel FROM ssh_profiles WHERE connection_id = ?1",
        [id],
        |row| {
            Ok(Raw {
                host: row.get(0)?,
                port: row.get(1)?,
                username: row.get(2)?,
                auth: row.get(3)?,
                secret_enc: row.get(4)?,
                fingerprint: row.get(5)?,
                tunnel: row.get(6)?,
            })
        },
    )
    .optional()
}

/// 讀出並解密某個連線的 SSH 設定
pub async fn load(state: &AppState, id: i64) -> ApiResult<Option<Profile>> {
    let Some(raw) = state.store.call(move |conn| find(conn, id)).await? else {
        return Ok(None);
    };
    // 重設管理員後憑證是空的，要重新輸入；登入 SSH 時會回報驗證失敗
    let secret = if raw.secret_enc.is_empty() {
        Secret::default()
    } else {
        let plain =
            crypto::open(&dek(state)?, &aad(id), &raw.secret_enc).ok_or_else(|| ApiErr::internal("SSH 憑證解不開"))?;
        serde_json::from_slice(&plain).map_err(|_| ApiErr::internal("SSH 憑證格式不正確"))?
    };
    Ok(Some(Profile {
        host: raw.host,
        port: raw.port,
        username: raw.username,
        auth: raw.auth,
        secret,
        fingerprint: raw.fingerprint,
        tunnel: raw.tunnel,
    }))
}

pub fn info(profile: &Profile) -> SshInfo {
    SshInfo {
        host: profile.host.clone(),
        port: profile.port,
        username: profile.username.clone(),
        auth: profile.auth.clone(),
        has_private_key: profile.secret.private_key.is_some(),
        has_passphrase: profile.secret.passphrase.is_some(),
        has_password: profile.secret.password.is_some(),
        fingerprint: profile.fingerprint.clone(),
        tunnel: profile.tunnel,
    }
}

/// 連線的名稱與資料庫主機；SSH 設定只有擁有者能看與修改
async fn connection_row(state: &AppState, account: &Account, id: i64) -> ApiResult<(String, String)> {
    connections::owned(state, account, id).await.map(|row| (row.info.name, row.info.host))
}

impl Profile {
    /// 實際連線的主機；沒填時沿用資料庫連線的主機
    pub fn target_host<'a>(&'a self, db_host: &'a str) -> &'a str {
        if self.host.is_empty() { db_host } else { &self.host }
    }
}

pub async fn get(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<SshInfo>> {
    connection_row(&state, &account, id).await?;
    let profile = load(&state, id).await?.ok_or_else(ApiErr::not_found)?;
    Ok(Json(info(&profile)))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

pub async fn put(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<SshInput>,
) -> ApiResult<Json<SshInfo>> {
    let (conn_name, db_host) = connection_row(&state, &account, id).await?;
    let existing = load(&state, id).await?;
    let host = input.host.trim().to_owned();
    let username = input.username.trim().to_owned();
    let port = input.port.unwrap_or(22);
    let (new_key, new_pass, new_password) =
        (non_empty(input.private_key), non_empty(input.passphrase), non_empty(input.password));

    let mut fields = Fields::default();
    fields.check(
        host.len() <= 255 && !host.chars().any(|c| c.is_whitespace() || c.is_control()),
        "host",
        "主機最多 255 個字元，不含空白",
    );
    fields.check((1..=65535).contains(&port), "port", "埠號必須在 1 到 65535 之間");
    fields.check(
        (1..=64).contains(&username.chars().count()) && !username.chars().any(|c| c.is_control()),
        "username",
        "帳號必須是 1 到 64 個字元",
    );
    if input.tunnel {
        fields.check(!db_host.starts_with('/'), "tunnel", "資料庫主機是 socket 目錄，不能走 SSH 通道");
        fields.check(!host.is_empty() || !db_host.is_empty(), "host", "資料庫主機由服務檔提供，SSH 主機要另外填");
    }

    let mut secret = Secret::default();
    match input.auth.as_str() {
        "key" => {
            let old = existing.as_ref().filter(|p| p.auth == "key");
            // 換了私鑰就不沿用舊口令
            secret.private_key = new_key.clone().or_else(|| old.and_then(|p| p.secret.private_key.clone()));
            secret.passphrase = if new_key.is_some() {
                new_pass
            } else {
                new_pass.or_else(|| old.and_then(|p| p.secret.passphrase.clone()))
            };
            match &secret.private_key {
                None => fields.add("private_key", "金鑰驗證必須提供私鑰"),
                Some(pem) if pem.len() > KEY_LIMIT => fields.add("private_key", "私鑰最多 64 KiB"),
                Some(pem) => {
                    if decode_secret_key(pem, secret.passphrase.as_deref()).is_err() {
                        fields.add("private_key", "無法解析私鑰，或口令不正確");
                    }
                }
            }
        }
        "password" => {
            let old = existing.as_ref().filter(|p| p.auth == "password");
            secret.password = new_password.or_else(|| old.and_then(|p| p.secret.password.clone()));
            match &secret.password {
                None => fields.add("password", "密碼驗證必須提供密碼"),
                Some(text) if text.chars().count() > 1024 => fields.add("password", "密碼最多 1024 個字元"),
                Some(_) => {}
            }
        }
        _ => fields.add("auth", "必須是 key 或 password"),
    }
    fields.finish()?;

    let key = dek(&state)?;
    let sealed = {
        let bytes = zeroize::Zeroizing::new(serde_json::to_vec(&secret).map_err(ApiErr::internal)?);
        crypto::seal(&key, &aad(id), &bytes)
    };
    let keep_fingerprint = existing.as_ref().filter(|p| p.host == host && i64::from(p.port) == port).is_some();
    let (auth, tunnel) = (input.auth.clone(), input.tunnel);
    let owner = account.id;
    let moved = !keep_fingerprint || existing.as_ref().is_some_and(|p| p.tunnel != tunnel);
    state
        .store
        .call(move |conn| {
            if let Err(error) = connections::check_owner(conn, owner, id) {
                return Ok(Err(error));
            }
            // 通道換了出口，別人記住的密碼不可以再送過去
            if moved {
                shares::forget_passwords(conn, id)?;
            }
            conn.execute(
                "INSERT INTO ssh_profiles (connection_id, host, port, username, auth, secret_enc, fingerprint, updated_at, tunnel)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?9)
                 ON CONFLICT (connection_id) DO UPDATE SET
                    host = ?2, port = ?3, username = ?4, auth = ?5, secret_enc = ?6, updated_at = ?7, tunnel = ?9,
                    fingerprint = CASE WHEN ?8 = 1 THEN ssh_profiles.fingerprint END",
                params![id, host, port, username, auth, sealed, clock::now(), keep_fingerprint, tunnel],
            )?;
            Ok(Ok(()))
        })
        .await??;

    let profile = load(&state, id).await?.ok_or_else(ApiErr::not_found)?;
    audit::record(&state, "ssh.profile_changed", true, who, Some(conn_name), Some("儲存".into())).await;
    Ok(Json(info(&profile)))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Done>> {
    let (conn_name, _) = connection_row(&state, &account, id).await?;
    let removed = state
        .store
        .call(move |conn| {
            if let Err(error) = connections::check_owner(conn, account.id, id) {
                return Ok(Err(error));
            }
            shares::forget_passwords(conn, id)?;
            Ok(Ok(conn.execute("DELETE FROM ssh_profiles WHERE connection_id = ?1", [id])?))
        })
        .await??;
    if removed == 0 {
        return Err(ApiErr::not_found());
    }
    audit::record(&state, "ssh.profile_changed", true, who, Some(conn_name), Some("刪除".into())).await;
    Ok(Json(Done { ok: true }))
}

/// 連線失敗的分類；訊息固定，不帶任何憑證
pub enum SshErr {
    Unknown { fingerprint: String },
    Changed { old: String, new: String },
    Connect(&'static str),
    Auth,
    Sftp(String),
}

impl SshErr {
    /// 背景重新登入失敗時的說明
    pub fn text(&self) -> String {
        match self {
            SshErr::Unknown { .. } => "尚未確認這台主機的金鑰指紋".into(),
            SshErr::Changed { .. } => "主機金鑰與先前確認的不同，已中斷連線，沒有送出任何憑證".into(),
            SshErr::Connect(message) => (*message).into(),
            SshErr::Auth => "SSH 驗證失敗，請檢查帳號與私鑰或密碼".into(),
            SshErr::Sftp(message) => message.clone(),
        }
    }

    /// 轉成 API 錯誤，主機金鑰不符時寫稽核
    pub async fn into_api(self, state: &AppState, who: Actor, name: &str) -> ApiErr {
        match self {
            SshErr::Unknown { fingerprint } => {
                let mut error = ApiErr::new(StatusCode::CONFLICT, "ssh_host_unknown", "尚未確認這台主機的金鑰指紋");
                error.body.details = vec![format!("目前主機：{fingerprint}")];
                error
            }
            SshErr::Changed { old, new } => {
                audit::record(state, "ssh.host_mismatch", false, who, Some(name.to_owned()), Some(new.clone())).await;
                let mut error = ApiErr::new(
                    StatusCode::CONFLICT,
                    "ssh_host_changed",
                    "主機金鑰與先前確認的不同，已中斷連線，沒有送出任何憑證",
                );
                error.body.details = vec![format!("先前確認：{old}"), format!("目前主機：{new}")];
                error
            }
            SshErr::Connect(message) => ApiErr::new(StatusCode::BAD_GATEWAY, "ssh_connect_failed", message),
            SshErr::Auth => ApiErr::new(StatusCode::BAD_GATEWAY, "ssh_auth_failed", "SSH 驗證失敗，請檢查帳號與私鑰或密碼"),
            SshErr::Sftp(message) => ApiErr::new(StatusCode::BAD_GATEWAY, "ssh_sftp_failed", message),
        }
    }
}

type Seen = Arc<Mutex<Option<(String, String)>>>;

/// 金鑰交換時比對主機金鑰；指紋不同就回 false，連線在送出憑證前中斷
pub struct Checker {
    expected: Option<String>,
    seen: Seen,
}

impl client::Handler for Checker {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let matches = self.expected.as_deref() == Some(fingerprint.as_str());
        *self.seen.lock().unwrap_or_else(|p| p.into_inner()) = Some((fingerprint, key.algorithm().to_string()));
        Ok(matches)
    }
}

/// 已登入並開好 SFTP 的連線
pub struct Conn {
    handle: Handle<Checker>,
    pub sftp: SftpSession,
}

impl Conn {
    pub async fn close(self) {
        let _ = self.sftp.close().await;
        let _ = self.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    }
}

async fn handshake(host: &str, port: u16, expected: Option<String>) -> (Result<Handle<Checker>, ()>, Option<(String, String)>) {
    let seen: Seen = Arc::default();
    let handler = Checker { expected, seen: seen.clone() };
    // 定期確認對方還在，通道中斷時才能及早發現
    let config = client::Config { keepalive_interval: Some(KEEPALIVE), nodelay: true, ..client::Config::default() };
    let config = Arc::new(config);
    let result = match tokio::time::timeout(TIMEOUT, client::connect(config, (host, port), handler)).await {
        Ok(Ok(handle)) => Ok(handle),
        _ => Err(()),
    };
    let seen = seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
    (result, seen)
}

/// 只做金鑰交換，回報主機金鑰；不登入
pub async fn probe_host(host: &str, port: u16) -> Result<(String, String), SshErr> {
    match handshake(host, port, None).await {
        (_, Some(seen)) => Ok(seen),
        _ => Err(SshErr::Connect("連不上 SSH 主機，或對方不是 SSH 伺服器")),
    }
}

/// 比對已確認的指紋後登入
pub async fn login(db_host: &str, profile: &Profile) -> Result<Handle<Checker>, SshErr> {
    let host = profile.target_host(db_host);
    let (result, seen) = handshake(host, profile.port, profile.fingerprint.clone()).await;
    let mut handle = match (result, seen) {
        (Ok(handle), _) => handle,
        (Err(()), Some((new, _))) => {
            return Err(match &profile.fingerprint {
                None => SshErr::Unknown { fingerprint: new },
                Some(old) => SshErr::Changed { old: old.clone(), new },
            });
        }
        (Err(()), None) => return Err(SshErr::Connect("連不上 SSH 主機，或對方不是 SSH 伺服器")),
    };

    let authenticated = tokio::time::timeout(TIMEOUT, async {
        match profile.auth.as_str() {
            "password" => {
                let password = profile.secret.password.clone().unwrap_or_default();
                handle.authenticate_password(profile.username.clone(), password).await.map(|r| r.success()).unwrap_or(false)
            }
            _ => {
                let Some(pem) = profile.secret.private_key.as_deref() else { return false };
                let Ok(key) = decode_secret_key(pem, profile.secret.passphrase.as_deref()) else { return false };
                let hash = if key.algorithm().is_rsa() {
                    handle.best_supported_rsa_hash().await.ok().flatten().flatten()
                } else {
                    None
                };
                handle
                    .authenticate_publickey(profile.username.clone(), PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                    .await
                    .map(|r| r.success())
                    .unwrap_or(false)
            }
        }
    })
    .await
    .unwrap_or(false);
    if !authenticated {
        let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        return Err(SshErr::Auth);
    }
    Ok(handle)
}

/// 登入並開啟 SFTP
pub async fn open(db_host: &str, profile: &Profile) -> Result<Conn, SshErr> {
    let handle = login(db_host, profile).await?;
    let sftp = tokio::time::timeout(TIMEOUT, async {
        let channel = handle.channel_open_session().await.ok()?;
        channel.request_subsystem(true, "sftp").await.ok()?;
        SftpSession::new(channel.into_stream()).await.ok()
    })
    .await
    .ok()
    .flatten();
    match sftp {
        Some(sftp) => Ok(Conn { handle, sftp }),
        None => {
            let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
            Err(SshErr::Sftp("遠端沒有開啟 SFTP 服務".into()))
        }
    }
}

pub async fn probe(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Probe>> {
    let (name, db_host) = connection_row(&state, &account, id).await?;
    let profile = load(&state, id).await?.ok_or_else(ApiErr::not_found)?;
    let (fingerprint, key_type) = match probe_host(profile.target_host(&db_host), profile.port).await {
        Ok(seen) => seen,
        Err(e) => return Err(e.into_api(&state, who, &name).await),
    };
    let trusted = profile.fingerprint.as_deref() == Some(fingerprint.as_str());
    Ok(Json(Probe { fingerprint, key_type, trusted }))
}

pub async fn trust(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<TrustRequest>,
) -> ApiResult<Json<Done>> {
    let mut fields = Fields::default();
    fields.check(
        request.fingerprint.starts_with("SHA256:") && request.fingerprint.len() <= 100,
        "fingerprint",
        "指紋格式不正確",
    );
    fields.finish()?;
    let (name, db_host) = connection_row(&state, &account, id).await?;
    let profile = load(&state, id).await?.ok_or_else(ApiErr::not_found)?;
    // 重新取得主機目前的金鑰，必須等於使用者看到並確認的指紋
    let (fingerprint, _) = match probe_host(profile.target_host(&db_host), profile.port).await {
        Ok(seen) => seen,
        Err(e) => return Err(e.into_api(&state, who, &name).await),
    };
    if fingerprint != request.fingerprint {
        return Err(ApiErr::new(StatusCode::CONFLICT, "ssh_probe_mismatch", "主機目前的金鑰與你確認的指紋不同，請重新探測"));
    }
    let stored = fingerprint.clone();
    state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE ssh_profiles SET fingerprint = ?1, updated_at = ?2 WHERE connection_id = ?3",
                params![stored, clock::now(), id],
            )
        })
        .await?;
    audit::record(&state, "ssh.host_trusted", true, who, Some(name), Some(fingerprint)).await;
    Ok(Json(Done { ok: true }))
}
