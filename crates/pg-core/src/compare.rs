//! 結構比對：讀出 schema 的快照、比較兩邊、產生同步腳本

use std::collections::{BTreeMap, HashMap, HashSet};

use pgmote_shared::{CompareColumn, CompareDiagram, CompareItem, CompareRelation, CompareResult, CompareSummary, CompareTable};
use tokio_postgres::Client;

use crate::{
    ident::{literal, quote},
    ops::OpError,
};

type Result<T> = std::result::Result<T, OpError>;

const MAX_OBJECTS: i64 = 2000;

/// 語句裡 schema 前綴的佔位字元；輸出時換成「"schema".」
const Q: char = '\u{1}';

// 腳本順序：型別與網域 → 序列 → 資料表 → 約束與索引 → 函式 → 檢視 → 觸發器 → 刪除
const P_TYPE: u8 = 1;
const P_SEQUENCE: u8 = 2;
const P_TABLE: u8 = 3;
const P_CONSTRAINT: u8 = 4;
const P_FUNCTION: u8 = 5;
const P_VIEW: u8 = 6;
const P_TRIGGER: u8 = 7;
const D_TRIGGER: u8 = 8;
const D_VIEW: u8 = 9;
const D_CONSTRAINT: u8 = 10;
const D_INDEX: u8 = 11;
const D_COLUMN: u8 = 12;
const D_TABLE: u8 = 13;
const D_SEQUENCE: u8 = 14;
const D_FUNCTION: u8 = 15;
const D_DOMAIN: u8 = 16;
const D_TYPE: u8 = 17;

#[derive(Debug, Clone)]
pub struct Stmt {
    phase: u8,
    sql: String,
    /// 會刪除物件或欄位；include_drops 為 false 時在腳本裡以註解呈現
    gated: bool,
}

impl Stmt {
    fn new(phase: u8, sql: String) -> Self {
        Self { phase, sql, gated: false }
    }

    fn gated(phase: u8, sql: String) -> Self {
        Self { phase, sql, gated: true }
    }
}

#[derive(Debug, Clone)]
struct Column {
    name: String,
    type_name: String,
    not_null: bool,
    default: Option<String>,
    identity: String,
    generated: String,
    collation: Option<String>,
}

/// 名稱與定義（定義裡的 schema 前綴已換成佔位字元）
type Named = (String, String);

#[derive(Debug, Clone, Default)]
struct Table {
    columns: Vec<Column>,
    constraints: Vec<Named>,
    indexes: Vec<Named>,
    triggers: Vec<Named>,
}

#[derive(Debug, Clone)]
pub struct Obj {
    kind: &'static str,
    name: String,
    /// 非資料表的比較用文字
    cmp: String,
    create: Vec<Stmt>,
    drop: Stmt,
    table: Option<Table>,
    /// 檢視依賴的其他檢視
    deps: Vec<String>,
    /// 列舉型別的值，已加引號
    labels: Vec<String>,
    /// 檢視的輸出欄位名稱與型別
    outputs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    schema: String,
    objects: Vec<Obj>,
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "table" => 0,
        "view" => 1,
        "matview" => 2,
        "sequence" => 3,
        "function" => 4,
        "type" => 5,
        _ => 6,
    }
}

/// 空白壓成單一空格，用於比較
fn norm(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 去掉「關聯名稱.」前綴，前一個字元是名稱的一部分時保留
fn strip_qualifiers(text: &str, relations: &[String]) -> String {
    let mut out = text.to_owned();
    for rel in relations {
        let prefix = format!("{rel}.");
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.find(&prefix) {
            let before = result.chars().last().or_else(|| rest[..at].chars().last());
            let before = if at > 0 { rest[..at].chars().last() } else { before };
            let part_of_name = before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '"' | '.' | '$' | Q));
            result.push_str(&rest[..at]);
            if part_of_name {
                result.push_str(&prefix);
            }
            rest = &rest[at + prefix.len()..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

fn render(sql: &str, schema: &str) -> String {
    sql.replace(Q, &format!("{}.", quote(schema)))
}

fn join_sql(stmts: &[Stmt], schema: &str) -> String {
    stmts.iter().map(|s| render(&s.sql, schema)).collect::<Vec<_>>().join("\n")
}

/// 定義裡的「ON schema.table 」換成佔位字元
fn unqualify_on(def: &str, qschema: &str, qtable: &str, table: &str) -> String {
    let marker = format!(" ON {qschema}.{qtable} ");
    match def.find(&marker) {
        Some(at) => format!("{} ON {Q}{} {}", &def[..at], quote(table), &def[at + marker.len()..]),
        None => def.to_owned(),
    }
}

// ---------- 讀取 ----------

/// 讀出 schema 的快照；schema 不存在回傳 None。整段在唯讀交易內，搜尋路徑只對這個交易生效
pub async fn snapshot(client: &Client, schema: &str) -> Result<Option<Snapshot>> {
    client.batch_execute("BEGIN READ ONLY").await?;
    let result = snapshot_inner(client, schema).await;
    let _ = client.batch_execute("ROLLBACK").await;
    result
}

const NOT_EXT: &str = "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid = $CLASS::regclass \
                        AND d.objid = $ALIAS.oid AND d.deptype = 'e')";

fn not_ext(class: &str, alias: &str) -> String {
    NOT_EXT.replace("$CLASS", &format!("'pg_catalog.{class}'")).replace("$ALIAS", alias)
}

async fn snapshot_inner(client: &Client, schema: &str) -> Result<Option<Snapshot>> {
    let Some(row) = client
        .query_opt(
            "SELECT oid, pg_catalog.quote_ident(nspname) FROM pg_catalog.pg_namespace WHERE nspname = $1",
            &[&schema],
        )
        .await?
    else {
        return Ok(None);
    };
    let ns: u32 = row.get(0);
    let qschema: String = row.get(1);
    client.batch_execute(&format!("SET LOCAL search_path = {}, pg_catalog", quote(schema))).await?;

    let count: i64 = client
        .query_one(
            "SELECT (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = $1
                        AND c.relkind IN ('r', 'v', 'm', 'S') AND NOT c.relispartition)
                  + (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.pronamespace = $1 AND p.prokind IN ('f', 'p'))
                  + (SELECT count(*) FROM pg_catalog.pg_type t WHERE t.typnamespace = $1 AND t.typtype IN ('e', 'r', 'd'))",
            &[&ns],
        )
        .await?
        .get(0);
    if count > MAX_OBJECTS {
        return Err(OpError::Field("schema", format!("物件超過 {MAX_OBJECTS} 個，請縮小範圍")));
    }

    let mut objects = Vec::new();
    relations(client, ns, &qschema, &mut objects).await?;
    functions(client, ns, &qschema, &mut objects).await?;
    types(client, ns, &mut objects).await?;
    domains(client, ns, &mut objects).await?;

    // 14 以前的檢視定義會在欄位前加表名，比較時去掉
    let relations: Vec<String> = objects
        .iter()
        .filter(|o| matches!(o.kind, "table" | "view" | "matview"))
        .flat_map(|o| {
            let plain = o.name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && o.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '$'));
            [Some(quote(&o.name)), plain.then(|| o.name.clone())]
        })
        .flatten()
        .collect();
    for obj in objects.iter_mut().filter(|o| matches!(o.kind, "view" | "matview")) {
        obj.cmp = strip_qualifiers(&obj.cmp, &relations);
    }
    Ok(Some(Snapshot { schema: schema.to_owned(), objects }))
}

