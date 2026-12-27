//! 把資料目錄的 SQLite 資料複製到設定檔指定的 PostgreSQL

use crate::{
    audit,
    config::{self, Config},
    db::{self, Connection, postgres},
    storage,
};

/// 被參照的排在前面
const TABLES: [&str; 15] = [
    "roles",
    "users",
    "connection_groups",
    "connections",
    "ssh_profiles",
    "connection_shares",
    "shared_credentials",
    "preferences",
    "query_history",
    "snippets",
    "user_mfa",
    "recovery_codes",
    "ai_settings",
    "cloud_accounts",
    "audit_log",
];

pub fn run(config: &Config) -> Result<(), String> {
    config::refuse_root()?;
    let target = config.storage.as_ref().ok_or("設定檔還沒有 [storage]，不知道要複製到哪裡")?;
    let file = config.data_dir.join(storage::FILE);
    if !file.exists() {
        return Err(format!("{} 沒有資料可以複製", file.display()));
    }
    println!("請先停止執行中的 pgMote，複製期間的變更不會帶過去。");
    let mut source = storage::open_file(&config.data_dir)?;
    let mut target = postgres::open(target).map_err(|e| format!("無法使用 [storage] 指定的資料庫：{e}"))?;
    if !storage::is_unused(&target).map_err(|e| e.to_string())? {
        return Err("對方已經有資料，沒有複製。要重來請先移除那個資料庫的 pgmote 結構描述".into());
    }
    let count = copy(&mut source, &mut target).map_err(|e| format!("複製失敗，對方沒有任何變動：{e}"))?;
    println!("已複製 {count} 筆。確認新的可以登入後，請把 {} 移到別的地方保存。", file.display());
    Ok(())
}

fn copy(source: &mut Connection, target: &mut Connection) -> db::Result<usize> {
    let from = source.transaction()?;
    let to = target.transaction()?;
    to.execute("DELETE FROM users", [])?;
    to.execute("DELETE FROM roles", [])?;

    let mut count = 0;
    for table in TABLES {
        let columns: Vec<String> =
            from.query_map("SELECT name FROM pragma_table_info(?1)", [table], |row| row.get(0))?;
        let marks = (1..=columns.len()).map(|at| format!("?{at}")).collect::<Vec<_>>().join(", ");
        let columns = columns.join(", ");
        let insert = format!("INSERT INTO {table} ({columns}) VALUES ({marks})");
        for row in &from.query(&format!("SELECT {columns} FROM {table}"), [])? {
            count += to.execute(&insert, row)?;
        }
    }
    // 密文綁定連線編號，用過的編號不可以再發出去
    let used: Vec<(String, i64)> = from
        .query_map("SELECT name, seq FROM sqlite_sequence WHERE seq > 0", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    for (table, last) in used {
        to.query("SELECT setval(pg_get_serial_sequence(?1, 'id'), ?2)", db::params![table, last])?;
    }
    audit::insert(&to, "store.copied", true, "local", None, None, None)?;
    to.commit()?;
    Ok(count)
}
