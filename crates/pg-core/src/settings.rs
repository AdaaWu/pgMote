//! 伺服器參數：讀取 pg_settings，組出 ALTER SYSTEM 語句

use pgmote_shared::{SettingChange, SettingItem};
use tokio_postgres::Client;

use crate::{
    ident::{literal, quote},
    ops::OpError,
};

type Result<T> = std::result::Result<T, OpError>;

const LIST_SQL: &str = "
SELECT s.name, COALESCE(pg_catalog.current_setting(s.name, true), s.setting), s.unit, s.category, s.short_desc,
       s.context, s.vartype, s.source, s.min_val, s.max_val, COALESCE(s.enumvals, '{}'::text[]),
       s.boot_val, s.reset_val, s.pending_restart
FROM pg_catalog.pg_settings s";

fn apply_of(context: &str) -> &'static str {
    match context {
        "internal" => "readonly",
        "postmaster" => "restart",
        _ => "reload",
    }
}

/// 自動設定檔裡的值；沒有權限讀取時全部為空
async fn file_values(client: &Client) -> std::collections::HashMap<String, String> {
    let sql = "SELECT DISTINCT ON (name) name, setting FROM pg_catalog.pg_file_settings
               WHERE sourcefile LIKE '%postgresql.auto.conf' ORDER BY name, seqno DESC";
    match client.query(sql, &[]).await {
        Ok(rows) => rows.into_iter().map(|r| (r.get::<_, String>(0), r.get::<_, String>(1))).collect(),
        Err(_) => Default::default(),
    }
}

/// 列出參數；給名稱時只列這些
pub async fn list(client: &Client, names: Option<&[String]>) -> Result<Vec<SettingItem>> {
    let rows = match names {
        Some(names) => client.query(&format!("{LIST_SQL} WHERE s.name = ANY($1) ORDER BY s.name"), &[&names]).await,
        None => client.query(&format!("{LIST_SQL} ORDER BY s.category, s.name"), &[]).await,
    }
    .map_err(OpError::Pg)?;
    let files = file_values(client).await;
    Ok(rows
        .into_iter()
        .map(|r| {
            let name: String = r.get(0);
            let context: String = r.get(5);
            SettingItem {
                file_value: files.get(&name).cloned(),
                apply: apply_of(&context).into(),
                name,
                setting: r.get(1),
                unit: r.get(2),
                category: r.get(3),
                description: r.get(4),
                context,
                vartype: r.get(6),
                source: r.get(7),
                min: r.get(8),
                max: r.get(9),
                enumvals: r.get(10),
                boot_value: r.get(11),
                reset_value: r.get(12),
                pending_restart: r.get(13),
            }
        })
        .collect())
}

/// 檢查變更並組出語句；回傳語句與需要重啟的參數
pub async fn plan(client: &Client, changes: &[SettingChange]) -> Result<(Vec<String>, Vec<String>)> {
    if changes.is_empty() || changes.len() > 100 {
        return Err(OpError::Field("changes", "一次要改 1 到 100 個參數".into()));
    }
    let names: Vec<String> = changes.iter().map(|c| c.name.clone()).collect();
    let known = list(client, Some(&names)).await?;
    let mut statements = Vec::new();
    let mut restart = Vec::new();
    for change in changes {
        let Some(item) = known.iter().find(|k| k.name == change.name) else {
            return Err(OpError::Field("name", format!("沒有參數「{}」", change.name)));
        };
        if item.apply == "readonly" {
            return Err(OpError::Field("name", format!("「{}」是唯讀參數，不能修改", item.name)));
        }
        let name = item.name.split('.').map(quote).collect::<Vec<_>>().join(".");
        let sql = match change.value.as_deref() {
            None => format!("ALTER SYSTEM RESET {name};"),
            Some(value) => {
                if value.len() > 1000 || value.contains(['\n', '\r', '\0']) {
                    return Err(OpError::Field("value", format!("「{}」的值最多 1000 位元組且不可換行", item.name)));
                }
                if item.vartype == "enum" && !item.enumvals.iter().any(|v| v == value) {
                    return Err(OpError::Field(
                        "value",
                        format!("「{}」只能是：{}", item.name, item.enumvals.join("、")),
                    ));
                }
                format!("ALTER SYSTEM SET {name} = {};", literal(value))
            }
        };
        statements.push(sql);
        if item.apply == "restart" {
            restart.push(item.name.clone());
        }
    }
    statements.push("SELECT pg_catalog.pg_reload_conf();".into());
    Ok((statements, restart))
}
