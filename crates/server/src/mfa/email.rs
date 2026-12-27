//! 寄到信箱的驗證碼

use axum::{Extension, Json, extract::State, http::StatusCode};
use pgmote_shared::{MailSent, MfaCode, MfaEmail, MfaMethod, RecoveryCodes};
use rusqlite::OptionalExtension;
use subtle::ConstantTimeEq;

use super::{already_enabled, enable, enabled, invalid_code, secret_aad, setup_expired};
use crate::{
    auth::{self, Account, Actor},
    config::smtp::Smtp,
    crypto::{self, Key},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    mail::{self, Purpose},
    state::AppState,
};

pub fn same_code(expected: &str, given: &str) -> bool {
    let given = given.split_whitespace().collect::<String>();
    expected.as_bytes().ct_eq(given.as_bytes()).into()
}

fn new_code() -> String {
    format!("{:06}", u64::from_be_bytes(crypto::random_bytes()) % 1_000_000)
}

/// 只露出第一個字元與網域
fn masked(address: &str) -> String {
    let (local, domain) = address.split_once('@').unwrap_or_default();
    format!("{}•••@{domain}", local.get(..1).unwrap_or_default())
}

fn server(state: &AppState) -> ApiResult<&Smtp> {
    state.config.smtp.as_ref().ok_or_else(|| ApiErr::conflict("這裡沒有設定郵件伺服器，不能寄驗證碼"))
}

/// 寄一組新的驗證碼；同一個帳號一段時間內只寄一封
async fn send(state: &AppState, user: i64, address: &str, purpose: Purpose) -> ApiResult<String> {
    let smtp = server(state)?;
    state.auth().reserve_mail(user).map_err(|secs| {
        let mut error = ApiErr::limit_reached("剛剛已經寄過一封");
        error.body.retry_after_secs = Some(secs);
        error
    })?;
    let code = new_code();
    if let Err(reason) = mail::send_code(smtp, address, &code, purpose).await {
        eprintln!("寄驗證碼失敗：{reason}");
        state.auth().release_mail(user);
        let message = "驗證碼寄不出去，請改用其他方式，或請管理員看伺服器的日誌";
        return Err(ApiErr::new(StatusCode::BAD_GATEWAY, "mail_failed", message));
    }
    Ok(code)
}

/// 啟用中的信箱
pub async fn address(state: &AppState, user: i64, dek: &Key) -> ApiResult<Option<String>> {
    let sealed = state
        .store
        .call(move |conn| {
            let sql = "SELECT secret_enc FROM user_mfa WHERE user_id = ?1 AND method = 'email'";
            conn.query_row(sql, [user], |row| row.get::<_, Vec<u8>>(0)).optional()
        })
        .await?;
    let Some(sealed) = sealed else { return Ok(None) };
    let opened = crypto::open(dek, &secret_aad(user, MfaMethod::Email), &sealed);
    let address = opened.and_then(|raw| String::from_utf8(raw.to_vec()).ok());
    address.map(Some).ok_or_else(|| ApiErr::internal("信箱地址解不開，本地儲存可能已損毀"))
}

/// 登入的第二步要寄的驗證碼；回傳遮住的地址與驗證碼
pub async fn send_login_code(state: &AppState, user: i64, dek: Option<Key>) -> ApiResult<(MailSent, String)> {
    let dek = dek.ok_or_else(ApiErr::vault_locked)?;
    let address = address(state, user, &dek).await?.ok_or_else(ApiErr::not_found)?;
    let code = send(state, user, &address, Purpose::Login).await?;
    Ok((MailSent { sent_to: masked(&address) }, code))
}

pub async fn start(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaEmail>,
) -> ApiResult<Json<MailSent>> {
    let id = account.id;
    server(&state)?;
    let address = request.email.trim().to_owned();
    let mut fields = Fields::default();
    fields.check(mail::valid_address(&address), "email", "請填完整的信箱，例如 name@example.com");
    fields.finish()?;
    if state.store.call(move |conn| enabled(conn, id, MfaMethod::Email)).await? {
        return Err(already_enabled(MfaMethod::Email));
    }
    auth::confirm_password(&state, who, &account, request.password, "mfa.enabled").await?;

    let code = send(&state, id, &address, Purpose::Setup).await?;
    let sent_to = masked(&address);
    state.auth().start_mail_setup(id, address, code);
    Ok(Json(MailSent { sent_to }))
}

pub async fn verify(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<MfaCode>,
) -> ApiResult<Json<RecoveryCodes>> {
    let checked = state.auth().check_mail_setup(account.id, &request.code);
    let address = checked.ok_or_else(setup_expired)?.ok_or_else(|| invalid_code("驗證碼不正確，請看最新的一封信"))?;
    enable(&state, who, account.id, MfaMethod::Email, address.as_bytes(), 0).await
}
