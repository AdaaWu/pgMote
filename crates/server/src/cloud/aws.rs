//! Amazon RDS

use axum::http::Method;
use pgmote_shared::{CloudChoice, CloudClass, CloudDeploy, CloudInstance, CloudOptions, CloudStorage};
use zeroize::Zeroizing;

use super::{
    Created, Endpoint, MAX_PAGES, Progress,
    net::{Cidr, CloudResult, Fault, Net, form_body, is_region},
    newest_first,
    sigv4::{self, Signing},
    xml::Node,
};
use crate::{clock, crypto};

/// 列地區與查身分用的地區，每個帳戶都有
const HOME: &str = "us-east-1";

pub struct Aws {
    pub net: Net,
    access_key: String,
    secret_key: Zeroizing<String>,
    session_token: Option<Zeroizing<String>>,
}

/// RDS、STS 與 EC2 的錯誤位置不同
fn reason(body: &[u8]) -> Option<(String, String)> {
    let root = Node::parse(body)?;
    let error = root.child("Error").or_else(|| root.at("Errors/Error"))?;
    let code = error.text("Code").unwrap_or_default().to_owned();
    let message = error.text("Message").unwrap_or_default();
    Some((code.clone(), format!("{code} {message}").trim().to_owned()))
}

fn instance(node: &Node, region: &str) -> Option<CloudInstance> {
    let id = node.text("DBInstanceIdentifier")?.to_owned();
    let status = node.text("DBInstanceStatus").unwrap_or_default().to_owned();
    let host = node.text("Endpoint/Address").map(str::to_owned);
    Some(CloudInstance {
        name: id.clone(),
        id,
        region: region.to_owned(),
        version: node.text("EngineVersion").unwrap_or_default().to_owned(),
        ready: host.is_some() && !matches!(status.as_str(), "creating" | "deleting" | "failed" | "stopped"),
        status,
        port: node.text("Endpoint/Port").and_then(|port| port.parse().ok()),
        host,
        public: node.text("PubliclyAccessible") == Some("true"),
    })
}

impl Aws {
    pub fn new(test_url: Option<String>, access_key: String, secret_key: String, session_token: Option<String>) -> Self {
        let net = Net::new(test_url, &[&secret_key, session_token.as_deref().unwrap_or_default()]);
        Self { net, access_key, secret_key: Zeroizing::new(secret_key), session_token: session_token.map(Zeroizing::new) }
    }

    async fn call(&self, service: &str, region: &str, version: &str, action: &str, fields: &[(&str, &str)]) -> CloudResult<Node> {
        if !is_region(region) {
            return Err(Fault::new("地區的格式不對"));
        }
        let host = format!("{service}.{region}.amazonaws.com");
        let body = form_body(&[&[("Action", action), ("Version", version)], fields].concat());
        let time = clock::now().replace(['-', ':'], "");
        let token = self.session_token.as_ref().map(|token| token.as_str());
        let authorization = sigv4::authorization(&Signing {
            access_key: &self.access_key,
            secret_key: &self.secret_key,
            session_token: token,
            host: &host,
            region,
            service,
            time: &time,
            body: &body,
        });
        let mut headers = vec![("content-type", sigv4::CONTENT_TYPE), ("x-amz-date", &time), ("authorization", &authorization)];
        if let Some(token) = token {
            headers.push(("x-amz-security-token", token));
        }
        let reply = self.net.send(Method::POST, &format!("https://{host}/"), &headers, body, reason).await?;
        Node::parse(&reply.body).ok_or_else(Fault::unexpected)
    }

    async fn rds(&self, region: &str, action: &str, fields: &[(&str, &str)]) -> CloudResult<Node> {
        let root = self.call("rds", region, "2014-10-31", action, fields).await?;
        root.into_child(&format!("{action}Result")).ok_or_else(Fault::unexpected)
    }

    async fn ec2(&self, region: &str, action: &str, fields: &[(&str, &str)]) -> CloudResult<Node> {
        self.call("ec2", region, "2016-11-15", action, fields).await
    }

