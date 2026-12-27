//! Azure Database for PostgreSQL（Flexible Server）

use axum::http::Method;
use pgmote_shared::{CloudChoice, CloudClass, CloudDeploy, CloudInstance, CloudOptions, CloudStorage};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{
    Created, Endpoint, MAX_PAGES, Progress, Token,
    net::{Cidr, CloudResult, Fault, Net, segment},
    newest_first,
};

const BASE: &str = "https://management.azure.com";
const API: &str = "api-version=2025-08-01";
const RESOURCES: &str = "api-version=2021-04-01";

pub struct Azure {
    pub net: Net,
    tenant: String,
    client: String,
    secret: Zeroizing<String>,
    subscription: String,
    token: Token,
}

/// 取出 `…/resourceGroups/<群組>/…/flexibleServers/<名稱>` 的兩段
fn short_id(id: &str) -> Option<String> {
    let parts = id.split('/').collect::<Vec<_>>();
    let after = |name: &str| parts.iter().position(|part| part.eq_ignore_ascii_case(name)).and_then(|at| parts.get(at + 1));
    Some(format!("{}/{}", after("resourceGroups")?, after("flexibleServers")?))
}

fn instance(server: &Value) -> Option<CloudInstance> {
    let properties = &server["properties"];
    let status = properties["state"].as_str().unwrap_or_default().to_owned();
    let host = properties["fullyQualifiedDomainName"].as_str().map(str::to_owned);
    let minor = properties["minorVersion"].as_str().map(|minor| format!(".{minor}")).unwrap_or_default();
    Some(CloudInstance {
        id: short_id(server["id"].as_str()?)?,
        name: server["name"].as_str()?.to_owned(),
        region: server["location"].as_str().unwrap_or_default().to_owned(),
        version: format!("{}{minor}", properties["version"].as_str().unwrap_or_default()),
        ready: host.is_some() && status == "Ready",
        status,
        port: Some(5432),
        host,
        public: properties["network"]["publicNetworkAccess"].as_str() == Some("Enabled"),
    })
}

fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    value[name].as_array().into_iter().flatten()
}

fn is_offered(value: &Value) -> bool {
    !matches!(value["status"].as_str(), Some("Disabled"))
}

impl Azure {
    pub fn new(test_url: Option<String>, tenant: String, client: String, secret: String, subscription: String) -> Self {
        let net = Net::new(test_url, &[&secret]);
        Self { net, tenant, client, secret: Zeroizing::new(secret), subscription, token: Token::new() }
    }

    async fn call(&self, method: Method, url: &str, body: Option<&Value>) -> CloudResult<Value> {
        let token = self.token().await?;
        self.net.json(method, url, &[("authorization", &token)], body).await
    }

    async fn token(&self) -> CloudResult<Zeroizing<String>> {
        let url = format!("https://login.microsoftonline.com/{}/oauth2/v2.0/token", self.tenant);
        let form = [
            ("grant_type", "client_credentials"),
            ("client_id", self.client.as_str()),
            ("client_secret", self.secret.as_str()),
            ("scope", "https://management.azure.com/.default"),
        ];
        let token = self.token.get(self.net.token(&url, &form)).await?;
        Ok(Zeroizing::new(format!("Bearer {}", token.as_str())))
    }

    fn url(&self, path: &str, version: &str) -> String {
        format!("{BASE}/subscriptions/{}{path}?{version}", self.subscription)
    }

    fn server_path(id: &str) -> CloudResult<String> {
        let (group, name) = id.split_once('/').ok_or_else(Fault::missing)?;
        let (group, name) = (segment(group)?, segment(name)?);
        Ok(format!("/resourceGroups/{group}/providers/Microsoft.DBforPostgreSQL/flexibleServers/{name}"))
    }

