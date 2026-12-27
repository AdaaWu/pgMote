//! Google Cloud SQL

use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::Method;
use pgmote_shared::{CloudChoice, CloudClass, CloudDeploy, CloudInstance, CloudOptions, CloudStorage};
use ring::{rand::SystemRandom, signature::{RSA_PKCS1_SHA256, RsaKeyPair}};
use rustls::pki_types::{PrivatePkcs8KeyDer, pem::PemObject};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{
    Created, Endpoint, MAX_PAGES, Progress, Token,
    net::{Cidr, CloudResult, Fault, Net, segment},
    newest_first,
};
use crate::crypto;

const BASE: &str = "https://sqladmin.googleapis.com/v1";
/// 只送到這個位址；金鑰檔裡的網址不可信
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/cloudsql.admin";
/// 新版剛推出時常是預覽版，不拿來當預設
const DEFAULT_VERSION: &str = "POSTGRES_18";

pub struct Gcp {
    pub net: Net,
    project: String,
    email: String,
    key_id: String,
    key: Box<RsaKeyPair>,
    token: Token,
}

fn address<'a>(found: &'a Value, kind: &str) -> Option<&'a str> {
    let mut all = found["ipAddresses"].as_array()?.iter();
    all.find(|address| address["type"].as_str() == Some(kind))?["ipAddress"].as_str()
}

fn version_label(version: &str) -> String {
    version.trim_start_matches("POSTGRES_").replace('_', ".")
}

fn instance(found: &Value) -> Option<CloudInstance> {
    let version = found["databaseVersion"].as_str().filter(|version| version.starts_with("POSTGRES_"))?;
    let name = found["name"].as_str()?.to_owned();
    let status = found["state"].as_str().unwrap_or_default().to_owned();
    let public = address(found, "PRIMARY");
    let host = public.or_else(|| address(found, "PRIVATE")).map(str::to_owned);
    Some(CloudInstance {
        id: name.clone(),
        name,
        region: found["region"].as_str().unwrap_or_default().to_owned(),
        version: version_label(version),
        ready: host.is_some() && status == "RUNNABLE",
        status,
        port: Some(5432),
        public: public.is_some(),
        host,
    })
}

/// 沒寫時服務會用 Enterprise Plus，和一般規格不合
fn edition(tier: &str) -> &'static str {
    let plain = ["db-f1-", "db-g1-", "db-custom-"].iter().any(|prefix| tier.starts_with(prefix));
    if plain { "ENTERPRISE" } else { "ENTERPRISE_PLUS" }
}

