//! 外部登入的共用部分：角色對應、找到或建立帳號、登入結果轉回網頁

use axum::{
    http::{
        HeaderValue, StatusCode,
        header::{LOCATION, SET_COOKIE},
    },
    response::{IntoResponse, Response},
};
use pgmote_shared::{AuthSource, LoginProblem};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    accounts, audit,
    auth::{self, Actor, Verified},
    clock,
    config::{Config, login::Login},
    error::ApiResult,
    state::AppState,
    storage::Store,
};

const NAME_LIMIT: usize = 48;
const DISPLAY_LIMIT: usize = 64;

/// 外部來源驗證過的人
pub struct Identity {
    pub source: AuthSource,
    /// 不會隨改名變動的識別
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
}

/// DN 不分大小寫，逗號與等號旁邊的空白不算
fn plain_dn(dn: &str) -> String {
    let dn = dn.to_lowercase();
    dn.split(',').map(|part| part.split('=').map(str::trim).collect::<Vec<_>>().join("=")).collect::<Vec<_>>().join(",")
}

/// 設定檔裡的角色名稱；依序比對，都不符合就用預設角色
pub fn role_name<'a>(login: &'a Login, source: AuthSource, groups: &[String]) -> Option<&'a str> {
    let same = |rule: &str, group: &str| match source {
        AuthSource::Ldap => plain_dn(rule) == plain_dn(group),
        _ => rule == group,
    };
    let rule = login.role_map.iter().find(|rule| groups.iter().any(|group| same(&rule.group, group)));
    rule.map(|rule| rule.role.as_str()).or(login.default_role.as_deref())
}

/// 內建角色填代號，自訂角色填名稱；回傳編號與名稱
pub fn find_role(conn: &Connection, role: &str) -> rusqlite::Result<Option<(i64, String)>> {
    let sql = "SELECT id, name FROM roles WHERE builtin = ?1 OR (builtin IS NULL AND name = ?1) ORDER BY builtin IS NULL";
    conn.query_row(sql, [role.trim()], |row| Ok((row.get(0)?, row.get(1)?))).optional()
}

/// 啟動時提醒設定檔裡不存在的角色；用到它的人會登不進來
pub fn warn_unknown_roles(config: &Config, store: &Store) -> Result<(), String> {
    let login = &config.login;
    let names = login.role_map.iter().map(|rule| rule.role.as_str()).chain(login.default_role.as_deref());
    store
        .call_blocking(|conn| {
            for name in names {
                if find_role(conn, name)?.is_none() {
                    eprintln!("警告：[auth] 指定的角色 {name:?} 不存在，對應到它的人不能登入");
                }
            }
            Ok(())
        })
        .map_err(|e| format!("讀不到本地儲存：{e}"))
}

/// 帳號名稱會出現在檔案夾與稽核，只留文字、數字與少數符號
fn clean_name(name: &str) -> String {
    let keep = |c: char| if c.is_alphanumeric() || "._-@".contains(c) { c } else { '_' };
    let name = name.trim().chars().take(NAME_LIMIT).map(keep).collect::<String>();
    let name = name.trim_matches(['.', '-']);
    if name.is_empty() { "user".into() } else { name.to_owned() }
}

fn clean_display(name: &str, username: &str) -> String {
    let name = name.chars().filter(|c| !c.is_control()).take(DISPLAY_LIMIT).collect::<String>();
    let name = name.trim();
    if name.is_empty() { username.to_owned() } else { name.to_owned() }
}

/// 名稱被別人用掉就加上來源；`admin` 留給首次設定的管理員
fn free_username(conn: &Connection, name: &str, source: AuthSource) -> rusqlite::Result<String> {
    let mut statement = conn.prepare("SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1)")?;
    let mut candidate = name.to_owned();
    let mut number = 1;
    while candidate.eq_ignore_ascii_case(accounts::ADMIN)
        || statement.query_row([&candidate], |row| row.get::<_, bool>(0))?
    {
        candidate = match number {
            1 => format!("{name}-{}", source.key()),
            n => format!("{name}-{}-{n}", source.key()),
        };
        number += 1;
    }
    Ok(candidate)
}

/// 找到或建立帳號時的變動，要寫稽核
enum Change {
    None,
    Created,
    Role,
}