async fn relations(client: &Client, ns: u32, qschema: &str, objects: &mut Vec<Obj>) -> Result<()> {
    let sql = format!(
        "SELECT c.oid, c.relname::text, c.relkind::text, pg_catalog.quote_ident(c.relname),
                CASE WHEN c.relkind IN ('v', 'm') THEN pg_catalog.pg_get_viewdef(c.oid, true) END,
                c.relispopulated,
                pg_catalog.format_type(s.seqtypid, NULL), s.seqstart, s.seqincrement, s.seqmin, s.seqmax,
                s.seqcache, s.seqcycle,
                (SELECT t.relname::text || chr(9) || a.attname::text
                 FROM pg_catalog.pg_depend d
                 JOIN pg_catalog.pg_class t ON t.oid = d.refobjid AND t.relnamespace = $1
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum = d.refobjsubid
                 WHERE d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid
                   AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.deptype = 'a'
                 LIMIT 1)
         FROM pg_catalog.pg_class c
         LEFT JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
         WHERE c.relnamespace = $1 AND c.relkind IN ('r', 'v', 'm', 'S') AND NOT c.relispartition
           AND {}
           AND NOT (c.relkind = 'S' AND EXISTS (SELECT 1 FROM pg_catalog.pg_depend d
                    WHERE d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'i'))
         ORDER BY c.relname",
        not_ext("pg_class", "c")
    );
    let rows = client.query(&sql, &[&ns]).await?;

    let table_oids: Vec<u32> =
        rows.iter().filter(|r| r.get::<_, String>(2) == "r").map(|r| r.get::<_, u32>(0)).collect();
    let view_oids: Vec<u32> =
        rows.iter().filter(|r| matches!(r.get::<_, String>(2).as_str(), "v" | "m")).map(|r| r.get::<_, u32>(0)).collect();
    let indexed: Vec<u32> = rows
        .iter()
        .filter(|r| matches!(r.get::<_, String>(2).as_str(), "r" | "m"))
        .map(|r| r.get::<_, u32>(0))
        .collect();

    let mut columns: HashMap<u32, Vec<Column>> = HashMap::new();
    for row in client
        .query(
            "SELECT a.attrelid, a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull,
                    pg_catalog.pg_get_expr(d.adbin, d.adrelid), a.attidentity::text, a.attgenerated::text,
                    CASE WHEN a.attcollation <> t.typcollation
                         THEN (SELECT pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(co.collname)
                               FROM pg_catalog.pg_collation co
                               JOIN pg_catalog.pg_namespace cn ON cn.oid = co.collnamespace
                               WHERE co.oid = a.attcollation)
                    END
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
             WHERE a.attrelid = ANY($1) AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attrelid, a.attnum",
            &[&table_oids],
        )
        .await?
    {
        columns.entry(row.get(0)).or_default().push(Column {
            name: row.get(1),
            type_name: row.get(2),
            not_null: row.get(3),
            default: row.get(4),
            identity: row.get(5),
            generated: row.get(6),
            collation: row.get(7),
        });
    }

    let mut outputs: HashMap<u32, Vec<String>> = HashMap::new();
    for row in client
        .query(
            "SELECT a.attrelid, pg_catalog.quote_ident(a.attname) || ' ' || pg_catalog.format_type(a.atttypid, a.atttypmod)
             FROM pg_catalog.pg_attribute a
             WHERE a.attrelid = ANY($1) AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attrelid, a.attnum",
            &[&view_oids],
        )
        .await?
    {
        outputs.entry(row.get(0)).or_default().push(row.get(1));
    }

    let mut constraints: HashMap<u32, Vec<Named>> = HashMap::new();
    // 非空約束從 18 起也在約束目錄，只取五種具名約束
    for row in client
        .query(
            "SELECT k.conrelid, k.conname::text, pg_catalog.pg_get_constraintdef(k.oid, true)
             FROM pg_catalog.pg_constraint k
             WHERE k.conrelid = ANY($1) AND k.contype IN ('p', 'u', 'c', 'f', 'x')
             ORDER BY k.conname",
            &[&table_oids],
        )
        .await?
    {
        constraints.entry(row.get(0)).or_default().push((row.get(1), row.get(2)));
    }

    let names: HashMap<u32, (String, String)> =
        rows.iter().map(|r| (r.get::<_, u32>(0), (r.get::<_, String>(1), r.get::<_, String>(3)))).collect();

    let mut indexes: HashMap<u32, Vec<Named>> = HashMap::new();
    for row in client
        .query(
            "SELECT i.indrelid, ic.relname::text, pg_catalog.pg_get_indexdef(i.indexrelid)
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
             WHERE i.indrelid = ANY($1)
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k
                               WHERE k.conindid = i.indexrelid AND k.conrelid = i.indrelid
                                 AND k.contype IN ('p', 'u', 'x'))
             ORDER BY ic.relname",
            &[&indexed],
        )
        .await?
    {
        let table: u32 = row.get(0);
        let (rel, qrel) = &names[&table];
        indexes.entry(table).or_default().push((row.get(1), unqualify_on(&row.get::<_, String>(2), qschema, qrel, rel)));
    }

    let mut triggers: HashMap<u32, Vec<Named>> = HashMap::new();
    for row in client
        .query(
            "SELECT t.tgrelid, t.tgname::text, pg_catalog.pg_get_triggerdef(t.oid, true)
             FROM pg_catalog.pg_trigger t
             WHERE t.tgrelid = ANY($1) AND NOT t.tgisinternal
             ORDER BY t.tgname",
            &[&table_oids],
        )
        .await?
    {
        let table: u32 = row.get(0);
        let (rel, qrel) = &names[&table];
        triggers.entry(table).or_default().push((row.get(1), unqualify_on(&row.get::<_, String>(2), qschema, qrel, rel)));
    }

    let mut deps: HashMap<u32, Vec<String>> = HashMap::new();
    for row in client
        .query(
            "SELECT DISTINCT r.ev_class, dc.relname::text
             FROM pg_catalog.pg_rewrite r
             JOIN pg_catalog.pg_depend d ON d.objid = r.oid AND d.classid = 'pg_catalog.pg_rewrite'::regclass
                                        AND d.refclassid = 'pg_catalog.pg_class'::regclass
             JOIN pg_catalog.pg_class dc ON dc.oid = d.refobjid
             WHERE r.ev_class = ANY($1) AND dc.oid <> r.ev_class AND dc.relnamespace = $2
               AND dc.relkind IN ('v', 'm')",
            &[&view_oids, &ns],
        )
        .await?
    {
        deps.entry(row.get(0)).or_default().push(row.get(1));
    }

    for row in &rows {
        let oid: u32 = row.get(0);
        let name: String = row.get(1);
        let kind: String = row.get(2);
        match kind.as_str() {
            "r" => {
                let table = Table {
                    columns: columns.remove(&oid).unwrap_or_default(),
                    constraints: constraints.remove(&oid).unwrap_or_default(),
                    indexes: indexes.remove(&oid).unwrap_or_default(),
                    triggers: triggers.remove(&oid).unwrap_or_default(),
                };
                objects.push(Obj {
                    kind: "table",
                    create: table_create(&name, &table),
                    drop: Stmt::gated(D_TABLE, format!("DROP TABLE {Q}{};", quote(&name))),
                    name,
                    cmp: String::new(),
                    table: Some(table),
                    deps: Vec::new(),
                    labels: Vec::new(),
                    outputs: Vec::new(),
                });
            }
            "v" | "m" => {
                let matview = kind == "m";
                let body = row.get::<_, String>(4);
                let body = body.trim_end().trim_end_matches(';').to_owned();
                let qn = format!("{Q}{}", quote(&name));
                let mut view_deps = deps.remove(&oid).unwrap_or_default();
                view_deps.sort();
                if matview {
                    let populated: bool = row.get(5);
                    let mut create = vec![Stmt::new(
                        P_VIEW,
                        format!("CREATE MATERIALIZED VIEW {qn} AS\n{body}\n{};", if populated { "WITH DATA" } else { "WITH NO DATA" }),
                    )];
                    let mut cmp = norm(&body);
                    for (_, def) in indexes.remove(&oid).unwrap_or_default() {
                        cmp.push_str(&format!("\n{}", norm(&def)));
                        create.push(Stmt::new(P_VIEW, format!("{def};")));
                    }
                    objects.push(Obj {
                        kind: "matview",
                        drop: Stmt::gated(D_VIEW, format!("DROP MATERIALIZED VIEW {qn};")),
                        name,
                        cmp,
                        create,
                        table: None,
                        deps: view_deps,
                        labels: Vec::new(),
                        outputs: Vec::new(),
                    });
                } else {
                    objects.push(Obj {
                        kind: "view",
                        create: vec![Stmt::new(P_VIEW, format!("CREATE OR REPLACE VIEW {qn} AS\n{body};"))],
                        drop: Stmt::gated(D_VIEW, format!("DROP VIEW {qn};")),
                        name,
                        cmp: norm(&body),
                        table: None,
                        deps: view_deps,
                        labels: Vec::new(),
                        outputs: outputs.remove(&oid).unwrap_or_default(),
                    });
                }
            }
            _ => {
                let qn = format!("{Q}{}", quote(&name));
                let mut sql = format!(
                    "CREATE SEQUENCE {qn} AS {} START WITH {} INCREMENT BY {} MINVALUE {} MAXVALUE {} CACHE {} {};",
                    row.get::<_, String>(6),
                    row.get::<_, i64>(7),
                    row.get::<_, i64>(8),
                    row.get::<_, i64>(9),
                    row.get::<_, i64>(10),
                    row.get::<_, i64>(11),
                    if row.get::<_, bool>(12) { "CYCLE" } else { "NO CYCLE" },
                );
                let cmp = sql.clone();
                let mut create = vec![Stmt::new(P_SEQUENCE, std::mem::take(&mut sql))];
                if let Some(owned) = row.get::<_, Option<String>>(13) {
                    if let Some((table, column)) = owned.split_once('\t') {
                        create.push(Stmt::new(
                            P_CONSTRAINT,
                            format!("ALTER SEQUENCE {qn} OWNED BY {Q}{}.{};", quote(table), quote(column)),
                        ));
                    }
                }
                objects.push(Obj {
                    kind: "sequence",
                    drop: Stmt::gated(D_SEQUENCE, format!("DROP SEQUENCE IF EXISTS {qn};")),
                    name,
                    cmp,
                    create,
                    table: None,
                    deps: Vec::new(),
                    labels: Vec::new(),
                    outputs: Vec::new(),
                });
            }
        }
    }
    Ok(())
}

