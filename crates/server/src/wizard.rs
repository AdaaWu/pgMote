//! 使用者與網段精靈：驗證輸入、預覽語句、在單一交易內執行

use axum::{
    Extension, Json,
    extract::{Path, State},
};
use pgmote_ops::wizard::{self, Input, Plan, Privilege};
use pgmote_shared::{WizardApplied, WizardPreview, WizardRequest, WizardWarning};

use crate::{
    audit,
    auth::{ClientIp, Owner},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    links::Link,
    state::AppState,
};

const RELOAD_SQL: &str = "SELECT pg_reload_conf();";
const MIN_PASSWORD_CHARS: usize = 12;

/// 通過驗證後要用的資料
struct Checked {
    privilege: Privilege,
    cidr: (std::net::IpAddr, u8),
    schemas: Vec<String>,
    role_exists: bool,
}

fn warning(code: &str, message: &str) -> WizardWarning {
    WizardWarning { code: code.into(), message: message.into() }
}

/// 驗證輸入；資料庫與 schema 要到伺服器上確認存在
async fn check(link: &Link, request: &WizardRequest) -> ApiResult<Checked> {
    let mut fields = Fields::default();
    let name = &request.username;
    fields.check(!name.is_empty(), "username", "請輸入使用者名稱");
    fields.check(name.len() <= 63, "username", "使用者名稱最多 63 個位元組");
    fields.check(!name.starts_with("pg_"), "username", "pg_ 開頭的名稱保留給系統角色");
    fields.check(!name.contains('\0'), "username", "使用者名稱不可包含空字元");
    fields.check(request.password.chars().count() >= MIN_PASSWORD_CHARS, "password", "密碼至少 12 個字元");
    fields.check(request.password.chars().count() <= 128, "password", "密碼最多 128 個字元");
    fields.check(!request.password.contains('\0'), "password", "密碼不可包含空字元");
    let privilege = Privilege::parse(&request.privilege);
    fields.check(privilege.is_some(), "privilege", "權限組合只能是 readonly、readwrite 或 all");
    fields.check(
        matches!(request.method.as_str(), "scram-sha-256" | "md5"),
        "method",
        "認證方式只能是 scram-sha-256 或 md5",
    );
    let cidr = match wizard::parse_cidr(&request.source_cidr) {
        Ok(cidr) => Some(cidr),
        Err(message) => {
            fields.add("source_cidr", message);
            None
        }
    };
    let mut schemas: Vec<String> = Vec::new();
    for schema in &request.schemas {
        if !schemas.contains(schema) {
            schemas.push(schema.clone());
        }
    }
    fields.check(!schemas.is_empty(), "schemas", "至少選一個 schema");
    fields.check(schemas.len() <= 50, "schemas", "最多 50 個 schema");

    let admin = link.default_client().await?;
    let database_ok = !request.database.is_empty()
        && admin
            .query_opt(
                "SELECT 1 FROM pg_catalog.pg_database WHERE datname = $1 AND datallowconn AND NOT datistemplate",
                &[&request.database],
            )
            .await
            .map_err(|e| ApiErr::pg(&e))?
            .is_some();
    fields.check(database_ok, "database", "找不到這個資料庫，或它不允許連線");
    let role_exists = admin
        .query_opt("SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1", &[name])
        .await
        .map_err(|e| ApiErr::pg(&e))?
        .is_some();
    drop(admin);

    if database_ok && !schemas.is_empty() {
        let target = link.client(&request.database).await?;
        let found: Vec<String> = target
            .query("SELECT nspname FROM pg_catalog.pg_namespace WHERE nspname = ANY($1)", &[&schemas])
            .await
            .map_err(|e| ApiErr::pg(&e))?
            .iter()
            .map(|row| row.get(0))
            .collect();
        let missing: Vec<&str> = schemas.iter().filter(|s| !found.contains(s)).map(String::as_str).collect();
        if !missing.is_empty() {
            fields.add("schemas", format!("這些 schema 不存在：{}", missing.join("、")));
        }
    }
    fields.finish()?;

    match (privilege, cidr) {
        (Some(privilege), Some(cidr)) => Ok(Checked { privilege, cidr, schemas, role_exists }),
        _ => Err(ApiErr::internal("驗證通過但缺少欄位")),
    }
}

