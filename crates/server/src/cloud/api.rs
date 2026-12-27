//! 雲端資料庫端點 145 到 152

use std::{
    net::Ipv4Addr,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{Method, StatusCode},
};
use pgmote_shared::{
    CloudAccount, CloudAccountCreate, CloudAllow, CloudCredentials, CloudDeploy, CloudDeployStarted, CloudImport,
    CloudInstance, CloudIp, CloudOptions, CloudProvider, ConnectionExtra, ConnectionInfo, ConnectionInput,
    ConnectionMeta, Empty, Items, Permission,
};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use tokio::sync::Notify;
use zeroize::Zeroizing;

use super::{
    Cloud, Endpoint, Progress,
    net::{Cidr, Fault, Net, is_region},
};
use crate::{
    audit,
    auth::{Account, Actor, Owner},
    clock, connections, crypto,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    jobs::{Job, Stop},
    state::AppState,
};

/// 部署最多等多久
const DEPLOY_LIMIT: Duration = Duration::from_secs(3600);
/// 連續查不到進度幾次就放棄
const MAX_MISSES: u32 = 10;
const MAX_ALLOW: usize = 50;
const STARFLEET_ROLES: [&str; 3] = ["admin", "application", "application_read_only"];

fn aad(user: i64, name: &str) -> Vec<u8> {
    format!("pgmote:cloud:{user}:{name}").into_bytes()
}

fn provider_of(code: &str) -> Option<CloudProvider> {
    CloudProvider::ALL.into_iter().find(|provider| provider.code() == code)
}

struct Opened {
    cloud: Cloud,
    name: String,
}

impl Opened {
    /// 稽核的對象
    fn target(&self, rest: &str) -> String {
        format!("{} {} {rest}", self.cloud.provider().code(), self.name)
    }
}