async fn functions(client: &Client, ns: u32, qschema: &str, objects: &mut Vec<Obj>) -> Result<()> {
    let sql = format!(
        "SELECT p.proname::text, pg_catalog.oidvectortypes(p.proargtypes),
                pg_catalog.pg_get_function_identity_arguments(p.oid), pg_catalog.pg_get_functiondef(p.oid),
                p.prokind = 'p'
         FROM pg_catalog.pg_proc p
         WHERE p.pronamespace = $1 AND p.prokind IN ('f', 'p') AND {}
         ORDER BY p.proname, p.oid",
        not_ext("pg_proc", "p")
    );
    for row in client.query(&sql, &[&ns]).await? {
        let (proname, types, identity, def, procedure): (String, String, String, String, bool) =
            (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
        let what = if procedure { "PROCEDURE" } else { "FUNCTION" };
        let prefix = format!("CREATE OR REPLACE {what} {qschema}.");
        let def = match def.strip_prefix(&prefix) {
            Some(rest) => format!("CREATE OR REPLACE {what} {Q}{rest}"),
            None => def,
        };
        let def = def.trim_end().to_owned();
        objects.push(Obj {
            kind: "function",
            name: format!("{proname}({types})"),
            cmp: def.clone(),
            create: vec![Stmt::new(P_FUNCTION, format!("{def};"))],
            drop: Stmt::gated(D_FUNCTION, format!("DROP {what} {Q}{}({identity});", quote(&proname))),
            table: None,
            deps: Vec::new(),
            labels: Vec::new(),
            outputs: Vec::new(),
        });
    }
    Ok(())
}

async fn types(client: &Client, ns: u32, objects: &mut Vec<Obj>) -> Result<()> {
    let sql = format!(
        "SELECT t.oid, t.typname::text, t.typtype::text, t.typrelid
         FROM pg_catalog.pg_type t
         LEFT JOIN pg_catalog.pg_class rc ON rc.oid = t.typrelid
         WHERE t.typnamespace = $1 AND t.typtype IN ('e', 'c', 'r') AND (t.typtype <> 'c' OR rc.relkind = 'c')
           AND {}
         ORDER BY t.typname",
        not_ext("pg_type", "t")
    );
    for row in client.query(&sql, &[&ns]).await? {
        let (oid, name, typtype, relid): (u32, String, String, u32) = (row.get(0), row.get(1), row.get(2), row.get(3));
        let qn = format!("{Q}{}", quote(&name));
        let mut enum_labels = Vec::new();
        let body = match typtype.as_str() {
            "e" => {
                let labels = client
                    .query(
                        "SELECT e.enumlabel::text FROM pg_catalog.pg_enum e WHERE e.enumtypid = $1 ORDER BY e.enumsortorder",
                        &[&oid],
                    )
                    .await?;
                let labels: Vec<String> = labels.iter().map(|r| literal(r.get::<_, &str>(0))).collect();
                let body = format!("CREATE TYPE {qn} AS ENUM ({});", labels.join(", "));
                enum_labels = labels;
                body
            }
            "c" => {
                let attributes = client
                    .query(
                        "SELECT pg_catalog.quote_ident(a.attname) || ' ' || pg_catalog.format_type(a.atttypid, a.atttypmod)
                                || CASE WHEN a.attcollation <> 0 AND a.attcollation <> ty.typcollation
                                        THEN ' COLLATE ' || a.attcollation::pg_catalog.regcollation::text ELSE '' END
                         FROM pg_catalog.pg_attribute a
                         JOIN pg_catalog.pg_type ty ON ty.oid = a.atttypid
                         WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
                         ORDER BY a.attnum",
                        &[&relid],
                    )
                    .await?;
                let lines: Vec<String> = attributes.iter().map(|r| r.get::<_, String>(0)).collect();
                format!("CREATE TYPE {qn} AS ({});", lines.join(", "))
            }
            _ => {
                let subtype: String = client
                    .query_one(
                        "SELECT pg_catalog.format_type(r.rngsubtype, NULL) FROM pg_catalog.pg_range r WHERE r.rngtypid = $1",
                        &[&oid],
                    )
                    .await?
                    .get(0);
                format!("CREATE TYPE {qn} AS RANGE (SUBTYPE = {subtype});")
            }
        };
        objects.push(Obj {
            kind: "type",
            drop: Stmt::gated(D_TYPE, format!("DROP TYPE {qn};")),
            name,
            cmp: body.clone(),
            create: vec![Stmt::new(P_TYPE, body)],
            table: None,
            deps: Vec::new(),
            labels: enum_labels,
            outputs: Vec::new(),
        });
    }
    Ok(())
}

async fn domains(client: &Client, ns: u32, objects: &mut Vec<Obj>) -> Result<()> {
    let sql = format!(
        "SELECT t.oid, t.typname::text, pg_catalog.format_type(t.typbasetype, t.typtypmod),
                CASE WHEN t.typcollation <> 0
                          AND t.typcollation <> (SELECT b.typcollation FROM pg_catalog.pg_type b WHERE b.oid = t.typbasetype)
                     THEN t.typcollation::pg_catalog.regcollation::text END,
                t.typdefault, t.typnotnull
         FROM pg_catalog.pg_type t
         WHERE t.typnamespace = $1 AND t.typtype = 'd' AND {}
         ORDER BY t.typname",
        not_ext("pg_type", "t")
    );
    for row in client.query(&sql, &[&ns]).await? {
        let (oid, name): (u32, String) = (row.get(0), row.get(1));
        let qn = format!("{Q}{}", quote(&name));
        let mut sql = format!("CREATE DOMAIN {qn} AS {}", row.get::<_, String>(2));
        if let Some(collation) = row.get::<_, Option<String>>(3) {
            sql.push_str(&format!(" COLLATE {collation}"));
        }
        if let Some(default) = row.get::<_, Option<String>>(4) {
            sql.push_str(&format!(" DEFAULT {default}"));
        }
        if row.get::<_, bool>(5) {
            sql.push_str(" NOT NULL");
        }
        for check in client
            .query(
                "SELECT k.conname::text, pg_catalog.pg_get_constraintdef(k.oid, true)
                 FROM pg_catalog.pg_constraint k WHERE k.contypid = $1 AND k.contype = 'c' ORDER BY k.conname",
                &[&oid],
            )
            .await?
        {
            sql.push_str(&format!(" CONSTRAINT {} {}", quote(&check.get::<_, String>(0)), check.get::<_, String>(1)));
        }
        sql.push(';');
        objects.push(Obj {
            kind: "domain",
            drop: Stmt::gated(D_DOMAIN, format!("DROP DOMAIN {qn};")),
            name,
            cmp: norm(&sql),
            create: vec![Stmt::new(P_TYPE, sql)],
            table: None,
            deps: Vec::new(),
            labels: Vec::new(),
            outputs: Vec::new(),
        });
    }
    Ok(())
}

// ---------- 資料表語句 ----------

fn column_sql(c: &Column) -> String {
    let mut line = format!("{} {}", quote(&c.name), c.type_name);
    if let Some(collation) = &c.collation {
        line.push_str(&format!(" COLLATE {collation}"));
    }
    match (c.identity.as_str(), c.generated.as_str(), &c.default) {
        ("a", _, _) => line.push_str(" GENERATED ALWAYS AS IDENTITY"),
        ("d", _, _) => line.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
        (_, "s", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) STORED")),
        (_, "v", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) VIRTUAL")),
        (_, _, Some(expr)) => line.push_str(&format!(" DEFAULT {expr}")),
        _ => {}
    }
    if c.not_null {
        line.push_str(" NOT NULL");
    }
    line
}

fn add_constraint(qn: &str, name: &str, def: &str) -> Stmt {
    Stmt::new(P_CONSTRAINT, format!("ALTER TABLE {qn} ADD CONSTRAINT {} {def};", quote(name)))
}

fn add_trigger(def: &str) -> Stmt {
    Stmt::new(P_TRIGGER, format!("{def};"))
}

fn table_create(name: &str, table: &Table) -> Vec<Stmt> {
    let qn = format!("{Q}{}", quote(name));
    let columns: Vec<String> = table.columns.iter().map(|c| format!("    {}", column_sql(c))).collect();
    let head = if columns.is_empty() {
        format!("CREATE TABLE {qn} ();")
    } else {
        format!("CREATE TABLE {qn} (\n{}\n);", columns.join(",\n"))
    };
    let mut out = vec![Stmt::new(P_TABLE, head)];
    out.extend(table.constraints.iter().map(|(n, def)| add_constraint(&qn, n, def)));
    out.extend(table.indexes.iter().map(|(_, def)| Stmt::new(P_CONSTRAINT, format!("{def};"))));
    out.extend(table.triggers.iter().map(|(_, def)| add_trigger(def)));
    out
}

fn identity_clause(identity: &str) -> &'static str {
    if identity == "a" { "ALWAYS" } else { "BY DEFAULT" }
}

