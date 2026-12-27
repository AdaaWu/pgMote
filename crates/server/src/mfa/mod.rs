//! 兩階段驗證：驗證器 App 的一次性密碼（RFC 6238）、信箱驗證碼與備用碼

pub mod email;

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Extension, Json,
    extract::State,
    http::StatusCode,
};
use hmac::{Hmac, KeyInit, Mac};
use pgmote_shared::{Empty, MfaCode, MfaMethod, MfaPassword, MfaStatus, RecoveryCodes, TotpSecret};
use rusqlite::{Connection, OptionalExtension, params};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{
    accounts, audit,
    auth::{self, Account, Actor},
    clock,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult},
    https,
    state::AppState,
};

const STEP_SECS: u64 = 30;
const RECOVERY_CODES: usize = 10;

pub fn name(method: MfaMethod) -> &'static str {
    match method {
        MfaMethod::Totp => "totp",
        MfaMethod::Email => "email",
        MfaMethod::Recovery => "recovery",
    }
}

fn code_at(secret: &[u8], step: i64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("HMAC 接受任何長度的金鑰");
    mac.update(&step.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let at = usize::from(hash[19] & 15);
    let value = u32::from_be_bytes([hash[at], hash[at + 1], hash[at + 2], hash[at + 3]]) & 0x7fff_ffff;
    format!("{:06}", value % 1_000_000)
}

/// 驗證碼屬於哪個時間窗；前後各容許一個
fn matching_step(secret: &[u8], code: &str) -> Option<i64> {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let now = i64::try_from(secs / STEP_SECS).ok()?;
    let code = code.split_whitespace().collect::<String>();
    (now - 1..=now + 1).find(|step| code_at(secret, *step).as_bytes().ct_eq(code.as_bytes()).into())
}

fn secret_aad(user: i64, method: MfaMethod) -> Vec<u8> {
    format!("pgmote:mfa:{user}:{}", name(method)).into_bytes()
}

fn recovery_hash(code: &str) -> [u8; 32] {
    let code = code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    crypto::sha256(code.as_bytes())
}

fn enabled(conn: &Connection, user: i64, method: MfaMethod) -> rusqlite::Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM user_mfa WHERE user_id = ?1 AND method = ?2)";
    conn.query_row(sql, params![user, name(method)], |row| row.get(0))
}

fn any_enabled(conn: &Connection, user: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM user_mfa WHERE user_id = ?1)", [user], |row| row.get(0))
}

fn recovery_left(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM recovery_codes WHERE user_id = ?1", [user], |row| row.get(0))
}

/// 這個帳號登入時可以用的方式
pub async fn methods(state: &AppState, user: i64) -> ApiResult<Vec<MfaMethod>> {
    let methods = state.store.call(move |conn| {
        let mut found = Vec::new();
        for method in [MfaMethod::Totp, MfaMethod::Email] {
            if enabled(conn, user, method)? {
                found.push(method);
            }
        }
        if recovery_left(conn, user)? > 0 {
            found.push(MfaMethod::Recovery);
        }
        Ok(found)
    });
    Ok(methods.await?)
}

/// 比對並用掉驗證器的數字或備用碼；同一組同時送兩次只有一次成功
pub async fn check(state: &AppState, user: i64, dek: Option<Key>, method: MfaMethod, code: &str) -> ApiResult<bool> {
    if method == MfaMethod::Recovery {
        let hash = recovery_hash(code);
        let used = state.store.call(move |conn| {
            conn.execute("DELETE FROM recovery_codes WHERE user_id = ?1 AND code_hash = ?2", params![user, hash])
        });
        return Ok(used.await? == 1);
    }

    let dek = dek.ok_or_else(ApiErr::vault_locked)?;
    let sealed = state
        .store
        .call(move |conn| {
            let sql = "SELECT secret_enc FROM user_mfa WHERE user_id = ?1 AND method = 'totp'";
            conn.query_row(sql, [user], |row| row.get::<_, Vec<u8>>(0)).optional()
        })
        .await?;
    let Some(sealed) = sealed else { return Ok(false) };
    let secret = crypto::open(&dek, &secret_aad(user, MfaMethod::Totp), &sealed)
        .ok_or_else(|| ApiErr::internal("驗證器密鑰解不開，本地儲存可能已損毀"))?;
    let Some(step) = matching_step(&secret, code) else { return Ok(false) };
    let used = state.store.call(move |conn| {
        let sql = "UPDATE user_mfa SET last_step = ?1 WHERE user_id = ?2 AND method = 'totp' AND last_step < ?1";
        conn.execute(sql, params![step, user])
    });
    Ok(used.await? == 1)
}

