//! 存取規則檔的解析與遮蔽偵測

use std::net::IpAddr;

/// 連線類型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnType {
    Local,
    Host,
    HostSsl,
    HostNoSsl,
    HostGssEnc,
    HostNoGssEnc,
}

/// 資料庫或使用者欄位中的一個名稱
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub quoted: bool,
}

/// 來源位址
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    All,
    SameHost,
    SameNet,
    Cidr { addr: IpAddr, prefix: u8 },
    Hostname(String),
}

/// 一條存取規則
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub line: usize,
    pub conn_type: ConnType,
    pub databases: Vec<Name>,
    pub users: Vec<Name>,
    pub address: Option<Address>,
    pub method: String,
    pub options: Vec<(String, String)>,
}

/// 規則檔中的一個項目
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Rule(Rule),
    Include { line: usize, directive: String, path: String },
}

/// 解析錯誤
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

/// 被前面規則遮蔽的規則
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    pub line: usize,
    pub by_line: usize,
}

const METHODS: &[&str] = &[
    "trust",
    "reject",
    "scram-sha-256",
    "md5",
    "password",
    "gss",
    "sspi",
    "ident",
    "peer",
    "ldap",
    "radius",
    "cert",
    "pam",
    "bsd",
    "oauth",
];

/// 以空白分隔的一個欄位，記住每個字元是否在引號內
struct Field {
    chars: Vec<(char, bool)>,
}

impl Field {
    fn text(&self) -> String {
        self.chars.iter().map(|(c, _)| c).collect()
    }

    fn quoted(&self) -> bool {
        self.chars.iter().any(|(_, quoted)| *quoted)
    }

    fn names(&self) -> Vec<Name> {
        self.chars
            .split(|(c, quoted)| *c == ',' && !quoted)
            .map(|part| Name { text: part.iter().map(|(c, _)| c).collect(), quoted: part.iter().any(|(_, q)| *q) })
            .collect()
    }

    fn option(&self) -> Option<(String, String)> {
        let at = self.chars.iter().position(|(c, quoted)| *c == '=' && !quoted)?;
        let key = self.chars[..at].iter().map(|(c, _)| c).collect();
        let value = self.chars[at + 1..].iter().map(|(c, _)| c).collect();

        Some((key, value))
    }
}

/// 解析規則檔內容
pub fn parse(input: &str) -> Result<Vec<Entry>, Vec<ParseError>> {
    let mut entries = Vec::new();
    let mut errors = Vec::new();

    for (line, text) in logical_lines(input) {
        match parse_line(line, &text) {
            Ok(Some(entry)) => entries.push(entry),
            Ok(None) => {}
            Err(message) => errors.push(ParseError { line, message }),
        }
    }

    if errors.is_empty() { Ok(entries) } else { Err(errors) }
}

/// 把行尾反斜線接續的多行合併，保留起始行號
fn logical_lines(input: &str) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    let mut pending: Option<(usize, String)> = None;

    for (index, physical) in input.lines().enumerate() {
        let (start, mut text) = pending.take().unwrap_or((index + 1, String::new()));
        match physical.strip_suffix('\\') {
            Some(head) => {
                text.push_str(head);
                pending = Some((start, text));
            }
            None => {
                text.push_str(physical);
                lines.push((start, text));
            }
        }
    }
    lines.extend(pending);

    lines
}

fn split_fields(text: &str) -> Result<Vec<Field>, String> {
    let mut fields = Vec::new();
    let mut current: Option<Vec<(char, bool)>> = None;
    let mut in_quotes = false;

    for c in text.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                current.get_or_insert_default();
            }
            '#' if !in_quotes => break,
            c if c.is_whitespace() && !in_quotes => fields.extend(current.take().map(|chars| Field { chars })),
            c => current.get_or_insert_default().push((c, in_quotes)),
        }
    }
    if in_quotes {
        return Err("引號沒有結尾".into());
    }
    fields.extend(current.map(|chars| Field { chars }));

    Ok(fields)
}

fn parse_line(line: usize, text: &str) -> Result<Option<Entry>, String> {
    let fields = split_fields(text)?;
    let Some(first) = fields.first() else { return Ok(None) };
    let keyword = first.text();

    if matches!(keyword.as_str(), "include" | "include_if_exists" | "include_dir") {
        return match fields.as_slice() {
            [_, path] => Ok(Some(Entry::Include { line, directive: keyword, path: path.text() })),
            _ => Err(format!("{keyword} 後面要有一個路徑")),
        };
    }

    let conn_type = match keyword.as_str() {
        "local" => ConnType::Local,
        "host" => ConnType::Host,
        "hostssl" => ConnType::HostSsl,
        "hostnossl" => ConnType::HostNoSsl,
        "hostgssenc" => ConnType::HostGssEnc,
        "hostnogssenc" => ConnType::HostNoGssEnc,
        other => return Err(format!("不認得的連線類型「{other}」")),
    };
    let [_, databases, users, rest @ ..] = fields.as_slice() else {
        return Err("欄位不足，至少要有連線類型、資料庫、使用者、認證方式".into());
    };

    let (address, rest) = if conn_type == ConnType::Local {
        (None, rest)
    } else {
        let (address, used) = parse_address(rest)?;
        (Some(address), &rest[used..])
    };
    let [method, options @ ..] = rest else { return Err("缺少認證方式".into()) };
    let method = method.text();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("不認得的認證方式「{method}」"));
    }
    let options = options
        .iter()
        .map(|field| field.option().ok_or_else(|| format!("認證選項「{}」要寫成 名稱=值", field.text())))
        .collect::<Result<_, _>>()?;

    Ok(Some(Entry::Rule(Rule {
        line,
        conn_type,
        databases: databases.names(),
        users: users.names(),
        address,
        method,
        options,
    })))
}