fn column_diff(qn: &str, s: &Column, t: &Column) -> Vec<Stmt> {
    let qc = quote(&s.name);
    let generated = !s.generated.is_empty();
    if s.generated != t.generated || (generated && norm(s.default.as_deref().unwrap_or("")) != norm(t.default.as_deref().unwrap_or(""))) {
        return vec![
            Stmt::gated(P_TABLE, format!("ALTER TABLE {qn} DROP COLUMN {qc};")),
            Stmt::gated(P_TABLE, format!("ALTER TABLE {qn} ADD COLUMN {};", column_sql(s))),
        ];
    }
    let at = format!("ALTER TABLE {qn} ALTER COLUMN {qc}");
    let mut out = Vec::new();
    let mut target_default = t.default.clone();
    if !t.identity.is_empty() && s.identity.is_empty() {
        out.push(format!("{at} DROP IDENTITY;"));
    }
    let type_changed = s.type_name != t.type_name || s.collation != t.collation;
    if !generated && target_default.is_some() && (type_changed || !s.identity.is_empty()) {
        out.push(format!("{at} DROP DEFAULT;"));
        target_default = None;
    }
    if type_changed {
        // 省略 COLLATE 時使用新型別的預設定序
        let collate = s.collation.as_deref().map(|c| format!(" COLLATE {c}")).unwrap_or_default();
        let using = if generated { String::new() } else { format!(" USING {qc}::{}", s.type_name) };
        out.push(format!("{at} TYPE {}{collate}{using};", s.type_name));
    }
    if s.not_null != t.not_null {
        out.push(format!("{at} {} NOT NULL;", if s.not_null { "SET" } else { "DROP" }));
    }
    if !s.identity.is_empty() && s.identity != t.identity {
        if t.identity.is_empty() {
            out.push(format!("{at} ADD GENERATED {} AS IDENTITY;", identity_clause(&s.identity)));
        } else {
            out.push(format!("{at} SET GENERATED {};", identity_clause(&s.identity)));
        }
    }
    if !generated && s.identity.is_empty() {
        match (&s.default, &target_default) {
            (Some(d), td) if td.as_ref().map(|x| norm(x)) != Some(norm(d)) => out.push(format!("{at} SET DEFAULT {d};")),
            (None, Some(_)) => out.push(format!("{at} DROP DEFAULT;")),
            _ => {}
        }
    }
    out.into_iter().map(|sql| Stmt::new(P_TABLE, sql)).collect()
}