pub async fn status(State(state): State<AppState>, Extension(account): Extension<Account>) -> ApiResult<Json<MfaStatus>> {
    let id = account.id;
    let (totp, has_email, recovery_left) = state
        .store
        .call(move |conn| {
            Ok((enabled(conn, id, MfaMethod::Totp)?, enabled(conn, id, MfaMethod::Email)?, recovery_left(conn, id)?))
        })
        .await?;
    let email = if has_email {
        let dek = state.auth().dek().ok_or_else(ApiErr::vault_locked)?;
        email::address(&state, id, &dek).await?
    } else {
        None
    };
    let (required, mail_ready) = (state.config.login.require_mfa, state.config.smtp.is_some());
    Ok(Json(MfaStatus { totp, email, recovery_left, required, mail_ready }))
}

fn already_enabled(method: MfaMethod) -> ApiErr {
    ApiErr::conflict(match method {
        MfaMethod::Email => "已經啟用信箱驗證碼，要換信箱請先移除",
        _ => "已經啟用驗證器，要換一支手機請先移除",
    })
}

fn setup_expired() -> ApiErr {
    ApiErr::conflict("設定已經過期，請重新開始")
}

fn invalid_code(message: &str) -> ApiErr {
    ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_code", message)
}

/// 存下新的驗證方式；第一種方式會附上備用碼
async fn enable(
    state: &AppState,
    who: Actor,
    id: i64,
    method: MfaMethod,
    secret: &[u8],
    step: i64,
) -> ApiResult<Json<RecoveryCodes>> {
    let dek = state.auth().dek().ok_or_else(ApiErr::vault_locked)?;
    let sealed = crypto::seal(&dek, &secret_aad(id, method), secret);
    let codes = (0..RECOVERY_CODES).map(|_| crypto::base32(&crypto::random_bytes::<10>())).collect::<Vec<_>>();
    let hashes = codes.iter().map(|code| recovery_hash(code)).collect::<Vec<_>>();
    let first = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let first = !any_enabled(&tx, id)?;
            let added = tx.execute(
                "INSERT INTO user_mfa (user_id, method, secret_enc, last_step, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO NOTHING",
                params![id, name(method), sealed, step, clock::now()],
            )?;
            if added == 0 {
                return Ok(Err(already_enabled(method)));
            }
            if first {
                tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [id])?;
                for hash in hashes {
                    tx.execute("INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, ?2)", params![id, hash])?;
                }
            }
            tx.commit()?;
            Ok(Ok(first))
        })
        .await??;
    state.auth().mfa_changed(id, false);
    audit::record(state, "mfa.enabled", true, who, None, Some(name(method).into())).await;

    let grouped = |code: String| [&code[..4], &code[4..8], &code[8..12], &code[12..]].join("-");
    let recovery_codes = if first { codes.into_iter().map(grouped).collect() } else { Vec::new() };
    Ok(Json(RecoveryCodes { recovery_codes }))
}

async fn remove(
    state: AppState,
    who: Actor,
    account: Account,
    method: MfaMethod,
    password: String,
) -> ApiResult<Json<Empty>> {
    let id = account.id;
    if !state.store.call(move |conn| enabled(conn, id, method)).await? {
        return Err(ApiErr::not_found());
    }
    auth::confirm_password(&state, who, &account, password, "mfa.removed").await?;

    let left = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM user_mfa WHERE user_id = ?1 AND method = ?2", params![id, name(method)])?;
            let left = any_enabled(&tx, id)?;
            if !left {
                accounts::clear_mfa(&tx, id)?;
            }
            tx.commit()?;
            Ok(left)
        })
        .await?;
    let required = state.config.login.require_mfa && !left;
    state.auth().mfa_changed(id, required);
    audit::record(&state, "mfa.removed", true, who, None, Some(name(method).into())).await;
    Ok(Json(Empty {}))
}

pub async fn totp_start(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaPassword>,
) -> ApiResult<Json<TotpSecret>> {
    let id = account.id;
    if state.store.call(move |conn| enabled(conn, id, MfaMethod::Totp)).await? {
        return Err(already_enabled(MfaMethod::Totp));
    }
    auth::confirm_password(&state, who, &account, request.password, "mfa.enabled")
        .await?
        .ok_or_else(ApiErr::vault_locked)?;

    let raw = Zeroizing::new(crypto::random_bytes::<20>().to_vec());
    let secret = crypto::base32(&raw);
    state.auth().start_enrolling(id, raw);
    let uri = format!("otpauth://totp/pgMote:{}?secret={secret}&issuer=pgMote", https::encode(&account.username));
    Ok(Json(TotpSecret { secret, uri }))
}

pub async fn totp_verify(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaCode>,
) -> ApiResult<Json<RecoveryCodes>> {
    let secret = state.auth().enrolling(account.id).ok_or_else(setup_expired)?;
    let step = matching_step(&secret, &request.code)
        .ok_or_else(|| invalid_code("驗證碼不正確，請確認手機的時間準確"))?;
    enable(&state, who, account.id, MfaMethod::Totp, &secret, step).await
}

pub async fn totp_remove(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaPassword>,
) -> ApiResult<Json<Empty>> {
    remove(state, who, account, MfaMethod::Totp, request.password).await
}

pub async fn email_remove(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaPassword>,
) -> ApiResult<Json<Empty>> {
    remove(state, who, account, MfaMethod::Email, request.password).await
}
