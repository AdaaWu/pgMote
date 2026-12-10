//! 使用者與網段精靈：產生建立使用者、授權與存取規則行的語句

use std::net::IpAddr;

use pgmote_core::ident::{literal, quote};

use crate::hba::name_field;

/// 權限組合
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privilege {
    ReadOnly,
    ReadWrite,
    All,
}

impl Privilege {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "readonly" => Some(Self::ReadOnly),
            "readwrite" => Some(Self::ReadWrite),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// 產生語句需要的輸入，都已通過驗證
pub struct Input<'a> {
    pub username: &'a str,
    pub database: &'a str,
    pub privilege: Privilege,
    pub schemas: &'a [String],
    pub cidr: (IpAddr, u8),
    pub require_ssl: bool,
    pub method: &'a str,
    pub role_exists: bool,
}

/// 產生的語句與規則行
pub struct Plan {
    /// 實際執行的語句，密碼位置是 SCRAM 驗證碼
    pub statements: Vec<String>,
    /// 給畫面看的語句，密碼位置是 '***'
    pub shown: Vec<String>,
    /// 名稱無法寫進規則檔時為 None
    pub hba_line: Option<String>,
}

/// 解析來源網段；位址必須是網段的起點
pub fn parse_cidr(text: &str) -> Result<(IpAddr, u8), &'static str> {
    let (addr, prefix) = text.trim().split_once('/').ok_or("請用 位址/前綴長度 的格式，例如 203.0.113.0/24")?;
    let addr: IpAddr = addr.parse().map_err(|_| "位址格式不正確")?;
    let max = if addr.is_ipv4() { 32 } else { 128 };
    let prefix: u8 = prefix.parse().ok().filter(|p| *p <= max).ok_or("前綴長度超出範圍")?;
    let bits = match addr {
        IpAddr::V4(v4) => u128::from(u32::from(v4)) << 96,
        IpAddr::V6(v6) => u128::from(v6),
    };
    let host_bits = bits.checked_shl(u32::from(prefix)).unwrap_or(0);
    if host_bits != 0 {
        return Err("位址不是網段起點；主機位元必須為 0");
    }
    Ok((addr, prefix))
}

/// 網段是否只含本機位址
pub fn is_loopback(cidr: (IpAddr, u8)) -> bool {
    match cidr.0 {
        IpAddr::V4(v4) => v4.octets()[0] == 127 && cidr.1 >= 8,
        IpAddr::V6(v6) => v6.is_loopback() && cidr.1 == 128,
    }
}

/// 伺服器的監聽位址是否只含本機
pub fn listens_local_only(listen_addresses: &str) -> bool {
    listen_addresses
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .all(|item| matches!(item, "localhost" | "127.0.0.1" | "::1"))
}

/// 產生建立使用者、授權與規則行
pub fn plan(input: &Input, verifier: &str) -> Plan {
    let user = quote(input.username);
    let database = quote(input.database);
    let verb = if input.role_exists { "ALTER" } else { "CREATE" };
    let mut statements = vec![format!("{verb} ROLE {user} LOGIN PASSWORD {};", literal(verifier))];
    let mut shown = vec![format!("{verb} ROLE {user} LOGIN PASSWORD '***';")];
    let mut push = |statement: String| {
        shown.push(statement.clone());
        statements.push(statement);
    };

    let (table_privileges, sequence_privileges) = match input.privilege {
        Privilege::ReadOnly => ("SELECT", None),
        Privilege::ReadWrite => ("SELECT, INSERT, UPDATE, DELETE", Some("USAGE, SELECT")),
        Privilege::All => ("ALL", Some("ALL")),
    };
    if input.privilege == Privilege::All {
        push(format!("GRANT ALL PRIVILEGES ON DATABASE {database} TO {user};"));
    } else {
        push(format!("GRANT CONNECT ON DATABASE {database} TO {user};"));
    }
    for schema in input.schemas {
        let schema = quote(schema);
        let on_schema = if input.privilege == Privilege::All { "ALL" } else { "USAGE" };
        push(format!("GRANT {on_schema} ON SCHEMA {schema} TO {user};"));
        push(format!("GRANT {table_privileges} ON ALL TABLES IN SCHEMA {schema} TO {user};"));
        if let Some(sequence_privileges) = sequence_privileges {
            push(format!("GRANT {sequence_privileges} ON ALL SEQUENCES IN SCHEMA {schema} TO {user};"));
        }
        push(format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {schema} GRANT {table_privileges} ON TABLES TO {user};"));
        if let Some(sequence_privileges) = sequence_privileges {
            push(format!(
                "ALTER DEFAULT PRIVILEGES IN SCHEMA {schema} GRANT {sequence_privileges} ON SEQUENCES TO {user};"
            ));
        }
    }

    let hba_line = match (name_field(input.database), name_field(input.username)) {
        (Some(database), Some(user)) => {
            let conn_type = if input.require_ssl { "hostssl" } else { "host" };
            let (addr, prefix) = input.cidr;
            Some(format!("{conn_type}  {database}  {user}  {addr}/{prefix}  {}", input.method))
        }
        _ => None,
    };

    Plan { statements, shown, hba_line }
}

/// 把密碼算成 SCRAM-SHA-256 驗證碼
pub fn scram_verifier(password: &str) -> String {
    postgres_protocol::password::scram_sha_256(password.as_bytes())
}