impl Gcp {
    pub fn new(test_url: Option<String>, key_json: &str) -> Result<Self, &'static str> {
        let file = serde_json::from_str::<Value>(key_json).map_err(|_| "不是合法的 JSON，請貼上金鑰檔的完整內容")?;
        if file["type"].as_str() != Some("service_account") {
            return Err("這不是服務帳號的金鑰檔");
        }
        let text = |name: &str| file[name].as_str().unwrap_or_default().to_owned();
        let (project, email, pem) = (text("project_id"), text("client_email"), Zeroizing::new(text("private_key")));
        let project_ok = (6..=63).contains(&project.len())
            && project.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-:.".contains(&b));
        if !project_ok || !email.contains('@') || !email.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("金鑰檔裡的專案或帳號格式不對");
        }
        let der = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| "金鑰檔裡的私鑰讀不出來")?;
        let key = RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).map_err(|_| "金鑰檔裡的私鑰讀不出來")?;
        Ok(Self { net: Net::new(test_url, &[]), project, email, key_id: text("private_key_id"), key: Box::new(key), token: Token::new() })
    }

    /// 用私鑰簽一小時有效的登入憑證
    fn assertion(&self) -> CloudResult<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let head = json!({ "alg": "RS256", "typ": "JWT", "kid": self.key_id });
        let claims = json!({ "iss": self.email, "scope": SCOPE, "aud": TOKEN_URL, "iat": now, "exp": now + 3600 });
        let part = |value: Value| crypto::b64url(value.to_string().as_bytes());
        let message = format!("{}.{}", part(head), part(claims));
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message.as_bytes(), &mut signature)
            .map_err(|_| Fault::new("金鑰檔裡的私鑰不能簽章"))?;
        Ok(format!("{message}.{}", crypto::b64url(&signature)))
    }

    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> CloudResult<Value> {
        let token = self
            .token
            .get(async {
                let assertion = self.assertion()?;
                let form = [("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)];
                self.net.token(TOKEN_URL, &form).await
            })
            .await?;
        let token = Zeroizing::new(format!("Bearer {}", token.as_str()));
        self.net.json(method, &format!("{BASE}{path}"), &[("authorization", &token)], body).await
    }

    fn path(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }

    async fn find(&self, id: &str) -> CloudResult<Value> {
        self.call(Method::GET, &self.path(&format!("/instances/{}", segment(id)?)), None).await
    }

    pub async fn identity(&self) -> CloudResult<String> {
        self.call(Method::GET, &self.path("/instances?maxResults=1"), None).await?;
        Ok(format!("{}（{}）", self.email, self.project))
    }

    pub async fn instances(&self, _region: &str) -> CloudResult<Vec<CloudInstance>> {
        let mut items = Vec::new();
        let mut next = String::new();
        for _ in 0..MAX_PAGES {
            let page = self.call(Method::GET, &self.path(&format!("/instances?maxResults=500{next}")), None).await?;
            items.extend(page["items"].as_array().into_iter().flatten().filter_map(instance));
            match page["nextPageToken"].as_str().filter(|token| !token.is_empty()) {
                Some(token) => next = format!("&pageToken={}", super::net::encode(token)),
                None => break,
            }
        }
        Ok(items)
    }

    pub async fn endpoint(&self, _region: &str, id: &str, _role: &str) -> CloudResult<Endpoint> {
        let found = self.find(id).await?;
        let host = address(&found, "PRIMARY").or_else(|| address(&found, "PRIVATE"));
        // 用 IP 連，憑證上沒有這個名字，只能驗證簽發者
        let root_cert = found["serverCaCert"]["cert"].as_str().map(str::to_owned);
        Ok(Endpoint {
            host: host.ok_or_else(|| Fault::conflict("執行個體還沒準備好，沒有主機位址"))?.to_owned(),
            port: 5432,
            database: "postgres".into(),
            username: Some("postgres".into()),
            password: None,
            ssl_mode: "verify-ca",
            root_cert,
        })
    }

    pub async fn options(&self, region: Option<&str>, version: Option<&str>) -> CloudResult<CloudOptions> {
        let tiers = self.call(Method::GET, &self.path("/tiers"), None).await?;
        let tiers = tiers["items"].as_array().cloned().unwrap_or_default();
        let places = |tier: &Value| -> Vec<String> {
            tier["region"].as_array().into_iter().flatten().filter_map(|name| name.as_str().map(str::to_owned)).collect()
        };
        let Some(region) = region else {
            let mut names = tiers.iter().flat_map(places).collect::<Vec<_>>();
            names.sort();
            names.dedup();
            let regions = names.into_iter().map(|id| CloudChoice { label: id.clone(), id }).collect();
            return Ok(CloudOptions { regions, ..CloudOptions::default() });
        };
        let classes = tiers
            .iter()
            .filter(|tier| places(tier).iter().any(|name| name == region))
            .filter_map(|tier| {
                // db-n1- 與 D0 這類是 MySQL 專用
                let id = tier["tier"].as_str().filter(|id| id.starts_with("db-") && !id.starts_with("db-n1-"))?;
                let bytes = tier["RAM"].as_str().and_then(|ram| ram.parse::<f64>().ok()).or(tier["RAM"].as_f64()).unwrap_or(0.0);
                let label = format!("{id} · {:.1} GB", bytes / f64::from(1 << 30));
                Some(CloudClass { id: id.into(), label, high_availability: !id.starts_with("db-f1-") && !id.starts_with("db-g1-") })
            })
            .collect();

        let flags = self.call(Method::GET, "/flags", None).await?;
        let mut versions = flags["items"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|flag| flag["appliesTo"].as_array().into_iter().flatten())
            .filter_map(|name| name.as_str().filter(|name| name.starts_with("POSTGRES_")).map(str::to_owned))
            .collect::<Vec<_>>();
        newest_first(&mut versions);
        versions.dedup();
        let default = versions.iter().find(|id| *id == DEFAULT_VERSION).or(versions.first()).cloned();
        Ok(CloudOptions {
            version: version.map(str::to_owned).or(default),
            versions: versions
                .into_iter()
                .map(|id| CloudChoice { label: format!("PostgreSQL {}", version_label(&id)), id })
                .collect(),
            classes,
            storage: Some(CloudStorage {
                types: ["PD_SSD", "PD_HDD", "HYPERDISK_BALANCED"].map(str::to_owned).to_vec(),
                sizes_gb: Vec::new(),
                min_gb: 10,
                max_gb: 65_536,
            }),
            ..CloudOptions::default()
        })
    }

    fn network(cidr: Cidr) -> Value {
        json!({ "kind": "sql#aclEntry", "name": "pgMote", "value": cidr.to_string() })
    }

    pub async fn create(&self, deploy: &CloudDeploy, allow: &[Cidr], password: &str, _log: &(dyn Fn(String) + Sync)) -> CloudResult<Created> {
        let mut settings = json!({
            "tier": deploy.class,
            "edition": edition(&deploy.class),
            "availabilityType": if deploy.high_availability { "REGIONAL" } else { "ZONAL" },
            "dataDiskSizeGb": deploy.storage_gb.unwrap_or(10).to_string(),
            "ipConfiguration": {
                "ipv4Enabled": true,
                "sslMode": "ENCRYPTED_ONLY",
                "authorizedNetworks": allow.iter().map(|cidr| Self::network(*cidr)).collect::<Vec<_>>(),
            },
        });
        if let Some(kind) = &deploy.storage_type {
            settings["dataDiskType"] = json!(kind);
        }
        if let Some(iops) = deploy.iops {
            settings["dataDiskProvisionedIops"] = json!(iops.to_string());
        }
        let body = json!({
            "name": deploy.name,
            "region": deploy.region,
            "databaseVersion": deploy.version,
            "rootPassword": password,
            "settings": settings,
        });
        self.call(Method::POST, &self.path("/instances"), Some(&body)).await?;
        Ok(Created { id: deploy.name.clone(), watch: None })
    }

    pub async fn progress(&self, _region: &str, created: &Created) -> CloudResult<Progress> {
        let state = self.find(&created.id).await?["state"].as_str().unwrap_or_default().to_owned();
        Ok(match state.as_str() {
            "RUNNABLE" => Progress::Ready,
            "FAILED" | "SUSPENDED" => Progress::Failed(state),
            _ => Progress::Waiting(state),
        })
    }

    pub async fn allow(&self, _region: &str, id: &str, cidr: Cidr) -> CloudResult<()> {
        let found = self.find(id).await?;
        let settings = &found["settings"];
        let mut networks = settings["ipConfiguration"]["authorizedNetworks"].as_array().cloned().unwrap_or_default();
        let wanted = cidr.to_string();
        if networks.iter().filter_map(|n| n["value"].as_str()).any(|n| Cidr::parse(n).is_ok_and(|n| n.to_string() == wanted)) {
            return Ok(());
        }
        networks.push(Self::network(cidr));
        // 帶上版本，別人同時修改時服務會拒絕
        let body = json!({ "settings": {
            "settingsVersion": settings["settingsVersion"],
            "ipConfiguration": { "authorizedNetworks": networks },
        } });
        self.call(Method::PATCH, &self.path(&format!("/instances/{}", segment(id)?)), Some(&body)).await.map(|_| ())
    }
}