async fn open(state: &AppState, account: &Account, id: i64) -> ApiResult<Opened> {
    let key = connections::dek(state)?;
    let user = account.id;
    let row = state
        .store
        .call(move |conn| {
            conn.query_row("SELECT name, credentials_enc FROM cloud_accounts WHERE id = ?1 AND user_id = ?2", [id, user], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()
        })
        .await?;
    let (name, sealed) = row.ok_or_else(ApiErr::not_found)?;
    let plain = crypto::open(&key, &aad(user, &name), &sealed).ok_or_else(|| ApiErr::internal("雲端憑證解不開"))?;
    let credentials = serde_json::from_slice::<CloudCredentials>(&plain).map_err(ApiErr::internal)?;
    Ok(Opened { cloud: Cloud::new(credentials, state.config.cloud_test_url.clone())?, name })
}

pub async fn accounts(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
) -> ApiResult<Json<Items<CloudAccount>>> {
    let user = account.id;
    let items = state
        .store
        .call(move |conn| {
            let sql = "SELECT id, provider, name, identity, created_at FROM cloud_accounts WHERE user_id = ?1 ORDER BY name";
            let mut statement = conn.prepare(sql)?;
            let rows = statement.query_map([user], |row| {
                let code = row.get::<_, String>(1)?;
                let (id, name, identity, created_at) = (row.get(0)?, row.get(2)?, row.get(3)?, row.get(4)?);
                Ok(provider_of(&code).map(|provider| CloudAccount { id, provider, name, identity, created_at }))
            })?;
            rows.filter_map(Result::transpose).collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(Items { items }))
}

pub async fn add_account(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<CloudAccountCreate>,
) -> ApiResult<(StatusCode, Json<CloudAccount>)> {
    let name = request.name.trim().to_owned();
    if !(1..=64).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(ApiErr::field("name", "名稱必須是 1 到 64 個字元"));
    }
    let key = connections::dek(&state)?;
    let plain = Zeroizing::new(serde_json::to_vec(&request.credentials).map_err(ApiErr::internal)?);
    let cloud = Cloud::new(request.credentials, state.config.cloud_test_url.clone())?;
    let provider = cloud.provider();
    let target = format!("{} {name}", provider.code());
    let identity = match cloud.identity().await {
        Ok(identity) => identity.chars().take(300).collect::<String>(),
        Err(fault) => {
            audit::record(&state, "cloud.account", false, who, None, Some(target)).await;
            return Err(fault.into_gateway());
        }
    };

    let user = account.id;
    let sealed = crypto::seal(&key, &aad(user, &name), &plain);
    let created_at = clock::now();
    let row = (name.clone(), identity.clone(), created_at.clone());
    let id = state
        .store
        .call(move |conn| {
            conn.execute(
                "INSERT INTO cloud_accounts (user_id, provider, name, identity, credentials_enc, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![user, provider.code(), row.0, row.1, sealed, row.2],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
        .map_err(|error| if connections::is_unique_violation(&error) { ApiErr::conflict("已經有同名的雲端帳戶") } else { error.into() })?;
    audit::record(&state, "cloud.account", true, who, None, Some(target)).await;
    Ok((StatusCode::CREATED, Json(CloudAccount { id, provider, name, identity, created_at })))
}

pub async fn remove_account(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Empty>> {
    let user = account.id;
    let removed = state
        .store
        .call(move |conn| {
            conn.query_row(
                "DELETE FROM cloud_accounts WHERE id = ?1 AND user_id = ?2 RETURNING provider || ' ' || name",
                [id, user],
                |row| row.get::<_, String>(0),
            )
            .optional()
        })
        .await?;
    let removed = removed.ok_or_else(ApiErr::not_found)?;
    audit::record(&state, "cloud.account_deleted", true, who, None, Some(removed)).await;
    Ok(Json(Empty {}))
}

pub async fn my_ip(State(state): State<AppState>) -> ApiResult<Json<CloudIp>> {
    let net = Net::new(state.config.cloud_test_url.clone(), &[]);
    let reply = net.send(Method::GET, "https://checkip.amazonaws.com/", &[], String::new(), |_| None).await?;
    let ip = std::str::from_utf8(&reply.body).ok().and_then(|text| text.trim().parse::<Ipv4Addr>().ok());
    Ok(Json(CloudIp { ip: ip.ok_or_else(Fault::unexpected)?.to_string() }))
}

#[derive(Deserialize)]
pub struct Place {
    region: Option<String>,
    version: Option<String>,
}

/// 地區給了就檢查格式；AWS 查執行個體一定要給
fn check_region(provider: CloudProvider, region: &str) -> ApiResult<()> {
    if region.is_empty() && provider != CloudProvider::Aws {
        return Ok(());
    }
    if is_region(region) { Ok(()) } else { Err(ApiErr::field("region", "請選擇地區")) }
}

pub async fn instances(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> ApiResult<Json<Items<CloudInstance>>> {
    let opened = open(&state, &account, id).await?;
    let region = place.region.unwrap_or_default();
    check_region(opened.cloud.provider(), &region)?;
    let mut items = opened.cloud.instances(&region).await?;
    items.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(Items { items }))
}

pub async fn options(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> ApiResult<Json<CloudOptions>> {
    let opened = open(&state, &account, id).await?;
    let region = place.region.filter(|region| !region.is_empty());
    if let Some(region) = &region {
        check_region(opened.cloud.provider(), region)?;
    }
    let version = place.version.filter(|version| !version.is_empty());
    Ok(Json(opened.cloud.options(region.as_deref(), version.as_deref()).await?))
}

fn connection(name: String, endpoint: Endpoint, username: Option<String>, password: Option<String>) -> ConnectionInput {
    ConnectionInput {
        name,
        host: endpoint.host,
        port: endpoint.port.into(),
        database: endpoint.database,
        username: username.or(endpoint.username).unwrap_or_default(),
        password_mode: if password.is_some() { "stored" } else { "prompt" }.into(),
        password,
        passfile_path: None,
        ssl_mode: endpoint.ssl_mode.into(),
        ssl_root_cert: endpoint.root_cert,
        ssl_client_cert: None,
        ssl_client_key: None,
        extra: ConnectionExtra::default(),
        meta: ConnectionMeta::default(),
    }
}

pub async fn import(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<CloudImport>,
) -> ApiResult<(StatusCode, Json<ConnectionInfo>)> {
    account.require(Permission::ConnectionsManage)?;
    let opened = open(&state, &account, id).await?;
    let provider = opened.cloud.provider();
    check_region(provider, &request.region)?;
    let username = Some(request.username.trim().to_owned()).filter(|name| !name.is_empty());
    let role = username.as_deref().unwrap_or(STARFLEET_ROLES[0]);
    let input = if provider == CloudProvider::Starfleet {
        if !STARFLEET_ROLES.contains(&role) {
            return Err(ApiErr::field("username", "必須是 admin、application、application_read_only 之一"));
        }
        let mut endpoint = opened.cloud.endpoint(&request.region, &request.instance, role).await?;
        let password = endpoint.password.take();
        connection(request.name, endpoint, None, password)
    } else {
        let endpoint = opened.cloud.endpoint(&request.region, &request.instance, role).await?;
        connection(request.name, endpoint, username, request.password.filter(|password| !password.is_empty()))
    };
    let info = connections::store_new(&state, account.id, connections::prepare_new(&account, input)?).await?;
    let target = opened.target(&request.instance);
    audit::record(&state, "cloud.imported", true, who, Some(info.name.clone()), Some(target)).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn allow_ip(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<CloudAllow>,
) -> ApiResult<Json<Empty>> {
    let cidr = Cidr::parse(&request.cidr).map_err(|message| ApiErr::field("cidr", message))?;
    let opened = open(&state, &account, id).await?;
    check_region(opened.cloud.provider(), &request.region)?;
    let result = opened.cloud.allow(&request.region, &request.instance, cidr).await;
    let target = opened.target(&format!("{} {cidr}", request.instance));
    audit::record(&state, "cloud.allow_ip", result.is_ok(), who, None, Some(target)).await;
    result?;
    Ok(Json(Empty {}))
}

/// 檢查部署內容，回傳允許連入的範圍；服務自己的限制交給服務回報
fn check_deploy(provider: CloudProvider, deploy: &CloudDeploy) -> ApiResult<Vec<Cidr>> {
    use CloudProvider::{Aws, Azure, Gcp, Starfleet};
    let mut fields = Fields::default();
    fields.check(is_region(&deploy.region), "region", "請選擇地區");
    let letters = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || (c == '-' && provider != Starfleet);
    let name_ok = (3..=50).contains(&deploy.name.len())
        && deploy.name.chars().all(letters)
        && deploy.name.starts_with(|c: char| c.is_ascii_lowercase())
        && !deploy.name.ends_with('-')
        && !deploy.name.contains("--");
    let rule = if provider == Starfleet {
        "名稱必須是 3 到 50 個小寫英文或數字，英文開頭"
    } else {
        "名稱必須是 3 到 50 個小寫英文、數字或連字號，英文開頭，連字號不能連續或在結尾"
    };
    fields.check(name_ok, "name", rule);
    let plain = |text: &str| (1..=100).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic());
    fields.check(plain(&deploy.version), "version", "請選擇版本");
    fields.check(plain(&deploy.class), "class", "請選擇規格");
    fields.check(deploy.storage_type.as_deref().is_none_or(plain), "storage_type", "請選擇磁碟類型");

    if provider == Starfleet {
        fields.check(deploy.storage_gb.is_none(), "storage_gb", "這家服務的磁碟大小跟著規格走");
        fields.check(!deploy.high_availability, "high_availability", "這家服務不能選高可用");
    } else {
        fields.check(deploy.storage_gb.is_some_and(|gb| (10..=65_536).contains(&gb)), "storage_gb", "磁碟大小必須在 10 到 65536 GB 之間");
    }
    if matches!(provider, Azure | Starfleet) {
        fields.check(deploy.storage_type.is_none() && deploy.iops.is_none(), "storage_type", "這家服務不能選磁碟類型");
    }
    fields.check(deploy.iops.is_none_or(|iops| (100..=256_000).contains(&iops)), "iops", "IOPS 必須在 100 到 256000 之間");
    if matches!(provider, Aws | Azure) {
        let user = deploy.admin_user.as_deref().unwrap_or_default();
        let ok = (1..=63).contains(&user.len())
            && user.starts_with(|c: char| c.is_ascii_lowercase())
            && user.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !user.starts_with("pg_");
        fields.check(ok, "admin_user", "管理員名稱必須是小寫英文、數字或底線，英文開頭，不能用 pg_ 開頭");
    } else if provider == Gcp {
        fields.check(deploy.admin_user.as_deref().is_none_or(|user| user == "postgres"), "admin_user", "Google Cloud SQL 的管理員固定是 postgres");
    }
    if provider == Azure {
        let group = deploy.resource_group.as_deref().unwrap_or_default();
        let ok = (1..=90).contains(&group.len())
            && group.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.()".contains(&b))
            && !group.ends_with('.');
        fields.check(ok, "resource_group", "資源群組必須是 1 到 90 個英數、連字號、底線、括號或句點，不能以句點結尾");
        fields.check(deploy.class.contains('/'), "class", "請選擇規格");
    }

    let mut allow = Vec::<Cidr>::new();
    fields.check(deploy.allow.len() <= MAX_ALLOW, "allow", "允許連入的範圍最多 50 個");
    for text in deploy.allow.iter().take(MAX_ALLOW) {
        match Cidr::parse(text) {
            Ok(cidr) if allow.contains(&cidr) => {}
            Ok(cidr) => allow.push(cidr),
            Err(message) => {
                fields.add("allow", message);
                break;
            }
        }
    }
    fields.finish()?;
    Ok(allow)
}

/// 32 個英數，大小寫與數字都有，四家的規則都符合
fn new_password() -> String {
    const LETTERS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    loop {
        // 248 是 62 的倍數，超過的丟掉才不會偏向前面的字
        let bytes = crypto::random_bytes::<64>();
        let picked = bytes.iter().filter(|byte| **byte < 248).take(32).map(|byte| LETTERS[usize::from(byte % 62)] as char);
        let text = picked.collect::<String>();
        let has = |kind: fn(&char) -> bool| text.chars().any(|c| kind(&c));
        if text.len() == 32 && has(char::is_ascii_uppercase) && has(char::is_ascii_lowercase) && has(char::is_ascii_digit) {
            return text;
        }
    }
}

struct Deployment {
    state: AppState,
    account: Account,
    opened: Opened,
    deploy: CloudDeploy,
    allow: Vec<Cidr>,
    password: Option<Zeroizing<String>>,
    job: Arc<Job>,
    stop: Arc<Notify>,
}

impl Deployment {
    /// 寫進輸出；服務的說明可能帶著送出的內容，遮掉密碼
    fn say(&self, line: String) {
        self.job.push(match &self.password {
            Some(password) => line.replace(password.as_str(), "…"),
            None => line,
        });
    }

    /// 服務的說明寫進輸出，回傳簡短的原因
    fn explain(&self, fault: Fault) -> String {
        if let Some(detail) = fault.detail {
            self.say(detail);
        }
        fault.message.to_owned()
    }

    /// 送出建立要求後等到可以使用
    async fn wait(&self, created: &super::Created) -> Result<(), String> {
        let pause = Duration::from_secs(if self.opened.cloud.is_test() { 1 } else { 15 });
        let until = Instant::now() + DEPLOY_LIMIT;
        let mut last = String::new();
        let mut misses = 0;
        loop {
            tokio::select! {
                () = self.stop.notified() => return Err("已停止等待；執行個體可能還在建立並產生費用，請到雲端主控台確認".into()),
                () = tokio::time::sleep(pause) => {}
            }
            if Instant::now() >= until {
                return Err("等了 60 分鐘還沒完成；執行個體可能還在建立，請到雲端主控台確認，完成後用匯入建立連線".into());
            }
            match self.opened.cloud.progress(&self.deploy.region, created).await {
                Ok(Progress::Ready) => return Ok(()),
                Ok(Progress::Failed(status)) => {
                    self.say(format!("雲端回報：{status}"));
                    return Err("雲端回報建立失敗，請到雲端主控台確認並刪除".into());
                }
                Ok(Progress::Waiting(status)) => {
                    misses = 0;
                    if status != last {
                        self.say(format!("狀態 {status}"));
                        last = status;
                    }
                }
                Err(fault) => {
                    misses += 1;
                    if misses >= MAX_MISSES || (fault.is_final() && !fault.is_missing()) {
                        self.explain(fault);
                        return Err("查不到建立的進度，請到雲端主控台確認，完成後用匯入建立連線".into());
                    }
                }
            }
        }
    }

    /// Azure 要等伺服器可用才能加允許的範圍；前一個還在套用時會回衝突
    async fn open_firewall(&self, id: &str) {
        for cidr in &self.allow {
            let mut result = Ok(());
            for _ in 0..MAX_MISSES {
                result = self.opened.cloud.allow(&self.deploy.region, id, *cidr).await;
                match &result {
                    Err(fault) if fault.status == Some(StatusCode::CONFLICT) => {
                        tokio::time::sleep(Duration::from_secs(if self.opened.cloud.is_test() { 1 } else { 15 })).await;
                    }
                    _ => break,
                }
            }
            match result {
                Ok(()) => self.say(format!("已允許 {cidr} 連入")),
                Err(fault) => {
                    let message = self.explain(fault);
                    self.say(message);
                    self.say(format!("{cidr} 沒有加進允許清單，請之後再加"));
                }
            }
        }
    }

    /// 建好的執行個體存成連線；同名時在後面加數字
    async fn connect(&self, id: &str) -> Result<String, String> {
        let failed = "執行個體已經建立，但連線沒有存起來，請用匯入建立連線";
        let mut endpoint = self.opened.cloud.endpoint(&self.deploy.region, id, STARFLEET_ROLES[0]).await.map_err(|fault| {
            let message = self.explain(fault);
            self.say(message);
            failed.to_owned()
        })?;
        let password = endpoint.password.take().or_else(|| self.password.as_ref().map(|text| text.to_string()));
        let input = connection(self.deploy.name.clone(), endpoint, None, password);
        let input = connections::prepare_new(&self.account, input).map_err(|_| failed.to_owned())?;
        for number in 1..=20 {
            let mut input = input.clone();
            if number > 1 {
                input.name = format!("{} {number}", self.deploy.name);
            }
            match connections::store_new(&self.state, self.account.id, input).await {
                Ok(info) => return Ok(info.name),
                Err(error) if error.status == StatusCode::CONFLICT => {}
                Err(error) => {
                    self.say(error.body.message);
                    break;
                }
            }
        }
        Err(failed.to_owned())
    }

    async fn run(self, who: Actor) {
        let password = self.password.as_ref().map_or("", |text| text.as_str());
        // 中途停下會留下建到一半的安全群組，這段做完才理會終止
        let created = self.opened.cloud.create(&self.deploy, &self.allow, password, &|line| self.say(line)).await;
        let target = self.opened.target(&format!("{} {}", self.deploy.region, self.deploy.name));
        audit::record(&self.state, "cloud.deployed", created.is_ok(), who, None, Some(target)).await;
        let result = match created {
            Ok(created) => {
                self.say("服務已收到建立要求".into());
                self.finish(&created).await
            }
            Err(fault) => Err(self.explain(fault)),
        };
        self.job.finish(result);
    }

    async fn finish(&self, created: &super::Created) -> Result<String, String> {
        self.wait(created).await?;
        if self.opened.cloud.provider() == CloudProvider::Azure {
            self.open_firewall(&created.id).await;
        }
        let name = self.connect(&created.id).await?;
        if self.allow.is_empty() {
            self.say("沒有開放公開存取，要從同一個虛擬網路連線，或之後再允許連入".into());
        }
        Ok(format!("執行個體可以使用了，已新增連線「{name}」"))
    }
}

pub async fn deploy(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    ApiJson(request): ApiJson<CloudDeploy>,
) -> ApiResult<(StatusCode, Json<CloudDeployStarted>)> {
    account.require(Permission::ConnectionsManage)?;
    let opened = open(&state, &account, id).await?;
    let provider = opened.cloud.provider();
    let allow = check_deploy(provider, &request)?;
    let user = account.id;
    let known = state.store.call(move |conn| connections::names(conn, user)).await?;
    if known.iter().any(|(_, name)| name.eq_ignore_ascii_case(&request.name)) {
        return Err(ApiErr::conflict("已經有同名的連線設定"));
    }

    let password = (provider != CloudProvider::Starfleet).then(new_password);
    let stop = Arc::new(Notify::new());
    let title = format!("部署 {}「{}」", provider.label(), request.name);
    // 沒有所屬的連線，留空才不會被取消共用時的清理誤砍
    let job = state.jobs.start(owner, "cloud", title, "", "", Stop::Process(stop.clone()))?;
    let started = CloudDeployStarted { job: job.info(), password: password.clone() };
    let deployment = Deployment { state, account, opened, deploy: request, allow, password: password.map(Zeroizing::new), job, stop };
    tokio::spawn(deployment.run(who));
    Ok((StatusCode::ACCEPTED, Json(started)))
}
