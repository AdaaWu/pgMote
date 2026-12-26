//! 依物件產生語句樣板：查詢、新增、更新、刪除、執行

use tokio_postgres::{Client, Error};

use crate::{catalog::Kind, ident::quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Select,
    Insert,
    Update,
    Delete,
    Call,
}

impl Action {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "select" => Self::Select,
            "insert" => Self::Insert,
            "update" => Self::Update,
            "delete" => Self::Delete,
            "call" => Self::Call,
            _ => return None,
        })
    }

    pub fn fits(self, kind: Kind) -> bool {
        match self {
            Self::Call => kind == Kind::Function,
            Self::Select => matches!(kind, Kind::Table | Kind::View | Kind::MatView | Kind::ForeignTable),
            _ => matches!(kind, Kind::Table | Kind::View | Kind::ForeignTable),
        }
    }
}

struct Column {
    name: String,
    type_name: String,
    /// 自動編號或計算欄位，不需要自己填
    filled: bool,
    key: bool,
}

/// 註解不可被型別或名稱裡的 */ 提早結束
fn remark(text: &str) -> String {
    format!("/* {} */", text.replace("*/", "* /").replace("/*", "/ *"))
}

async fn columns(client: &Client, oid: u32) -> Result<Vec<Column>, Error> {
    let rows = client
        .query(
            "SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod),
                    a.attidentity = 'a' OR a.attgenerated <> '',
                    EXISTS (SELECT 1 FROM pg_catalog.pg_index i
                            WHERE i.indrelid = a.attrelid AND i.indisprimary AND a.attnum = ANY (i.indkey::int2[]))
             FROM pg_catalog.pg_attribute a
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&oid],
        )
        .await?;
    Ok(rows.iter().map(|r| Column { name: r.get(0), type_name: r.get(1), filled: r.get(2), key: r.get(3) }).collect())
}

/// 物件不存在回 None；值的位置是 $1 形式的參數，並註明型別
pub async fn build(client: &Client, kind: Kind, oid: u32, action: Action) -> Result<Option<String>, Error> {
    let Some(target) = crate::ops::resolve(client, kind, oid).await? else { return Ok(None) };
    if action == Action::Call {
        return call(client, oid).await;
    }
    let name = target.name;
    let columns = columns(client, oid).await?;
    // 沒有主鍵時用全部欄位當條件，避免產生沒有條件的更新與刪除
    let keys: Vec<&Column> = match columns.iter().filter(|c| c.key).collect::<Vec<_>>() {
        keys if keys.is_empty() => columns.iter().collect(),
        keys => keys,
    };
    let condition = |start: usize| {
        keys.iter()
            .enumerate()
            .map(|(i, c)| format!("{} = ${} {}", quote(&c.name), start + i, remark(&c.type_name)))
            .collect::<Vec<_>>()
            .join("\n  AND ")
    };
    Ok(Some(match action {
        Action::Select => {
            let list: Vec<String> = columns.iter().map(|c| quote(&c.name)).collect();
            let list = if list.is_empty() { "*".to_owned() } else { list.join(",\n       ") };
            format!("SELECT {list}\nFROM {name}\nLIMIT 100;\n")
        }
        Action::Insert => {
            let used: Vec<&Column> = columns.iter().filter(|c| !c.filled).collect();
            if used.is_empty() {
                format!("INSERT INTO {name} DEFAULT VALUES;\n")
            } else {
                let names: Vec<String> = used.iter().map(|c| format!("    {}", quote(&c.name))).collect();
                let last = used.len();
                let values: Vec<String> = used
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let comma = if i + 1 < last { "," } else { "" };
                        format!("    ${}{comma} {}", i + 1, remark(&format!("{} {}", c.name, c.type_name)))
                    })
                    .collect();
                format!("INSERT INTO {name} (\n{}\n) VALUES (\n{}\n);\n", names.join(",\n"), values.join("\n"))
            }
        }
        Action::Update => {
            let mut used: Vec<&Column> = columns.iter().filter(|c| !c.filled && !c.key).collect();
            if used.is_empty() {
                used = columns.iter().collect();
            }
            let sets: Vec<String> = used
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{} = ${} {}", quote(&c.name), i + 1, remark(&c.type_name)))
                .collect();
            let sets = sets.join(",\n    ");
            format!("UPDATE {name}\nSET {sets}\nWHERE {};\n", condition(used.len() + 1))
        }
        Action::Delete => format!("DELETE FROM {name}\nWHERE {};\n", condition(1)),
        Action::Call => unreachable!("前面已經處理"),
    }))
}

/// 執行函式或程序；每個輸入參數一行
async fn call(client: &Client, oid: u32) -> Result<Option<String>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname),
                    p.prokind::text, p.proretset OR p.prorettype IN (
                        SELECT t.oid FROM pg_catalog.pg_type t WHERE t.typtype = 'c'),
                    ARRAY(SELECT COALESCE(NULLIF(p.proargnames[i], ''), '')
                          FROM pg_catalog.generate_series(1, COALESCE(pg_catalog.cardinality(p.proallargtypes), p.pronargs)) i
                          WHERE COALESCE(p.proargmodes[i], 'i') IN ('i', 'b', 'v') ORDER BY i),
                    ARRAY(SELECT pg_catalog.format_type(COALESCE(p.proallargtypes[i], p.proargtypes[i - 1]), NULL)
                          FROM pg_catalog.generate_series(1, COALESCE(pg_catalog.cardinality(p.proallargtypes), p.pronargs)) i
                          WHERE COALESCE(p.proargmodes[i], 'i') IN ('i', 'b', 'v') ORDER BY i),
                    p.prorettype IN ('pg_catalog.trigger'::regtype, 'pg_catalog.event_trigger'::regtype)
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    if row.get(5) {
        return Ok(Some("-- 觸發器函式由觸發器呼叫，不能直接執行\n".to_owned()));
    }
    let names: Vec<String> = row.get(3);
    let types: Vec<String> = row.get(4);
    let last = names.len();
    let lines: Vec<String> = names
        .iter()
        .zip(&types)
        .enumerate()
        .map(|(i, (name, type_name))| {
            let comma = if i + 1 < last { "," } else { "" };
            format!("    ${}{comma} {}", i + 1, remark(format!("{name} {type_name}").trim()))
        })
        .collect();
    let arguments = if lines.is_empty() { String::new() } else { format!("\n{}\n", lines.join("\n")) };
    let start = match (row.get::<_, &str>(1), row.get::<_, bool>(2)) {
        ("p", _) => "CALL ",
        (_, true) => "SELECT * FROM ",
        _ => "SELECT ",
    };
    Ok(Some(format!("{start}{name}({arguments});\n")))
}
