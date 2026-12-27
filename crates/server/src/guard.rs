//! 請求管線的各層檢查與回應標頭

use std::net::IpAddr;

use axum::{
    extract::{ConnectInfo, MatchedPath, Request, State},
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
        header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HOST, ORIGIN},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{
    auth::{Actor, COOKIE_NAME, CurrentSession, Owner},
    config::{Config, TlsMode},
    error::ApiErr,
    net::ClientAddr,
    permissions, proxy_auth,
    state::AppState,
};

/// 首頁回應帶的樣式 nonce
#[derive(Clone)]
pub struct StyleNonce(pub String);

fn header<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// 代理轉送的來源位址：由右往左第一個不是代理的
fn client_ip(config: &Config, headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    let lines = headers.get_all("x-forwarded-for").iter().map(|value| value.to_str().unwrap_or_default());
    let mut ip = peer;
    for hop in lines.collect::<Vec<_>>().join(",").rsplit(',') {
        if !config.trusted_proxies.contains(ip) {
            break;
        }
        let Ok(next) = hop.trim().parse::<IpAddr>() else { break };
        ip = next;
    }
    ip
}

fn peer_ip(req: &Request) -> Option<IpAddr> {
    req.extensions().get::<ConnectInfo<ClientAddr>>().map(|ConnectInfo(ClientAddr(addr))| addr.ip())
}

/// 從 `主機:埠號` 取出主機名稱
fn host_name(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    }
}

fn is_public(method: &Method, path: &str) -> bool {
    if path != "/api" && !path.starts_with("/api/") {
        return true;
    }
    matches!(
        (method.as_str(), path),
        ("GET", "/api/health") | ("GET", "/api/auth/state") | ("POST", "/api/auth/setup") | ("POST", "/api/auth/login")
            | ("POST", "/api/auth/mfa" | "/api/auth/mfa/send" | "/api/auth/ldap")
            | ("GET", "/api/auth/providers" | "/api/auth/proxy" | "/api/auth/oidc/start" | "/api/auth/oidc/callback")
    )
}

/// 必須先改密碼的帳號，只能改密碼、登出與使用公開的端點
fn allowed_before_password_change(method: &Method, path: &str) -> bool {
    is_public(method, path)
        || matches!((method.as_str(), path), ("POST", "/api/auth/password") | ("POST", "/api/auth/logout"))
}

/// 規定要啟用但還沒設定的帳號，另外只能設定兩階段驗證
fn allowed_before_mfa_setup(method: &Method, path: &str) -> bool {
    allowed_before_password_change(method, path)
        || matches!(
            (method.as_str(), path),
            ("GET", "/api/me/mfa")
                | ("POST", "/api/me/mfa/totp" | "/api/me/mfa/totp/verify")
                | ("POST", "/api/me/mfa/email" | "/api/me/mfa/email/verify")
        )
}

pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|line| line.split(';')).find_map(
        |pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then_some(value)
        },
    )
}

