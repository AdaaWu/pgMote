//! 端點與權限的對照表；新增端點時要在這裡分類，沒列到的一律拒絕

use axum::http::Method;
use pgmote_shared::Permission;

use crate::{
    auth::Account,
    error::{ApiErr, ApiResult},
};

#[derive(Debug, Clone, Copy)]
enum Rule {
    /// 登入就能用；資料能不能改由 PostgreSQL 的角色決定
    Login,
    Needs(Permission),
}

/// 路由樣式不含 `/api`；HEAD 和 GET 用同一條
fn rule(method: &Method, route: &str) -> Option<Rule> {
    use Permission::*;
    use Rule::{Login, Needs};

    let method = if method == Method::HEAD { "GET" } else { method.as_str() };
    Some(match (method, route) {
        ("POST", "/auth/logout" | "/auth/password") => Login,
        ("GET", "/me/mfa") | ("POST", "/me/mfa/totp" | "/me/mfa/totp/verify" | "/me/mfa/email" | "/me/mfa/email/verify") => Login,
        ("DELETE", "/me/mfa/totp" | "/me/mfa/email") => Login,
        ("GET" | "PUT", "/preferences") => Login,
        ("GET" | "DELETE", "/history") => Login,
        ("GET" | "POST", "/snippets") => Login,
        ("PUT" | "DELETE", "/snippets/{id}") => Login,

        ("GET", "/users" | "/roles") => Needs(UsersManage),
        ("POST", "/users" | "/users/{id}/password" | "/roles") => Needs(UsersManage),
        ("PUT" | "DELETE", "/users/{id}" | "/roles/{id}") => Needs(UsersManage),
        ("POST", "/auth/test") => Needs(UsersManage),
        ("GET", "/audit") => Needs(AuditView),

        // 測試已儲存的連線登入就能用；帶未儲存的內容時另外檢查
        ("GET", "/connections") | ("POST", "/connections/test") => Login,
        ("POST", "/connections" | "/connections/{id}/ssh/probe" | "/connections/{id}/ssh/trust") => {
            Needs(ConnectionsManage)
        }
        ("PUT" | "DELETE", "/connections/{id}") => Needs(ConnectionsManage),
        ("PUT", "/connections/{id}/meta") => Needs(ConnectionsManage),
        ("GET" | "POST", "/groups") => Needs(ConnectionsManage),
        ("PUT" | "DELETE", "/groups/{id}") => Needs(ConnectionsManage),
        ("GET" | "PUT", "/connections/{id}/shares") | ("PUT", "/connections/{id}/owner") => Needs(ConnectionsShare),
        ("PUT", "/connections/{id}/my-credentials") => Login,
        ("GET", "/connections/export") | ("POST", "/connections/import") => Needs(ConnectionsManage),
        // 只用自己看得到的連線，查詢在唯讀交易中執行
        ("POST", "/batch") => Login,
        ("GET" | "PUT" | "DELETE", "/connections/{id}/ssh") => Needs(ConnectionsManage),

        // 開臨時連線時另外檢查
        ("GET" | "POST", "/links") | ("DELETE", "/links/{lid}") => Login,

        ("GET", "/links/{lid}/databases" | "/links/{lid}/roles") | ("PUT", "/links/{lid}/shown") => Login,
        ("GET", "/links/{lid}/db/{db}/schemas" | "/links/{lid}/db/{db}/schemas/{oid}/objects") => Login,
        ("GET", "/links/{lid}/db/{db}/tables/{oid}/indexes" | "/links/{lid}/db/{db}/tables/{oid}/profile") => Login,
        ("GET", "/links/{lid}/db/{db}/objects/{kind}/{oid}/definition") => Login,
        ("GET", "/links/{lid}/db/{db}/objects/{kind}/{oid}/dependencies") => Login,
        ("GET", "/links/{lid}/db/{db}/objects/{kind}/{oid}/stats") => Login,
        ("GET", "/links/{lid}/db/{db}/objects/{kind}/{oid}/script") => Login,
        ("GET", "/links/{lid}/db/{db}/search" | "/links/{lid}/db/{db}/completion") => Login,
        ("GET", "/links/{lid}/db/{db}/overview" | "/links/{lid}/db/{db}/counts") => Login,
        ("GET", "/links/{lid}/db/{db}/list") | ("POST", "/compare") => Login,

        ("POST", "/links/{lid}/db/{db}/tables/{oid}/count" | "/links/{lid}/db/{db}/tables/{oid}/rows") => Login,
        ("POST", "/links/{lid}/db/{db}/tables/{oid}/edits" | "/links/{lid}/db/{db}/editable") => Login,
        ("POST", "/links/{lid}/db/{db}/create/preview" | "/links/{lid}/db/{db}/create/apply") => Login,
        ("POST", "/links/{lid}/db/{db}/ddl/preview" | "/links/{lid}/db/{db}/ddl/apply") => Login,
        ("POST", "/links/{lid}/db/{db}/ddl/job") => Login,
        ("GET", "/links/{lid}/db/{db}/erd") => Login,
        ("POST", "/links/{lid}/db/{db}/erd/sql" | "/links/{lid}/db/{db}/erd/apply") => Login,
        ("GET", "/links/{lid}/db/{db}/tables/{oid}/export") => Login,
        // 匯入檔案空間裡的檔案時另外檢查
        ("POST", "/links/{lid}/db/{db}/tables/{oid}/import" | "/links/{lid}/db/{db}/query-exports") => Login,
        ("GET", "/query-exports/{id}") => Login,

        ("POST", "/links/{lid}/tabs") | ("GET", "/tabs" | "/tabs/{tid}/notifications") => Login,
        ("DELETE", "/tabs/{tid}") | ("PUT", "/tabs/{tid}/autocommit") => Login,
        ("POST", "/tabs/{tid}/execute" | "/tabs/{tid}/cancel" | "/tabs/{tid}/explain" | "/tabs/{tid}/tx") => Login,

        ("GET", "/jobs" | "/jobs/{id}" | "/tools") => Login,
        ("DELETE", "/jobs/{id}") | ("POST", "/jobs/{id}/cancel") => Login,

        // 清單只列自己開的，沒有權限的人看到的是空的
        ("GET", "/terminals") => Login,
        ("POST", "/links/{lid}/terminals" | "/terminals/{id}/input") => Needs(Terminal),
        ("GET", "/terminals/{id}/output") | ("DELETE", "/terminals/{id}") => Needs(Terminal),

        ("GET", "/debug" | "/links/{lid}/db/{db}/debugger/status") => Login,
        ("POST", "/links/{lid}/db/{db}/debug" | "/debug/{id}/command") => Needs(Debugger),
        ("GET" | "DELETE", "/debug/{id}") => Needs(Debugger),

        ("GET" | "DELETE", "/files") | ("GET", "/files/download") => Needs(Files),
        ("POST", "/files/upload" | "/files/mkdir" | "/files/rename") => Needs(Files),
        ("POST", "/links/{lid}/db/{db}/tables/{oid}/export") => Needs(Files),

        // 只碰得到備份資料夾；其他位置在端點裡另外檢查
        ("GET" | "POST", "/backups") | ("GET" | "DELETE", "/backups/{name}") => Needs(Backup),
        ("POST", "/links/{lid}/backup" | "/links/{lid}/restore") => Needs(Backup),

        ("GET", "/links/{lid}/monitor/stats" | "/links/{lid}/monitor/activity") => Login,
        ("GET", "/links/{lid}/monitor/log" | "/links/{lid}/monitor/replication") => Login,
        ("GET", "/links/{lid}/server/status" | "/links/{lid}/settings") => Login,
        ("POST", "/links/{lid}/monitor/sessions/{pid}/{action}") => Needs(ServerOps),
        ("POST", "/links/{lid}/server/reload" | "/links/{lid}/server/restore-point") => Needs(ServerOps),
        ("POST", "/links/{lid}/server/replay" | "/links/{lid}/server/password") => Needs(ServerOps),
        ("POST", "/links/{lid}/settings/preview" | "/links/{lid}/settings/apply") => Needs(ServerOps),

        ("GET", "/ai/settings") => Needs(Ai),
        ("PUT", "/ai/settings") => Needs(UsersManage),
        ("POST", "/links/{lid}/db/{db}/ai/sql" | "/links/{lid}/db/{db}/ai/run") => Needs(Ai),
        ("POST", "/links/{lid}/db/{db}/ai/explain" | "/links/{lid}/db/{db}/ai/report") => Needs(Ai),

        // 匯入與部署會新增連線，在端點裡另外檢查
        ("GET" | "POST", "/cloud/accounts") | ("DELETE", "/cloud/accounts/{id}") => Needs(Cloud),
        ("GET", "/cloud/accounts/{id}/instances" | "/cloud/accounts/{id}/options" | "/cloud/my-ip") => Needs(Cloud),
        ("POST", "/cloud/accounts/{id}/import" | "/cloud/accounts/{id}/deploy") => Needs(Cloud),
        ("POST", "/cloud/accounts/{id}/allow-ip") => Needs(Cloud),

        ("GET", "/links/{lid}/db/{db}/scheduler") => Login,
        ("GET", "/links/{lid}/db/{db}/agent/jobs" | "/links/{lid}/db/{db}/agent/jobs/{id}") => Login,
        ("GET", "/links/{lid}/db/{db}/agent/jobs/{id}/runs") => Login,
        ("POST", "/links/{lid}/db/{db}/agent/jobs" | "/links/{lid}/db/{db}/agent/jobs/{id}/run") => Needs(JobsSchedule),
        ("PUT" | "DELETE", "/links/{lid}/db/{db}/agent/jobs/{id}") => Needs(JobsSchedule),
        ("GET", "/links/{lid}/db/{db}/timetable/chains" | "/links/{lid}/db/{db}/timetable/chains/{id}/runs") => Login,
        ("POST", "/links/{lid}/db/{db}/timetable/chains") => Needs(JobsSchedule),
        ("DELETE", "/links/{lid}/db/{db}/timetable/chains/{id}") => Needs(JobsSchedule),
        ("POST", "/links/{lid}/db/{db}/timetable/chains/{id}/{action}") => Needs(JobsSchedule),

        // EDB 專屬功能只讀取與產生語句
        ("POST", "/links/{lid}/edb/statement") => Login,
        ("GET", "/links/{lid}/db/{db}/packages/{oid}/members") => Login,
        ("GET", "/links/{lid}/db/{db}/dbms-scheduler" | "/links/{lid}/db/{db}/dbms-scheduler/status") => Login,
        ("GET", "/links/{lid}/db/{db}/dbms-scheduler/runs") => Login,
        ("GET", "/links/{lid}/pgd/status" | "/links/{lid}/pgd/groups") => Login,
        ("GET", "/links/{lid}/pgd/nodes" | "/links/{lid}/pgd/replication") => Login,

        // 規則清單是用 SQL 讀的；規則檔與遠端設定檔是主機上的檔案
        ("GET", "/links/{lid}/hba") | ("POST", "/links/{lid}/wizard/preview") => Login,
        ("GET", "/links/{lid}/hba/file" | "/links/{lid}/remote/{file}") => Needs(HbaApply),
        ("POST", "/links/{lid}/hba/preview" | "/links/{lid}/hba/apply" | "/links/{lid}/hba/insert") => Needs(HbaApply),
        ("POST", "/links/{lid}/remote/{file}/preview" | "/links/{lid}/remote/{file}/apply") => Needs(HbaApply),
        ("POST", "/links/{lid}/wizard/apply") => Needs(HbaApply),

        _ => return None,
    })
}

/// 這個帳號能不能用這個端點
pub fn check(account: &Account, method: &Method, route: &str) -> ApiResult<()> {
    match rule(method, route.strip_prefix("/api").unwrap_or(route)) {
        Some(Rule::Login) => Ok(()),
        Some(Rule::Needs(permission)) => account.require(permission),
        None => {
            eprintln!("權限表沒有這個端點，已拒絕：{method} {route}");
            Err(ApiErr::not_classified())
        }
    }
}
