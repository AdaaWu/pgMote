//! 掃過註解、字串、錢字號引號，切出語句並取開頭的關鍵字

/// 以分號切出每個語句的範圍，略過只有空白與註解的片段
pub fn split(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                while i < bytes.len() {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            quote @ (b'\'' | b'"') => {
                // E'' 字串才把反斜線當跳脫
                let escapes = quote == b'\''
                    && i > 0
                    && matches!(bytes[i - 1], b'E' | b'e')
                    && (i < 2 || !(bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_'));
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    if escapes && bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'$' => {
                if let Some(tag_len) = dollar_tag(&bytes[i..]) {
                    let tag = &bytes[i..i + tag_len];
                    i += tag_len;
                    while i < bytes.len() && !bytes[i..].starts_with(tag) {
                        i += 1;
                    }
                    i += tag_len;
                    continue;
                }
            }
            b';' => {
                push(&mut statements, &sql[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < sql.len() {
        push(&mut statements, &sql[start..]);
    }
    statements
}

fn push<'a>(statements: &mut Vec<&'a str>, text: &'a str) {
    if !keywords(text, 1).is_empty() {
        statements.push(text.trim());
    }
}

/// `$tag$` 的長度；不是錢字號引號時回傳 None
fn dollar_tag(bytes: &[u8]) -> Option<usize> {
    let end = bytes.iter().skip(1).position(|&b| b == b'$')? + 1;
    let tag = &bytes[1..end];
    let valid = tag.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80)
        && !tag.first().is_some_and(u8::is_ascii_digit);
    valid.then_some(end + 1)
}

/// 取語句開頭的前幾個關鍵字，轉成大寫；略過註解
pub fn keywords(statement: &str, count: usize) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = statement;
    while words.len() < count {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, tail)| tail);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, tail)| tail);
        } else {
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            words.push(rest[..end].to_uppercase());
            rest = &rest[end..];
        }
    }
    words
}

/// 需要寫稽核的語句：結構變更、刪除、授權類
pub fn is_audited(first_keyword: &str) -> bool {
    matches!(first_keyword, "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "DELETE" | "GRANT" | "REVOKE" | "REASSIGN")
}