/// 依序檢查內容大小、主機名稱、來源、內容類型、登入狀態
fn check(state: &AppState, req: &mut Request) -> Result<(), ApiErr> {
    let headers = req.headers();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    // 上傳檔案時放寬大小與內容類型
    let import = method == Method::POST
        && ((path.starts_with("/api/links/") && path.ends_with("/import")) || matches!(path.as_str(), "/api/backups" | "/api/files/upload"));
    let limit = if import { state.config.import_body_limit } else { state.config.request_body_limit };
    let length = header(headers, &CONTENT_LENGTH).and_then(|v| v.parse::<usize>().ok());
    if length.is_some_and(|n| n > limit) {
        return Err(ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "請求內容超過上限"));
    }

    let host = header(headers, &HOST).unwrap_or("").to_ascii_lowercase();
    if host.is_empty() || !state.config.host_allowed(host_name(&host)) {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "host_not_allowed", "這個主機名稱不在允許清單"));
    }

    let peer = peer_ip(req);
    let plain = header(headers, &HeaderName::from_static("x-forwarded-proto")).is_some_and(|v| !v.eq_ignore_ascii_case("https"));
    if plain && peer.is_some_and(|ip| state.config.trusted_proxies.contains(ip)) {
        return Err(ApiErr::new(
            StatusCode::FORBIDDEN,
            "https_required",
            "請用 https 開啟；反向代理回報瀏覽器這一段沒有加密（X-Forwarded-Proto）",
        ));
    }
    let proxy_user = proxy_auth::user(&state.config, headers, peer)?;

    if matches!(method, Method::POST | Method::PUT | Method::DELETE | Method::PATCH) {
        let rejected = || ApiErr::new(StatusCode::FORBIDDEN, "origin_rejected", "請求來源不被允許");
        match header(headers, &ORIGIN) {
            Some(origin) => {
                let authority = origin.split_once("://").map(|(_, rest)| rest).unwrap_or("").to_ascii_lowercase();
                if authority.is_empty() || authority != host || !state.config.host_allowed(host_name(&authority)) {
                    return Err(rejected());
                }
            }
            None => {
                if header(headers, &HeaderName::from_static("sec-fetch-site")) != Some("same-origin") {
                    return Err(rejected());
                }
            }
        }

        let content_type = header(headers, &CONTENT_TYPE).unwrap_or("").to_ascii_lowercase();
        let media = content_type.split(';').next().unwrap_or("").trim();
        let file = import && matches!(media, "text/csv" | "text/plain" | "application/octet-stream");
        if media != "application/json" && !file {
            return Err(ApiErr::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "內容類型必須是 JSON",
            ));
        }
    }

    // 畫面定時送的讀取不延長登入狀態，開著監控頁離開座位也會逾時
    let active = !headers.contains_key("x-pgmote-poll");
    let session = cookie_value(headers, COOKIE_NAME)
        .and_then(|token| state.auth().touch(token, &state.config, active, proxy_user));
    req.extensions_mut().insert(CurrentSession(session.as_ref().map(|(_, account)| account.clone())));
    match session {
        Some((id, account)) => {
            if account.must_change_password && !allowed_before_password_change(&method, &path) {
                return Err(ApiErr::password_change_required());
            }
            if account.mfa_setup_required && !allowed_before_mfa_setup(&method, &path) {
                return Err(ApiErr::mfa_setup_required());
            }
            // 沒有對到路由的請求接著會回 404，不必檢查
            let route = req.extensions().get::<MatchedPath>().cloned();
            if let Some(route) = route.filter(|_| !is_public(&method, &path)) {
                permissions::check(&account, &method, route.as_str())?;
            }
            if let Some(who) = req.extensions_mut().get_mut::<Actor>() {
                who.user = Some(account.id);
            }
            req.extensions_mut().insert(Owner(id));
            req.extensions_mut().insert(account);
        }
        None if !is_public(&method, &path) => return Err(ApiErr::unauthenticated()),
        None => {}
    }
    Ok(())
}

fn content_security_policy(state: &AppState, nonce: Option<&str>) -> String {
    let style = match nonce {
        Some(nonce) => format!("'self' 'nonce-{nonce}'"),
        None => "'self'".to_owned(),
    };
    format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'{}; style-src {style}; img-src 'self' data:; \
         font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        state.script_hashes
    )
}

/// 變更狀態或匯出資料的請求都要能寫稽核；結束自己工作的端點例外
fn needs_store(req: &Request) -> bool {
    let route = req.extensions().get::<MatchedPath>().map_or("", |route| route.as_str());
    let ending = matches!(
        (req.method().as_str(), route),
        ("POST", "/api/auth/logout" | "/api/tabs/{tid}/cancel") | ("DELETE", "/api/tabs/{tid}" | "/api/links/{lid}")
    );
    let reading = matches!(*req.method(), Method::GET | Method::HEAD);
    let exporting = route.ends_with("/export") || route.starts_with("/api/query-exports/");
    !ending && (!reading || exporting)
}

pub async fn guard(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api");
    if let Some(peer) = peer_ip(&req) {
        let ip = client_ip(&state.config, req.headers(), peer);
        req.extensions_mut().insert(Actor { ip, user: None });
    }

    let checked = match check(&state, &mut req) {
        Ok(()) if needs_store(&req) => state.store.available().await.map_err(ApiErr::from),
        other => other,
    };
    let mut response = match checked {
        Ok(()) => next.run(req).await,
        Err(error) => error.into_response(),
    };

    let nonce = response.extensions().get::<StyleNonce>().cloned();
    let policy = content_security_policy(&state, nonce.as_ref().map(|n| n.0.as_str()));
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&policy) {
        headers.insert(HeaderName::from_static("content-security-policy"), value);
    }
    headers.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    headers.insert(HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY"));
    headers.insert(HeaderName::from_static("referrer-policy"), HeaderValue::from_static("no-referrer"));
    if is_api {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if state.config.tls_mode == TlsMode::Files {
        headers
            .insert(HeaderName::from_static("strict-transport-security"), HeaderValue::from_static("max-age=31536000"));
    }
    response
}
