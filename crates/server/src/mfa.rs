//! 兩階段驗證：驗證器 App 的一次性密碼（RFC 6238）與備用碼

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
    state::AppState,
};

const STEP_SECS: u64 = 30;
const RECOVERY_CODES: usize = 10;

pub fn name(method: MfaMethod) -> &'static str {
    match method {
        MfaMethod::Totp => "totp",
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

fn secret_aad(user: i64) -> Vec<u8> {
    format!("pgmote:mfa:{user}:totp").into_bytes()
}

fn recovery_hash(code: &str) -> [u8; 32] {
    let code = code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    crypto::sha256(code.as_bytes())
}

fn enabled(conn: &Connection, user: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM user_mfa WHERE user_id = ?1)", [user], |row| row.get(0))
}

fn recovery_left(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM recovery_codes WHERE user_id = ?1", [user], |row| row.get(0))
}

/// 這個帳號登入時可以用的方式
pub async fn methods(state: &AppState, user: i64) -> ApiResult<Vec<MfaMethod>> {
    let left = state.store.call(move |conn| recovery_left(conn, user)).await?;
    Ok(if left > 0 { vec![MfaMethod::Totp, MfaMethod::Recovery] } else { vec![MfaMethod::Totp] })
}

/// 比對並用掉驗證碼；同一組同時送兩次只有一次成功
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
    let secret = crypto::open(&dek, &secret_aad(user), &sealed)
        .ok_or_else(|| ApiErr::internal("驗證器密鑰解不開，本地儲存可能已損毀"))?;
    let Some(step) = matching_step(&secret, code) else { return Ok(false) };
    let used = state.store.call(move |conn| {
        let sql = "UPDATE user_mfa SET last_step = ?1 WHERE user_id = ?2 AND method = 'totp' AND last_step < ?1";
        conn.execute(sql, params![step, user])
    });
    Ok(used.await? == 1)
}

pub async fn status(State(state): State<AppState>, Extension(account): Extension<Account>) -> ApiResult<Json<MfaStatus>> {
    let (id, required) = (account.id, state.config.login.require_mfa);
    let status = state.store.call(move |conn| {
        Ok(MfaStatus { totp: enabled(conn, id)?, recovery_left: recovery_left(conn, id)?, required })
    });
    Ok(Json(status.await?))
}

fn already_enabled() -> ApiErr {
    ApiErr::conflict("已經啟用驗證器，要換一支手機請先移除")
}

pub async fn totp_start(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaPassword>,
) -> ApiResult<Json<TotpSecret>> {
    let id = account.id;
    if state.store.call(move |conn| enabled(conn, id)).await? {
        return Err(already_enabled());
    }
    auth::confirm_password(&state, who, &account, request.password, "mfa.enabled")
        .await?
        .ok_or_else(ApiErr::vault_locked)?;

    let raw = Zeroizing::new(crypto::random_bytes::<20>().to_vec());
    let secret = crypto::base32(&raw);
    state.auth().start_enrolling(id, raw);
    let uri = format!("otpauth://totp/pgMote:{}?secret={secret}&issuer=pgMote", account.username);
    Ok(Json(TotpSecret { secret, uri }))
}

pub async fn totp_verify(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaCode>,
) -> ApiResult<Json<RecoveryCodes>> {
    let id = account.id;
    let (secret, dek) = {
        let auth = state.auth();
        (auth.enrolling(id), auth.dek())
    };
    let secret = secret.ok_or_else(|| ApiErr::conflict("設定已經過期，請重新開始"))?;
    let dek = dek.ok_or_else(ApiErr::vault_locked)?;
    let step = matching_step(&secret, &request.code)
        .ok_or_else(|| ApiErr::new(StatusCode::UNAUTHORIZED, "invalid_code", "驗證碼不正確，請確認手機的時間準確"))?;

    let sealed = crypto::seal(&dek, &secret_aad(id), &secret);
    let codes = (0..RECOVERY_CODES).map(|_| crypto::base32(&crypto::random_bytes::<10>())).collect::<Vec<_>>();
    let hashes = codes.iter().map(|code| recovery_hash(code)).collect::<Vec<_>>();
    state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            let added = tx.execute(
                "INSERT INTO user_mfa (user_id, method, secret_enc, last_step, created_at) VALUES (?1, 'totp', ?2, ?3, ?4)
                 ON CONFLICT DO NOTHING",
                params![id, sealed, step, clock::now()],
            )?;
            if added == 0 {
                return Ok(Err(already_enabled()));
            }
            tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [id])?;
            for hash in hashes {
                tx.execute("INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, ?2)", params![id, hash])?;
            }
            tx.commit()?;
            Ok(Ok(()))
        })
        .await??;
    state.auth().mfa_changed(id, false);
    audit::record(&state, "mfa.enabled", true, who, None, Some("totp".into())).await;

    let grouped = |code: String| [&code[..4], &code[4..8], &code[8..12], &code[12..]].join("-");
    Ok(Json(RecoveryCodes { recovery_codes: codes.into_iter().map(grouped).collect() }))
}

pub async fn totp_remove(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaPassword>,
) -> ApiResult<Json<Empty>> {
    let id = account.id;
    if !state.store.call(move |conn| enabled(conn, id)).await? {
        return Err(ApiErr::not_found());
    }
    auth::confirm_password(&state, who, &account, request.password, "mfa.removed").await?;

    state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            accounts::clear_mfa(&tx, id)?;
            tx.commit()
        })
        .await?;
    let required = state.config.login.require_mfa;
    state.auth().mfa_changed(id, required);
    audit::record(&state, "mfa.removed", true, who, None, Some("totp".into())).await;
    Ok(Json(Empty {}))
}