/// 解析位址欄位，回傳位址與用掉的欄位數
fn parse_address(fields: &[Field]) -> Result<(Address, usize), String> {
    let Some(field) = fields.first() else { return Err("缺少來源位址".into()) };
    let text = field.text();

    if !field.quoted() {
        match text.as_str() {
            "all" => return Ok((Address::All, 1)),
            "samehost" => return Ok((Address::SameHost, 1)),
            "samenet" => return Ok((Address::SameNet, 1)),
            _ => {}
        }
    }
    if let Some((addr, prefix)) = text.split_once('/') {
        let addr: IpAddr = addr.parse().map_err(|_| format!("位址「{text}」格式錯誤"))?;
        let prefix: u8 = prefix.parse().map_err(|_| format!("位址「{text}」的前綴長度不是數字"))?;
        if prefix > max_prefix(&addr) {
            return Err(format!("位址「{text}」的前綴長度超過上限"));
        }
        return Ok((Address::Cidr { addr, prefix }, 1));
    }
    let Ok(addr) = text.parse::<IpAddr>() else { return Ok((Address::Hostname(text), 1)) };
    let mask = fields.get(1).map(Field::text).unwrap_or_default();
    let prefix = mask
        .parse::<IpAddr>()
        .ok()
        .and_then(|mask| mask_prefix(&addr, &mask))
        .ok_or_else(|| format!("位址「{text}」後面要有前綴長度或連續的遮罩"))?;

    Ok((Address::Cidr { addr, prefix }, 2))
}

fn max_prefix(addr: &IpAddr) -> u8 {
    if addr.is_ipv4() { 32 } else { 128 }
}

fn bits(addr: &IpAddr) -> u128 {
    match addr {
        IpAddr::V4(v4) => u128::from(v4.to_bits()) << 96,
        IpAddr::V6(v6) => v6.to_bits(),
    }
}

/// 把遮罩換成前綴長度，位址族不同或遮罩不連續時回傳 None
fn mask_prefix(addr: &IpAddr, mask: &IpAddr) -> Option<u8> {
    if addr.is_ipv4() != mask.is_ipv4() {
        return None;
    }
    let mask = bits(mask);
    let prefix = mask.leading_ones();

    (mask.checked_shl(prefix).unwrap_or(0) == 0).then_some(prefix as u8)
}

/// 找出不會生效的規則
pub fn find_shadowed(entries: &[Entry]) -> Vec<Shadow> {
    let rules: Vec<&Rule> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Rule(rule) => Some(rule),
            Entry::Include { .. } => None,
        })
        .collect();

    rules
        .iter()
        .enumerate()
        .filter_map(|(index, rule)| {
            let earlier = rules[..index].iter().find(|earlier| covers(earlier, rule))?;
            Some(Shadow { line: rule.line, by_line: earlier.line })
        })
        .collect()
}

/// 前一條規則是否涵蓋後一條會比對到的所有連線
fn covers(first: &Rule, second: &Rule) -> bool {
    let type_covers = first.conn_type == second.conn_type
        || (first.conn_type == ConnType::Host && second.conn_type != ConnType::Local);

    type_covers
        && names_cover(&first.databases, &second.databases, true)
        && names_cover(&first.users, &second.users, false)
        && address_covers(first.address.as_ref(), second.address.as_ref())
}

fn is_keyword(name: &Name, keyword: &str) -> bool {
    !name.quoted && name.text == keyword
}

fn is_plain(name: &Name) -> bool {
    let special = ["all", "sameuser", "samerole", "samegroup", "replication"].contains(&name.text.as_str())
        || name.text.starts_with(['+', '@', '/']);

    name.quoted || !special
}

fn names_cover(first: &[Name], second: &[Name], is_database: bool) -> bool {
    let first_has_all = first.iter().any(|name| is_keyword(name, "all"));

    second.iter().all(|name| {
        // all 不包含 replication 連線
        let all_applies = first_has_all && !(is_database && is_keyword(name, "replication"));
        let same = |other: &Name| {
            other.text == name.text && (other.quoted == name.quoted || (is_plain(other) && is_plain(name)))
        };

        all_applies || first.iter().any(same)
    })
}

