//! 需要真實 PostgreSQL，由 scripts/test-pg.sh 啟動並設定環境變數

use std::{env, fs, path::PathBuf};

use pgmote_ops::{
    apply::{ApplyError, Outcome, apply},
    pg_server::PgHbaServer,
};
use tokio_postgres::{Config, NoTls};

struct Env {
    hba: PathBuf,
    config: Config,
}

fn test_env() -> Option<Env> {
    let (Ok(hba), Ok(url)) = (env::var("PGMOTE_TEST_HBA_FILE"), env::var("PGMOTE_TEST_PG_URL")) else {
        eprintln!("略過：沒有設定 PGMOTE_TEST_HBA_FILE 與 PGMOTE_TEST_PG_URL");
        return None;
    };

    Some(Env { hba: hba.into(), config: url.parse().unwrap() })
}

async fn can_connect(config: &Config) -> bool {
    config.connect(NoTls).await.is_ok()
}

async fn loaded_rule_count(config: &Config) -> i64 {
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(connection);

    client.query_one("SELECT count(*) FROM pg_hba_file_rules", &[]).await.unwrap().get(0)
}

// 三個情境共用同一台伺服器的規則檔，放在同一個測試依序執行
#[tokio::test]
async fn 對真實伺服器套用規則檔() {
    let Some(Env { hba, config }) = test_env() else { return };
    let original = fs::read_to_string(&hba).unwrap();
    let before = loaded_rule_count(&config).await;

    // 情境一：合法的新規則，套用成功且伺服器讀到新規則
    let added = format!("{original}host app alice 10.9.0.0/16 scram-sha-256\n");
    let mut server = PgHbaServer::connect(config.clone()).await.unwrap();
    let outcome = apply(&hba, &added, &mut server).await.unwrap();
    assert!(matches!(outcome, Outcome::Applied { .. }), "{outcome:?}");
    assert_eq!(loaded_rule_count(&config).await, before + 1);

    // 情境二：伺服器不接受的內容，還原且規則數不變
    let rejected = format!("{added}host all all 10.8.0.0/16 scram-sha-256 nosuchoption=1\n");
    let error = apply(&hba, &rejected, &mut server).await.unwrap_err();
    assert!(matches!(error, ApplyError::FileRejected { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&hba).unwrap(), added);
    assert_eq!(loaded_rule_count(&config).await, before + 1);

    // 情境三：會把自己鎖在外面的內容，驗證失敗後還原並恢復連線
    let lockout = "local all all trust\nhost all all all reject\n";
    let error = apply(&hba, lockout, &mut server).await.unwrap_err();
    assert!(matches!(error, ApplyError::VerifyFailed { rules_reloaded: true, .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&hba).unwrap(), added);
    let mut recovered = false;
    for _ in 0..50 {
        recovered = can_connect(&config).await;
        if recovered {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(recovered, "還原後應該連得上");
}
