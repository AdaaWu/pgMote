//! 以真實 PostgreSQL 連線執行套用流程的伺服器端操作

use std::time::Duration;

use pgmote_core::connect::{self, ConnParams};
use tokio_postgres::{Client, Config, NoTls};

use crate::apply::HbaServer;

const VERIFY_ATTEMPTS: u32 = 50;
const VERIFY_INTERVAL: Duration = Duration::from_millis(100);

/// 開新連線的方式：原型測試用連線字串，正式流程沿用 link 的連線參數與 TLS 設定
enum Target {
    Url(Config),
    Params(ConnParams),
}

/// 套用期間保留的連線，重載後仍可用來還原
pub struct PgHbaServer {
    client: Client,
    target: Target,
    reload_requested_at: Option<f64>,
}

impl PgHbaServer {
    pub async fn connect(config: Config) -> Result<Self, String> {
        Self::open_with(Target::Url(config)).await
    }

    pub async fn connect_params(params: ConnParams) -> Result<Self, String> {
        Self::open_with(Target::Params(params)).await
    }

    async fn open_with(target: Target) -> Result<Self, String> {
        let client = open(&target).await?;

        Ok(Self { client, target, reload_requested_at: None })
    }
}

/// 取出伺服器回報的錯誤訊息
fn describe(error: tokio_postgres::Error) -> String {
    error.as_db_error().map_or_else(|| error.to_string(), |db| db.message().to_owned())
}

async fn open(target: &Target) -> Result<Client, String> {
    match target {
        Target::Url(config) => {
            let (client, connection) = config.connect(NoTls).await.map_err(describe)?;
            tokio::spawn(connection);
            Ok(client)
        }
        Target::Params(params) => connect::connect(params).await.map(|c| c.client).map_err(|f| f.message),
    }
}

async fn epoch(client: &Client, expression: &str) -> Result<f64, String> {
    let sql = format!("SELECT extract(epoch FROM {expression})::float8");
    let row = client.query_one(&sql, &[]).await.map_err(describe)?;

    Ok(row.get(0))
}

impl HbaServer for PgHbaServer {
    /// 掛載的目錄可能延遲同步，也用來確認寫入的檔案就是伺服器讀的那一個
    async fn wait_for_content(&mut self, expected: &[u8]) -> Result<(), String> {
        let sql = "SELECT pg_read_binary_file(current_setting('hba_file'))";

        for _ in 0..VERIFY_ATTEMPTS {
            let row = self.client.query_one(sql, &[]).await.map_err(describe)?;
            if row.get::<_, Vec<u8>>(0) == expected {
                return Ok(());
            }
            tokio::time::sleep(VERIFY_INTERVAL).await;
        }

        Err("伺服器讀到的規則檔內容與寫入的不同".into())
    }

    async fn file_errors(&mut self) -> Result<Vec<String>, String> {
        let sql = "SELECT line_number, error FROM pg_hba_file_rules WHERE error IS NOT NULL ORDER BY line_number";
        let rows = self.client.query(sql, &[]).await.map_err(describe)?;

        Ok(rows.iter().map(|row| format!("第 {} 行：{}", row.get::<_, i32>(0), row.get::<_, String>(1))).collect())
    }

    async fn reload(&mut self) -> Result<(), String> {
        self.reload_requested_at = Some(epoch(&self.client, "clock_timestamp()").await?);
        let row = self.client.query_one("SELECT pg_reload_conf()", &[]).await.map_err(describe)?;

        if row.get::<_, bool>(0) { Ok(()) } else { Err("伺服器沒有接受重載要求".into()) }
    }

    /// 重載是非同步的，等新連線看到的設定載入時間晚於重載要求才算驗證到新規則
    async fn verify(&mut self) -> Result<(), String> {
        let requested_at = self.reload_requested_at.unwrap_or(0.0);

        for _ in 0..VERIFY_ATTEMPTS {
            let client = open(&self.target).await?;
            if epoch(&client, "pg_conf_load_time()").await? > requested_at {
                return Ok(());
            }
            tokio::time::sleep(VERIFY_INTERVAL).await;
        }

        Err("重載沒有在時限內生效".into())
    }
}
