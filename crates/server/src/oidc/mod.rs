//! OIDC 登入：授權碼流程加 PKCE

mod token;

use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Extension,
    body::Bytes,
    extract::{Query, State, rejection::QueryRejection},
    http::{
        HeaderMap, HeaderValue, Method, Request, StatusCode,
        header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, LOCATION, SET_COOKIE},
    },
    response::{AppendHeaders, IntoResponse, Response},
};
use http_body_util::Full;
use pgmote_shared::{AuthSource, LoginProblem};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use zeroize::Zeroizing;

use crate::{
    audit,
    auth::{self, Actor},
    config::{login::Oidc, service_url},
    crypto::{self, Key},
    error::{ApiErr, ApiResult},
    external::{self, Identity},
    guard::cookie_value,
    https::{self, Failure, Http, encode, form_body},
    state::AppState,
};
use token::{Expected, Jwk};

const COOKIE_NAME: &str = "pgmote_oidc";
const COOKIE_AAD: &[u8] = b"pgmote:oidc";
/// 從按下登入到轉回來的期限
const WINDOW: u64 = 600;
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REPLY: usize = 1024 * 1024;
const RELOAD: Duration = Duration::from_secs(3600);
/// 找不到公鑰時最快多久重讀一次
const KEY_RELOAD: Duration = Duration::from_secs(60);
/// 讀不到登入設定後，這段時間內直接回報連不上
const FAIL_FAST: Duration = Duration::from_secs(5);

/// 身分提供者公布的登入設定
struct Provider {
    authorize: String,
    token: String,
    keys_url: String,
    basic_auth: bool,
    keys: Vec<Jwk>,
    loaded: Instant,
    keys_loaded: Instant,
}

#[derive(Default)]
struct Cache {
    provider: Option<Arc<Provider>>,
    failed: Option<Instant>,
}

pub struct Client {
    http: Http,
    /// 加密短效 cookie，重啟就換
    cookie_key: Key,
    cache: Mutex<Cache>,
}

/// 登入途中放在短效 cookie 的資料
#[derive(Serialize, Deserialize)]
struct Flow {
    state: String,
    nonce: String,
    verifier: String,
    started: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

impl Client {
    pub fn new(oidc: &Oidc) -> Result<Self, String> {
        let tls = https::tls_config(oidc.ca.as_deref()).map_err(|e| format!("auth.oidc.ca_file：{e}"))?;
        let cookie_key = Zeroizing::new(crypto::random_bytes::<32>());
        Ok(Self { http: Http::new(tls), cookie_key, cache: Mutex::default() })
    }

    async fn send(&self, request: Request<Full<Bytes>>) -> Result<(StatusCode, Bytes), String> {
        let reply = tokio::time::timeout(TIMEOUT, self.http.send(request, MAX_REPLY)).await;
        match reply.map_err(|_| "等待逾時")? {
            Ok(reply) => Ok((reply.status, reply.body)),
            Err(Failure::Unreachable(reason)) => Err(reason),
            Err(Failure::Broken) => Err("回應太大或中途斷線".into()),
        }
    }

    async fn read(&self, url: &str) -> Result<Bytes, String> {
        let request = Request::get(url).header(ACCEPT, "application/json").body(Full::default());
        let (status, body) = self.send(request.map_err(|e| e.to_string())?).await.map_err(|e| format!("{url}：{e}"))?;
        if status.is_success() { Ok(body) } else { Err(format!("{url} 回應狀態 {status}")) }
    }

    async fn read_keys(&self, url: &str) -> Result<Vec<Jwk>, String> {
        let keys = token::read_keys(&self.read(url).await?).filter(|keys| !keys.is_empty());
        keys.ok_or(format!("{url} 沒有可以用的公鑰"))
    }

    async fn load(&self, oidc: &Oidc) -> Result<Provider, String> {
        let url = format!("{}/.well-known/openid-configuration", oidc.issuer.trim_end_matches('/'));
        let body = self.read(&url).await?;
        let body = serde_json::from_slice::<Value>(&body).map_err(|_| format!("{url} 的內容不是 JSON"))?;
        if body["issuer"].as_str() != Some(&oidc.issuer) {
            return Err(format!("auth.oidc.issuer 要和身分提供者回報的完全相同，它回報的是 {}", body["issuer"]));
        }
        let place = |name: &str| {
            let text = body[name].as_str().ok_or(format!("{url} 的內容缺少 {name}"))?;
            // 端點網址可以帶參數，檢查時先拿掉
            service_url(name, text.split('?').next().unwrap_or(text)).map(|_| text.to_owned())
        };
        let methods = body["token_endpoint_auth_methods_supported"].as_array();
        let supports = |name: &str| methods.is_none_or(|methods| methods.iter().any(|method| method == name));
        let keys_url = place("jwks_uri")?;
        let now = Instant::now();
        Ok(Provider {
            authorize: place("authorization_endpoint")?,
            token: place("token_endpoint")?,
            basic_auth: supports("client_secret_basic"),
            keys: self.read_keys(&keys_url).await?,
            keys_url,
            loaded: now,
            keys_loaded: now,
        })
    }

