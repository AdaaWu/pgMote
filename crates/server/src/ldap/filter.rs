//! LDAP 的搜尋條件（RFC 4515）：先解析再把值放進去，輸入的內容改變不了條件的結構

use super::ber;

#[derive(Debug, Clone)]
pub enum Filter {
    All(Vec<Filter>),
    Any(Vec<Filter>),
    Not(Box<Filter>),
    Present(String),
    /// 標籤分別是等於、大於等於、小於等於、近似
    Compare(u8, String, Vec<u8>),
    /// 用 `*` 分開的片段，頭尾可以是空的
    Pieces(String, Vec<Vec<u8>>),
    /// `屬性:規則:=值`，Active Directory 查巢狀群組會用到
    Rule { attribute: String, rule: String, value: Vec<u8> },
}

const EQUAL: u8 = 0xa3;

impl Filter {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut rest = text.trim();
        let filter = Self::group(&mut rest, 0)?;
        if rest.trim().is_empty() { Ok(filter) } else { Err(format!("後面多了內容：{rest:?}")) }
    }

    pub fn equal(attribute: &str, value: &[u8]) -> Self {
        Self::Compare(EQUAL, attribute.to_owned(), value.to_vec())
    }

    fn group(rest: &mut &str, depth: usize) -> Result<Self, String> {
        if depth > 20 {
            return Err("括號太多層".into());
        }
        *rest = rest.trim_start().strip_prefix('(').ok_or(format!("要用括號包起來：{rest:?}"))?;
        let filter = match rest.chars().next() {
            Some(sign @ ('&' | '|')) => {
                *rest = rest[1..].trim_start();
                let mut items = Vec::new();
                while rest.starts_with('(') {
                    items.push(Self::group(rest, depth + 1)?);
                    *rest = rest.trim_start();
                }
                if items.is_empty() {
                    return Err(format!("{sign} 後面沒有條件"));
                }
                if sign == '&' { Self::All(items) } else { Self::Any(items) }
            }
            Some('!') => {
                *rest = &rest[1..];
                Self::Not(Box::new(Self::group(rest, depth + 1)?))
            }
            _ => {
                let end = rest.find([')', '(']).unwrap_or(rest.len());
                let (item, tail) = rest.split_at(end);
                *rest = tail;
                Self::item(item)?
            }
        };
        *rest = rest.trim_start().strip_prefix(')').ok_or("少了右括號")?;
        Ok(filter)
    }

    fn item(text: &str) -> Result<Self, String> {
        let (left, value) = text.split_once('=').ok_or(format!("{text:?} 不是「屬性=值」"))?;
        let (tag, attribute) = match left.as_bytes().last() {
            Some(b'>') => (0xa5, &left[..left.len() - 1]),
            Some(b'<') => (0xa6, &left[..left.len() - 1]),
            Some(b'~') => (0xa8, &left[..left.len() - 1]),
            _ => (EQUAL, left),
        };
        let attribute = attribute.trim();
        let plain = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.;".contains(&b));
        if let Some((name, rule)) = attribute.strip_suffix(':').and_then(|text| text.split_once(':')) {
            if !plain(name) || !plain(rule) {
                return Err(format!("{left:?} 不是合法的比對規則"));
            }
            return Ok(Self::Rule { attribute: name.into(), rule: rule.into(), value: unescape(value)? });
        }
        if !plain(attribute) {
            return Err(format!("{attribute:?} 不是合法的屬性名稱"));
        }
        let attribute = attribute.to_owned();
        if tag != EQUAL || !value.contains('*') {
            return Ok(Self::Compare(tag, attribute, unescape(value)?));
        }
        if value == "*" {
            return Ok(Self::Present(attribute));
        }
        Ok(Self::Pieces(attribute, value.split('*').map(unescape).collect::<Result<_, _>>()?))
    }

    pub fn mentions(&self, name: &str) -> bool {
        let has = |value: &[u8]| value.windows(name.len()).any(|part| part == name.as_bytes());
        match self {
            Self::All(items) | Self::Any(items) => items.iter().any(|item| item.mentions(name)),
            Self::Not(item) => item.mentions(name),
            Self::Present(_) => false,
            Self::Compare(_, _, value) | Self::Rule { value, .. } => has(value),
            Self::Pieces(_, pieces) => pieces.iter().any(|piece| has(piece)),
        }
    }

    /// 編成送給伺服器的格式，順便把 `{名稱}` 換成實際的值
    pub fn encode(&self, values: &[(&str, &str)]) -> Vec<u8> {
        let fill = |value: &[u8]| fill(value, values);
        match self {
            Self::All(items) => ber::wrap(0xa0, &items.iter().map(|item| item.encode(values)).collect::<Vec<_>>()),
            Self::Any(items) => ber::wrap(0xa1, &items.iter().map(|item| item.encode(values)).collect::<Vec<_>>()),
            Self::Not(item) => ber::wrap(0xa2, &[item.encode(values)]),
            Self::Present(attribute) => ber::tlv(0x87, attribute.as_bytes()),
            Self::Compare(tag, attribute, value) => {
                ber::wrap(*tag, &[ber::octets(attribute.as_bytes()), ber::octets(&fill(value))])
            }
            Self::Pieces(attribute, pieces) => {
                let last = pieces.len() - 1;
                let tag = |i: usize| if i == 0 { 0x80 } else if i == last { 0x82 } else { 0x81 };
                let parts = pieces.iter().enumerate().filter(|(_, piece)| !piece.is_empty());
                let parts = parts.map(|(i, piece)| ber::tlv(tag(i), &fill(piece))).collect::<Vec<_>>();
                ber::wrap(0xa4, &[ber::octets(attribute.as_bytes()), ber::wrap(ber::SEQUENCE, &parts)])
            }
            Self::Rule { attribute, rule, value } => ber::wrap(
                0xa9,
                &[ber::tlv(0x81, rule.as_bytes()), ber::tlv(0x82, attribute.as_bytes()), ber::tlv(0x83, &fill(value))],
            ),
        }
    }
}

/// `\2a` 這類寫法換回原本的字元
fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let digit = |byte: Option<u8>| byte.and_then(|b| char::from(b).to_digit(16)).map(|value| value as u8);
        let (Some(high), Some(low)) = (digit(bytes.next()), digit(bytes.next())) else {
            return Err("反斜線後面要接兩位十六進位數字".into());
        };
        out.push(high << 4 | low);
    }
    Ok(out)
}

/// 只換一輪，換進去的內容不會再被當成名稱
fn fill(template: &[u8], values: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = template;
    'next: while let Some(first) = rest.first() {
        for (name, value) in values {
            if let Some(tail) = rest.strip_prefix(name.as_bytes()) {
                out.extend_from_slice(value.as_bytes());
                rest = tail;
                continue 'next;
            }
        }
        out.push(*first);
        rest = &rest[1..];
    }
    out
}
