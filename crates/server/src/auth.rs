//! 設定碼、帳號登入、登入狀態、失敗節流、金鑰包裝

use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    ops::Deref,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header::SET_COOKIE},
    response::{AppendHeaders, IntoResponse, Response},
};
use pgmote_shared::{
    AuthProvider, AuthSource, AuthStage, AuthState, CurrentUser, Empty, Items, LoginRequest, MailSent, MfaLogin,
    MfaMethod, PasswordChangeRequest, Permission, SetupRequest,
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{
    db::params,
    accounts, audit, clock,
    config::Config,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult},
    guard::cookie_value,
    ldap, mfa,
    state::AppState,
};

pub const COOKIE_NAME: &str = "pgmote_session";
const MFA_COOKIE: &str = "pgmote_mfa";
const DEK_AAD: &[u8] = b"pgmote:dek";
const MAX_SESSIONS_PER_USER: usize = 5;
/// 通過密碼後多久內要輸入驗證碼，也是設定驗證器的期限
pub const MFA_WINDOW: Duration = Duration::from_secs(600);
const MAX_MFA_TRIES: u32 = 5;
const MAIL_INTERVAL: Duration = Duration::from_secs(60);
/// 帳號不存在時拿來比對的雜湊，讓回應時間和密碼錯誤一樣
const NO_ACCOUNT_HASH: &str =
    "$argon2id$v=19$m=65536,t=3,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

pub type SessionId = [u8; 32];

/// 發出請求的人
#[derive(Debug, Clone, Copy)]
pub struct Actor {
    pub ip: IpAddr,
    /// 登入的帳號，還沒登入時為空
    pub user: Option<i64>,
}

/// 請求所屬的帳號與它的權限
#[derive(Debug, Clone)]
pub struct Account(Arc<CurrentUser>);

impl Deref for Account {
    type Target = CurrentUser;

    fn deref(&self) -> &CurrentUser {
        &self.0
    }
}

impl Account {
    pub fn require(&self, permission: Permission) -> ApiResult<()> {
        if self.can(permission) { Ok(()) } else { Err(ApiErr::permission_denied(permission)) }
    }
}

/// 請求對應到的登入帳號
#[derive(Debug, Clone)]
pub struct CurrentSession(pub Option<Account>);

/// 已通過登入檢查的請求所屬的登入狀態
#[derive(Debug, Clone, Copy)]
pub struct Owner(pub SessionId);

struct Session {
    account: Account,
    /// 用代理登入時，之後的請求都要帶同一個帳號
    proxy_user: Option<String>,
    created: Instant,
    last_seen: Instant,
}

/// 密碼已通過、還沒輸入驗證碼的登入
struct Pending {
    verified: Verified,
    /// 失敗節流用的名稱
    subject: String,
    created: Instant,
    tries: u32,
    mail: Option<MailCode>,
}

/// 寄到信箱的驗證碼
struct MailCode {
    code: String,
    sent: Instant,
}

impl MailCode {
    fn new(code: String) -> Self {
        Self { code, sent: Instant::now() }
    }

    fn accepts(&self, given: &str) -> bool {
        self.sent.elapsed() < MFA_WINDOW && mfa::email::same_code(&self.code, given)
    }
}

/// 還沒確認的信箱
struct MailSetup {
    address: String,
    code: MailCode,
    tries: u32,
}

/// 還沒確認的驗證器密鑰
struct Enrolling {
    secret: Zeroizing<Vec<u8>>,
    created: Instant,
}

#[derive(Default)]
struct Attempts {
    fails: u32,
    lock_secs: u64,
    locked_until: Option<Instant>,
    last_fail: Option<Instant>,
}

/// 節流以「位址＋帳號」計數；自己登入成功不會讓猜別人密碼的次數歸零
pub type Subject = (IpAddr, String);

/// 登入、設定碼、變更密碼共用的失敗節流
#[derive(Default)]
struct Throttle {
    attempts: HashMap<Subject, Attempts>,
    recent_fails: VecDeque<Instant>,
    global_locked_until: Option<Instant>,
}

fn remaining_secs(until: Instant, now: Instant) -> u64 {
    until.saturating_duration_since(now).as_secs().max(1)
}

