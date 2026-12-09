//! PostgreSQL 密碼檔的比對

use zeroize::Zeroizing;

/// 以冒號切開一行，處理 `\:` 與 `\\` 跳脫
fn split_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    fields.last_mut().expect("至少有一欄").push(next);
                }
            }
            ':' if fields.len() < 5 => fields.push(String::new()),
            other => fields.last_mut().expect("至少有一欄").push(other),
        }
    }
    fields
}

/// 在密碼檔內容中找出第一個符合的密碼
pub fn lookup(content: &str, host: &str, port: u16, database: &str, username: &str) -> Option<Zeroizing<String>> {
    let port = port.to_string();
    // socket 連線在密碼檔裡以 localhost 表示
    let host = if host.starts_with('/') { "localhost" } else { host };
    let wanted = [host, port.as_str(), database, username];

    content.lines().map(str::trim_end).filter(|line| !line.is_empty() && !line.starts_with('#')).find_map(|line| {
        let fields = split_fields(line);
        if fields.len() != 5 {
            return None;
        }
        let matched = fields.iter().zip(wanted).all(|(field, value)| field == "*" || field == value);
        matched.then(|| Zeroizing::new(fields[4].clone()))
    })
}
