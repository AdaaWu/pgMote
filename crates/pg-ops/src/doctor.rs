//! 連線診斷：把連線失敗轉成階段、原因與下一步

use pgmote_core::connect::{Cause, ConnParams, ConnectFailure, Stage};
use pgmote_shared::Diagnosis;

use crate::hba::name_field as hba_name;

/// 取出訊息中 `key "value"` 的 value
fn quoted_after<'a>(message: &'a str, key: &str) -> Option<&'a str> {
    let rest = &message[message.find(key)? + key.len()..];
    let rest = rest.strip_prefix('"')?;
    rest.split('"').next()
}

/// 由「沒有符合的存取規則」訊息組出建議加入的規則
fn suggested_rule(message: &str) -> Option<String> {
    let host = quoted_after(message, "for host ")?;
    let user = hba_name(quoted_after(message, "user ")?)?;
    let database = hba_name(quoted_after(message, "database ")?)?;
    let address: std::net::IpAddr = host.parse().ok()?;
    let conn_type = if message.contains("SSL encryption") || message.contains("SSL on") { "hostssl" } else { "host" };
    let prefix = if address.is_ipv4() { 32 } else { 128 };
    Some(format!("{conn_type}  {database}  {user}  {address}/{prefix}  scram-sha-256"))
}

fn build(stage: &str, cause: &str, message: &str, steps: &[String]) -> Diagnosis {
    Diagnosis {
        stage: stage.into(),
        cause: cause.into(),
        message: message.into(),
        server_message: None,
        steps: steps.to_vec(),
        suggested_rule: None,
    }
}