fn address_covers(first: Option<&Address>, second: Option<&Address>) -> bool {
    match (first, second) {
        (None, None) => true,
        (Some(Address::All), Some(_)) => true,
        (Some(Address::Cidr { addr: a, prefix: pa }), Some(Address::Cidr { addr: b, prefix: pb })) => {
            let shift = 128 - u32::from(*pa);
            let network = |addr: &IpAddr| bits(addr).checked_shr(shift).unwrap_or(0);

            a.is_ipv4() == b.is_ipv4() && pa <= pb && network(a) == network(b)
        }
        (Some(a), Some(b)) => a == b && !matches!(a, Address::Cidr { .. }),
        _ => false,
    }
}

/// 由伺服器規則檢視的一列組成規則；連線類型或位址無法辨識時回傳 None
#[allow(clippy::too_many_arguments)]
pub fn rule_from_view(
    line: usize,
    conn_type: &str,
    databases: &[String],
    users: &[String],
    address: Option<&str>,
    netmask: Option<&str>,
    method: &str,
    options: &[String],
) -> Option<Rule> {
    let conn_type = match conn_type {
        "local" => ConnType::Local,
        "host" => ConnType::Host,
        "hostssl" => ConnType::HostSsl,
        "hostnossl" => ConnType::HostNoSsl,
        "hostgssenc" => ConnType::HostGssEnc,
        "hostnogssenc" => ConnType::HostNoGssEnc,
        _ => return None,
    };
    // 檢視中被引號包住的名稱保留引號，表示它不是關鍵字
    let names = |list: &[String]| {
        list.iter()
            .map(|text| match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                Some(inner) => Name { text: inner.to_owned(), quoted: true },
                None => Name { text: text.clone(), quoted: false },
            })
            .collect::<Vec<_>>()
    };
    let address = match (conn_type, address) {
        (ConnType::Local, _) => None,
        (_, None) => return None,
        (_, Some("all")) => Some(Address::All),
        (_, Some("samehost")) => Some(Address::SameHost),
        (_, Some("samenet")) => Some(Address::SameNet),
        (_, Some(text)) => match text.parse::<IpAddr>() {
            Ok(addr) => {
                let prefix = match netmask.and_then(|mask| mask.parse::<IpAddr>().ok()) {
                    Some(mask) => mask_prefix(&addr, &mask)?,
                    None if addr.is_ipv4() => 32,
                    None => 128,
                };
                Some(Address::Cidr { addr, prefix })
            }
            Err(_) => Some(Address::Hostname(text.to_owned())),
        },
    };
    let options = options
        .iter()
        .map(|option| match option.split_once('=') {
            Some((key, value)) => (key.to_owned(), value.to_owned()),
            None => (option.clone(), String::new()),
        })
        .collect();
    Some(Rule {
        line,
        conn_type,
        databases: names(databases),
        users: names(users),
        address,
        method: method.to_owned(),
        options,
    })
}

/// 位址欄的顯示文字：位址加遮罩時改寫成 CIDR
pub fn address_text(address: &Address) -> String {
    match address {
        Address::All => "all".into(),
        Address::SameHost => "samehost".into(),
        Address::SameNet => "samenet".into(),
        Address::Cidr { addr, prefix } => format!("{addr}/{prefix}"),
        Address::Hostname(name) => name.clone(),
    }
}

/// 規則行中的名稱欄位：不是全小寫的簡單名稱就加雙引號；含雙引號或控制字元時無法表示
pub fn name_field(name: &str) -> Option<String> {
    if name.is_empty() || name.contains('"') || name.chars().any(char::is_control) {
        return None;
    }
    let simple = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !matches!(name, "all" | "sameuser" | "samerole" | "samegroup" | "replication");
    Some(if simple { name.to_owned() } else { format!("\"{name}\"") })
}

/// 把一行新規則插進規則檔：放在第一條會遮蔽它的規則之前，沒有就接在檔尾；回傳新內容與插入的行號
pub fn insert_rule(content: &str, line: &str) -> Result<(String, usize), Vec<ParseError>> {
    let entries = parse(content)?;
    let new_rule = match parse(line)?.into_iter().next() {
        Some(Entry::Rule(rule)) => rule,
        _ => return Err(vec![ParseError { line: 1, message: "不是一條規則".into() }]),
    };
    let before = entries.iter().find_map(|entry| match entry {
        Entry::Rule(rule) if covers(rule, &new_rule) => Some(rule.line),
        _ => None,
    });
    let mut lines: Vec<&str> = content.lines().collect();
    let at = match before {
        Some(target) => target - 1,
        None => lines.len(),
    };
    lines.insert(at, line);
    let mut out = lines.join("\n");
    out.push('\n');
    Ok((out, at + 1))
}