    /// 逐頁讀到沒有下一頁
    async fn pages(&self, region: &str, action: &str, fields: &[(&str, &str)]) -> CloudResult<Vec<Node>> {
        let mut pages = Vec::new();
        let mut marker = None::<String>;
        while pages.len() < MAX_PAGES {
            let mut fields = fields.to_vec();
            if let Some(marker) = &marker {
                fields.push(("Marker", marker));
            }
            let page = self.rds(region, action, &fields).await?;
            marker = page.text("Marker").map(str::to_owned);
            pages.push(page);
            if marker.is_none() {
                break;
            }
        }
        Ok(pages)
    }

    async fn find(&self, region: &str, id: &str) -> CloudResult<Node> {
        // 空白的識別碼會變成列出全部
        if id.is_empty() {
            return Err(Fault::missing());
        }
        let page = self.rds(region, "DescribeDBInstances", &[("DBInstanceIdentifier", id)]).await?;
        let found = page.into_child("DBInstances").and_then(|list| list.into_child("DBInstance"));
        found.filter(|node| node.text("DBInstanceIdentifier").is_some_and(|name| name.eq_ignore_ascii_case(id))).ok_or_else(Fault::missing)
    }

    pub async fn identity(&self) -> CloudResult<String> {
        let root = self.call("sts", HOME, "2011-06-15", "GetCallerIdentity", &[]).await?;
        Ok(root.text("GetCallerIdentityResult/Arn").ok_or_else(Fault::unexpected)?.to_owned())
    }

    pub async fn instances(&self, region: &str) -> CloudResult<Vec<CloudInstance>> {
        let fields = [
            ("Filters.Filter.1.Name", "engine"),
            ("Filters.Filter.1.Values.Value.1", "postgres"),
            ("Filters.Filter.1.Values.Value.2", "aurora-postgresql"),
        ];
        let pages = self.pages(region, "DescribeDBInstances", &fields).await?;
        Ok(pages.iter().flat_map(|page| page.items("DBInstances")).filter_map(|node| instance(node, region)).collect())
    }

    /// 這個地區的根憑證，讓連線可以驗證伺服器身分
    async fn root_cert(&self, region: &str) -> CloudResult<String> {
        let url = format!("https://truststore.pki.rds.amazonaws.com/{region}/{region}-bundle.pem");
        let reply = self.net.send(Method::GET, &url, &[], String::new(), |_| None).await?;
        let pem = std::str::from_utf8(&reply.body).ok().filter(|pem| pem.contains("BEGIN CERTIFICATE"));
        Ok(pem.ok_or_else(|| Fault::new("拿不到 AWS 這個地區的根憑證"))?.to_owned())
    }

    pub async fn endpoint(&self, region: &str, id: &str, _role: &str) -> CloudResult<Endpoint> {
        let node = self.find(region, id).await?;
        Ok(Endpoint {
            host: node.text("Endpoint/Address").ok_or_else(|| Fault::conflict("執行個體還沒準備好，沒有主機位址"))?.to_owned(),
            port: node.text("Endpoint/Port").and_then(|port| port.parse().ok()).unwrap_or(5432),
            database: node.text("DBName").unwrap_or("postgres").to_owned(),
            username: node.text("MasterUsername").map(str::to_owned),
            password: None,
            ssl_mode: "verify-full",
            root_cert: Some(self.root_cert(region).await?),
        })
    }

