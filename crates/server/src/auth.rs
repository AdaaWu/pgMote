//! 設定碼、密碼雜湊、登入狀態、失敗節流、金鑰包裝

use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header::SET_COOKIE},
    response::{IntoResponse, Response},
};
use pgmote_shared::{AuthStage, AuthState, Empty, LoginRequest, PasswordChangeRequest, SetupRequest};
use rusqlite::{OptionalExtension, params};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{
    audit, clock,
    config::Config,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
};

pub const COOKIE_NAME: &str = "pgmote_session";
const DEK_AAD: &[u8] = b"pgmote:dek";
const MAX_SESSIONS: usize = 5;

pub type SessionId = [u8; 32];

/// 請求的用戶端位址，只取 TCP 對端
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

/// 請求對應到的登入狀態
#[derive(Debug, Clone, Copy)]
pub struct CurrentSession(pub Option<SessionId>);

/// 已通過登入檢查的請求所屬的登入狀態
#[derive(Debug, Clone, Copy)]
pub struct Owner(pub SessionId);

struct Session {
    created: Instant,
    last_seen: Instant,
}

#[derive(Default)]
struct IpEntry {
    fails: u32,
    lock_secs: u64,
    locked_until: Option<Instant>,
    last_fail: Option<Instant>,
}

/// 登入與設定碼共用的失敗節流
#[derive(Default)]
struct Throttle {
    ips: HashMap<IpAddr, IpEntry>,
    recent_fails: VecDeque<Instant>,
    global_locked_until: Option<Instant>,
}

fn remaining_secs(until: Instant, now: Instant) -> u64 {
    until.saturating_duration_since(now).as_secs().max(1)
}

impl Throttle {
    /// 鎖定中回傳剩餘秒數，否則回傳這次嘗試要先等待的時間
    fn check(&self, ip: IpAddr, now: Instant) -> Result<Duration, u64> {
        if let Some(until) = self.global_locked_until.filter(|until| *until > now && !ip.is_loopback()) {
            return Err(remaining_secs(until, now));
        }
        let Some(entry) = self.ips.get(&ip) else { return Ok(Duration::ZERO) };
        if let Some(until) = entry.locked_until.filter(|until| *until > now) {
            return Err(remaining_secs(until, now));
        }
        match entry.fails {
            0 => Ok(Duration::ZERO),
            n => Ok(Duration::from_millis(500 << (n.min(4) - 1))),
        }
    }

    /// 記一次失敗；這次失敗造成鎖定時回傳鎖定秒數
    fn fail(&mut self, ip: IpAddr, now: Instant) -> Option<u64> {
        let entry = self.ips.entry(ip).or_default();
        entry.fails += 1;
        entry.last_fail = Some(now);
        let mut locked = None;
        if entry.fails >= 5 {
            entry.lock_secs = if entry.fails == 5 { 300 } else { (entry.lock_secs * 2).min(3600) };
            entry.locked_until = Some(now + Duration::from_secs(entry.lock_secs));
            locked = Some(entry.lock_secs);
        }

        self.recent_fails.push_back(now);
        while self.recent_fails.front().is_some_and(|at| now.duration_since(*at) > Duration::from_secs(600)) {
            self.recent_fails.pop_front();
        }
        if self.recent_fails.len() >= 20 {
            self.recent_fails.clear();
            self.global_locked_until = Some(now + Duration::from_secs(600));
        }
        locked
    }

    fn success(&mut self, ip: IpAddr) {
        self.ips.remove(&ip);
    }

    fn cleanup(&mut self, now: Instant) {
        let hour = Duration::from_secs(3600);
        self.ips.retain(|_, entry| {
            let locked = entry.locked_until.is_some_and(|until| until > now);
            let recent = entry.last_fail.is_some_and(|at| now.duration_since(at) < hour);
            locked || recent
        });
        if self.global_locked_until.is_some_and(|until| until <= now) {
            self.global_locked_until = None;
        }
    }
}

/// 只存在記憶體的登入相關狀態
pub struct Auth {
    has_admin: bool,
    setup_code: Option<String>,
    sessions: HashMap<SessionId, Session>,
    dek: Option<Key>,
    throttle: Throttle,
}

impl Auth {
    pub fn new(has_admin: bool) -> Self {
        let setup_code = (!has_admin).then(|| crypto::base32(&crypto::random_bytes::<20>()));
        Self { has_admin, setup_code, sessions: HashMap::new(), dek: None, throttle: Throttle::default() }
    }

