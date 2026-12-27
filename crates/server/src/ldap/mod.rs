//! LDAP 登入：先用服務帳號找到人，再用對方的密碼綁定

mod ber;
mod client;
mod filter;

use std::time::Duration;

use axum::{Extension, Json, extract::State, http::StatusCode, response::Response};
use pgmote_shared::{AuthSource, AuthTest, AuthTestResult, LoginProblem, LoginRequest};
use zeroize::Zeroizing;

use crate::{
    accounts, audit,
    auth::{self, Actor, Verified},
    config::login::Ldap,
    crypto,
    error::{ApiErr, ApiJson, ApiResult},
    external::{self, Identity},
    state::AppState,
};
use client::{Connection, Entry};
pub use filter::Filter;

const TIMEOUT: Duration = Duration::from_secs(10);
const NAME_LIMIT: usize = 128;
const GROUP_LIMIT: u16 = 1000;
/// 不會隨改名或搬移變動的識別：OpenLDAP 等用前者，Active Directory 用後者
const UUID: &str = "entryUUID";
const GUID: &str = "objectGUID";

struct Person {
    dn: String,
    id: String,
    username: String,
    display_name: String,
    groups: Vec<String>,
}

async fn service(ldap: &Ldap) -> Result<Connection, String> {
    let mut connection = Connection::open(ldap).await?;
    if let Some(password) = &ldap.bind_password
        && !connection.bind(&ldap.bind_dn, password.expose()).await?
    {
        return Err("服務帳號的 bind_dn 或密碼不正確".into());
    }
    Ok(connection)
}

/// 符合的人不是剛好一個就當成找不到
async fn find(connection: &mut Connection, ldap: &Ldap, filter: Vec<u8>) -> Result<Option<Entry>, String> {
    let attributes = [&*ldap.username_attribute, &ldap.name_attribute, &ldap.group_attribute, UUID, GUID];
    let mut found = connection.search(&ldap.base_dn, filter, &attributes, 2).await?;
    if found.len() > 1 {
        eprintln!("LDAP 登入失敗：user_filter 找到不只一個人，請改得更明確");
        return Ok(None);
    }
    Ok(found.pop().filter(|entry| !entry.dn.is_empty()))
}

/// 整理成登入需要的資料，並補上要另外搜尋的群組
async fn describe(connection: &mut Connection, ldap: &Ldap, name: &str, entry: Entry) -> Result<Person, String> {
    let values = entry.values(&ldap.group_attribute).iter();
    let mut groups = values.map(|value| String::from_utf8_lossy(value).into_owned()).collect::<Vec<_>>();
    let username = entry.text(&ldap.username_attribute).unwrap_or_else(|| name.to_owned());
    if let Some((base, filter)) = &ldap.group_search {
        let filter = filter.encode(&[("{dn}", &entry.dn), ("{username}", &username)]);
        let found = connection.search(base, filter, &["1.1"], GROUP_LIMIT).await?;
        groups.extend(found.into_iter().map(|group| group.dn));
    }
    let id = match (entry.text(UUID), entry.values(GUID).first()) {
        (Some(uuid), _) => format!("uuid:{}", uuid.to_lowercase()),
        (None, Some(guid)) => format!("guid:{}", crypto::hex(guid)),
        (None, None) => format!("dn:{}", entry.dn),
    };
    let display_name = entry.text(&ldap.name_attribute).unwrap_or_default();
    Ok(Person { dn: entry.dn, id, username, display_name, groups })
}

/// 用對方的密碼綁定；找不到人時也送一次，花的時間才接近
async fn check(ldap: &Ldap, dn: Option<&str>, password: &str) -> Result<bool, String> {
    let nobody = format!("cn=pgmote-unknown-user,{}", ldap.base_dn);
    let mut connection = Connection::open(ldap).await?;
    let matched = connection.bind(dn.unwrap_or(&nobody), password).await;
    connection.close().await;
    match dn {
        Some(_) => matched,
        None => Ok(false),
    }
}

async fn within<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(TIMEOUT, work).await.unwrap_or_else(|_| Err("等待逾時".into()))
}

async fn authenticate(ldap: &Ldap, name: &str, password: &str) -> Result<Option<Person>, String> {
    let mut connection = service(ldap).await?;
    let entry = find(&mut connection, ldap, ldap.user_filter.encode(&[("{username}", name)])).await?;
    let matched = check(ldap, entry.as_ref().map(|entry| entry.dn.as_str()), password).await?;
    let person = match entry.filter(|_| matched) {
        Some(entry) => Some(describe(&mut connection, ldap, name, entry).await?),
        None => None,
    };
    connection.close().await;
    Ok(person)
}

