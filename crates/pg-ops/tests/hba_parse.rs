use std::net::IpAddr;

use pgmote_ops::hba::{Address, ConnType, Entry, Name, ParseError, Rule, parse};

fn name(text: &str) -> Name {
    Name { text: text.into(), quoted: false }
}

fn cidr(addr: &str, prefix: u8) -> Option<Address> {
    Some(Address::Cidr { addr: addr.parse::<IpAddr>().unwrap(), prefix })
}

fn rules(input: &str) -> Vec<Rule> {
    parse(input)
        .unwrap()
        .into_iter()
        .map(|entry| match entry {
            Entry::Rule(rule) => rule,
            other => panic!("預期是規則：{other:?}"),
        })
        .collect()
}

fn errors(input: &str) -> Vec<ParseError> {
    parse(input).unwrap_err()
}

#[test]
fn 解析_local_規則() {
    assert_eq!(
        rules("local all all peer"),
        vec![Rule {
            line: 1,
            conn_type: ConnType::Local,
            databases: vec![name("all")],
            users: vec![name("all")],
            address: None,
            method: "peer".into(),
            options: vec![],
        }]
    );
}

#[test]
fn 解析_host_規則與_cidr() {
    let rule = &rules("host app alice 10.1.2.0/24 scram-sha-256")[0];

    assert_eq!(rule.conn_type, ConnType::Host);
    assert_eq!(rule.databases, vec![name("app")]);
    assert_eq!(rule.users, vec![name("alice")]);
    assert_eq!(rule.address, cidr("10.1.2.0", 24));
    assert_eq!(rule.method, "scram-sha-256");
}

#[test]
fn 解析所有連線類型() {
    let input = "local all all peer\nhost all all all md5\nhostssl all all all md5\nhostnossl all all all md5\n\
                 hostgssenc all all all gss\nhostnogssenc all all all md5";

    let types: Vec<ConnType> = rules(input).iter().map(|r| r.conn_type).collect();

    assert_eq!(
        types,
        vec![
            ConnType::Local,
            ConnType::Host,
            ConnType::HostSsl,
            ConnType::HostNoSsl,
            ConnType::HostGssEnc,
            ConnType::HostNoGssEnc
        ]
    );
}

#[test]
fn 位址與遮罩分成兩欄時合併成_cidr() {
    let rule = &rules("host all all 192.168.1.0 255.255.255.0 md5")[0];

    assert_eq!(rule.address, cidr("192.168.1.0", 24));
    assert_eq!(rule.method, "md5");
}

#[test]
fn 解析_ipv6_位址() {
    assert_eq!(rules("host all all ::1/128 trust")[0].address, cidr("::1", 128));
}

#[test]
fn 解析位址關鍵字與主機名稱() {
    let parsed = rules(
        "host all all all md5\nhost all all samehost md5\nhost all all samenet md5\nhost all all .example.com md5",
    );
    let addresses: Vec<Option<Address>> = parsed.into_iter().map(|r| r.address).collect();

    assert_eq!(
        addresses,
        vec![
            Some(Address::All),
            Some(Address::SameHost),
            Some(Address::SameNet),
            Some(Address::Hostname(".example.com".into()))
        ]
    );
}

#[test]
fn 解析認證選項() {
    let rule = &rules(r#"hostssl all all 0.0.0.0/0 cert clientcert=verify-full map="my map""#)[0];

    assert_eq!(
        rule.options,
        vec![("clientcert".to_string(), "verify-full".to_string()), ("map".to_string(), "my map".to_string())]
    );
}

#[test]
fn 略過註解與空行並保留行號() {
    let parsed = rules("# 註解\n\nlocal all all peer # 行尾註解\n   \nhost all all 127.0.0.1/32 md5\n");

    assert_eq!(parsed.iter().map(|r| r.line).collect::<Vec<_>>(), vec![3, 5]);
    assert_eq!(parsed[0].method, "peer");
}

#[test]
fn 逗號分隔的多個資料庫與使用者() {
    let rule = &rules("host db1,db2 alice,+admins 10.0.0.0/8 md5")[0];

    assert_eq!(rule.databases, vec![name("db1"), name("db2")]);
    assert_eq!(rule.users, vec![name("alice"), name("+admins")]);
}

#[test]
fn 加引號的名稱保留空白且標記為引號() {
    let rule = &rules(r#"host "my db" "all" 10.0.0.0/8 md5"#)[0];

    assert_eq!(rule.databases, vec![Name { text: "my db".into(), quoted: true }]);
    assert_eq!(rule.users, vec![Name { text: "all".into(), quoted: true }]);
}

#[test]
fn 行尾反斜線接續下一行() {
    let parsed = rules("host all all \\\n  10.0.0.0/8 md5\nlocal all all peer");

    assert_eq!(parsed[0].line, 1);
    assert_eq!(parsed[0].address, cidr("10.0.0.0", 8));
    assert_eq!(parsed[1].line, 3);
}

#[test]
fn 解析引入其他檔案的指令() {
    let parsed = parse("include extra.conf\ninclude_if_exists maybe.conf\ninclude_dir conf.d").unwrap();

    assert_eq!(
        parsed,
        vec![
            Entry::Include { line: 1, directive: "include".into(), path: "extra.conf".into() },
            Entry::Include { line: 2, directive: "include_if_exists".into(), path: "maybe.conf".into() },
            Entry::Include { line: 3, directive: "include_dir".into(), path: "conf.d".into() },
        ]
    );
}

#[test]
fn 空內容回傳空清單() {
    assert_eq!(parse("").unwrap(), vec![]);
}

#[test]
fn 不認得的連線類型回報行號() {
    let found = errors("local all all peer\nhots all all 10.0.0.0/8 md5");

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 2);
}

#[test]
fn 多行錯誤全部回報() {
    let found = errors("bogus all all peer\nlocal all all peer\nhost all all 10.0.0.0/8 nope");

    assert_eq!(found.iter().map(|e| e.line).collect::<Vec<_>>(), vec![1, 3]);
}

#[test]
fn 各種格式錯誤都回報() {
    let cases = [
        ("local all all", "缺認證方式"),
        ("host all all md5", "host 缺位址"),
        ("host all all 10.0.0.0/33 md5", "IPv4 前綴超過 32"),
        ("host all all ::1/129 md5", "IPv6 前綴超過 128"),
        ("host all all 10.0.0.0/x md5", "前綴不是數字"),
        ("host all all 10.0.0.0 255.0.255.0 md5", "遮罩不連續"),
        ("host all all 10.0.0.0/8 md5 novalue", "選項缺等號"),
        ("local all all peer extra=1 \"unterminated", "引號沒關"),
        ("local all", "欄位不足"),
        ("include", "引入指令缺路徑"),
    ];

    for (input, why) in cases {
        assert!(parse(input).is_err(), "應回報錯誤：{why}");
    }
}

#[test]
fn 前綴邊界值可接受() {
    assert_eq!(rules("host all all 0.0.0.0/0 md5")[0].address, cidr("0.0.0.0", 0));
    assert_eq!(rules("host all all 10.0.0.1/32 md5")[0].address, cidr("10.0.0.1", 32));
    assert_eq!(rules("host all all ::/0 md5")[0].address, cidr("::", 0));
}