    pub async fn options(&self, region: Option<&str>, version: Option<&str>) -> CloudResult<CloudOptions> {
        let Some(region) = region else {
            let root = self.ec2(HOME, "DescribeRegions", &[]).await?;
            let mut regions = root
                .items("regionInfo")
                .filter_map(|node| node.text("regionName"))
                .map(|name| CloudChoice { id: name.into(), label: name.into() })
                .collect::<Vec<_>>();
            regions.sort_by(|a, b| a.id.cmp(&b.id));
            return Ok(CloudOptions { regions, ..CloudOptions::default() });
        };
        let postgres = ("Engine", "postgres");
        let pages = self.pages(region, "DescribeDBEngineVersions", &[postgres]).await?;
        let mut versions = pages
            .iter()
            .flat_map(|page| page.items("DBEngineVersions"))
            .filter_map(|node| node.text("EngineVersion").map(str::to_owned))
            .collect::<Vec<_>>();
        newest_first(&mut versions);
        let version = match version {
            Some(version) => version.to_owned(),
            None => {
                let page = self.rds(region, "DescribeDBEngineVersions", &[postgres, ("DefaultOnly", "true")]).await?;
                let default = page.items("DBEngineVersions").find_map(|node| node.text("EngineVersion"));
                default.or(versions.first().map(String::as_str)).ok_or_else(Fault::unexpected)?.to_owned()
            }
        };

        let fields = [postgres, ("EngineVersion", &version), ("Vpc", "true"), ("MaxRecords", "1000")];
        let pages = self.pages(region, "DescribeOrderableDBInstanceOptions", &fields).await?;
        let mut classes = Vec::<CloudClass>::new();
        let mut types = Vec::<String>::new();
        let (mut min_gb, mut max_gb) = (None::<u32>, None::<u32>);
        for row in pages.iter().flat_map(|page| page.items("OrderableDBInstanceOptions")) {
            let Some(id) = row.text("DBInstanceClass") else { continue };
            let high_availability = row.text("MultiAZCapable") == Some("true");
            match classes.iter_mut().find(|class| class.id == id) {
                Some(class) => class.high_availability |= high_availability,
                None => classes.push(CloudClass { id: id.into(), label: id.into(), high_availability }),
            }
            if let Some(kind) = row.text("StorageType").filter(|kind| !types.iter().any(|known| known == kind)) {
                types.push(kind.to_owned());
            }
            let size = |name: &str| row.text(name).and_then(|n| n.parse::<u32>().ok());
            min_gb = [min_gb, size("MinStorageSize")].into_iter().flatten().min();
            max_gb = max_gb.max(size("MaxStorageSize"));
        }
        types.sort();
        Ok(CloudOptions {
            versions: versions.into_iter().map(|id| CloudChoice { label: format!("PostgreSQL {id}"), id }).collect(),
            version: Some(version),
            classes,
            storage: Some(CloudStorage { types, sizes_gb: Vec::new(), min_gb: min_gb.unwrap_or(20), max_gb: max_gb.unwrap_or(65_536) }),
            ..CloudOptions::default()
        })
    }

    pub async fn create(&self, deploy: &CloudDeploy, allow: &[Cidr], password: &str, log: &(dyn Fn(String) + Sync)) -> CloudResult<Created> {
        let region = &deploy.region;
        let mut group = None;
        if !allow.is_empty() {
            let suffix = crypto::random_bytes::<4>().map(|byte| format!("{byte:02x}")).concat();
            let name = format!("pgmote-{}-{suffix}", deploy.name);
            let about = format!("PostgreSQL access for {} created by pgMote", deploy.name);
            let root = self.ec2(region, "CreateSecurityGroup", &[("GroupName", &name), ("GroupDescription", &about)]).await?;
            let id = root.text("groupId").ok_or_else(Fault::unexpected)?.to_owned();
            log(format!("已建立安全群組 {id}"));
            group = Some(id);
        }
        let mut result = self.open_group(region, group.as_deref(), allow).await;
        let mut unused = result.is_err();
        if !unused {
            result = self.create_in(deploy, allow, password, group.as_deref()).await;
            // 連不上或逾時時執行個體可能已經在建立，群組要留著
            unused = result.as_ref().is_err_and(Fault::is_final);
        }
        if let Some(id) = group.filter(|_| unused) {
            match self.ec2(region, "DeleteSecurityGroup", &[("GroupId", &id)]).await {
                Ok(_) => log(format!("已刪除剛建立的安全群組 {id}")),
                Err(_) => log(format!("安全群組 {id} 刪不掉，請到雲端主控台刪除")),
            }
        }
        result.map(|()| Created { id: deploy.name.clone(), watch: None })
    }