fn named_diff(
    s: &[Named],
    t: &[Named],
    add: &dyn Fn(&str, &str) -> Stmt,
    drop: &dyn Fn(&str) -> String,
    phase: u8,
    drop_phase: u8,
) -> Vec<Stmt> {
    let mut out = Vec::new();
    for (name, def) in s {
        match t.iter().find(|(n, _)| n == name) {
            None => out.push(add(name, def)),
            Some((_, other)) if norm(other) != norm(def) => {
                out.push(Stmt::new(phase, drop(name)));
                out.push(add(name, def));
            }
            _ => {}
        }
    }
    for (name, _) in t {
        if !s.iter().any(|(n, _)| n == name) {
            out.push(Stmt::gated(drop_phase, drop(name)));
        }
    }
    out
}

fn table_diff(name: &str, s: &Table, t: &Table) -> Vec<Stmt> {
    let qn = format!("{Q}{}", quote(name));
    let mut out = Vec::new();
    for sc in &s.columns {
        match t.columns.iter().find(|c| c.name == sc.name) {
            None => out.push(Stmt::new(P_TABLE, format!("ALTER TABLE {qn} ADD COLUMN {};", column_sql(sc)))),
            Some(tc) => out.extend(column_diff(&qn, sc, tc)),
        }
    }
    for tc in &t.columns {
        if !s.columns.iter().any(|c| c.name == tc.name) {
            out.push(Stmt::gated(D_COLUMN, format!("ALTER TABLE {qn} DROP COLUMN {};", quote(&tc.name))));
        }
    }
    out.extend(named_diff(
        &s.constraints,
        &t.constraints,
        &|n, def| add_constraint(&qn, n, def),
        &|n| format!("ALTER TABLE {qn} DROP CONSTRAINT {};", quote(n)),
        P_CONSTRAINT,
        D_CONSTRAINT,
    ));
    out.extend(named_diff(
        &s.indexes,
        &t.indexes,
        &|_, def| Stmt::new(P_CONSTRAINT, format!("{def};")),
        &|n| format!("DROP INDEX {Q}{};", quote(n)),
        P_CONSTRAINT,
        D_INDEX,
    ));
    out.extend(named_diff(
        &s.triggers,
        &t.triggers,
        &|_, def| add_trigger(def),
        &|n| format!("DROP TRIGGER {} ON {qn};", quote(n)),
        P_TRIGGER,
        D_TRIGGER,
    ));
    out
}