    async fn provider(&self, oidc: &Oidc) -> Result<Arc<Provider>, String> {
        let mut cache = self.cache.lock().await;
        if let Some(provider) = cache.provider.as_ref().filter(|provider| provider.loaded.elapsed() < RELOAD) {
            return Ok(provider.clone());
        }
        if cache.failed.is_some_and(|at| at.elapsed() < FAIL_FAST) {
            return Err("剛剛才連不上，稍後再試".into());
        }
        match self.load(oidc).await {
            Ok(provider) => {
                let provider = Arc::new(provider);
                *cache = Cache { provider: Some(provider.clone()), failed: None };
                Ok(provider)
            }
            Err(reason) => {
                cache.failed = Some(Instant::now());
                Err(reason)
            }
        }
    }

    /// 身分提供者換了公鑰：重讀一次
    async fn provider_for(&self, oidc: &Oidc, token: &str) -> Result<Arc<Provider>, String> {
        let provider = self.provider(oidc).await?;
        if token::has_key(token, &provider.keys) {
            return Ok(provider);
        }
        let mut cache = self.cache.lock().await;
        let Some(current) = cache.provider.clone() else { return Ok(provider) };
        if token::has_key(token, &current.keys) || current.keys_loaded.elapsed() < KEY_RELOAD {
            return Ok(current);
        }
        let fresh = Arc::new(Provider {
            keys: self.read_keys(&current.keys_url).await?,
            keys_loaded: Instant::now(),
            authorize: current.authorize.clone(),
            token: current.token.clone(),
            keys_url: current.keys_url.clone(),
            basic_auth: current.basic_auth,
            loaded: current.loaded,
        });
        cache.provider = Some(fresh.clone());
        Ok(fresh)
    }

    /// 用授權碼換 ID token
    async fn exchange(&self, oidc: &Oidc, provider: &Provider, code: &str, verifier: &str) -> Result<String, String> {
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &oidc.redirect_url),
            ("code_verifier", verifier),
        ];
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(&provider.token)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        match &oidc.client_secret {
            Some(secret) if provider.basic_auth => {
                let pair = Zeroizing::new(format!("{}:{}", encode(&oidc.client_id), encode(secret.expose())));
                let mut value = HeaderValue::from_str(&format!("Basic {}", crypto::b64(pair.as_bytes())))
                    .map_err(|_| "用戶端密碼含有不能用的字元")?;
                value.set_sensitive(true);
                request = request.header(AUTHORIZATION, value);
            }
            Some(secret) => fields.extend([("client_id", &*oidc.client_id), ("client_secret", secret.expose())]),
            None => fields.push(("client_id", &oidc.client_id)),
        }
        let request = request.body(Full::from(form_body(&fields))).map_err(|e| e.to_string())?;
        let (status, body) = self.send(request).await.map_err(|e| format!("換取 ID token：{e}"))?;
        let body = serde_json::from_slice::<Value>(&body).unwrap_or_default();
        match body["id_token"].as_str() {
            Some(token) if status.is_success() => Ok(token.to_owned()),
            _ => Err(format!("換取 ID token 失敗：{status} {:?}", body["error"].as_str().unwrap_or("沒有 ID token"))),
        }
    }

    fn seal(&self, flow: &Flow) -> String {
        let text = serde_json::to_vec(flow).map(Zeroizing::new).expect("登入途中的資料一定能轉成 JSON");
        crypto::b64url(&crypto::seal(&self.cookie_key, COOKIE_AAD, &text))
    }

    fn open(&self, headers: &HeaderMap) -> Option<Flow> {
        let sealed = crypto::b64url_decode(cookie_value(headers, COOKIE_NAME)?)?;
        let flow = serde_json::from_slice::<Flow>(&crypto::open(&self.cookie_key, COOKIE_AAD, &sealed)?).ok()?;
        (flow.started + WINDOW > now()).then_some(flow)
    }
}

/// 從身分提供者轉回來是跨站的瀏覽，SameSite 要用 Lax 才會送出
fn flow_cookie(oidc: &Oidc, value: &str, max_age: u64) -> HeaderValue {
    let secure = if oidc.redirect_url.starts_with("https://") { "; Secure" } else { "" };
    let cookie = format!(
        "{COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path=/api/auth/oidc; Max-Age={max_age}{secure}"
    );
    HeaderValue::from_str(&cookie).expect("cookie 只含可見字元")
}

