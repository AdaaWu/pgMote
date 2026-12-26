//! PostgreSQL 連線服務檔的讀取

use zeroize::Zeroizing;

/// 服務檔裡一個服務的內容，只取這幾項
#[derive(Default)]
pub struct Service {
    pub host: Option<String>,
    pub port: Option<String>,
    pub database: Option<String>,
    pub username: Option<String>,
    pub password: Option<Zeroizing<String>>,
    pub ssl_mode: Option<String>,
    pub connect_timeout: Option<String>,
}

/// 找出 `[name]` 底下的設定；沒有這個服務回 None
pub fn lookup(content: &str, name: &str) -> Option<Service> {
    let mut found: Option<Service> = None;
    let mut inside = false;
    for line in content.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            // 同名的服務只認第一個
            if found.is_some() {
                break;
            }
            inside = section == name;
            if inside {
                found = Some(Service::default());
            }
            continue;
        }
        let (true, Some(service), Some((key, value))) = (inside, &mut found, line.split_once('=')) else { continue };
        let value = value.trim().to_owned();
        match key.trim() {
            "host" => service.host = Some(value),
            "port" => service.port = Some(value),
            "dbname" => service.database = Some(value),
            "user" => service.username = Some(value),
            "password" => service.password = Some(Zeroizing::new(value)),
            "sslmode" => service.ssl_mode = Some(value),
            "connect_timeout" => service.connect_timeout = Some(value),
            _ => {}
        }
    }
    found
}