/// 細節只寫日誌，登入頁看不到伺服器的位址與設定
fn unavailable(reason: String) -> ApiErr {
    eprintln!("LDAP 登入失敗：{reason}");
    ApiErr::new(StatusCode::BAD_GATEWAY, "ldap_failed", "連不上公司的登入服務，請稍後再試或找管理員")
}

pub async fn login(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    let password = Zeroizing::new(request.password);
    let ldap = state.config.login.ldap.as_ref().ok_or_else(ApiErr::source_disabled)?;
    auth::require_ready(&state)?;
    let name = request.username.trim().chars().take(NAME_LIMIT).collect::<String>();
    let subject = (who.ip, format!("ldap:{}", name.to_lowercase()));
    auth::throttle_gate(&state, &subject).await?;

    // 很多伺服器把空白密碼當成匿名登入並回報成功
    let person = match name.is_empty() || password.is_empty() {
        true => None,
        false => within(authenticate(ldap, &name, &password)).await.map_err(unavailable)?,
    };
    let Some(person) = person else {
        auth::record_failure(&state, who, subject).await;
        audit::record(&state, "auth.login", false, who, None, Some("ldap".into())).await;
        return Err(auth::invalid_credentials("帳號或密碼不正確"));
    };

    let Person { id, username, display_name, groups, .. } = person;
    let identity = Identity { source: AuthSource::Ldap, id, username, display_name, groups };
    let account = external::account_for(&state, who, identity).await?.map_err(refused)?;
    let who = Actor { user: Some(account.user.id), ..who };
    let verified = Verified { account, dek: state.auth().dek(), proxy_user: None };
    let admitted = auth::admit(&state, who, &subject, verified, Some("ldap")).await?;
    admitted.ok_or_else(|| refused(LoginProblem::Disabled))
}

fn refused(problem: LoginProblem) -> ApiErr {
    ApiErr::new(StatusCode::FORBIDDEN, "login_refused", problem.message())
}

/// 再確認一次密碼；用登入時記下的識別找人，改過名稱也找得到
pub async fn confirm(state: &AppState, account: accounts::Account, password: &str) -> ApiResult<Option<Verified>> {
    let ldap = state.config.login.ldap.as_ref().ok_or_else(ApiErr::source_disabled)?;
    let id = account.external_id.clone().unwrap_or_default();
    if password.is_empty() || account.disabled {
        return Ok(None);
    }
    let work = async {
        let dn = match id.split_once(':') {
            Some(("dn", dn)) => Some(dn.to_owned()),
            Some((kind, value)) => {
                let filter = match kind {
                    "uuid" => Filter::equal(UUID, value.as_bytes()),
                    _ => Filter::equal(GUID, &crypto::hex_decode(value).unwrap_or_default()),
                };
                let mut connection = service(ldap).await?;
                let entry = find(&mut connection, ldap, filter.encode(&[])).await?;
                connection.close().await;
                entry.map(|entry| entry.dn)
            }
            None => None,
        };
        check(ldap, dn.as_deref(), password).await
    };
    let matched = within(work).await.map_err(unavailable)?;
    let dek = state.auth().dek();
    Ok(matched.then_some(Verified { account, dek, proxy_user: None }))
}

/// 管理員查一個帳號會對應到什麼，不需要對方的密碼
pub async fn test(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<AuthTest>,
) -> ApiResult<Json<AuthTestResult>> {
    let ldap = state.config.login.ldap.as_ref().ok_or_else(ApiErr::source_disabled)?;
    let name = request.username.trim().chars().take(NAME_LIMIT).collect::<String>();
    if name.is_empty() {
        return Err(ApiErr::field("username", "請輸入帳號"));
    }
    let work = async {
        let mut connection = service(ldap).await?;
        let person = match find(&mut connection, ldap, ldap.user_filter.encode(&[("{username}", &name)])).await? {
            Some(entry) => Some(describe(&mut connection, ldap, &name, entry).await?),
            None => None,
        };
        connection.close().await;
        Ok(person)
    };
    let person = within(work).await.map_err(|reason| {
        let mut error = ApiErr::new(StatusCode::BAD_GATEWAY, "ldap_failed", "LDAP 查詢失敗");
        error.body.server_message = Some(reason);
        error
    })?;
    let person = person.ok_or_else(|| {
        ApiErr::new(StatusCode::NOT_FOUND, "not_found", "LDAP 裡找不到這個帳號，或 user_filter 找到不只一個人")
    })?;

    let role = external::role_name(&state.config.login, AuthSource::Ldap, &person.groups).map(str::to_owned);
    let role = match role {
        Some(role) => state.store.call(move |conn| external::find_role(conn, &role)).await?.map(|(_, name)| name),
        None => None,
    };
    let Person { dn, username, display_name, groups, .. } = person;
    Ok(Json(AuthTestResult { dn, username, display_name, groups, role }))
}