fn resolve(
    conn: &mut Connection,
    identity: &Identity,
    role: &str,
    login: &Login,
) -> rusqlite::Result<Result<(accounts::Account, Change), LoginProblem>> {
    let tx = conn.transaction()?;
    let Some((role_id, role_name)) = find_role(&tx, role)? else { return Ok(Err(LoginProblem::NotAllowed)) };
    let change = match accounts::by_external_id(&tx, identity.source, &identity.id)? {
        None => {
            let username = free_username(&tx, &clean_name(&identity.username), identity.source)?;
            let display_name = clean_display(&identity.display_name, &username);
            tx.execute(
                "INSERT INTO users (username, display_name, role_id, disabled, created_at, password_changed_at, source,
                    external_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)",
                params![
                    username,
                    display_name,
                    role_id,
                    login.require_approval,
                    clock::now(),
                    identity.source.key(),
                    identity.id
                ],
            )?;
            Change::Created
        }
        Some(old) if login.role_locked(identity.source) && old.user.role_name != role_name => {
            tx.execute("UPDATE users SET role_id = ?1 WHERE id = ?2", params![role_id, old.user.id])?;
            Change::Role
        }
        Some(_) => Change::None,
    };
    let account = accounts::by_external_id(&tx, identity.source, &identity.id)?.expect("剛找到或寫入的列一定存在");
    tx.commit()?;
    Ok(Ok((account, change)))
}

/// 身分對應到的 pgMote 帳號；不能登入時回傳原因並記稽核
pub async fn account_for(
    state: &AppState,
    who: Actor,
    identity: Identity,
) -> ApiResult<Result<accounts::Account, LoginProblem>> {
    let source = identity.source;
    let login = &state.config.login;
    let refused = |who: Actor, name: String, problem: LoginProblem| async move {
        audit::record(state, "auth.login", false, who, None, Some(format!("{name} · {}", source.key()))).await;
        Ok(Err(problem))
    };
    let Some(role) = role_name(login, source, &identity.groups).map(str::to_owned) else {
        return refused(who, clean_name(&identity.username), LoginProblem::NotAllowed).await;
    };
    let name = clean_name(&identity.username);
    let rules = login.clone();
    let resolved = state.store.call(move |conn| resolve(conn, &identity, &role, &rules)).await?;
    let (account, change) = match resolved {
        Ok(resolved) => resolved,
        Err(problem) => return refused(who, name, problem).await,
    };

    let id = account.user.id;
    let who = Actor { user: Some(id), ..who };
    match change {
        Change::None => {}
        Change::Created => {
            let target = format!("{} · {}", account.user.username, source.key());
            audit::record(state, "user.created", true, who, None, Some(target)).await;
        }
        Change::Role => {
            let ended = state.auth().end_sessions(|user| user.id == id);
            state.sessions_ended(&ended);
            audit::record(state, "user.updated", true, who, None, Some(format!("{} · role", account.user.username))).await;
        }
    }
    if account.disabled {
        let waiting = state.config.login.require_approval && !account.seen;
        let problem = if waiting { LoginProblem::Pending } else { LoginProblem::Disabled };
        return refused(who, account.user.username, problem).await;
    }
    Ok(Ok(account))
}

/// 不用再輸入密碼的來源：直接建立登入狀態，回傳 cookie 的值
pub async fn sign_in(
    state: &AppState,
    who: Actor,
    identity: Identity,
    proxy_user: Option<String>,
) -> ApiResult<Result<String, LoginProblem>> {
    let source = identity.source;
    let account = match account_for(state, who, identity).await? {
        Ok(account) => account,
        Err(problem) => return Ok(Err(problem)),
    };
    let who = Actor { user: Some(account.user.id), ..who };
    let dek = state.auth().dek();
    let Some((token, _)) = auth::start_session(state, Verified { account, dek, proxy_user }).await? else {
        return Ok(Err(LoginProblem::Disabled));
    };
    audit::record(state, "auth.login", true, who, None, Some(source.key().into())).await;
    Ok(Ok(token))
}

/// 瀏覽器直接開啟的端點：成功回首頁並設登入 cookie，失敗回登入頁並帶原因
pub fn land(state: &AppState, result: Result<String, LoginProblem>) -> Response {
    match result {
        Ok(token) => {
            let cookie = auth::session_cookie(&state.config, &token, false);
            (StatusCode::FOUND, [(LOCATION, HeaderValue::from_static("/")), (SET_COOKIE, cookie)]).into_response()
        }
        Err(problem) => {
            let place = HeaderValue::from_str(&format!("/#login={}", problem.key())).expect("原因只含英文字母與底線");
            (StatusCode::FOUND, [(LOCATION, place)]).into_response()
        }
    }
}