fn parts(state: &AppState) -> ApiResult<(&Oidc, &Client)> {
    let parts = state.config.login.oidc.as_ref().zip(state.oidc.as_ref()).ok_or_else(ApiErr::source_disabled)?;
    auth::require_ready(state)?;
    Ok(parts)
}

pub async fn start(State(state): State<AppState>) -> ApiResult<Response> {
    let (oidc, client) = parts(&state)?;
    let provider = match client.provider(oidc).await {
        Ok(provider) => provider,
        Err(reason) => {
            eprintln!("OIDC 登入設定讀取失敗：{reason}");
            return Ok(external::land(&state, Err(LoginProblem::Unreachable)));
        }
    };
    let random = || crypto::b64url(&crypto::random_bytes::<32>());
    let flow = Flow { state: random(), nonce: random(), verifier: random(), started: now() };
    let query = form_body(&[
        ("response_type", "code"),
        ("client_id", &oidc.client_id),
        ("redirect_uri", &oidc.redirect_url),
        ("scope", &oidc.scope),
        ("state", &flow.state),
        ("nonce", &flow.nonce),
        ("code_challenge", &crypto::b64url(&crypto::sha256(flow.verifier.as_bytes()))),
        ("code_challenge_method", "S256"),
    ]);
    let joint = if provider.authorize.contains('?') { '&' } else { '?' };
    let place = HeaderValue::from_str(&format!("{}{joint}{query}", provider.authorize)).map_err(ApiErr::internal)?;
    let cookie = flow_cookie(oidc, &client.seal(&flow), WINDOW);
    Ok((StatusCode::FOUND, [(LOCATION, place), (SET_COOKIE, cookie)]).into_response())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Answer {
    code: String,
    state: String,
    error: String,
    iss: Option<String>,
}

/// 驗證身分提供者轉回來的內容，得到登入的人
async fn identify(oidc: &Oidc, client: &Client, flow: &Flow, answer: &Answer) -> Result<Identity, LoginProblem> {
    let failed = |reason: String| {
        eprintln!("OIDC 登入失敗：{reason}");
        LoginProblem::Invalid
    };
    if !bool::from(flow.state.as_bytes().ct_eq(answer.state.as_bytes())) {
        return Err(failed("state 不符".into()));
    }
    if answer.iss.as_ref().is_some_and(|issuer| *issuer != oidc.issuer) {
        return Err(failed("轉回來的發行者不符".into()));
    }
    match answer.error.as_str() {
        "" => {}
        "access_denied" => return Err(LoginProblem::Cancelled),
        error => return Err(failed(format!("身分提供者回報 {error:?}"))),
    }
    let unreachable = |reason: String| {
        eprintln!("OIDC 登入失敗：{reason}");
        LoginProblem::Unreachable
    };
    let provider = client.provider(oidc).await.map_err(unreachable)?;
    let token = client.exchange(oidc, &provider, &answer.code, &flow.verifier).await.map_err(failed)?;
    let provider = client.provider_for(oidc, &token).await.map_err(unreachable)?;
    let expected = Expected {
        issuer: &oidc.issuer,
        client_id: &oidc.client_id,
        nonce: &flow.nonce,
        now: i64::try_from(now()).unwrap_or(i64::MAX),
    };
    let claims = token::verify(&token, &provider.keys, &expected).map_err(|reason| failed(reason.into()))?;
    let person = token::person(&claims, &oidc.username_claim, &oidc.groups_claim, &oidc.allowed_domains)?;
    Ok(Identity {
        source: AuthSource::Oidc,
        id: format!("{} {}", oidc.issuer, person.subject),
        username: person.username,
        display_name: person.display_name,
        groups: person.groups,
    })
}

pub async fn callback(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    headers: HeaderMap,
    answer: Result<Query<Answer>, QueryRejection>,
) -> ApiResult<Response> {
    let (oidc, client) = parts(&state)?;
    let Some(flow) = client.open(&headers) else {
        return Ok(external::land(&state, Err(LoginProblem::Expired)));
    };
    let answer = answer.map(|Query(answer)| answer).unwrap_or_default();
    let result = match identify(oidc, client, &flow, &answer).await {
        Ok(identity) => external::sign_in(&state, who, identity, None).await?,
        Err(problem) => {
            audit::record(&state, "auth.login", false, who, None, Some("oidc".into())).await;
            Err(problem)
        }
    };
    let clear = flow_cookie(oidc, "", 0);
    Ok((AppendHeaders([(SET_COOKIE, clear)]), external::land(&state, result)).into_response())
}
