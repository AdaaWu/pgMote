use pgmote_ops::hba::{Shadow, find_shadowed, parse};

fn shadows(input: &str) -> Vec<Shadow> {
    find_shadowed(&parse(input).unwrap())
}

fn shadowed(line: usize, by_line: usize) -> Vec<Shadow> {
    vec![Shadow { line, by_line }]
}

#[test]
fn 範圍較大的規則在前會遮蔽後面的規則() {
    let input = "host all all 0.0.0.0/0 reject\nhost app alice 10.0.0.0/8 scram-sha-256";

    assert_eq!(shadows(input), shadowed(2, 1));
}

#[test]
fn 範圍較小的規則在前不遮蔽() {
    let input = "host app alice 10.0.0.0/8 scram-sha-256\nhost all all 0.0.0.0/0 reject";

    assert_eq!(shadows(input), vec![]);
}

#[test]
fn 完全相同的規則視為被遮蔽() {
    assert_eq!(shadows("local all all peer\nlocal all all peer"), shadowed(2, 1));
}

#[test]
fn 回報最早遮蔽它的那一條() {
    let input = "host all all 10.0.0.0/8 md5\nhost all all 0.0.0.0/0 md5\nhost app bob 10.1.0.0/16 md5";

    assert_eq!(shadows(input), shadowed(3, 1));
}

#[test]
fn 連線類型的涵蓋關係() {
    // 決策表：前一條類型、後一條類型、是否遮蔽
    let cases = [
        ("host", "hostssl", true),
        ("host", "hostnossl", true),
        ("host", "hostgssenc", true),
        ("host", "hostnogssenc", true),
        ("hostssl", "host", false),
        ("hostssl", "hostnossl", false),
        ("hostnossl", "hostssl", false),
        ("hostgssenc", "hostnogssenc", false),
        ("hostssl", "hostssl", true),
    ];

    for (first, second, expected) in cases {
        let input = format!("{first} all all 10.0.0.0/8 md5\n{second} all all 10.0.0.0/8 md5");

        assert_eq!(!shadows(&input).is_empty(), expected, "{first} 在前、{second} 在後");
    }
}

#[test]
fn local_與_host_互不遮蔽() {
    assert_eq!(shadows("local all all peer\nhost all all 0.0.0.0/0 md5"), vec![]);
    assert_eq!(shadows("host all all all md5\nlocal all all peer"), vec![]);
}

#[test]
fn 資料庫與使用者的涵蓋關係() {
    // 決策表：前一條的資料庫與使用者、後一條的資料庫與使用者、是否遮蔽
    let cases = [
        ("all all", "app alice", true),
        ("app all", "app alice", true),
        ("app,other all", "app alice", true),
        ("app all", "app,other alice", false),
        ("other all", "app alice", false),
        ("all bob", "app alice", false),
        ("all alice,bob", "app alice", true),
        ("all alice", "app alice,bob", false),
        ("all alice", "app all", false),
        ("sameuser all", "app alice", false),
        ("all +admins", "app alice", false),
        ("all +admins", "app +admins", true),
        ("\"all\" all", "app alice", false),
    ];

    for (first, second, expected) in cases {
        let input = format!("host {first} 10.0.0.0/8 md5\nhost {second} 10.0.0.0/8 md5");

        assert_eq!(!shadows(&input).is_empty(), expected, "「{first}」在前、「{second}」在後");
    }
}

#[test]
fn 位址的涵蓋關係() {
    // 決策表：前一條位址、後一條位址、是否遮蔽
    let cases = [
        ("10.0.0.0/8", "10.1.0.0/16", true),
        ("10.1.0.0/16", "10.0.0.0/8", false),
        ("10.0.0.0/8", "11.0.0.0/8", false),
        ("10.0.0.0/8", "10.255.255.255/32", true),
        ("10.0.0.0/8", "11.0.0.0/32", false),
        ("0.0.0.0/0", "192.168.1.1/32", true),
        ("0.0.0.0/0", "::1/128", false),
        ("::/0", "::1/128", true),
        ("::/0", "127.0.0.1/32", false),
        ("all", "10.0.0.0/8", true),
        ("all", "::1/128", true),
        ("all", "db.example.com", true),
        ("10.0.0.0/8", "all", false),
        ("db.example.com", "db.example.com", true),
        ("db.example.com", "other.example.com", false),
        ("0.0.0.0/0", "db.example.com", false),
        ("samenet", "10.0.0.0/8", false),
        ("samehost", "samehost", true),
        ("10.5.5.5/8", "10.1.0.0/16", true),
    ];

    for (first, second, expected) in cases {
        let input = format!("host all all {first} md5\nhost all all {second} md5");

        assert_eq!(!shadows(&input).is_empty(), expected, "{first} 在前、{second} 在後");
    }
}

#[test]
fn 引入指令本身不參與遮蔽判定() {
    let input = "include extra.conf\nhost all all 0.0.0.0/0 reject\nhost app alice 10.0.0.0/8 md5";

    assert_eq!(shadows(input), shadowed(3, 2));
    assert_eq!(shadows("host all all 0.0.0.0/0 reject\ninclude extra.conf"), vec![]);
}

#[test]
fn 沒有規則時回傳空清單() {
    assert_eq!(shadows(""), vec![]);
}
