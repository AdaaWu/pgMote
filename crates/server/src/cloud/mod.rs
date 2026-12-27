//! 雲端資料庫：四家服務的共同介面

pub mod api;
mod aws;
mod azure;
mod gcp;
mod net;
mod sigv4;
mod starfleet;
mod xml;

use pgmote_shared::{CloudCredentials, CloudDeploy, CloudInstance, CloudOptions, CloudProvider};

use crate::error::{ApiErr, ApiResult, Fields};
use net::{Cidr, CloudResult};

/// 建立連線要用的資訊
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub ssl_mode: &'static str,
    pub root_cert: Option<String>,
}

/// 已送出的建立要求
pub struct Created {
    pub id: String,
    /// 查進度的位址，只有 Azure 有
    watch: Option<String>,
}

pub enum Progress {
    Waiting(String),
    Ready,
    Failed(String),
}

pub enum Cloud {
    Aws(aws::Aws),
    Azure(azure::Azure),
    Gcp(gcp::Gcp),
    Starfleet(starfleet::Starfleet),
}

/// 四家各有一個同名的函式
macro_rules! each {
    ($self:expr, $cloud:ident => $work:expr) => {
        match $self {
            Cloud::Aws($cloud) => $work,
            Cloud::Azure($cloud) => $work,
            Cloud::Gcp($cloud) => $work,
            Cloud::Starfleet($cloud) => $work,
        }
    };
}

impl Cloud {
    /// 檢查憑證的格式；真的能不能用要問服務
    pub fn new(credentials: CloudCredentials, test_url: Option<String>) -> ApiResult<Self> {
        let mut fields = Fields::default();
        let mut plain = |field: &str, value: &str| {
            let ok = (1..=4096).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic());
            fields.check(ok, field, "必填，不能有空白或中文字");
        };
        Ok(match credentials {
            CloudCredentials::Aws { access_key_id, secret_access_key, session_token } => {
                plain("access_key_id", &access_key_id);
                plain("secret_access_key", &secret_access_key);
                if let Some(token) = &session_token {
                    plain("session_token", token);
                }
                fields.finish()?;
                Self::Aws(aws::Aws::new(test_url, access_key_id, secret_access_key, session_token))
            }
            CloudCredentials::Azure { tenant_id, client_id, client_secret, subscription_id } => {
                plain("client_secret", &client_secret);
                for (field, value) in
                    [("tenant_id", &tenant_id), ("client_id", &client_id), ("subscription_id", &subscription_id)]
                {
                    fields.check(net::is_uuid(value), field, "要填 xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx 這種識別碼");
                }
                fields.finish()?;
                Self::Azure(azure::Azure::new(test_url, tenant_id, client_id, client_secret, subscription_id))
            }
            CloudCredentials::Gcp { key_json } => {
                let gcp = gcp::Gcp::new(test_url, &key_json);
                Self::Gcp(gcp.map_err(|message| ApiErr::field("key_json", message))?)
            }
            CloudCredentials::Starfleet { client_id, client_secret } => {
                plain("client_id", &client_id);
                plain("client_secret", &client_secret);
                fields.finish()?;
                Self::Starfleet(starfleet::Starfleet::new(test_url, client_id, client_secret))
            }
        })
    }

    pub fn provider(&self) -> CloudProvider {
        match self {
            Self::Aws(_) => CloudProvider::Aws,
            Self::Azure(_) => CloudProvider::Azure,
            Self::Gcp(_) => CloudProvider::Gcp,
            Self::Starfleet(_) => CloudProvider::Starfleet,
        }
    }

    pub fn is_test(&self) -> bool {
        each!(self, cloud => cloud.net.is_test())
    }

    /// 憑證代表誰；憑證不能用時失敗
    pub async fn identity(&self) -> CloudResult<String> {
        each!(self, cloud => cloud.identity().await)
    }

    pub async fn instances(&self, region: &str) -> CloudResult<Vec<CloudInstance>> {
        each!(self, cloud => cloud.instances(region).await)
    }

    pub async fn endpoint(&self, region: &str, id: &str, role: &str) -> CloudResult<Endpoint> {
        each!(self, cloud => cloud.endpoint(region, id, role).await)
    }

    pub async fn options(&self, region: Option<&str>, version: Option<&str>) -> CloudResult<CloudOptions> {
        each!(self, cloud => cloud.options(region, version).await)
    }

    /// 送出建立要求；`log` 寫進背景程序的輸出
    pub async fn create(
        &self,
        deploy: &CloudDeploy,
        allow: &[Cidr],
        password: &str,
        log: &(dyn Fn(String) + Sync),
    ) -> CloudResult<Created> {
        each!(self, cloud => cloud.create(deploy, allow, password, log).await)
    }

    pub async fn progress(&self, region: &str, created: &Created) -> CloudResult<Progress> {
        each!(self, cloud => cloud.progress(region, created).await)
    }

    pub async fn allow(&self, region: &str, id: &str, cidr: Cidr) -> CloudResult<()> {
        each!(self, cloud => cloud.allow(region, id, cidr).await)
    }
}

/// 版本由新到舊
fn newest_first(versions: &mut [String]) {
    let key = |text: &String| text.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<u32>().ok()).collect::<Vec<_>>();
    versions.sort_by_key(|text| std::cmp::Reverse(key(text)));
}

/// 頁數上限，避免服務一直給下一頁
const MAX_PAGES: usize = 50;

/// 取出存取憑證；快到期時重新換一把
struct Token(tokio::sync::Mutex<Option<(zeroize::Zeroizing<String>, std::time::Instant)>>);

impl Token {
    fn new() -> Self {
        Self(tokio::sync::Mutex::new(None))
    }

    async fn get<F>(&self, renew: F) -> CloudResult<zeroize::Zeroizing<String>>
    where
        F: Future<Output = CloudResult<(zeroize::Zeroizing<String>, u64)>>,
    {
        let mut saved = self.0.lock().await;
        if let Some((token, until)) = &*saved
            && std::time::Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let (token, seconds) = renew.await?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds.saturating_sub(60).min(86_400));
        *saved = Some((token.clone(), until));
        Ok(token)
    }
}