    pub fn setup_code(&self) -> Option<&str> {
        self.setup_code.as_deref()
    }

    /// 解開後的資料金鑰
    pub fn dek(&self) -> Option<Key> {
        self.dek.clone()
    }

    /// 由 cookie 值找出未逾時的登入狀態；使用者的操作才更新最後活動時間
    pub fn touch(&mut self, token: &str, config: &Config, active: bool) -> Option<SessionId> {
        let raw = crypto::b64url_decode(token)?;
        let id = crypto::sha256(&raw);
        let now = Instant::now();
        let session = self.sessions.get_mut(&id)?;
        if now.duration_since(session.last_seen) > config.session_idle
            || now.duration_since(session.created) > config.session_absolute
        {
            return None;
        }
        if active {
            session.last_seen = now;
        }
        Some(id)
    }

    /// 建立登入狀態；超過上限時作廢最舊的，回傳 cookie 值與被作廢的識別
    fn create_session(&mut self) -> (String, Vec<SessionId>) {
        let mut evicted = Vec::new();
        while self.sessions.len() >= MAX_SESSIONS {
            let Some(oldest) = self.sessions.iter().min_by_key(|(_, s)| s.created).map(|(id, _)| *id) else { break };
            self.sessions.remove(&oldest);
            evicted.push(oldest);
        }
        let raw = crypto::random_bytes::<32>();
        let now = Instant::now();
        self.sessions.insert(crypto::sha256(&raw), Session { created: now, last_seen: now });
        (crypto::b64url(&raw), evicted)
    }

    fn lock_if_empty(&mut self) {
        if self.sessions.is_empty() {
            self.dek = None;
        }
    }

    fn remove(&mut self, id: &SessionId) -> bool {
        let removed = self.sessions.remove(id).is_some();
        self.lock_if_empty();
        removed
    }

    fn remove_all(&mut self) -> Vec<SessionId> {
        let ended = self.sessions.drain().map(|(id, _)| id).collect();
        self.lock_if_empty();
        ended
    }

    /// 作廢逾時的登入狀態並清理節流紀錄；busy 是還有工作在跑的登入狀態，不算閒置
    pub fn sweep(&mut self, config: &Config, busy: &[SessionId]) -> Vec<SessionId> {
        let now = Instant::now();
        for id in busy {
            if let Some(session) = self.sessions.get_mut(id) {
                session.last_seen = now;
            }
        }
        let expired = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                now.duration_since(s.last_seen) > config.session_idle
                    || now.duration_since(s.created) > config.session_absolute
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in &expired {
            self.sessions.remove(id);
        }
        self.lock_if_empty();
        self.throttle.cleanup(now);
        expired
    }
}

fn session_cookie(config: &Config, value: &str, clear: bool) -> HeaderValue {
    let mut cookie = format!("{COOKIE_NAME}={value}; HttpOnly; SameSite=Strict; Path=/");
    if config.tls_enabled() {
        cookie.push_str("; Secure");
    }
    if clear {
        cookie.push_str("; Max-Age=0");
    }
    HeaderValue::from_str(&cookie).expect("cookie 只含可見字元")
}

fn respond(status: StatusCode, stage: AuthStage, cookie: HeaderValue) -> Response {
    (status, [(SET_COOKIE, cookie)], Json(AuthState { state: stage, user: None })).into_response()
}

/// 管理員密碼規則：12 到 128 字元，不可全為同一字元
fn validate_password(field: &str, password: &str) -> ApiResult<()> {
    let count = password.chars().count();
    if !(12..=128).contains(&count) {
        return Err(ApiErr::field(field, "密碼長度必須在 12 到 128 字元之間"));
    }
    let first = password.chars().next();
    if password.chars().all(|c| Some(c) == first) {
        return Err(ApiErr::field(field, "密碼不可全為同一個字元"));
    }
    Ok(())
}

/// 鎖定中就拒絕，否則等待遞增延遲後再確認一次
async fn throttle_gate(state: &AppState, ip: IpAddr) -> ApiResult<()> {
    let delay = state.auth().throttle.check(ip, Instant::now()).map_err(ApiErr::locked)?;
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
        state.auth().throttle.check(ip, Instant::now()).map_err(ApiErr::locked)?;
    }
    Ok(())
}

async fn record_failure(state: &AppState, ip: IpAddr) {
    let locked = state.auth().throttle.fail(ip, Instant::now());
    if let Some(secs) = locked {
        audit::record(state, "auth.locked", true, ip, None, Some(secs.to_string())).await;
    }
}

