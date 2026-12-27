//! pgEdge Starfleet

use axum::http::Method;
use pgmote_shared::{CloudChoice, CloudClass, CloudDeploy, CloudInstance, CloudOptions};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{
    Created, Endpoint, MAX_PAGES, Progress, Token,
    net::{Cidr, CloudResult, Fault, Net, segment, token_of},
    newest_first,
};

const BASE: &str = "https://api.pgedge.com";
const DATABASES: &str = "/managed/v1/databases";
const PAGE: usize = 100;
/// 服務允許的位址規則數
const MAX_RULES: usize = 50;

pub struct Starfleet {
    pub net: Net,
    client: String,
    secret: Zeroizing<String>,
    token: Token,
}

fn label(found: &Value) -> Option<&str> {
    found["display_name"].as_str().filter(|name| !name.is_empty()).or(found["name"].as_str())
}

fn instance(found: &Value, id: String, name: String) -> CloudInstance {
    let status = found["status"].as_str().unwrap_or_default().to_owned();
    let host = found["domain"].as_str().map(str::to_owned);
    CloudInstance {
        id,
        name,
        region: found["region"].as_str().unwrap_or_default().to_owned(),
        version: found["pg_version"].as_str().unwrap_or_default().to_owned(),
        ready: host.is_some() && status == "available",
        status,
        port: found["port"].as_u64().and_then(|port| u16::try_from(port).ok()),
        host,
        public: found["ip_allowlist"]["rules"].as_array().is_some_and(|rules| !rules.is_empty()),
    }
}

/// `資料庫` 或 `資料庫/分支`
fn path(id: &str) -> CloudResult<String> {
    Ok(match id.split_once('/') {
        Some((database, branch)) => format!("{DATABASES}/{}/branches/{}", segment(database)?, segment(branch)?),
        None => format!("{DATABASES}/{}", segment(id)?),
    })
}

/// `500m` 是 0.5 顆，`2` 是 2 顆
fn cores(limit: &Value) -> String {
    match limit.as_str().and_then(|text| text.strip_suffix('m')).and_then(|n| n.parse::<f64>().ok()) {
        Some(thousandths) => (thousandths / 1000.0).to_string(),
        None => limit.as_str().map_or_else(|| limit.to_string(), str::to_owned),
    }
}

impl Starfleet {
    pub fn new(test_url: Option<String>, client: String, secret: String) -> Self {
        Self { net: Net::new(test_url, &[&secret]), client, secret: Zeroizing::new(secret), token: Token::new() }
    }

    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> CloudResult<Value> {
        let token = self
            .token
            .get(async {
                let login = json!({
                    "client_id": self.client, "client_secret": self.secret.as_str(), "grant_type": "client_credentials",
                });
                token_of(&self.net.json(Method::POST, &format!("{BASE}/account/v1/oauth/token"), &[], Some(&login)).await?)
            })
            .await?;
        let token = Zeroizing::new(format!("Bearer {}", token.as_str()));
        self.net.json(method, &format!("{BASE}{path}"), &[("authorization", &token)], body).await
    }

    async fn list(&self, path: &str) -> CloudResult<Vec<Value>> {
        let mut items = Vec::new();
        for page in 0..MAX_PAGES {
            let found = self.call(Method::GET, &format!("{path}?limit={PAGE}&offset={}", page * PAGE), None).await?;
            let Value::Array(found) = found else { return Err(Fault::unexpected()) };
            let last = found.len() < PAGE;
            items.extend(found);
            if last {
                break;
            }
        }
        Ok(items)
    }

    pub async fn identity(&self) -> CloudResult<String> {
        self.call(Method::GET, &format!("{DATABASES}?limit=1&offset=0"), None).await?;
        Ok(self.client.clone())
    }

    pub async fn instances(&self, _region: &str) -> CloudResult<Vec<CloudInstance>> {
        let mut items = Vec::new();
        for database in self.list(DATABASES).await? {
            let (Some(id), Some(name)) = (database["id"].as_str(), label(&database)) else { continue };
            items.push(instance(&database, id.to_owned(), name.to_owned()));
            if database["branch_count"].as_u64().unwrap_or(0) == 0 {
                continue;
            }
            for branch in self.list(&format!("{}/branches", path(id)?)).await? {
                let (Some(branch_id), Some(branch_name)) = (branch["id"].as_str(), label(&branch)) else { continue };
                items.push(instance(&branch, format!("{id}/{branch_id}"), format!("{name} / {branch_name}")));
            }
        }
        Ok(items)
    }