// ---------- 比較與腳本 ----------

fn diff_obj(s: &Obj, t: &Obj) -> Vec<Stmt> {
    if let (Some(st), Some(tt)) = (&s.table, &t.table) {
        return table_diff(&s.name, st, tt);
    }
    if s.cmp == t.cmp {
        return Vec::new();
    }
    if let Some(adds) = enum_adds(&s.name, &s.labels, &t.labels) {
        return adds;
    }
    match s.kind {
        // 函式與輸出欄位只在尾端增加的檢視直接取代
        "function" => s.create.clone(),
        "view" if s.outputs.starts_with(&t.outputs) => s.create.clone(),
        // 其他種類與輸出欄位改變的檢視先刪再建
        _ => {
            let mut drop = t.drop.clone();
            drop.phase = s.create.first().map_or(drop.phase, |c| c.phase);
            let mut out = vec![drop];
            out.extend(s.create.iter().cloned().map(|mut c| {
                c.gated = true;
                c
            }));
            out
        }
    }
}

/// 目標的列舉值依序都在來源裡時，只補上缺少的值
fn enum_adds(name: &str, source: &[String], target: &[String]) -> Option<Vec<Stmt>> {
    if source.is_empty() || target.is_empty() {
        return None;
    }
    let kept: Vec<&String> = source.iter().filter(|l| target.contains(l)).collect();
    if kept.len() != target.len() || kept.iter().zip(target).any(|(a, b)| *a != b) {
        return None;
    }
    let qn = format!("{Q}{}", quote(name));
    let mut out = Vec::new();
    for (i, label) in source.iter().enumerate() {
        if target.contains(label) {
            continue;
        }
        let place = match i {
            0 => format!(" BEFORE {}", target[0]),
            _ => format!(" AFTER {}", source[i - 1]),
        };
        out.push(Stmt::new(P_TYPE, format!("ALTER TYPE {qn} ADD VALUE {label}{place};")));
    }
    Some(out)
}