/// 在阻塞執行緒上跑 argon2，同時只跑一個
async fn heavy<T: Send + 'static>(state: &AppState, work: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    let _permit = state.argon.acquire().await.map_err(ApiErr::internal)?;
    tokio::task::spawn_blocking(work).await.map_err(ApiErr::internal)
}

struct AdminRow {
    password_hash: String,
    kdf_salt: Vec<u8>,
    wrapped_dek: Vec<u8>,
}

async fn load_admin(state: &AppState) -> ApiResult<AdminRow> {
    state
        .store
        .call(|conn| {
            conn.query_row("SELECT password_hash, kdf_salt, wrapped_dek FROM admin WHERE id = 1", [], |row| {
                Ok(AdminRow { password_hash: row.get(0)?, kdf_salt: row.get(1)?, wrapped_dek: row.get(2)? })
            })
            .optional()
        })
        .await?
        .ok_or_else(|| ApiErr::conflict("尚未設定管理員"))
}

/// 開發模式的密碼來源；正式版編譯時沒有這段，開發版也只在監聽本機位址時有效
#[cfg(debug_assertions)]
pub fn dev_password(config: &Config) -> Option<Zeroizing<String>> {
    let path = std::env::var_os("PGMOTE_DEV_PASSWORD_FILE").filter(|_| config.bind.ip().is_loopback())?;
    let text = Zeroizing::new(std::fs::read_to_string(path).ok()?);
    Some(Zeroizing::new(text.trim().to_owned()))
}

/// 開發模式：自己的網頁來問登入狀態時直接登入；密碼不符就照常顯示登入頁
#[cfg(debug_assertions)]
async fn dev_login(state: &AppState, headers: &HeaderMap, ip: IpAddr) -> Option<Response> {
    let same_origin = headers.get("sec-fetch-site").is_some_and(|site| site == "same-origin");
    if !same_origin || !ip.is_loopback() {
        return None;
    }
    let dek = verify_admin(state, dev_password(&state.config)?).await.ok()??;
    let (token, evicted) = {
        let mut auth = state.auth();
        auth.dek = Some(dek);
        auth.create_session()
    };
    state.sessions_ended(&evicted);
    audit::record(state, "auth.login", true, ip, None, Some("dev".into())).await;
    Some(respond(StatusCode::OK, AuthStage::Authenticated, session_cookie(&state.config, &token, false)))
}

pub async fn state_handler(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Extension(current): Extension<CurrentSession>,
    headers: HeaderMap,
) -> Response {
    let stage = if !state.auth().has_admin {
        AuthStage::SetupRequired
    } else if current.0.is_some() {
        AuthStage::Authenticated
    } else {
        #[cfg(debug_assertions)]
        if let Some(response) = dev_login(&state, &headers, ip).await {
            return response;
        }
        #[cfg(not(debug_assertions))]
        let _ = (&headers, ip);
        AuthStage::LoginRequired
    };
    Json(AuthState { state: stage, user: None }).into_response()
}