    pub async fn endpoint(&self, _region: &str, id: &str, role: &str) -> CloudResult<Endpoint> {
        let found = self.call(Method::GET, &format!("{}?user_type={role}", path(id)?), None).await?;
        let login = &found["connection"];
        let host = login["host"].as_str().or(found["domain"].as_str());
        let missing = || Fault::conflict("服務沒有給連線資訊，資料庫可能還沒準備好，或沒有這個身分");
        let text = |name: &str| login[name].as_str().map(str::to_owned);
        Ok(Endpoint {
            host: host.filter(|_| login.is_object()).ok_or_else(missing)?.to_owned(),
            port: login["port"].as_u64().and_then(|port| u16::try_from(port).ok()).ok_or_else(missing)?,
            database: text("database").ok_or_else(missing)?,
            username: Some(text("username").ok_or_else(missing)?),
            password: Some(text("password").ok_or_else(missing)?),
            ssl_mode: "require",
            root_cert: None,
        })
    }

    pub async fn options(&self, region: Option<&str>, version: Option<&str>) -> CloudResult<CloudOptions> {
        if region.is_none() {
            let found = self.call(Method::GET, "/managed/v1/regions", None).await?;
            let names = found.as_array().into_iter().flatten().filter_map(|place| place["region"].as_str());
            let regions = names.map(|name| CloudChoice { id: name.into(), label: name.into() }).collect();
            return Ok(CloudOptions { regions, ..CloudOptions::default() });
        }
        let found = self.call(Method::GET, "/managed/v1/pg-versions", None).await?;
        let found = found.as_array().ok_or_else(Fault::unexpected)?;
        let mut versions = found.iter().filter_map(|v| v["version"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        newest_first(&mut versions);
        let default = found.iter().find(|v| v["default"].as_bool() == Some(true)).and_then(|v| v["version"].as_str());
        let sizes = self.call(Method::GET, "/managed/v1/sizes", None).await?;
        let classes = sizes
            .as_array()
            .into_iter()
            .flatten()
            .filter(|size| size["status"].as_str() == Some("active"))
            .filter_map(|size| {
                let id = size["name"].as_str()?.to_owned();
                let text = |name: &str| size[name].as_str().unwrap_or("?").to_owned();
                let cores = cores(&size["cpu_limit"]);
                let label =
                    format!("{} · {cores} vCPU · {} · {}", text("display_name"), text("memory_limit"), text("storage_size"));
                Some(CloudClass { id, label, high_availability: false })
            })
            .collect();
        Ok(CloudOptions {
            version: version.or(default).map(str::to_owned).or_else(|| versions.first().cloned()),
            versions: versions.into_iter().map(|id| CloudChoice { label: format!("PostgreSQL {id}"), id }).collect(),
            classes,
            ..CloudOptions::default()
        })
    }

    pub async fn create(&self, deploy: &CloudDeploy, allow: &[Cidr], _password: &str, _log: &(dyn Fn(String) + Sync)) -> CloudResult<Created> {
        let rules = allow.iter().map(|cidr| json!({ "cidr": cidr.to_string(), "label": "pgMote" })).collect::<Vec<_>>();
        let mut body = json!({
            "name": deploy.name,
            "pg_version": deploy.version,
            "region": deploy.region,
            "size": deploy.class,
        });
        if !rules.is_empty() {
            body["ip_allowlist"] = json!({ "rules": rules });
        }
        let created = self.call(Method::POST, DATABASES, Some(&body)).await?;
        Ok(Created { id: created["id"].as_str().ok_or_else(Fault::unexpected)?.to_owned(), watch: None })
    }

    pub async fn progress(&self, _region: &str, created: &Created) -> CloudResult<Progress> {
        let found = self.call(Method::GET, &path(&created.id)?, None).await?;
        let status = found["status"].as_str().unwrap_or_default().to_owned();
        Ok(match status.as_str() {
            "available" => Progress::Ready,
            "failed" | "degraded" => Progress::Failed(status),
            _ => Progress::Waiting(status),
        })
    }

    pub async fn allow(&self, _region: &str, id: &str, cidr: Cidr) -> CloudResult<()> {
        if id.contains('/') {
            return Err(Fault::conflict("分支的允許位址在建立時就固定，要在 Starfleet 重建分支"));
        }
        let path = path(id)?;
        let found = self.call(Method::GET, &path, None).await?;
        let wanted = cidr.to_string();
        // PATCH 會整份取代，先把原有的規則帶上
        let mut rules = Vec::new();
        for rule in found["ip_allowlist"]["rules"].as_array().into_iter().flatten() {
            if rule["cidr"].as_str().is_some_and(|known| Cidr::parse(known).is_ok_and(|known| known.to_string() == wanted)) {
                return Ok(());
            }
            rules.push(json!({ "cidr": rule["cidr"], "label": rule["label"] }));
        }
        if rules.len() >= MAX_RULES {
            return Err(Fault::conflict("允許的位址已經有 50 條，請先到 Starfleet 刪掉不用的"));
        }
        rules.push(json!({ "cidr": wanted, "label": "pgMote" }));
        self.call(Method::PATCH, &path, Some(&json!({ "ip_allowlist": { "rules": rules } }))).await.map(|_| ())
    }
}