/// 依賴在前的順序；有環時剩下的照名稱排
fn topo(objects: &[&Obj]) -> HashMap<String, usize> {
    let names: HashSet<&str> = objects.iter().map(|o| o.name.as_str()).collect();
    let mut remaining: Vec<&Obj> = objects.to_vec();
    remaining.sort_by(|a, b| a.name.cmp(&b.name));
    let mut order = HashMap::new();
    while !remaining.is_empty() {
        let ready: Vec<usize> = remaining
            .iter()
            .enumerate()
            .filter(|(_, o)| o.deps.iter().all(|d| !names.contains(d.as_str()) || order.contains_key(d)))
            .map(|(i, _)| i)
            .collect();
        let pick = ready.first().copied().unwrap_or(0);
        let obj = remaining.remove(pick);
        order.insert(obj.name.clone(), order.len());
    }
    order
}

fn comment_text(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn comment_out(sql: &str) -> String {
    sql.lines().map(|l| format!("-- {l}")).collect::<Vec<_>>().join("\n")
}

/// 比較兩邊的快照，產生差異清單與同步腳本
pub fn compare(source: &Snapshot, target: &Snapshot, include_drops: bool) -> CompareResult {
    let index = |snap: &'_ Snapshot| -> BTreeMap<(u8, String), usize> {
        snap.objects.iter().enumerate().map(|(i, o)| ((kind_rank(o.kind), o.name.clone()), i)).collect()
    };
    let (smap, tmap) = (index(source), index(target));
    let keys: std::collections::BTreeSet<&(u8, String)> = smap.keys().chain(tmap.keys()).collect();

    let source_views: Vec<&Obj> = source.objects.iter().filter(|o| matches!(o.kind, "view" | "matview")).collect();
    let target_views: Vec<&Obj> = target.objects.iter().filter(|o| matches!(o.kind, "view" | "matview")).collect();
    let (source_order, target_order) = (topo(&source_views), topo(&target_views));

    let mut items = Vec::new();
    let mut summary = CompareSummary::default();
    // (項目序號, 排序鍵, 語句)
    let mut all: Vec<(usize, usize, Stmt)> = Vec::new();

    for key in keys {
        let (s, t) = (smap.get(key).map(|&i| &source.objects[i]), tmap.get(key).map(|&i| &target.objects[i]));
        let (status, stmts) = match (s, t) {
            (Some(s), None) => ("only_source", s.create.clone()),
            (None, Some(t)) => ("only_target", vec![t.drop.clone()]),
            (Some(s), Some(t)) => {
                let stmts = diff_obj(s, t);
                (if stmts.is_empty() { "same" } else { "different" }, stmts)
            }
            (None, None) => continue,
        };
        match status {
            "only_source" => summary.only_source += 1,
            "only_target" => summary.only_target += 1,
            "different" => summary.different += 1,
            _ => summary.same += 1,
        }
        let obj = s.or(t).expect("至少一邊存在");
        let n = items.len();
        for stmt in &stmts {
            let rank = match (stmt.phase, obj.kind) {
                (P_VIEW, "view" | "matview") => source_order.get(&obj.name).copied().unwrap_or(0),
                (D_VIEW, _) => target_order.len() - target_order.get(&obj.name).copied().unwrap_or(0),
                _ => 0,
            };
            all.push((n, rank, stmt.clone()));
        }
        items.push(CompareItem {
            kind: obj.kind.to_owned(),
            name: obj.name.clone(),
            status: status.to_owned(),
            source_sql: s.map(|o| join_sql(&o.create, &source.schema)),
            target_sql: t.map(|o| join_sql(&o.create, &target.schema)),
            statements: stmts
                .iter()
                .map(|x| {
                    let sql = render(&x.sql, &target.schema);
                    if x.gated && !include_drops { comment_out(&sql) } else { sql }
                })
                .collect(),
            destructive: stmts.iter().any(|x| x.gated),
        });
    }

    all.sort_by_key(|(_, rank, stmt)| (stmt.phase, *rank));

    let mut script = format!(
        "-- pgMote 結構同步腳本\n-- 來源 schema：{}\n-- 目標 schema：{}\n-- 只產生腳本，請檢查後自行執行\n",
        comment_text(&source.schema),
        comment_text(&target.schema)
    );
    if !include_drops {
        script.push_str("-- 以 -- 開頭的語句會刪除物件或欄位；勾選「包含刪除語句」才會輸出成可執行的語句\n");
    }
    script.push_str(&format!(
        "BEGIN;\nSET LOCAL search_path = {}, pg_catalog;\nSET LOCAL check_function_bodies = off;\n",
        quote(&target.schema)
    ));
    let mut last = usize::MAX;
    for (n, _, stmt) in &all {
        if *n != last {
            let item = &items[*n];
            script.push_str(&format!("\n-- {} {} ({})\n", item.kind, comment_text(&item.name), item.status));
            last = *n;
        }
        let sql = render(&stmt.sql, &target.schema);
        if stmt.gated && !include_drops {
            script.push_str(&comment_out(&sql));
        } else {
            script.push_str(&sql);
        }
        script.push('\n');
    }
    script.push_str("\nCOMMIT;\n");

    let diagram = build_diagram(source, target, &items);
    CompareResult { items, summary, script, diagram }
}