    async fn open_group(&self, region: &str, group: Option<&str>, allow: &[Cidr]) -> CloudResult<()> {
        if let Some(group) = group {
            for cidr in allow {
                self.ingress(region, group, 5432, *cidr).await?;
            }
        }
        Ok(())
    }

    async fn create_in(&self, deploy: &CloudDeploy, allow: &[Cidr], password: &str, group: Option<&str>) -> CloudResult<()> {
        let storage = deploy.storage_gb.unwrap_or(20).to_string();
        let iops = deploy.iops.map(|n| n.to_string());
        let flag = |on: bool| if on { "true" } else { "false" };
        let mut fields = vec![
            ("DBInstanceIdentifier", deploy.name.as_str()),
            ("Engine", "postgres"),
            ("EngineVersion", &deploy.version),
            ("DBInstanceClass", &deploy.class),
            ("AllocatedStorage", &storage),
            ("StorageEncrypted", "true"),
            ("MasterUsername", deploy.admin_user.as_deref().unwrap_or("postgres")),
            ("MasterUserPassword", password),
            ("Port", "5432"),
            ("MultiAZ", flag(deploy.high_availability)),
            ("PubliclyAccessible", flag(!allow.is_empty())),
            ("AutoMinorVersionUpgrade", "true"),
        ];
        if let Some(kind) = &deploy.storage_type {
            // gp3 要一起給 IOPS，沒填時交給服務用預設值
            if kind != "gp3" || iops.is_some() {
                fields.push(("StorageType", kind));
            }
        }
        if let Some(iops) = &iops {
            fields.push(("Iops", iops));
        }
        if let Some(group) = group {
            fields.push(("VpcSecurityGroupIds.VpcSecurityGroupId.1", group));
        }
        self.rds(&deploy.region, "CreateDBInstance", &fields).await.map(|_| ())
    }

    pub async fn progress(&self, region: &str, created: &Created) -> CloudResult<Progress> {
        let node = self.find(region, &created.id).await?;
        let status = node.text("DBInstanceStatus").unwrap_or_default().to_owned();
        Ok(match status.as_str() {
            "available" => Progress::Ready,
            "failed" => Progress::Failed(status),
            _ if status.starts_with("incompatible-") => Progress::Failed(status),
            _ => Progress::Waiting(status),
        })
    }

    async fn ingress(&self, region: &str, group: &str, port: u16, cidr: Cidr) -> CloudResult<()> {
        let (port, cidr) = (port.to_string(), cidr.to_string());
        let fields = [
            ("GroupId", group),
            ("IpPermissions.1.IpProtocol", "tcp"),
            ("IpPermissions.1.FromPort", &port),
            ("IpPermissions.1.ToPort", &port),
            ("IpPermissions.1.IpRanges.1.CidrIp", &cidr),
            ("IpPermissions.1.IpRanges.1.Description", "pgMote"),
        ];
        match self.ec2(region, "AuthorizeSecurityGroupIngress", &fields).await {
            Err(fault) if fault.code == "InvalidPermission.Duplicate" => Ok(()),
            result => result.map(|_| ()),
        }
    }

    pub async fn allow(&self, region: &str, id: &str, cidr: Cidr) -> CloudResult<()> {
        let node = self.find(region, id).await?;
        let group = node.items("VpcSecurityGroups").find_map(|group| group.text("VpcSecurityGroupId"));
        let group = group.ok_or_else(|| Fault::conflict("這個執行個體沒有安全群組"))?;
        let port = node.text("Endpoint/Port").and_then(|port| port.parse().ok()).unwrap_or(5432);
        self.ingress(region, group, port, cidr).await
    }
}