impl Throttle {
    /// 鎖定中回傳剩餘秒數，否則回傳這次嘗試要先等待的時間
    fn check(&self, subject: &Subject, now: Instant) -> Result<Duration, u64> {
        if let Some(until) = self.global_locked_until.filter(|until| *until > now && !subject.0.is_loopback()) {
            return Err(remaining_secs(until, now));
        }
        let Some(entry) = self.attempts.get(subject) else { return Ok(Duration::ZERO) };
        if let Some(until) = entry.locked_until.filter(|until| *until > now) {
            return Err(remaining_secs(until, now));
        }
        match entry.fails {
            0 => Ok(Duration::ZERO),
            n => Ok(Duration::from_millis(500 << (n.min(4) - 1))),
        }
    }

    /// 記一次失敗；這次失敗造成鎖定時回傳鎖定秒數
    fn fail(&mut self, subject: Subject, now: Instant) -> Option<u64> {
        let entry = self.attempts.entry(subject).or_default();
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

    fn success(&mut self, subject: &Subject) {
        self.attempts.remove(subject);
    }

    fn cleanup(&mut self, now: Instant) {
        let hour = Duration::from_secs(3600);
        self.attempts.retain(|_, entry| {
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
    needs_setup: bool,
    setup_code: Option<String>,
    sessions: HashMap<SessionId, Session>,
    dek: Option<Key>,
    /// 金鑰檔裡的資料金鑰；有的話沒人登入時也不清除
    file_dek: Option<Key>,
    throttle: Throttle,
    pending: HashMap<SessionId, Pending>,
    enrolling: HashMap<i64, Enrolling>,
    mail_setups: HashMap<i64, MailSetup>,
    /// 每個帳號最近一次寄信的時間
    mailed: HashMap<i64, Instant>,
}

impl Auth {
    pub fn new(needs_setup: bool, file_dek: Option<Key>) -> Self {
        let setup_code = needs_setup.then(|| crypto::base32(&crypto::random_bytes::<20>()));
        Self {
            needs_setup,
            setup_code,
            sessions: HashMap::new(),
            dek: file_dek.clone(),
            file_dek,
            throttle: Throttle::default(),
            pending: HashMap::new(),
            enrolling: HashMap::new(),
            mail_setups: HashMap::new(),
            mailed: HashMap::new(),
        }
    }

    pub fn setup_code(&self) -> Option<&str> {
        self.setup_code.as_deref()
    }

    /// 解開後的資料金鑰
    pub fn dek(&self) -> Option<Key> {
        self.dek.clone()
    }

    /// 由 cookie 值找出未逾時的登入狀態；使用者的操作才更新最後活動時間
    pub fn touch(
        &mut self,
        token: &str,
        config: &Config,
        active: bool,
        proxy_user: Option<&str>,
    ) -> Option<(SessionId, Account)> {
        let raw = crypto::b64url_decode(token)?;
        let id = crypto::sha256(&raw);
        let now = Instant::now();
        let session = self.sessions.get_mut(&id)?;
        if session.proxy_user.is_some() && session.proxy_user.as_deref() != proxy_user {
            return None;
        }
        if now.duration_since(session.last_seen) > config.session_idle
            || now.duration_since(session.created) > config.session_absolute
        {
            return None;
        }
        if active {
            session.last_seen = now;
        }
        Some((id, session.account.clone()))
    }

    /// 建立登入狀態；同一個帳號超過上限時作廢最舊的，回傳 cookie 值、識別與被作廢的識別
    fn create_session(&mut self, account: Account, proxy_user: Option<String>) -> (String, SessionId, Vec<SessionId>) {
        let own = self.sessions.iter().filter(|(_, s)| s.account.id == account.id);
        let mut own = own.map(|(id, s)| (s.created, *id)).collect::<Vec<_>>();
        own.sort_unstable();
        let excess = (own.len() + 1).saturating_sub(MAX_SESSIONS_PER_USER);
        let evicted = own.into_iter().take(excess).map(|(_, id)| id).collect::<Vec<_>>();
        for id in &evicted {
            self.sessions.remove(id);
        }
        let raw = crypto::random_bytes::<32>();
        let id = crypto::sha256(&raw);
        let now = Instant::now();
        self.sessions.insert(id, Session { account, proxy_user, created: now, last_seen: now });
        (crypto::b64url(&raw), id, evicted)
    }

    /// 記下通過密碼的人，回傳 cookie 值；同一個帳號太多時作廢最舊的
    fn add_pending(&mut self, verified: Verified, subject: String) -> String {
        let user = verified.account.user.id;
        let own = self.pending.iter().filter(|(_, p)| p.verified.account.user.id == user);
        let mut own = own.map(|(id, p)| (p.created, *id)).collect::<Vec<_>>();
        own.sort_unstable();
        let excess = (own.len() + 1).saturating_sub(MAX_SESSIONS_PER_USER);
        for (_, id) in own.into_iter().take(excess) {
            self.pending.remove(&id);
        }
        let raw = crypto::random_bytes::<32>();
        self.pending.insert(crypto::sha256(&raw), Pending { verified, subject, created: Instant::now(), tries: 0, mail: None });
        crypto::b64url(&raw)
    }

    fn pending(&mut self, id: &SessionId) -> Option<&mut Pending> {
        self.pending.get_mut(id).filter(|p| p.created.elapsed() < MFA_WINDOW && p.tries < MAX_MFA_TRIES)
    }

    pub fn start_enrolling(&mut self, user: i64, secret: Zeroizing<Vec<u8>>) {
        self.enrolling.insert(user, Enrolling { secret, created: Instant::now() });
    }

    pub fn enrolling(&self, user: i64) -> Option<Zeroizing<Vec<u8>>> {
        self.enrolling.get(&user).filter(|e| e.created.elapsed() < MFA_WINDOW).map(|e| e.secret.clone())
    }

    /// 佔住寄信的名額；太頻繁時回傳還要等幾秒
    pub fn reserve_mail(&mut self, user: i64) -> Result<(), u64> {
        let now = Instant::now();
        if let Some(until) = self.mailed.get(&user).map(|at| *at + MAIL_INTERVAL).filter(|until| *until > now) {
            return Err(remaining_secs(until, now));
        }
        self.mailed.insert(user, now);
        Ok(())
    }

    pub fn release_mail(&mut self, user: i64) {
        self.mailed.remove(&user);
    }

    pub fn start_mail_setup(&mut self, user: i64, address: String, code: String) {
        self.mail_setups.insert(user, MailSetup { address, code: MailCode::new(code), tries: 0 });
    }

    /// 沒有進行中的設定回 None；驗證碼正確才有信箱
    pub fn check_mail_setup(&mut self, user: i64, given: &str) -> Option<Option<String>> {
        let setup = self.mail_setups.get_mut(&user);
        let setup = setup.filter(|s| s.code.sent.elapsed() < MFA_WINDOW && s.tries < MAX_MFA_TRIES)?;
        setup.tries += 1;
        Some(setup.code.accepts(given).then(|| setup.address.clone()))
    }

    /// 啟用或移除後更新這個帳號的登入狀態
    pub fn mfa_changed(&mut self, id: i64, setup_required: bool) {
        self.enrolling.remove(&id);
        self.mail_setups.remove(&id);
        self.pending.retain(|_, p| p.verified.account.user.id != id);
        for session in self.sessions.values_mut().filter(|s| s.account.id == id) {
            let user = CurrentUser { mfa_setup_required: setup_required, ..(*session.account).clone() };
            session.account = Account(Arc::new(user));
        }
    }

    fn lock_if_empty(&mut self) {
        if self.sessions.is_empty() {
            self.dek = self.file_dek.clone();
        }
    }

    fn remove(&mut self, id: &SessionId) -> bool {
        let removed = self.sessions.remove(id).is_some();
        self.lock_if_empty();
        removed
    }

    /// 顯示名稱改了就更新登入狀態裡的那一份
    pub fn rename(&mut self, id: i64, display_name: &str) {
        for session in self.sessions.values_mut().filter(|s| s.account.id == id) {
            let user = CurrentUser { display_name: display_name.into(), ..(*session.account).clone() };
            session.account = Account(Arc::new(user));
        }
    }

    /// 符合條件的帳號目前的登入狀態
    pub fn sessions_where(&self, matches: impl Fn(i64) -> bool) -> Vec<SessionId> {
        self.sessions.iter().filter(|(_, s)| matches(s.account.id)).map(|(id, _)| *id).collect()
    }

    /// 結束符合條件的帳號的所有登入狀態
    pub fn end_sessions(&mut self, matches: impl Fn(&CurrentUser) -> bool) -> Vec<SessionId> {
        let ended =
            self.sessions.iter().filter(|(_, s)| matches(&s.account)).map(|(id, _)| *id).collect::<Vec<_>>();
        for id in &ended {
            self.sessions.remove(id);
        }
        self.pending.retain(|_, p| !matches(&p.verified.account.user));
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
        self.pending.retain(|_, p| p.created.elapsed() < MFA_WINDOW);
        self.enrolling.retain(|_, e| e.created.elapsed() < MFA_WINDOW);
        self.mail_setups.retain(|_, s| s.code.sent.elapsed() < MFA_WINDOW);
        self.mailed.retain(|_, at| at.elapsed() < MAIL_INTERVAL);
        self.throttle.cleanup(now);
        expired
    }
}

pub fn cookie(config: &Config, name: &str, value: &str, max_age: Option<u64>) -> HeaderValue {
    let mut cookie = format!("{name}={value}; HttpOnly; SameSite=Strict; Path=/");
    if config.tls_enabled() || !config.trusted_proxies.is_empty() {
        cookie.push_str("; Secure");
    }
    if let Some(secs) = max_age {
        cookie.push_str(&format!("; Max-Age={secs}"));
    }
    HeaderValue::from_str(&cookie).expect("cookie 只含可見字元")
}

pub fn session_cookie(config: &Config, value: &str, clear: bool) -> HeaderValue {
    cookie(config, COOKIE_NAME, value, clear.then_some(0))
}

fn respond(status: StatusCode, user: Option<CurrentUser>, cookie: HeaderValue) -> Response {
    let state = if user.is_some() { AuthStage::Authenticated } else { AuthStage::LoginRequired };
    (status, [(SET_COOKIE, cookie)], Json(AuthState { state, user, methods: Vec::new() })).into_response()
}

fn mfa_required(methods: Vec<MfaMethod>) -> Json<AuthState> {
    Json(AuthState { state: AuthStage::MfaRequired, user: None, methods })
}

/// 帳號密碼規則：12 到 128 字元，不可全為同一字元
pub fn validate_password(field: &str, password: &str) -> ApiResult<()> {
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
pub async fn throttle_gate(state: &AppState, subject: &Subject) -> ApiResult<()> {
    let delay = state.auth().throttle.check(subject, Instant::now()).map_err(ApiErr::locked)?;
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
        state.auth().throttle.check(subject, Instant::now()).map_err(ApiErr::locked)?;
    }
    Ok(())
}

pub async fn record_failure(state: &AppState, who: Actor, subject: Subject) {
    let locked = state.auth().throttle.fail(subject, Instant::now());
    if let Some(secs) = locked {
        audit::record(state, "auth.locked", true, who, None, Some(secs.to_string())).await;
    }
}

/// 在阻塞執行緒上跑 argon2，同時只跑一個
pub async fn heavy<T: Send + 'static>(state: &AppState, work: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    let _permit = state.argon.acquire().await.map_err(ApiErr::internal)?;
    tokio::task::spawn_blocking(work).await.map_err(ApiErr::internal)
}

/// 一組新密碼要存的內容；手上沒有資料金鑰時不包
pub struct NewPassword {
    pub hash: String,
    pub salt: Vec<u8>,
    pub wrapped_dek: Option<Vec<u8>>,
}

pub async fn hash_new_password(state: &AppState, password: Zeroizing<String>, dek: Option<Key>) -> ApiResult<NewPassword> {
    heavy(state, move || -> Result<NewPassword, String> {
        let salt = crypto::random_bytes::<16>();
        let hash = crypto::hash_password(password.as_bytes())?;
        let wrapped_dek = match dek {
            Some(dek) => Some(crypto::seal(&crypto::derive_kek(password.as_bytes(), &salt)?, DEK_AAD, &dek[..])),
            None => None,
        };
        Ok(NewPassword { hash, salt: salt.to_vec(), wrapped_dek })
    })
    .await?
    .map_err(ApiErr::internal)
}

/// 身分驗證通過的帳號
pub struct Verified {
    pub account: accounts::Account,
    pub dek: Option<Key>,
    pub proxy_user: Option<String>,
}

pub fn unwrap_dek(kek: &Key, wrapped: &[u8]) -> Result<Key, String> {
    let dek = crypto::open(kek, DEK_AAD, wrapped).ok_or("資料金鑰解不開，本地儲存可能已損毀")?;
    let dek: [u8; 32] = dek[..].try_into().map_err(|_| "資料金鑰長度不符")?;
    Ok(Zeroizing::new(dek))
}

/// 驗證密碼並解開資料金鑰；帳號不存在、停用、密碼錯誤一律回 None，花的時間也一樣
async fn verify(
    state: &AppState,
    account: Option<accounts::Account>,
    password: Zeroizing<String>,
) -> ApiResult<Option<Verified>> {
    let (shared, file) = {
        let auth = state.auth();
        (auth.dek(), auth.file_dek.clone())
    };
    let verified = heavy(state, move || -> Result<_, String> {
        let hash = account.as_ref().and_then(|a| a.password_hash.as_deref());
        let matched = crypto::verify_password(password.as_bytes(), hash.unwrap_or(NO_ACCOUNT_HASH)) && hash.is_some();
        let Some(account) = account.filter(|a| matched && !a.disabled) else { return Ok(None) };

        let salt = account.kdf_salt.as_deref().ok_or("帳號資料不完整，本地儲存可能已損毀")?;
        let kek = crypto::derive_kek(password.as_bytes(), salt)?;
        if let Some(wrapped) = &account.wrapped_dek {
            let dek = unwrap_dek(&kek, wrapped)?;
            if file.is_some_and(|file| file != dek) {
                return Err("金鑰檔和帳號的資料金鑰不同，請重新執行 pgmote export-key".into());
            }
            return Ok(Some((Verified { account, dek: Some(dek), proxy_user: None }, None)));
        }
        Ok(Some((Verified { account, dek: shared, proxy_user: None }, Some(kek))))
    })
    .await?
    .map_err(ApiErr::internal)?;

    let Some((mut verified, kek)) = verified else { return Ok(None) };
    if let Some(kek) = kek {
        verified.dek = adopt_dek(state, verified.account.user.id, kek, verified.dek).await?;
    }
    Ok(Some(verified))
}

/// 重設過的帳號還沒有資料金鑰：別的帳號登入中就補包一份；已經沒有人解得開時換一把新的
async fn adopt_dek(state: &AppState, id: i64, kek: Key, shared: Option<Key>) -> ApiResult<Option<Key>> {
    state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let dek = match shared {
                Some(dek) => dek,
                None if accounts::vault_exists(&tx)? => return Ok(None),
                None => {
                    accounts::clear_secrets(&tx)?;
                    Zeroizing::new(crypto::random_bytes::<32>())
                }
            };
            let wrapped = crypto::seal(&kek, DEK_AAD, &dek[..]);
            tx.execute("UPDATE users SET wrapped_dek = ?1 WHERE id = ?2", params![wrapped, id])?;
            tx.commit()?;
            Ok(Some(dek))
        })
        .await
        .map_err(ApiErr::from)
}

/// 要本人再輸入一次密碼才能做的事；回傳解開的資料金鑰
pub async fn confirm_password(
    state: &AppState,
    who: Actor,
    account: &Account,
    password: String,
    action: &'static str,
) -> ApiResult<Option<Key>> {
    if !account.source.asks_password() {
        return Err(ApiErr::conflict("這個帳號的密碼與兩階段驗證由外部的登入服務負責"));
    }
    let subject = (who.ip, account.username.to_ascii_lowercase());
    throttle_gate(state, &subject).await?;
    let id = account.id;
    let password = Zeroizing::new(password);
    let stored = state.store.call(move |conn| accounts::by_id(conn, id)).await?;
    let verified = match stored {
        Some(stored) if stored.user.source == AuthSource::Ldap => ldap::confirm(state, stored, &password).await?,
        stored => verify(state, stored, password).await?,
    };
    let Some(verified) = verified else {
        record_failure(state, who, subject).await;
        audit::record(state, action, false, who, None, None).await;
        return Err(invalid_credentials("密碼不正確"));
    };
    state.auth().throttle.success(&subject);
    Ok(verified.dek)
}

/// 建立登入狀態後重讀帳號；這段期間被停用、換角色、改密碼、動過兩階段驗證就作廢，不會留下舊權限
/// 啟用了兩階段驗證的帳號，呼叫前要先驗過
pub async fn start_session(state: &AppState, verified: Verified) -> ApiResult<Option<(String, CurrentUser)>> {
    let Verified { account, dek, proxy_user } = verified;
    let mut user = account.user.clone();
    user.mfa_setup_required = state.config.login.require_mfa && !account.mfa && user.source.asks_password();
    let (token, session, evicted) = {
        let mut auth = state.auth();
        if let Some(dek) = dek {
            auth.dek = Some(dek);
        }
        auth.create_session(Account(Arc::new(user.clone())), proxy_user)
    };
    state.sessions_ended(&evicted);

    let id = user.id;
    let fresh = state
        .store
        .call(move |conn| {
            conn.execute("UPDATE users SET last_login_at = ?1 WHERE id = ?2", params![clock::now(), id])?;
            accounts::by_id(conn, id)
        })
        .await;
    let unchanged = matches!(&fresh, Ok(Some(fresh))
        if !fresh.disabled && fresh.user == account.user && fresh.password_hash == account.password_hash
            && fresh.mfa == account.mfa);
    if !unchanged {
        state.auth().remove(&session);
        fresh?;
        return Ok(None);
    }
    Ok(Some((token, user)))
}

pub fn invalid_credentials(message: &str) -> ApiErr {
    ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_credentials", message)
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
async fn dev_login(state: &AppState, headers: &HeaderMap, who: Actor) -> Option<Response> {
    let same_origin = headers.get("sec-fetch-site").is_some_and(|site| site == "same-origin");
    if !same_origin || !who.ip.is_loopback() {
        return None;
    }
    let password = dev_password(&state.config)?;
    let account = state.store.call(|conn| accounts::by_name(conn, accounts::ADMIN)).await.ok()?;
    if account.as_ref().is_some_and(|account| account.mfa) {
        return None;
    }
    let (token, user) = start_session(state, verify(state, account, password).await.ok()??).await.ok()??;
    let who = Actor { user: Some(user.id), ..who };
    audit::record(state, "auth.login", true, who, None, Some("dev".into())).await;
    Some(respond(StatusCode::OK, Some(user), session_cookie(&state.config, &token, false)))
}

/// 還沒設定管理員時，其他登入方式都不能用
pub fn require_ready(state: &AppState) -> ApiResult<()> {
    if state.auth().needs_setup { Err(ApiErr::conflict("尚未設定管理員")) } else { Ok(()) }
}

pub async fn providers(State(state): State<AppState>) -> Json<Items<AuthProvider>> {
    let login = &state.config.login;
    let items = login.sources.iter().map(|id| AuthProvider { id: *id, label: login.label(*id).to_owned() }).collect();
    Json(Items { items })
}

pub async fn state_handler(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(current): Extension<CurrentSession>,
    headers: HeaderMap,
) -> Response {
    let needs_setup = state.auth().needs_setup;
    let stage = if needs_setup {
        AuthStage::SetupRequired
    } else if let Some(account) = current.0 {
        let user = Some((*account).clone());
        return Json(AuthState { state: AuthStage::Authenticated, user, methods: Vec::new() }).into_response();
    } else {
        if let Ok((_, waiting)) = pending_login(&state, &headers)
            && let Ok(methods) = mfa::methods(&state, waiting.user).await
        {
            return mfa_required(methods).into_response();
        }
        #[cfg(debug_assertions)]
        if let Some(response) = dev_login(&state, &headers, who).await {
            return response;
        }
        #[cfg(not(debug_assertions))]
        let _ = (&headers, who);
        AuthStage::LoginRequired
    };
    Json(AuthState { state: stage, user: None, methods: Vec::new() }).into_response()
}

/// 設定管理員密碼；網頁的首次設定與設定精靈共用
pub async fn create_admin(state: &AppState, password: Zeroizing<String>) -> ApiResult<Verified> {
    validate_password("password", &password)?;

    // 還有其他帳號時資料金鑰在他們手上，這裡不能另外產生一把
    let file = state.auth().file_dek.clone();
    let dek = match state.store.call(|conn| accounts::vault_exists(conn)).await? {
        _ if file.is_some() => file,
        true => None,
        false => Some(Zeroizing::new(crypto::random_bytes::<32>())),
    };
    let new = hash_new_password(state, password, dek.clone()).await?;
    let account = state
        .store
        .call(move |conn| {
            let set = conn.execute(
                "UPDATE users SET password_hash = ?1, kdf_salt = ?2, wrapped_dek = ?3, password_changed_at = ?4
                 WHERE username = ?5 AND password_hash IS NULL",
                params![new.hash, new.salt, new.wrapped_dek, clock::now(), accounts::ADMIN],
            )?;
            if set == 0 { Ok(None) } else { accounts::by_name(conn, accounts::ADMIN) }
        })
        .await?
        .ok_or_else(|| ApiErr::conflict("管理員已經設定過"))?;
    Ok(Verified { account, dek, proxy_user: None })
}

/// 用本地帳號的密碼登入這個程序，不建立登入狀態；指令使用
pub async fn unlock(state: &AppState, username: String, password: Zeroizing<String>) -> ApiResult<Option<Verified>> {
    let account = state.store.call(move |conn| accounts::by_name(conn, &username)).await?;
    verify(state, account.filter(|account| account.user.source == AuthSource::Local), password).await
}

/// 指令通過驗證之後的帳號；資料金鑰只留在這個程序
pub fn adopt(state: &AppState, verified: Verified) -> Account {
    if let Some(dek) = verified.dek {
        state.auth().dek = Some(dek);
    }
    Account(Arc::new(verified.account.user))
}

pub async fn setup(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<SetupRequest>,
) -> ApiResult<Response> {
    let password = Zeroizing::new(request.password);
    if !state.auth().needs_setup {
        return Err(ApiErr::conflict("管理員已經設定過"));
    }
    let subject = (who.ip, String::new());
    throttle_gate(&state, &subject).await?;

    let given = request.setup_code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>();
    let given = given.to_ascii_uppercase();
    let matched = match state.auth().setup_code() {
        Some(expected) => bool::from(expected.as_bytes().ct_eq(given.as_bytes())),
        None => false,
    };
    if !matched {
        record_failure(&state, who, subject).await;
        audit::record(&state, "auth.setup", false, who, None, None).await;
        return Err(ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_setup_code", "設定碼不正確"));
    }
    let verified = create_admin(&state, password).await?;

    {
        let mut auth = state.auth();
        auth.needs_setup = false;
        auth.setup_code = None;
        auth.throttle.success(&subject);
    }
    let (token, user) = start_session(&state, verified).await?.ok_or_else(ApiErr::unauthenticated)?;
    audit::record(&state, "auth.setup", true, Actor { user: Some(user.id), ..who }, None, None).await;

    Ok(respond(StatusCode::CREATED, Some(user), session_cookie(&state.config, &token, false)))
}

/// 密碼通過之後：啟用了兩階段驗證就先等驗證碼，否則建立登入狀態；帳號剛好被改動時回 None
pub async fn admit(
    state: &AppState,
    who: Actor,
    subject: &Subject,
    verified: Verified,
    target: Option<&'static str>,
) -> ApiResult<Option<Response>> {
    // 失敗次數留到驗證碼也通過才歸零，否則重新登入就能一直猜
    if verified.account.mfa {
        let methods = mfa::methods(state, verified.account.user.id).await?;
        let token = state.auth().add_pending(verified, subject.1.clone());
        let cookie = cookie(&state.config, MFA_COOKIE, &token, Some(MFA_WINDOW.as_secs()));
        return Ok(Some(([(SET_COOKIE, cookie)], mfa_required(methods)).into_response()));
    }
    let Some((token, user)) = start_session(state, verified).await? else { return Ok(None) };
    state.auth().throttle.success(subject);
    audit::record(state, "auth.login", true, who, None, target.map(Into::into)).await;
    Ok(Some(respond(StatusCode::OK, Some(user), session_cookie(&state.config, &token, false))))
}

pub async fn login(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    let password = Zeroizing::new(request.password);
    require_ready(&state)?;
    if !state.config.login.enabled(AuthSource::Local) {
        return Err(ApiErr::source_disabled());
    }
    let username = request.username.trim().chars().take(64).collect::<String>().to_ascii_lowercase();
    let subject = (who.ip, username.clone());
    throttle_gate(&state, &subject).await?;

    let account = state.store.call(move |conn| accounts::by_name(conn, &username)).await?;
    // 只有帳號存在才記名稱，免得把誤填在帳號欄的密碼寫進紀錄
    let who = Actor { user: account.as_ref().map(|a| a.user.id), ..who };
    let admitted = match verify(&state, account, password).await? {
        Some(verified) => admit(&state, who, &subject, verified, None).await?,
        None => None,
    };
    if let Some(response) = admitted {
        return Ok(response);
    }
    record_failure(&state, who, subject).await;
    audit::record(&state, "auth.login", false, who, None, None).await;
    Err(invalid_credentials("帳號或密碼不正確"))
}

/// 待驗證的登入裡，第二步需要的資料
struct Waiting {
    user: i64,
    subject: String,
    dek: Option<Key>,
}

fn pending_login(state: &AppState, headers: &HeaderMap) -> ApiResult<(SessionId, Waiting)> {
    let raw = cookie_value(headers, MFA_COOKIE).and_then(crypto::b64url_decode);
    let id = crypto::sha256(&raw.ok_or_else(mfa_expired)?);
    let mut auth = state.auth();
    let pending = auth.pending(&id).ok_or_else(mfa_expired)?;
    let user = pending.verified.account.user.id;
    Ok((id, Waiting { user, subject: pending.subject.clone(), dek: pending.verified.dek.clone() }))
}

fn mfa_expired() -> ApiErr {
    ApiErr::new(StatusCode::UNAUTHORIZED, "unauthenticated", "等待驗證碼的時間過了，或試了太多次，請重新輸入帳號與密碼")
}

pub async fn mfa_login(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<MfaLogin>,
) -> ApiResult<Response> {
    let (id, waiting) = pending_login(&state, &headers)?;
    let who = Actor { user: Some(waiting.user), ..who };
    let subject = (who.ip, waiting.subject);
    throttle_gate(&state, &subject).await?;
    // 先記次數再比對，同時送出多個請求也不會超過上限
    state.auth().pending(&id).ok_or_else(mfa_expired)?.tries += 1;

    let method = mfa::name(request.method);
    let passed = match request.method {
        MfaMethod::Email => {
            let auth = state.auth();
            let mail = auth.pending.get(&id).and_then(|pending| pending.mail.as_ref());
            mail.is_some_and(|mail| mail.accepts(&request.code))
        }
        other => mfa::check(&state, waiting.user, waiting.dek, other, &request.code).await?,
    };
    if !passed {
        record_failure(&state, who, subject).await;
        audit::record(&state, "auth.mfa", false, who, None, Some(method.into())).await;
        return Err(ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_code", "驗證碼不正確，或已經用過"));
    }
    let pending = state.auth().pending.remove(&id).ok_or_else(mfa_expired)?;
    let (token, user) = start_session(&state, pending.verified).await?.ok_or_else(mfa_expired)?;
    state.auth().throttle.success(&subject);
    if request.method == MfaMethod::Recovery {
        audit::record(&state, "auth.mfa", true, who, None, Some(method.into())).await;
    }
    audit::record(&state, "auth.login", true, who, None, None).await;

    let clear = cookie(&state.config, MFA_COOKIE, "", Some(0));
    let signed = respond(StatusCode::OK, Some(user), session_cookie(&state.config, &token, false));
    Ok((AppendHeaders([(SET_COOKIE, clear)]), signed).into_response())
}

/// 把這次登入的驗證碼寄到信箱
pub async fn mfa_send(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    headers: HeaderMap,
    ApiJson(_): ApiJson<Empty>,
) -> ApiResult<Json<MailSent>> {
    let (id, waiting) = pending_login(&state, &headers)?;
    throttle_gate(&state, &(who.ip, waiting.subject)).await?;
    let (sent, code) = mfa::email::send_login_code(&state, waiting.user, waiting.dek).await?;
    state.auth().pending(&id).ok_or_else(mfa_expired)?.mail = Some(MailCode::new(code));
    Ok(Json(sent))
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(Owner(session)): Extension<Owner>,
    ApiJson(_): ApiJson<Empty>,
) -> Response {
    state.auth().remove(&session);
    state.sessions_ended(&[session]);
    audit::record(&state, "auth.logout", true, who, None, None).await;

    respond(StatusCode::OK, None, session_cookie(&state.config, "", true))
}

pub async fn change_password(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<PasswordChangeRequest>,
) -> ApiResult<Response> {
    let current = Zeroizing::new(request.current_password);
    let new = Zeroizing::new(request.new_password);
    if account.source != AuthSource::Local {
        return Err(ApiErr::conflict("這個帳號的密碼不在 pgMote，請到公司的帳號系統變更"));
    }
    let id = account.id;
    let subject = (who.ip, account.username.to_ascii_lowercase());
    throttle_gate(&state, &subject).await?;

    let same = current == new;
    let stored = state.store.call(move |conn| accounts::by_id(conn, id)).await?;
    let Some(verified) = verify(&state, stored, current).await? else {
        record_failure(&state, who, subject).await;
        audit::record(&state, "auth.password_changed", false, who, None, None).await;
        return Err(invalid_credentials("目前的密碼不正確"));
    };
    validate_password("new_password", &new)?;
    if same {
        return Err(ApiErr::field("new_password", "新密碼不可以和目前的密碼相同"));
    }

    // 驗證後到寫入前密碼又被管理員重設的話，以重設的為準
    let old_hash = verified.account.password_hash;
    let new = hash_new_password(&state, new, verified.dek).await?;
    let changed = state
        .store
        .call(move |conn| {
            conn.execute(
                "UPDATE users SET password_hash = ?1, kdf_salt = ?2, wrapped_dek = ?3, password_changed_at = ?4,
                    must_change_password = 0
                 WHERE id = ?5 AND password_hash = ?6",
                params![new.hash, new.salt, new.wrapped_dek, clock::now(), id, old_hash],
            )
        })
        .await?;
    if changed == 0 {
        return Err(ApiErr::conflict("密碼剛剛被重設，請重新登入"));
    }

    let ended = {
        let mut auth = state.auth();
        auth.throttle.success(&subject);
        auth.end_sessions(|user| user.id == id)
    };
    state.sessions_ended(&ended);
    audit::record(&state, "auth.password_changed", true, who, None, None).await;

    Ok(respond(StatusCode::OK, None, session_cookie(&state.config, "", true)))
}