pub async fn setup(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    ApiJson(request): ApiJson<SetupRequest>,
) -> ApiResult<Response> {
    let password = Zeroizing::new(request.password);
    if state.auth().has_admin {
        return Err(ApiErr::conflict("管理員已經設定過"));
    }
    throttle_gate(&state, ip).await?;

    let given = request.setup_code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>();
    let given = given.to_ascii_uppercase();
    let matched = match state.auth().setup_code() {
        Some(expected) => bool::from(expected.as_bytes().ct_eq(given.as_bytes())),
        None => false,
    };
    if !matched {
        record_failure(&state, ip).await;
        audit::record(&state, "auth.setup", false, ip, None, None).await;
        return Err(ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_setup_code", "設定碼不正確"));
    }
    validate_password("password", &password)?;

    let dek: Key = Zeroizing::new(crypto::random_bytes::<32>());
    let salt = crypto::random_bytes::<16>();
    let dek_for_wrap = dek.clone();
    let (hash, wrapped) = heavy(&state, move || -> Result<(String, Vec<u8>), String> {
        let hash = crypto::hash_password(password.as_bytes())?;
        let kek = crypto::derive_kek(password.as_bytes(), &salt)?;
        Ok((hash, crypto::seal(&kek, DEK_AAD, &dek_for_wrap[..])))
    })
    .await?
    .map_err(ApiErr::internal)?;

    let inserted = state
        .store
        .call(move |conn| {
            let now = clock::now();
            conn.execute(
                "INSERT OR IGNORE INTO admin (id, password_hash, kdf_salt, wrapped_dek, created_at, password_changed_at)
                 VALUES (1, ?1, ?2, ?3, ?4, ?4)",
                params![hash, salt.to_vec(), wrapped, now],
            )
        })
        .await?;
    if inserted == 0 {
        return Err(ApiErr::conflict("管理員已經設定過"));
    }

    let (token, evicted) = {
        let mut auth = state.auth();
        auth.has_admin = true;
        auth.setup_code = None;
        auth.dek = Some(dek);
        auth.throttle.success(ip);
        auth.create_session()
    };
    state.sessions_ended(&evicted);
    audit::record(&state, "auth.setup", true, ip, None, None).await;

    Ok(respond(StatusCode::CREATED, AuthStage::Authenticated, session_cookie(&state.config, &token, false)))
}

/// 驗證管理員密碼，成功時回傳解開的資料金鑰
async fn verify_admin(state: &AppState, password: Zeroizing<String>) -> ApiResult<Option<Key>> {
    let admin = load_admin(state).await?;
    heavy(state, move || -> Result<Option<Key>, String> {
        if !crypto::verify_password(password.as_bytes(), &admin.password_hash) {
            return Ok(None);
        }
        let kek = crypto::derive_kek(password.as_bytes(), &admin.kdf_salt)?;
        let dek = crypto::open(&kek, DEK_AAD, &admin.wrapped_dek).ok_or("資料金鑰解不開，本地儲存可能已損毀")?;
        let dek: [u8; 32] = dek[..].try_into().map_err(|_| "資料金鑰長度不符")?;
        Ok(Some(Zeroizing::new(dek)))
    })
    .await?
    .map_err(ApiErr::internal)
}

pub async fn login(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    ApiJson(request): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    let password = Zeroizing::new(request.password);
    if !state.auth().has_admin {
        return Err(ApiErr::conflict("尚未設定管理員"));
    }
    throttle_gate(&state, ip).await?;

    let Some(dek) = verify_admin(&state, password).await? else {
        record_failure(&state, ip).await;
        audit::record(&state, "auth.login", false, ip, None, None).await;
        return Err(ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_credentials", "密碼不正確"));
    };

    let (token, evicted) = {
        let mut auth = state.auth();
        auth.dek = Some(dek);
        auth.throttle.success(ip);
        auth.create_session()
    };
    state.sessions_ended(&evicted);
    audit::record(&state, "auth.login", true, ip, None, None).await;

    Ok(respond(StatusCode::OK, AuthStage::Authenticated, session_cookie(&state.config, &token, false)))
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Extension(Owner(session)): Extension<Owner>,
    ApiJson(_): ApiJson<Empty>,
) -> Response {
    state.auth().remove(&session);
    state.sessions_ended(&[session]);
    audit::record(&state, "auth.logout", true, ip, None, None).await;

    respond(StatusCode::OK, AuthStage::LoginRequired, session_cookie(&state.config, "", true))
}

pub async fn change_password(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    ApiJson(request): ApiJson<PasswordChangeRequest>,
) -> ApiResult<Response> {
    let current = Zeroizing::new(request.current_password);
    let new = Zeroizing::new(request.new_password);
    throttle_gate(&state, ip).await?;

    let Some(dek) = verify_admin(&state, current).await? else {
        record_failure(&state, ip).await;
        audit::record(&state, "auth.password_changed", false, ip, None, None).await;
        return Err(ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_credentials", "目前的密碼不正確"));
    };
    validate_password("new_password", &new)?;

    let salt = crypto::random_bytes::<16>();
    let (hash, wrapped) = heavy(&state, move || -> Result<(String, Vec<u8>), String> {
        let hash = crypto::hash_password(new.as_bytes())?;
        let kek = crypto::derive_kek(new.as_bytes(), &salt)?;
        Ok((hash, crypto::seal(&kek, DEK_AAD, &dek[..])))
    })
    .await?
    .map_err(ApiErr::internal)?;

    state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE admin SET password_hash = ?1, kdf_salt = ?2, wrapped_dek = ?3, password_changed_at = ?4
                 WHERE id = 1",
                params![hash, salt.to_vec(), wrapped, clock::now()],
            )
        })
        .await?;

    let ended = {
        let mut auth = state.auth();
        auth.throttle.success(ip);
        auth.remove_all()
    };
    state.sessions_ended(&ended);
    audit::record(&state, "auth.password_changed", true, ip, None, None).await;

    Ok(respond(StatusCode::OK, AuthStage::LoginRequired, session_cookie(&state.config, "", true)))
}