fn steps(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// 伺服器回報的錯誤，依 SQLSTATE 與訊息分類
fn from_server(failure: &ConnectFailure) -> Diagnosis {
    let message = failure.message.as_str();
    let mut diagnosis = match failure.sqlstate.as_deref() {
        Some("28P01") => build(
            "auth",
            "password_wrong",
            "密碼不正確",
            &steps(&["重新輸入密碼", "確認使用者名稱沒有打錯；使用者不存在時伺服器也回報密碼錯誤"]),
        ),
        Some("28000") if message.contains("no pg_hba.conf entry") => {
            let rule = suggested_rule(message);
            let mut diagnosis = build(
                "hba",
                "hba_no_entry",
                "伺服器的存取規則沒有允許這個來源",
                &[
                    match rule {
                        Some(_) => "在伺服器的存取規則檔加入下方規則".to_owned(),
                        None => "在伺服器的存取規則檔加入允許這個來源位址、使用者、資料庫的規則".to_owned(),
                    },
                    "規則由上到下比對，新規則要放在會擋掉它的規則之前".to_owned(),
                    "執行 SELECT pg_reload_conf(); 重新載入設定".to_owned(),
                    match quoted_after(message, "for host ") {
                        Some(host) => format!(
                            "伺服器看到的來源位址是 {host}；經過容器網路、NAT 或代理時，它會和 pgMote 主機的位址不同"
                        ),
                        None => "經過容器網路、NAT 或代理時，伺服器看到的來源位址會和 pgMote 主機不同".to_owned(),
                    },
                ],
            );
            diagnosis.suggested_rule = rule;
            diagnosis
        }
        Some("28000") if message.contains("does not exist") => {
            build("auth", "role_missing", "這個使用者不存在", &steps(&["檢查使用者名稱的拼字與大小寫"]))
        }
        Some("28000") => build(
            "auth",
            "auth_rejected",
            "伺服器拒絕了這次認證",
            &steps(&[
                "確認存取規則中符合這個來源的第一條規則，認證方式不是 reject",
                "確認該使用者有登入權限，且帳號沒有過期",
                "確認規則要求的認證方式（例如用戶端憑證）這條連線有提供",
            ]),
        ),
        Some("3D000") => {
            build("database", "database_missing", "這個資料庫不存在", &steps(&["檢查資料庫名稱的拼字與大小寫"]))
        }
        Some("53300") => build(
            "server",
            "too_many_connections",
            "伺服器的連線數已滿",
            &steps(&["稍後再試", "請管理員調高連線上限，或關閉閒置的連線"]),
        ),
        _ => build("server", "unknown", "伺服器回報了沒有對應說明的錯誤", &steps(&["依下方的伺服器訊息排查"])),
    };
    diagnosis.server_message = Some(failure.message.clone());
    diagnosis
}

/// 把連線失敗轉成給使用者看的診斷
pub fn diagnose(failure: &ConnectFailure, params: &ConnParams) -> Diagnosis {
    let port = params.port;
    let mut diagnosis = match (failure.stage, failure.cause) {
        (Stage::Dns, _) => build(
            "dns",
            "dns_failed",
            "找不到這個主機名稱",
            &steps(&["檢查主機名稱的拼字", "確認 pgMote 所在的主機查得到這個名稱（DNS 或 hosts 檔）"]),
        ),
        (Stage::Tcp, Cause::TcpTimeout) => build(
            "tcp",
            "tcp_timeout",
            "連線逾時，埠號可能被防火牆阻擋",
            &[
                format!("確認主機防火牆或雲端安全群組已開放 {port} 埠"),
                "確認主機位址正確，且這台主機連得到它".to_owned(),
            ],
        ),
        (Stage::Tcp, _) if params.is_socket() => build(
            "tcp",
            "tcp_refused",
            "連不上這個 socket",
            &steps(&["確認伺服器已啟動", "確認 socket 目錄與埠號正確", "確認執行 pgMote 的帳號有權限讀取這個 socket"]),
        ),
        (Stage::Tcp, _) => build(
            "tcp",
            "tcp_refused",
            "這個位址與埠號沒有服務在接受連線",
            &[
                "確認 PostgreSQL 已啟動".to_owned(),
                format!("確認埠號是 {port}"),
                "伺服器的監聽位址可能只開本機：檢查 listen_addresses，修改後要重啟伺服器".to_owned(),
            ],
        ),
        (Stage::Tls, Cause::TlsNotSupported) => build(
            "tls",
            "tls_not_supported",
            "伺服器沒有啟用 TLS",
            &steps(&[
                "請管理員在伺服器啟用 TLS",
                "或把 TLS 模式改成較低的等級；連線內容會以明文傳輸，畫面會顯示降級警告",
            ]),
        ),
        (Stage::Tls, Cause::TlsConfig) => build(
            "tls",
            "tls_cert_invalid",
            "連線設定中的憑證或私鑰無法使用",
            &steps(&["重新匯入根憑證、用戶端憑證與私鑰，確認是 PEM 格式且彼此相符"]),
        ),
        (Stage::Tls, _) => build(
            "tls",
            "tls_cert_invalid",
            "伺服器憑證驗證失敗",
            &steps(&[
                "匯入簽發伺服器憑證的根憑證",
                "確認連線用的主機名稱與憑證上的名稱相同；只需驗證憑證鏈時可改用 verify-ca",
            ]),
        ),
        (Stage::Tunnel, Cause::TcpRefused) => build(
            "tcp",
            "tunnel_target",
            "SSH 主機連不到資料庫",
            &[
                format!("確認資料庫主機與 {port} 埠是從 SSH 主機看出去的位置；資料庫就在 SSH 主機上時填 localhost"),
                "確認 PostgreSQL 已啟動，且 SSH 伺服器允許轉送連線（AllowTcpForwarding）".to_owned(),
            ],
        ),
        (Stage::Tunnel, _) => build(
            "tcp",
            "tunnel_failed",
            "SSH 通道建立失敗",
            &steps(&["確認 SSH 主機開著，且這條連線的 SSH 帳號、私鑰或密碼還能登入", "主機金鑰有變更時，到連線設定重新確認指紋"]),
        ),
        (Stage::Setup, _) => build(
            "auth",
            "setup_failed",
            "連得上，但設定角色、參數或執行連線時的語句失敗",
            &steps(&["到連線設定的進階參數，檢查下方訊息提到的那一項", "切換角色需要先被授予那個角色"]),
        ),
        (Stage::Server, Cause::Server) => return from_server(failure),
        (Stage::Server, Cause::Timeout) => build(
            "server",
            "unknown",
            "伺服器在時限內沒有完成連線",
            &steps(&["確認這個埠號上的服務是 PostgreSQL", "確認伺服器沒有過載"]),
        ),
        (Stage::Server, _) => build("server", "unknown", "連線過程中斷", &steps(&["依下方的訊息排查"])),
    };
    diagnosis.server_message = Some(failure.message.clone());
    diagnosis
}