    /// 逐頁讀 `value` 清單；下一頁的位址只收 Azure 自己的
    async fn pages(&self, first: String) -> CloudResult<Vec<Value>> {
        let mut items = Vec::new();
        let mut next = Some(first);
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            let mut page = self.call(Method::GET, &url, None).await?;
            if let Value::Array(found) = page["value"].take() {
                items.extend(found);
            }
            next = page["nextLink"].as_str().filter(|url| url.starts_with("https://management.azure.com/")).map(str::to_owned);
        }
        Ok(items)
    }

    pub async fn identity(&self) -> CloudResult<String> {
        let found = self.call(Method::GET, &self.url("", RESOURCES), None).await?;
        let name = found["displayName"].as_str().unwrap_or("Azure");
        Ok(format!("{name}（{}）", self.subscription))
    }

    pub async fn instances(&self, _region: &str) -> CloudResult<Vec<CloudInstance>> {
        let url = self.url("/providers/Microsoft.DBforPostgreSQL/flexibleServers", API);
        Ok(self.pages(url).await?.iter().filter_map(instance).collect())
    }

    pub async fn endpoint(&self, _region: &str, id: &str, _role: &str) -> CloudResult<Endpoint> {
        let server = self.call(Method::GET, &self.url(&Self::server_path(id)?, API), None).await?;
        let properties = &server["properties"];
        let host = properties["fullyQualifiedDomainName"].as_str();
        let host = host.ok_or_else(|| Fault::conflict("執行個體還沒準備好，沒有主機位址"))?;
        Ok(Endpoint {
            host: host.to_owned(),
            port: 5432,
            database: "postgres".into(),
            username: properties["administratorLogin"].as_str().map(str::to_owned),
            password: None,
            ssl_mode: "verify-full",
            root_cert: None,
        })
    }

    async fn capabilities(&self, region: &str) -> CloudResult<Value> {
        let path = format!("/providers/Microsoft.DBforPostgreSQL/locations/{}/capabilities", segment(region)?);
        self.pages(self.url(&path, API)).await?.into_iter().next().ok_or_else(Fault::unexpected)
    }

    pub async fn options(&self, region: Option<&str>, version: Option<&str>) -> CloudResult<CloudOptions> {
        let Some(region) = region else {
            let mut regions = self
                .pages(self.url("/locations", "api-version=2022-12-01"))
                .await?
                .iter()
                .filter(|place| place["metadata"]["regionType"].as_str() != Some("Logical"))
                .filter_map(|place| {
                    let id = place["name"].as_str()?;
                    Some(CloudChoice { id: id.into(), label: place["displayName"].as_str().unwrap_or(id).into() })
                })
                .collect::<Vec<_>>();
            regions.sort_by(|a, b| a.label.cmp(&b.label));
            return Ok(CloudOptions { regions, ..CloudOptions::default() });
        };
        let found = self.capabilities(region).await?;
        let mut versions = list(&found, "supportedServerVersions")
            .filter(|version| is_offered(version))
            .filter_map(|version| version["name"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        newest_first(&mut versions);

        let mut classes = Vec::new();
        let mut sizes_gb = Vec::<u32>::new();
        for edition in list(&found, "supportedServerEditions").filter(|edition| is_offered(edition)) {
            let Some(tier) = edition["name"].as_str() else { continue };
            for sku in list(edition, "supportedServerSkus").filter(|sku| is_offered(sku)) {
                let Some(name) = sku["name"].as_str() else { continue };
                let cores = sku["vCores"].as_u64().unwrap_or(0);
                let memory = cores * sku["supportedMemoryPerVcoreMb"].as_u64().unwrap_or(0) / 1024;
                classes.push(CloudClass {
                    id: format!("{tier}/{name}"),
                    label: format!("{name} · {cores} vCPU · {memory} GB"),
                    high_availability: list(sku, "supportedHaMode").next().is_some(),
                });
            }
            let disks = list(edition, "supportedStorageEditions").filter(|disk| disk["name"].as_str() == Some("ManagedDisk"));
            for size in disks.flat_map(|disk| list(disk, "supportedStorageMb")) {
                sizes_gb.extend(size["storageSizeMb"].as_u64().and_then(|mb| u32::try_from(mb / 1024).ok()));
            }
        }
        sizes_gb.sort_unstable();
        sizes_gb.dedup();
        let groups = self.pages(self.url("/resourcegroups", RESOURCES)).await?;
        let mut resource_groups =
            groups.iter().filter_map(|group| group["name"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        resource_groups.sort_by_key(|name| name.to_lowercase());
        Ok(CloudOptions {
            version: version.map(str::to_owned).or_else(|| versions.first().cloned()),
            versions: versions.into_iter().map(|id| CloudChoice { label: format!("PostgreSQL {id}"), id }).collect(),
            classes,
            storage: Some(CloudStorage {
                types: Vec::new(),
                min_gb: sizes_gb.first().copied().unwrap_or(32),
                max_gb: sizes_gb.last().copied().unwrap_or(32_768),
                sizes_gb,
            }),
            resource_groups,
            ..CloudOptions::default()
        })
    }

    /// 高可用優先跨可用區，這個規格沒有時用同一區
    async fn availability(&self, deploy: &CloudDeploy, tier: &str, sku: &str) -> CloudResult<&'static str> {
        if !deploy.high_availability {
            return Ok("Disabled");
        }
        let found = self.capabilities(&deploy.region).await?;
        let modes = list(&found, "supportedServerEditions")
            .filter(|edition| edition["name"].as_str() == Some(tier))
            .flat_map(|edition| list(edition, "supportedServerSkus"))
            .find(|found| found["name"].as_str() == Some(sku))
            .map(|found| list(found, "supportedHaMode").filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        ["ZoneRedundant", "SameZone"].into_iter().find(|mode| modes.contains(mode)).ok_or_else(|| Fault::new("這個規格不支援高可用"))
    }

    pub async fn create(&self, deploy: &CloudDeploy, allow: &[Cidr], password: &str, log: &(dyn Fn(String) + Sync)) -> CloudResult<Created> {
        let group = deploy.resource_group.as_deref().ok_or_else(|| Fault::new("Azure 要選資源群組"))?;
        let id = format!("{group}/{}", deploy.name);
        let path = Self::server_path(&id)?;
        let (tier, sku) = deploy.class.split_once('/').ok_or_else(|| Fault::new("規格的格式不對"))?;
        // PUT 遇到同名的伺服器會變成修改，先確認不存在
        match self.call(Method::GET, &self.url(&path, API), None).await {
            Ok(_) => return Err(Fault::new("雲端已經有同名的執行個體")),
            Err(fault) if fault.is_missing() => {}
            Err(fault) => return Err(fault),
        }
        let mode = self.availability(deploy, tier, sku).await?;
        let group_url = self.url(&format!("/resourcegroups/{}", segment(group)?), RESOURCES);
        match self.call(Method::GET, &group_url, None).await {
            Ok(_) => {}
            Err(fault) if fault.is_missing() => {
                self.call(Method::PUT, &group_url, Some(&json!({ "location": deploy.region }))).await?;
                log(format!("已建立資源群組 {group}"));
            }
            Err(fault) => return Err(fault),
        }

        let access = if allow.is_empty() { "Disabled" } else { "Enabled" };
        let body = json!({
            "location": deploy.region,
            "sku": { "name": sku, "tier": tier },
            "properties": {
                "createMode": "Create",
                "version": deploy.version,
                "administratorLogin": deploy.admin_user,
                "administratorLoginPassword": password,
                "storage": { "storageSizeGB": deploy.storage_gb },
                "highAvailability": { "mode": mode },
                "network": { "publicNetworkAccess": access },
            },
        });
        let token = self.token().await?;
        let headers = [("authorization", token.as_str()), ("content-type", "application/json")];
        let reply = self.net.send(Method::PUT, &self.url(&path, API), &headers, body.to_string(), super::net::json_reason).await?;
        let watch = reply.headers.get("azure-asyncoperation").and_then(|url| url.to_str().ok());
        let watch = watch.filter(|url| url.starts_with("https://management.azure.com/")).map(str::to_owned);
        Ok(Created { id, watch })
    }

    pub async fn progress(&self, _region: &str, created: &Created) -> CloudResult<Progress> {
        if let Some(url) = &created.watch {
            let found = self.call(Method::GET, url, None).await?;
            match found["status"].as_str() {
                Some("Failed" | "Canceled") => {
                    let message = found["error"]["message"].as_str().unwrap_or("Failed");
                    return Ok(Progress::Failed(message.chars().take(500).collect()));
                }
                Some("Succeeded") => {}
                status => return Ok(Progress::Waiting(status.unwrap_or("InProgress").to_owned())),
            }
        }
        let server = self.call(Method::GET, &self.url(&Self::server_path(&created.id)?, API), None).await?;
        let state = server["properties"]["state"].as_str().unwrap_or_default();
        Ok(if state == "Ready" { Progress::Ready } else { Progress::Waiting(state.to_owned()) })
    }

    pub async fn allow(&self, _region: &str, id: &str, cidr: Cidr) -> CloudResult<()> {
        let rule = format!("pgMote-{}-{}", cidr.first.to_string().replace('.', "-"), cidr.prefix);
        let url = self.url(&format!("{}/firewallRules/{rule}", Self::server_path(id)?), API);
        let body = json!({ "properties": { "startIpAddress": cidr.first.to_string(), "endIpAddress": cidr.last().to_string() } });
        self.call(Method::PUT, &url, Some(&body)).await.map(|_| ())
    }
}
