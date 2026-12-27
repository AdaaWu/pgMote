//! 反向代理登入：檢查標頭能不能信任，並用標頭裡的帳號登入

use std::net::IpAddr;

use axum::{
    Extension,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderName, StatusCode},
    response::Response,
};
use pgmote_shared::{AuthSource, LoginProblem};
use subtle::ConstantTimeEq;

use crate::{
    auth::{self, Actor},
    config::Config,
    error::{ApiErr, ApiResult},
    external::{self, Identity},
    net::ClientAddr,
    state::AppState,
};

const SECRET_HEADER: HeaderName = HeaderName::from_static("x-pgmote-proxy-secret");
const VALUE_LIMIT: usize = 256;

fn text<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    let value = headers.get(name).and_then(|value| std::str::from_utf8(value.as_bytes()).ok())?;
    Some(value.trim()).filter(|value| !value.is_empty())
}

fn untrusted() -> ApiErr {
    ApiErr::new(StatusCode::FORBIDDEN, "proxy_not_trusted", "請求帶了代理的帳號標頭，但來源不被信任")
}

/// 同名標頭出現兩次時分不出哪一個是代理加的
fn repeated(headers: &HeaderMap, name: &HeaderName) -> bool {
    headers.get_all(name).iter().count() > 1
}

/// 代理帶來的帳號；請求帶了帳號標頭但直接連進來的位址不能信任就拒絕
pub fn user<'a>(config: &Config, headers: &'a HeaderMap, peer: Option<IpAddr>) -> ApiResult<Option<&'a str>> {
    let Some(proxy) = &config.login.proxy else { return Ok(None) };
    if !headers.contains_key(&proxy.user_header) {
        return Ok(None);
    }
    let given = headers.get(&SECRET_HEADER).map_or(&b""[..], |value| value.as_bytes());
    let secret = bool::from(given.ct_eq(proxy.secret.expose().as_bytes()));
    if !secret || repeated(headers, &proxy.user_header) || !peer.is_some_and(|ip| proxy.trusted.contains(ip)) {
        return Err(untrusted());
    }
    Ok(text(headers, &proxy.user_header))
}

pub async fn login(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ConnectInfo(ClientAddr(peer)): ConnectInfo<ClientAddr>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let proxy = state.config.login.proxy.as_ref().ok_or_else(ApiErr::source_disabled)?;
    auth::require_ready(&state)?;
    // 只接受登入頁的按鈕或直接輸入的網址，別的網站不能讓人一直重新登入
    if headers.get("sec-fetch-site").is_some_and(|site| site != "same-origin" && site != "none") {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "origin_rejected", "請求來源不被允許"));
    }
    let user = user(&state.config, &headers, Some(peer.ip()))?.filter(|user| user.len() <= VALUE_LIMIT);
    let Some(user) = user else { return Ok(external::land(&state, Err(LoginProblem::NoUser))) };
    if [&proxy.groups_header, &proxy.name_header].into_iter().flatten().any(|name| repeated(&headers, name)) {
        return Err(untrusted());
    }

    let read = |name: &Option<HeaderName>| name.as_ref().and_then(|name| text(&headers, name)).unwrap_or_default();
    let groups = read(&proxy.groups_header).split(',').map(str::trim).filter(|group| !group.is_empty());
    let identity = Identity {
        source: AuthSource::Proxy,
        id: user.to_owned(),
        username: user.to_owned(),
        display_name: read(&proxy.name_header).to_owned(),
        groups: groups.map(str::to_owned).collect(),
    };
    let result = external::sign_in(&state, who, identity, Some(user.to_owned())).await?;
    Ok(external::land(&state, result))
}