/// 去掉識別字的雙引號並還原內部的雙引號
fn unquote_ident(text: &str) -> String {
    let t = text.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].replace("\"\"", "\"")
    } else {
        t.to_owned()
    }
}

/// 讀出一個可能加引號的識別字，回傳（識別字，是否帶 schema 前綴，剩餘文字）
fn read_ident(text: &str) -> (String, bool, &str) {
    let mut out = String::new();
    let mut qualified = false;
    let mut rest = text;
    loop {
        let mut chars = rest.char_indices();
        match chars.next() {
            Some((_, '"')) => {
                let body = &rest[1..];
                let mut i = 0;
                let bytes = body.as_bytes();
                let mut part = String::new();
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        if bytes.get(i + 1) == Some(&b'"') {
                            part.push('"');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    let ch = body[i..].chars().next().expect("有字元");
                    part.push(ch);
                    i += ch.len_utf8();
                }
                out = part;
                rest = &body[(i + 1).min(body.len())..];
            }
            Some(_) => {
                let end = rest.find(|c: char| c == '.' || c == '(' || c.is_whitespace()).unwrap_or(rest.len());
                out = rest[..end].to_owned();
                rest = &rest[end..];
            }
            None => break,
        }
        if let Some(r) = rest.strip_prefix('.') {
            qualified = true;
            rest = r;
        } else {
            break;
        }
    }
    (out, qualified, rest)
}

/// 外鍵定義裡被參照的表；帶 schema 前綴（其他 schema）時回傳 None
fn fk_target(def: &str) -> Option<String> {
    let at = def.find(" REFERENCES ")?;
    let (name, qualified, _) = read_ident(def[at + " REFERENCES ".len()..].trim_start());
    if qualified || name.is_empty() { None } else { Some(name) }
}

/// 主鍵約束定義裡的欄位名稱
fn pk_columns(table: &Table) -> Vec<String> {
    let Some((_, def)) = table.constraints.iter().find(|(_, d)| d.starts_with("PRIMARY KEY")) else {
        return Vec::new();
    };
    let (Some(open), Some(close)) = (def.find('('), def.find(')')) else { return Vec::new() };
    def[open + 1..close].split(',').map(unquote_ident).collect()
}

fn build_diagram(source: &Snapshot, target: &Snapshot, items: &[CompareItem]) -> CompareDiagram {
    let status_of: HashMap<&str, &str> =
        items.iter().filter(|i| i.kind == "table").map(|i| (i.name.as_str(), i.status.as_str())).collect();
    let tables_of = |snap: &'_ Snapshot| -> BTreeMap<String, Table> {
        snap.objects
            .iter()
            .filter(|o| o.kind == "table")
            .filter_map(|o| o.table.clone().map(|t| (o.name.clone(), t)))
            .collect()
    };
    let (st, tt) = (tables_of(source), tables_of(target));
    let names: std::collections::BTreeSet<&String> = st.keys().chain(tt.keys()).collect();

    let mut tables = Vec::new();
    let mut relations = Vec::new();
    for name in names {
        let (s, t) = (st.get(name), tt.get(name));
        let mut columns = Vec::new();
        let spk = s.map(pk_columns).unwrap_or_default();
        let tpk = t.map(pk_columns).unwrap_or_default();
        if let Some(s) = s {
            for c in &s.columns {
                let status = match t.and_then(|t| t.columns.iter().find(|x| x.name == c.name)) {
                    None => "only_source",
                    Some(o) if o.type_name != c.type_name || o.not_null != c.not_null || o.default != c.default => "different",
                    Some(_) => "same",
                };
                columns.push(CompareColumn {
                    name: c.name.clone(),
                    type_name: c.type_name.clone(),
                    status: status.to_owned(),
                    pk: spk.contains(&c.name),
                });
            }
        }
        if let Some(t) = t {
            for c in &t.columns {
                if s.is_some_and(|s| s.columns.iter().any(|x| x.name == c.name)) {
                    continue;
                }
                columns.push(CompareColumn {
                    name: c.name.clone(),
                    type_name: c.type_name.clone(),
                    status: "only_target".to_owned(),
                    pk: tpk.contains(&c.name),
                });
            }
        }
        tables.push(CompareTable {
            name: name.clone(),
            status: status_of.get(name.as_str()).copied().unwrap_or("same").to_owned(),
            columns,
        });

        let fks = |t: Option<&Table>| -> Vec<(String, String)> {
            t.map(|t| t.constraints.iter().filter(|(_, d)| d.starts_with("FOREIGN KEY")).cloned().collect()).unwrap_or_default()
        };
        let (sf, tf) = (fks(s), fks(t));
        for (cname, def) in &sf {
            let Some(to) = fk_target(def) else { continue };
            let status = match tf.iter().find(|(n, _)| n == cname) {
                None => "only_source",
                Some((_, d)) if norm(d) != norm(def) => "different",
                Some(_) => "same",
            };
            relations.push(CompareRelation { name: cname.clone(), from: name.clone(), to, status: status.to_owned() });
        }
        for (cname, def) in &tf {
            if sf.iter().any(|(n, _)| n == cname) {
                continue;
            }
            let Some(to) = fk_target(def) else { continue };
            relations.push(CompareRelation { name: cname.clone(), from: name.clone(), to, status: "only_target".to_owned() });
        }
    }
    CompareDiagram { tables, relations }
}