fn plan(request: &WizardRequest, checked: &Checked, verifier: &str) -> Plan {
    wizard::plan(
        &Input {
            username: &request.username,
            database: &request.database,
            privilege: checked.privilege,
            schemas: &checked.schemas,
            cidr: checked.cidr,
            require_ssl: request.require_ssl,
            method: &request.method,
            role_exists: checked.role_exists,
        },
        verifier,
    )
}

/// 讀伺服器設定；帳號無權讀取時伺服器不列出該設定
async fn setting(link: &Link, name: &str) -> ApiResult<Option<String>> {
    let client = link.default_client().await?;
    let row = client
        .query_opt("SELECT setting FROM pg_catalog.pg_settings WHERE name = $1", &[&name])
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    Ok(row.map(|row| row.get(0)))
}

/// 監聽位址只含本機、或已修改但還沒重啟時提醒
async fn listen_warnings(link: &Link, cidr: (std::net::IpAddr, u8)) -> ApiResult<Vec<WizardWarning>> {
    let mut warnings = Vec::new();
    if wizard::is_loopback(cidr) {
        return Ok(warnings);
    }
    let client = link.default_client().await?;
    let row = client
        .query_opt("SELECT setting, pending_restart FROM pg_catalog.pg_settings WHERE name = 'listen_addresses'", &[])
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let Some(row) = row else { return Ok(warnings) };
    let (listen, pending): (String, bool) = (row.get(0), row.get(1));
    if pending {
        warnings.push(warning("listen_pending_restart", "監聽位址已修改但還沒生效，重啟伺服器後這個網段才連得進來"));
    } else if wizard::listens_local_only(&listen) {
        warnings.push(warning("listen_local_only", "伺服器目前只監聽本機位址，需修改監聽位址並重啟才能從這個網段連入"));
    }
    Ok(warnings)
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<WizardRequest>,
) -> ApiResult<Json<WizardPreview>> {
    let link = state.links.get(&owner, &lid)?;
    let checked = check(&link, &request).await?;
    let plan = plan(&request, &checked, "");

    let mut warnings = listen_warnings(&link, checked.cidr).await?;
    if checked.cidr.1 == 0 {
        warnings.push(warning("cidr_any", "來源網段涵蓋所有位址，任何地方都能嘗試以這個帳號登入"));
    }
    if request.method == "md5" {
        warnings
            .push(warning("weak_method", "md5 已不建議使用，伺服器上的驗證碼仍是 SCRAM，md5 規則會改用 SCRAM 認證"));
    }
    if checked.role_exists {
        warnings.push(warning("role_exists", "這個使用者已存在：會改設它的密碼並補上授權，不會重建"));
    }
    if plan.hba_line.is_none() {
        warnings.push(warning("hba_line_unavailable", "名稱含雙引號，無法寫進存取規則檔，請手動用其他方式比對"));
    }

    Ok(Json(WizardPreview {
        statements: plan.shown,
        hba_line: plan.hba_line,
        hba_file: setting(&link, "hba_file").await?,
        reload_sql: RELOAD_SQL.into(),
        warnings,
    }))
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<WizardRequest>,
) -> ApiResult<Json<WizardApplied>> {
    let link = state.links.get(&owner, &lid)?;
    let checked = check(&link, &request).await?;
    let plan = plan(&request, &checked, &wizard::scram_verifier(&request.password));
    let target_name = format!("{} @ {}", request.username, request.database);

    // 多個語句放在同一個簡單查詢中，伺服器會當成一個交易，任何一句失敗就全部復原
    let client = link.client(&request.database).await?;
    let result = client.batch_execute(&plan.statements.join("\n")).await;
    drop(client);
    audit::record(&state, "wizard.applied", result.is_ok(), ip, Some(link.info.name.clone()), Some(target_name)).await;
    result.map_err(|e| ApiErr::pg(&e))?;

    Ok(Json(WizardApplied {
        executed: plan.statements.len(),
        warnings: listen_warnings(&link, checked.cidr).await?,
        hba_line: plan.hba_line,
        hba_file: setting(&link, "hba_file").await?,
        reload_sql: RELOAD_SQL.into(),
    }))
}
