//! 結構類物件：清單與 SQL 定義

use pgmote_shared::{Definition, ObjectItem};
use tokio_postgres::{Client, Error, Row};

use crate::{
    catalog::Kind,
    ident::{literal, quote},
};

/// 清單種類與它的上層
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// schema 層，參數為 schema oid
    InSchema(Kind),
    /// 資料表層，參數為資料表 oid
    Constraint,
    Rule,
    Partition,
    /// 資料庫與叢集層
    Extension,
    AvailableExtension,
    Cast,
    Tablespace,
    /// schema 層的函式，依種類分組
    Function(FunctionGroup),
    /// 資料表層
    Trigger,
    /// 資料庫層
    EventTrigger,
    Language,
    /// 資料表層
    Policy,
    /// 資料庫層
    Publication,
    Subscription,
    /// 資料庫層
    Fdw,
    ForeignServer,
    /// 外部伺服器層
    UserMapping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionGroup {
    Plain,
    Procedure,
    Trigger,
}

impl ListKind {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "sequence" => Self::InSchema(Kind::Sequence),
            "type" => Self::InSchema(Kind::Type),
            "domain" => Self::InSchema(Kind::Domain),
            "matview" => Self::InSchema(Kind::MatView),
            "collation" => Self::InSchema(Kind::Collation),
            "statistics" => Self::InSchema(Kind::Statistics),
            "constraint" => Self::Constraint,
            "rule" => Self::Rule,
            "partition" => Self::Partition,
            "extension" => Self::Extension,
            "available_extension" => Self::AvailableExtension,
            "cast" => Self::Cast,
            "tablespace" => Self::Tablespace,
            "function" => Self::Function(FunctionGroup::Plain),
            "procedure" => Self::Function(FunctionGroup::Procedure),
            "trigger_function" => Self::Function(FunctionGroup::Trigger),
            "trigger" => Self::Trigger,
            "event_trigger" => Self::EventTrigger,
            "language" => Self::Language,
            "policy" => Self::Policy,
            "publication" => Self::Publication,
            "subscription" => Self::Subscription,
            "fdw" => Self::Fdw,
            "foreign_server" => Self::ForeignServer,
            "foreign_table" => Self::InSchema(Kind::ForeignTable),
            "user_mapping" => Self::UserMapping,
            "ts_config" => Self::InSchema(Kind::TsConfig),
            "ts_dictionary" => Self::InSchema(Kind::TsDictionary),
            "ts_parser" => Self::InSchema(Kind::TsParser),
            "ts_template" => Self::InSchema(Kind::TsTemplate),
            "aggregate" => Self::InSchema(Kind::Aggregate),
            "operator" => Self::InSchema(Kind::Operator),
            _ => return None,
        })
    }

    pub fn needs_parent(self) -> bool {
        matches!(
            self,
            Self::InSchema(_)
                | Self::Constraint
                | Self::Rule
                | Self::Partition
                | Self::Function(_)
                | Self::Trigger
                | Self::Policy
        )
    }
}

/// 每列依序為 oid、名稱、擁有者、補充說明，資料表另有估計列數
fn items(rows: &[Row], kind: &str) -> Vec<ObjectItem> {
    rows.iter()
        .map(|row| ObjectItem {
            oid: row.get(0),
            kind: kind.to_owned(),
            name: row.get(1),
            owner: row.get(2),
            signature: None,
            estimated_rows: if row.len() > 4 { row.get(4) } else { None },
            note: row.get(3),
        })
        .collect()
}

pub async fn list(client: &Client, kind: ListKind, parent: u32) -> Result<Vec<ObjectItem>, Error> {
    let (sql, item_kind): (&str, &str) = match kind {
        ListKind::InSchema(Kind::Sequence) => (
            "SELECT c.oid, c.relname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    pg_catalog.format_type(s.seqtypid, NULL)
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
             WHERE c.relnamespace = $1 AND c.relkind = 'S'
             ORDER BY 2",
            "sequence",
        ),
        ListKind::InSchema(Kind::MatView) => (
            "SELECT c.oid, c.relname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE WHEN NOT c.relispopulated THEN '未填入資料' END,
                    CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::int8 END
             FROM pg_catalog.pg_class c
             WHERE c.relnamespace = $1 AND c.relkind = 'm'
             ORDER BY 2",
            "matview",
        ),
        ListKind::InSchema(Kind::Type) => (
            "SELECT t.oid, t.typname::text, pg_catalog.pg_get_userbyid(t.typowner)::text,
                    CASE WHEN NOT t.typisdefined THEN '殼' WHEN t.typtype = 'e' THEN '列舉' WHEN t.typtype = 'c' THEN '複合'
                         WHEN t.typtype = 'r' THEN '範圍' ELSE '基本' END
             FROM pg_catalog.pg_type t
             LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
             WHERE t.typnamespace = $1 AND (t.typrelid = 0 OR c.relkind = 'c')
               AND (t.typtype IN ('e', 'c', 'r') OR NOT t.typisdefined
                    OR (t.typtype = 'b' AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type y WHERE y.typarray = t.oid)))
             ORDER BY 2",
            "type",
        ),
        ListKind::InSchema(Kind::Domain) => (
            "SELECT t.oid, t.typname::text, pg_catalog.pg_get_userbyid(t.typowner)::text,
                    pg_catalog.format_type(t.typbasetype, t.typtypmod)
             FROM pg_catalog.pg_type t
             WHERE t.typnamespace = $1 AND t.typtype = 'd'
             ORDER BY 2",
            "domain",
        ),
        ListKind::InSchema(Kind::Collation) => (
            "SELECT c.oid, c.collname::text, pg_catalog.pg_get_userbyid(c.collowner)::text,
                    CASE c.collprovider WHEN 'i' THEN 'icu' WHEN 'c' THEN 'libc' WHEN 'b' THEN 'builtin'
                         ELSE '預設' END
             FROM pg_catalog.pg_collation c
             WHERE c.collnamespace = $1
             ORDER BY 2",
            "collation",
        ),
        ListKind::InSchema(Kind::ForeignTable) => (
            "SELECT c.oid, c.relname::text, pg_catalog.pg_get_userbyid(c.relowner)::text, s.srvname::text
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_foreign_table f ON f.ftrelid = c.oid
             JOIN pg_catalog.pg_foreign_server s ON s.oid = f.ftserver
             WHERE c.relnamespace = $1 AND c.relkind = 'f'
             ORDER BY 2",
            "foreign_table",
        ),
        ListKind::InSchema(Kind::TsConfig) => (
            "SELECT x.oid, x.cfgname::text, pg_catalog.pg_get_userbyid(x.cfgowner)::text, p.prsname::text
             FROM pg_catalog.pg_ts_config x
             JOIN pg_catalog.pg_ts_parser p ON p.oid = x.cfgparser
             WHERE x.cfgnamespace = $1
             ORDER BY 2",
            "ts_config",
        ),
        ListKind::InSchema(Kind::TsDictionary) => (
            "SELECT x.oid, x.dictname::text, pg_catalog.pg_get_userbyid(x.dictowner)::text, t.tmplname::text
             FROM pg_catalog.pg_ts_dict x
             JOIN pg_catalog.pg_ts_template t ON t.oid = x.dicttemplate
             WHERE x.dictnamespace = $1
             ORDER BY 2",
            "ts_dictionary",
        ),
        ListKind::InSchema(Kind::TsParser) => (
            "SELECT x.oid, x.prsname::text, ''::text, NULL::text
             FROM pg_catalog.pg_ts_parser x
             WHERE x.prsnamespace = $1
             ORDER BY 2",
            "ts_parser",
        ),
        ListKind::InSchema(Kind::TsTemplate) => (
            "SELECT x.oid, x.tmplname::text, ''::text, NULL::text
             FROM pg_catalog.pg_ts_template x
             WHERE x.tmplnamespace = $1
             ORDER BY 2",
            "ts_template",
        ),
        ListKind::InSchema(Kind::Aggregate) => (
            "SELECT p.oid, p.proname::text, pg_catalog.pg_get_userbyid(p.proowner)::text,
                    '(' || COALESCE(NULLIF(pg_catalog.pg_get_function_identity_arguments(p.oid), ''), '*') || ')'
             FROM pg_catalog.pg_proc p
             WHERE p.pronamespace = $1 AND p.prokind = 'a'
             ORDER BY 2, 4",
            "aggregate",
        ),
        ListKind::InSchema(Kind::Operator) => (
            "SELECT o.oid, o.oprname::text, pg_catalog.pg_get_userbyid(o.oprowner)::text,
                    '(' || CASE WHEN o.oprleft = 0 THEN '' ELSE pg_catalog.format_type(o.oprleft, NULL) || ', ' END
                        || pg_catalog.format_type(o.oprright, NULL) || ')'
             FROM pg_catalog.pg_operator o
             WHERE o.oprnamespace = $1 AND o.oprcode <> 0
             ORDER BY 2, 4",
            "operator",
        ),
        ListKind::InSchema(_) => (
            "SELECT s.oid, s.stxname::text, pg_catalog.pg_get_userbyid(s.stxowner)::text,
                    s.stxrelid::pg_catalog.regclass::text
             FROM pg_catalog.pg_statistic_ext s
             WHERE s.stxnamespace = $1
             ORDER BY 2",
            "statistics",
        ),
        ListKind::Constraint => (
            "SELECT k.oid, k.conname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE k.contype WHEN 'c' THEN '檢查' WHEN 'f' THEN '外鍵' WHEN 'p' THEN '主鍵' WHEN 'u' THEN '唯一'
                         WHEN 'x' THEN '排除' WHEN 'n' THEN '非空' ELSE '觸發' END
                    || CASE WHEN k.convalidated THEN '' ELSE ' · 未驗證' END
             FROM pg_catalog.pg_constraint k
             JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
             WHERE k.conrelid = $1
             ORDER BY 2",
            "constraint",
        ),
        ListKind::Rule => (
            "SELECT r.oid, r.rulename::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE r.ev_type WHEN '1' THEN 'SELECT' WHEN '2' THEN 'UPDATE' WHEN '3' THEN 'INSERT' ELSE 'DELETE' END
                    || CASE WHEN r.is_instead THEN ' · INSTEAD' ELSE '' END
             FROM pg_catalog.pg_rewrite r
             JOIN pg_catalog.pg_class c ON c.oid = r.ev_class
             WHERE r.ev_class = $1 AND r.rulename <> '_RETURN'
             ORDER BY 2",
            "rule",
        ),
        ListKind::Partition => (
            "SELECT c.oid,
                    CASE WHEN c.relnamespace = p.relnamespace THEN c.relname::text
                         ELSE n.nspname || '.' || c.relname END,
                    pg_catalog.pg_get_userbyid(c.relowner)::text,
                    pg_catalog.pg_get_expr(c.relpartbound, c.oid)
                    || CASE WHEN c.relkind = 'p' THEN ' · 分割表' ELSE '' END,
                    CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::int8 END
             FROM pg_catalog.pg_inherits i
             JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
             JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE i.inhparent = $1 AND c.relispartition
             ORDER BY 2",
            "table",
        ),
        ListKind::Extension => (
            "SELECT e.oid, e.extname::text, pg_catalog.pg_get_userbyid(e.extowner)::text,
                    e.extversion || ' · ' || n.nspname
             FROM pg_catalog.pg_extension e
             JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "extension",
        ),
        ListKind::AvailableExtension => (
            "SELECT 0::oid, a.name::text, ''::text, a.default_version || COALESCE(' · ' || a.comment, '')
             FROM pg_catalog.pg_available_extensions a
             WHERE a.installed_version IS NULL AND $1::oid IS NOT NULL
             ORDER BY 2",
            "available_extension",
        ),
        ListKind::Cast => (
            "SELECT c.oid,
                    pg_catalog.format_type(c.castsource, NULL) || ' → ' || pg_catalog.format_type(c.casttarget, NULL),
                    ''::text,
                    CASE c.castcontext WHEN 'e' THEN '明確' WHEN 'a' THEN '指派' ELSE '隱含' END
             FROM pg_catalog.pg_cast c
             WHERE c.oid >= 16384 AND $1::oid IS NOT NULL
             ORDER BY 2",
            "cast",
        ),
        ListKind::Tablespace => (
            "SELECT t.oid, t.spcname::text, pg_catalog.pg_get_userbyid(t.spcowner)::text,
                    COALESCE(NULLIF(pg_catalog.pg_tablespace_location(t.oid), ''), '內建')
             FROM pg_catalog.pg_tablespace t
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "tablespace",
        ),
        ListKind::Function(group) => (
            match group {
                FunctionGroup::Plain => {
                    "SELECT p.oid, p.proname::text, pg_catalog.pg_get_userbyid(p.proowner)::text,
                            '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')'
                     FROM pg_catalog.pg_proc p
                     WHERE p.pronamespace = $1 AND p.prokind IN ('f', 'w')
                       AND p.prorettype NOT IN ('pg_catalog.trigger'::regtype, 'pg_catalog.event_trigger'::regtype)
                     ORDER BY 2, 4"
                }
                FunctionGroup::Procedure => {
                    "SELECT p.oid, p.proname::text, pg_catalog.pg_get_userbyid(p.proowner)::text,
                            '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')'
                     FROM pg_catalog.pg_proc p
                     WHERE p.pronamespace = $1 AND p.prokind = 'p'
                     ORDER BY 2, 4"
                }
                FunctionGroup::Trigger => {
                    "SELECT p.oid, p.proname::text, pg_catalog.pg_get_userbyid(p.proowner)::text,
                            CASE WHEN p.prorettype = 'pg_catalog.event_trigger'::regtype THEN '事件觸發用' ELSE '資料表觸發用' END
                     FROM pg_catalog.pg_proc p
                     WHERE p.pronamespace = $1 AND p.prokind = 'f'
                       AND p.prorettype IN ('pg_catalog.trigger'::regtype, 'pg_catalog.event_trigger'::regtype)
                     ORDER BY 2"
                }
            },
            "function",
        ),
        ListKind::Trigger => (
            "SELECT t.oid, t.tgname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE WHEN t.tgtype & 2 = 2 THEN 'BEFORE' WHEN t.tgtype & 64 = 64 THEN 'INSTEAD OF' ELSE 'AFTER' END
                    || CASE WHEN t.tgtype & 1 = 1 THEN ' · 每列' ELSE ' · 每語句' END
                    || CASE t.tgenabled WHEN 'D' THEN ' · 已停用' ELSE '' END
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             WHERE t.tgrelid = $1 AND NOT t.tgisinternal
             ORDER BY 2",
            "trigger",
        ),
        ListKind::EventTrigger => (
            "SELECT e.oid, e.evtname::text, pg_catalog.pg_get_userbyid(e.evtowner)::text,
                    e.evtevent || CASE e.evtenabled WHEN 'D' THEN ' · 已停用' ELSE '' END
             FROM pg_catalog.pg_event_trigger e
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "event_trigger",
        ),
        ListKind::Language => (
            "SELECT l.oid, l.lanname::text, pg_catalog.pg_get_userbyid(l.lanowner)::text,
                    CASE WHEN NOT l.lanispl THEN '內建' WHEN l.lanpltrusted THEN '可信任' ELSE '不可信任' END
             FROM pg_catalog.pg_language l
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "language",
        ),
        ListKind::Policy => (
            "SELECT p.oid, p.polname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE'
                         WHEN 'd' THEN 'DELETE' ELSE 'ALL' END
                    || CASE WHEN p.polpermissive THEN '' ELSE ' · 限制型' END
                    || CASE WHEN c.relrowsecurity THEN '' ELSE ' · 資料表未開啟列層級安全' END
             FROM pg_catalog.pg_policy p
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
             WHERE p.polrelid = $1
             ORDER BY 2",
            "policy",
        ),
        ListKind::Publication => (
            "SELECT p.oid, p.pubname::text, pg_catalog.pg_get_userbyid(p.pubowner)::text,
                    CASE WHEN p.puballtables THEN '全部資料表'
                         ELSE (SELECT pg_catalog.count(*) FROM pg_catalog.pg_publication_rel r WHERE r.prpubid = p.oid)
                              || ' 張資料表' END
             FROM pg_catalog.pg_publication p
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "publication",
        ),
        ListKind::Subscription => (
            "SELECT s.oid, s.subname::text, pg_catalog.pg_get_userbyid(s.subowner)::text,
                    pg_catalog.array_to_string(s.subpublications, ', ')
                    || CASE WHEN s.subenabled THEN '' ELSE ' · 已停用' END
             FROM pg_catalog.pg_subscription s
             WHERE s.subdbid = (SELECT d.oid FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database())
               AND $1::oid IS NOT NULL
             ORDER BY 2",
            "subscription",
        ),
        ListKind::Fdw => (
            "SELECT w.oid, w.fdwname::text, pg_catalog.pg_get_userbyid(w.fdwowner)::text,
                    (SELECT pg_catalog.count(*) FROM pg_catalog.pg_foreign_server s WHERE s.srvfdw = w.oid) || ' 台伺服器'
             FROM pg_catalog.pg_foreign_data_wrapper w
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "fdw",
        ),
        ListKind::ForeignServer => (
            "SELECT s.oid, s.srvname::text, pg_catalog.pg_get_userbyid(s.srvowner)::text, w.fdwname::text
             FROM pg_catalog.pg_foreign_server s
             JOIN pg_catalog.pg_foreign_data_wrapper w ON w.oid = s.srvfdw
             WHERE $1::oid IS NOT NULL
             ORDER BY 2",
            "foreign_server",
        ),
        ListKind::UserMapping => (
            "SELECT u.umid, CASE WHEN u.umuser = 0 THEN 'PUBLIC' ELSE u.usename::text END, ''::text, NULL::text
             FROM pg_catalog.pg_user_mappings u
             WHERE u.srvid = $1
             ORDER BY 2",
            "user_mapping",
        ),
    };
    let rows = client.query(sql, &[&parent]).await?;
    Ok(items(&rows, item_kind))
}

fn definition(kind: Kind, oid: u32, qualified_name: String, sql: String) -> Definition {
    Definition { kind: kind.as_str().into(), oid, qualified_name, sql }
}

fn tail(what: &str, name: &str, owner: Option<String>, comment: Option<String>) -> String {
    let mut sql = String::new();
    if let Some(owner) = owner {
        sql.push_str(&format!("\nALTER {what} {name} OWNER TO {owner};\n"));
    }
    if let Some(text) = comment {
        sql.push_str(&format!("\nCOMMENT ON {what} {name} IS {};\n", literal(&text)));
    }
    sql
}

async fn sequence(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.format_type(s.seqtypid, NULL), s.seqstart, s.seqincrement, s.seqmin, s.seqmax,
                    s.seqcache, s.seqcycle, pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.relowner)),
                    pg_catalog.obj_description(c.oid, 'pg_class'),
                    (SELECT pg_catalog.quote_ident(tn.nspname) || '.' || pg_catalog.quote_ident(t.relname) || '.'
                            || pg_catalog.quote_ident(a.attname) || pg_catalog.chr(9) || d.deptype::text
                     FROM pg_catalog.pg_depend d
                     JOIN pg_catalog.pg_class t ON t.oid = d.refobjid
                     JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace
                     JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum = d.refobjsubid
                     WHERE d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid
                       AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.deptype IN ('a', 'i')
                     LIMIT 1),
                    c.relpersistence = 'u'
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let owned: Option<String> = row.get(10);
    let mut sql = String::new();
    let identity = owned.as_deref().is_some_and(|o| o.ends_with("\ti"));
    if identity {
        sql.push_str("-- 由自動編號欄位建立，隨資料表一起產生\n");
    }
    sql.push_str(&format!(
        "CREATE {}SEQUENCE {name}\n    AS {}\n    START WITH {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}\n    CACHE {}\n    {};\n",
        if row.get(11) { "UNLOGGED " } else { "" },
        row.get::<_, String>(1),
        row.get::<_, i64>(2),
        row.get::<_, i64>(3),
        row.get::<_, i64>(4),
        row.get::<_, i64>(5),
        row.get::<_, i64>(6),
        if row.get(7) { "CYCLE" } else { "NO CYCLE" },
    ));
    sql.push_str(&tail("SEQUENCE", &name, Some(row.get(8)), row.get(9)));
    if let Some((column, _)) = owned.as_deref().and_then(|o| o.split_once('\t')).filter(|_| !identity) {
        sql.push_str(&format!("\nALTER SEQUENCE {name} OWNED BY {column};\n"));
    }
    Ok(Some(definition(Kind::Sequence, oid, name, sql)))
}

/// 有輸入輸出函式的基本型別
async fn base_type(client: &Client, oid: u32, name: &str) -> Result<String, Error> {
    let row = client
        .query_one(
            "SELECT t.typinput::text, t.typoutput::text, NULLIF(t.typreceive::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(t.typsend::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(t.typmodin::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(t.typmodout::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(t.typanalyze::oid, 0)::pg_catalog.regproc::text,
                    CASE WHEN t.typlen = -1 THEN 'VARIABLE' ELSE t.typlen::text END,
                    CASE t.typalign WHEN 'c' THEN 'char' WHEN 's' THEN 'int2' WHEN 'd' THEN 'double' ELSE 'int4' END,
                    CASE t.typstorage WHEN 'e' THEN 'external' WHEN 'x' THEN 'extended' WHEN 'm' THEN 'main' ELSE 'plain' END,
                    t.typcategory::text, t.typbyval, t.typispreferred, t.typcollation <> 0,
                    CASE WHEN t.typelem <> 0 THEN pg_catalog.format_type(t.typelem, NULL) END, t.typdefault,
                    CASE WHEN t.typdelim <> ',' THEN t.typdelim::text END,
                    NULLIF(pg_catalog.to_jsonb(t) ->> 'typsubscript', '-')
             FROM pg_catalog.pg_type t WHERE t.oid = $1",
            &[&oid],
        )
        .await?;
    let mut parts = Vec::new();
    for (index, word) in [
        (0, "INPUT"),
        (1, "OUTPUT"),
        (2, "RECEIVE"),
        (3, "SEND"),
        (4, "TYPMOD_IN"),
        (5, "TYPMOD_OUT"),
        (6, "ANALYZE"),
        (7, "INTERNALLENGTH"),
        (8, "ALIGNMENT"),
        (9, "STORAGE"),
    ] {
        if let Some(value) = row.get::<_, Option<String>>(index) {
            parts.push(format!("    {word} = {value}"));
        }
    }
    parts.push(format!("    CATEGORY = {}", literal(row.get::<_, &str>(10))));
    for (index, word) in [(11, "PASSEDBYVALUE"), (12, "PREFERRED = true"), (13, "COLLATABLE = true")] {
        if row.get(index) {
            parts.push(format!("    {word}"));
        }
    }
    if let Some(element) = row.get::<_, Option<String>>(14) {
        parts.push(format!("    ELEMENT = {element}"));
    }
    if let Some(default) = row.get::<_, Option<String>>(15) {
        parts.push(format!("    DEFAULT = {}", literal(&default)));
    }
    if let Some(delimiter) = row.get::<_, Option<String>>(16) {
        parts.push(format!("    DELIMITER = {}", literal(&delimiter)));
    }
    if let Some(subscript) = row.get::<_, Option<String>>(17) {
        parts.push(format!("    SUBSCRIPT = {subscript}"));
    }
    Ok(format!("CREATE TYPE {name} (\n{}\n);\n", parts.join(",\n")))
}

async fn aggregate(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname),
                    COALESCE(NULLIF(pg_catalog.pg_get_function_arguments(p.oid), ''), '*'),
                    COALESCE(NULLIF(pg_catalog.pg_get_function_identity_arguments(p.oid), ''), '*'),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.proowner)),
                    pg_catalog.obj_description(p.oid, 'pg_proc'),
                    a.aggtransfn::text, pg_catalog.format_type(a.aggtranstype, NULL),
                    NULLIF(a.aggtransspace, 0)::text,
                    NULLIF(a.aggfinalfn::oid, 0)::pg_catalog.regproc::text, a.aggfinalextra,
                    CASE WHEN a.aggfinalfn <> 0
                         THEN CASE a.aggfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END END,
                    NULLIF(a.aggcombinefn::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(a.aggserialfn::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(a.aggdeserialfn::oid, 0)::pg_catalog.regproc::text,
                    a.agginitval,
                    NULLIF(a.aggmtransfn::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(a.aggminvtransfn::oid, 0)::pg_catalog.regproc::text,
                    CASE WHEN a.aggmtranstype <> 0 THEN pg_catalog.format_type(a.aggmtranstype, NULL) END,
                    NULLIF(a.aggmtransspace, 0)::text,
                    NULLIF(a.aggmfinalfn::oid, 0)::pg_catalog.regproc::text, a.aggmfinalextra,
                    CASE WHEN a.aggmfinalfn <> 0
                         THEN CASE a.aggmfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END END,
                    a.aggminitval,
                    (SELECT 'OPERATOR(' || pg_catalog.quote_ident(sn.nspname) || '.' || o.oprname || ')'
                     FROM pg_catalog.pg_operator o JOIN pg_catalog.pg_namespace sn ON sn.oid = o.oprnamespace
                     WHERE o.oid = a.aggsortop),
                    CASE p.proparallel WHEN 's' THEN 'SAFE' WHEN 'r' THEN 'RESTRICTED' END, a.aggkind = 'h'
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             JOIN pg_catalog.pg_aggregate a ON a.aggfnoid = p.oid
             WHERE p.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut parts = Vec::new();
    let mut add = |index: usize, word: &str, quoted: bool| {
        if let Some(value) = row.get::<_, Option<String>>(index) {
            parts.push(format!("    {word} = {}", if quoted { literal(&value) } else { value }));
        }
    };
    add(5, "SFUNC", false);
    add(6, "STYPE", false);
    add(7, "SSPACE", false);
    add(8, "FINALFUNC", false);
    add(10, "FINALFUNC_MODIFY", false);
    add(11, "COMBINEFUNC", false);
    add(12, "SERIALFUNC", false);
    add(13, "DESERIALFUNC", false);
    add(14, "INITCOND", true);
    add(15, "MSFUNC", false);
    add(16, "MINVFUNC", false);
    add(17, "MSTYPE", false);
    add(18, "MSSPACE", false);
    add(19, "MFINALFUNC", false);
    add(21, "MFINALFUNC_MODIFY", false);
    add(22, "MINITCOND", true);
    add(23, "SORTOP", false);
    add(24, "PARALLEL", false);
    for (index, word) in [(9, "FINALFUNC_EXTRA"), (20, "MFINALFUNC_EXTRA"), (25, "HYPOTHETICAL")] {
        if row.get(index) {
            parts.push(format!("    {word}"));
        }
    }
    let mut sql = format!("CREATE AGGREGATE {name}({}) (\n{}\n);\n", row.get::<_, String>(1), parts.join(",\n"));
    let signature = format!("{name}({})", row.get::<_, String>(2));
    sql.push_str(&tail("AGGREGATE", &signature, Some(row.get(3)), row.get(4)));
    Ok(Some(definition(Kind::Aggregate, oid, signature, sql)))
}

async fn operator(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || o.oprname,
                    CASE WHEN o.oprleft <> 0 THEN pg_catalog.format_type(o.oprleft, NULL) END,
                    pg_catalog.format_type(o.oprright, NULL),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(o.oprowner)),
                    pg_catalog.obj_description(o.oid, 'pg_operator'),
                    NULLIF(o.oprcode::oid, 0)::pg_catalog.regproc::text,
                    (SELECT 'OPERATOR(' || pg_catalog.quote_ident(sn.nspname) || '.' || x.oprname || ')'
                     FROM pg_catalog.pg_operator x JOIN pg_catalog.pg_namespace sn ON sn.oid = x.oprnamespace
                     WHERE x.oid = o.oprcom),
                    (SELECT 'OPERATOR(' || pg_catalog.quote_ident(sn.nspname) || '.' || x.oprname || ')'
                     FROM pg_catalog.pg_operator x JOIN pg_catalog.pg_namespace sn ON sn.oid = x.oprnamespace
                     WHERE x.oid = o.oprnegate),
                    NULLIF(o.oprrest::oid, 0)::pg_catalog.regproc::text,
                    NULLIF(o.oprjoin::oid, 0)::pg_catalog.regproc::text, o.oprcanhash, o.oprcanmerge
             FROM pg_catalog.pg_operator o
             JOIN pg_catalog.pg_namespace n ON n.oid = o.oprnamespace
             WHERE o.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, left, right): (String, Option<String>, String) = (row.get(0), row.get(1), row.get(2));
    let mut parts = Vec::new();
    for (index, word) in [
        (5, "FUNCTION"),
        (1, "LEFTARG"),
        (2, "RIGHTARG"),
        (6, "COMMUTATOR"),
        (7, "NEGATOR"),
        (8, "RESTRICT"),
        (9, "JOIN"),
    ] {
        if let Some(value) = row.get::<_, Option<String>>(index) {
            parts.push(format!("    {word} = {value}"));
        }
    }
    for (index, word) in [(10, "HASHES"), (11, "MERGES")] {
        if row.get(index) {
            parts.push(format!("    {word}"));
        }
    }
    let signature = format!("{name} ({}, {right})", left.as_deref().unwrap_or("NONE"));
    let mut sql = format!("CREATE OPERATOR {name} (\n{}\n);\n", parts.join(",\n"));
    sql.push_str(&tail("OPERATOR", &signature, Some(row.get(3)), row.get(4)));
    Ok(Some(definition(Kind::Operator, oid, signature, sql)))
}

async fn pg_type(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(t.typname),
                    t.typtype::text, pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(t.typowner)),
                    pg_catalog.obj_description(t.oid, 'pg_type'), t.typrelid, t.typisdefined
             FROM pg_catalog.pg_type t
             JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
             WHERE t.oid = $1 AND (t.typtype IN ('e', 'c', 'r', 'b') OR NOT t.typisdefined)",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let typtype: String = row.get(1);
    let body = match typtype.as_str() {
        _ if !row.get::<_, bool>(5) => format!("CREATE TYPE {name};\n"),
        "b" => base_type(client, oid, &name).await?,
        "e" => {
            let labels = client
                .query(
                    "SELECT e.enumlabel::text FROM pg_catalog.pg_enum e WHERE e.enumtypid = $1 ORDER BY e.enumsortorder",
                    &[&oid],
                )
                .await?;
            let labels: Vec<String> = labels.iter().map(|r| format!("    {}", literal(r.get::<_, &str>(0)))).collect();
            format!("CREATE TYPE {name} AS ENUM (\n{}\n);\n", labels.join(",\n"))
        }
        "c" => {
            let relid: u32 = row.get(4);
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
            let lines: Vec<String> = attributes.iter().map(|r| format!("    {}", r.get::<_, String>(0))).collect();
            format!("CREATE TYPE {name} AS (\n{}\n);\n", lines.join(",\n"))
        }
        _ => {
            let range = client
                .query_one(
                    "SELECT pg_catalog.format_type(r.rngsubtype, NULL),
                            (SELECT pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(oc.opcname)
                             FROM pg_catalog.pg_opclass oc JOIN pg_catalog.pg_namespace cn ON cn.oid = oc.opcnamespace
                             WHERE oc.oid = r.rngsubopc AND NOT oc.opcdefault),
                            CASE WHEN r.rngcollation <> 0
                                      AND r.rngcollation <> (SELECT s.typcollation FROM pg_catalog.pg_type s
                                                             WHERE s.oid = r.rngsubtype)
                                 THEN r.rngcollation::pg_catalog.regcollation::text END,
                            NULLIF(r.rngcanonical, 0)::pg_catalog.regproc::text,
                            NULLIF(r.rngsubdiff, 0)::pg_catalog.regproc::text,
                            (SELECT pg_catalog.quote_ident(mn.nspname) || '.' || pg_catalog.quote_ident(mt.typname)
                             FROM pg_catalog.pg_type mt JOIN pg_catalog.pg_namespace mn ON mn.oid = mt.typnamespace
                             WHERE mt.oid = (pg_catalog.to_jsonb(r) ->> 'rngmultitypid')::oid)
                     FROM pg_catalog.pg_range r
                     WHERE r.rngtypid = $1",
                    &[&oid],
                )
                .await?;
            let mut parts = vec![format!("    SUBTYPE = {}", range.get::<_, String>(0))];
            for (index, label) in [
                (1, "SUBTYPE_OPCLASS"),
                (2, "COLLATION"),
                (3, "CANONICAL"),
                (4, "SUBTYPE_DIFF"),
                (5, "MULTIRANGE_TYPE_NAME"),
            ] {
                if let Some(value) = range.get::<_, Option<String>>(index) {
                    parts.push(format!("    {label} = {value}"));
                }
            }
            format!("CREATE TYPE {name} AS RANGE (\n{}\n);\n", parts.join(",\n"))
        }
    };
    let sql = format!("{body}{}", tail("TYPE", &name, Some(row.get(2)), row.get(3)));
    Ok(Some(definition(Kind::Type, oid, name, sql)))
}

async fn domain(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(t.typname),
                    pg_catalog.format_type(t.typbasetype, t.typtypmod),
                    CASE WHEN t.typcollation <> 0
                              AND t.typcollation <> (SELECT b.typcollation FROM pg_catalog.pg_type b
                                                     WHERE b.oid = t.typbasetype)
                         THEN t.typcollation::pg_catalog.regcollation::text END,
                    t.typdefault, t.typnotnull,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(t.typowner)),
                    pg_catalog.obj_description(t.oid, 'pg_type')
             FROM pg_catalog.pg_type t
             JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
             WHERE t.oid = $1 AND t.typtype = 'd'",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut sql = format!("CREATE DOMAIN {name} AS {}", row.get::<_, String>(1));
    if let Some(collation) = row.get::<_, Option<String>>(2) {
        sql.push_str(&format!("\n    COLLATE {collation}"));
    }
    if let Some(default) = row.get::<_, Option<String>>(3) {
        sql.push_str(&format!("\n    DEFAULT {default}"));
    }
    if row.get(4) {
        sql.push_str("\n    NOT NULL");
    }
    let checks = client
        .query(
            "SELECT pg_catalog.quote_ident(k.conname), pg_catalog.pg_get_constraintdef(k.oid, true)
             FROM pg_catalog.pg_constraint k
             WHERE k.contypid = $1 AND k.contype = 'c'
             ORDER BY k.conname",
            &[&oid],
        )
        .await?;
    for check in &checks {
        sql.push_str(&format!("\n    CONSTRAINT {} {}", check.get::<_, String>(0), check.get::<_, String>(1)));
    }
    sql.push_str(";\n");
    sql.push_str(&tail("DOMAIN", &name, Some(row.get(5)), row.get(6)));
    Ok(Some(definition(Kind::Domain, oid, name, sql)))
}

async fn extension(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(e.extname), pg_catalog.quote_ident(n.nspname), e.extversion,
                    pg_catalog.obj_description(e.oid, 'pg_extension')
             FROM pg_catalog.pg_extension e
             JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
             WHERE e.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let sql = format!(
        "CREATE EXTENSION IF NOT EXISTS {name}\n    WITH SCHEMA {}\n    VERSION {};\n{}",
        row.get::<_, String>(1),
        literal(row.get::<_, &str>(2)),
        tail("EXTENSION", &name, None, row.get(3)),
    );
    Ok(Some(definition(Kind::Extension, oid, name, sql)))
}

/// 觸發器與規則的啟用方式；一般啟用時不必輸出
fn enable_clause(state: &str) -> Option<&'static str> {
    match state {
        "D" => Some("DISABLE"),
        "R" => Some("ENABLE REPLICA"),
        "A" => Some("ENABLE ALWAYS"),
        _ => None,
    }
}

async fn constraint(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.quote_ident(k.conname), pg_catalog.pg_get_constraintdef(k.oid, true),
                    pg_catalog.obj_description(k.oid, 'pg_constraint'), i.reloptions,
                    (SELECT pg_catalog.quote_ident(s.spcname) FROM pg_catalog.pg_tablespace s WHERE s.oid = i.reltablespace)
             FROM pg_catalog.pg_constraint k
             JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_catalog.pg_class i ON i.oid = k.conindid AND k.contype IN ('p', 'u')
             WHERE k.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (table, name): (String, String) = (row.get(0), row.get(1));
    let body = crate::ddl::index_constraint(row.get(2), row.get(4), row.get(5));
    let mut sql = format!("ALTER TABLE {table}\n    ADD CONSTRAINT {name} {body};\n");
    if let Some(text) = row.get::<_, Option<String>>(3) {
        sql.push_str(&format!("\nCOMMENT ON CONSTRAINT {name} ON {table} IS {};\n", literal(&text)));
    }
    Ok(Some(definition(Kind::Constraint, oid, format!("{table}.{name}"), sql)))
}

async fn rule(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.quote_ident(r.rulename), pg_catalog.pg_get_ruledef(r.oid, true),
                    pg_catalog.obj_description(r.oid, 'pg_rewrite'), r.ev_enabled::text
             FROM pg_catalog.pg_rewrite r
             JOIN pg_catalog.pg_class c ON c.oid = r.ev_class
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE r.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (table, name): (String, String) = (row.get(0), row.get(1));
    let mut sql = format!("{}\n", row.get::<_, String>(2));
    if let Some(state) = enable_clause(row.get(4)) {
        sql.push_str(&format!("\nALTER TABLE {table} {state} RULE {name};\n"));
    }
    if let Some(text) = row.get::<_, Option<String>>(3) {
        sql.push_str(&format!("\nCOMMENT ON RULE {name} ON {table} IS {};\n", literal(&text)));
    }
    Ok(Some(definition(Kind::Rule, oid, format!("{table}.{name}"), sql)))
}

async fn tablespace(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(t.spcname), pg_catalog.pg_tablespace_location(t.oid),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(t.spcowner)),
                    pg_catalog.array_to_string(t.spcoptions, ', '),
                    pg_catalog.shobj_description(t.oid, 'pg_tablespace')
             FROM pg_catalog.pg_tablespace t
             WHERE t.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let location: String = row.get(1);
    if location.is_empty() {
        let sql = format!("-- {name} 是內建表空間，隨資料庫叢集建立\n");
        return Ok(Some(definition(Kind::Tablespace, oid, name, sql)));
    }
    let mut sql =
        format!("CREATE TABLESPACE {name}\n    OWNER {}\n    LOCATION {}", row.get::<_, String>(2), literal(&location));
    if let Some(options) = row.get::<_, Option<String>>(3) {
        sql.push_str(&format!("\n    WITH ({options})"));
    }
    sql.push_str(";\n");
    sql.push_str(&tail("TABLESPACE", &name, None, row.get(4)));
    Ok(Some(definition(Kind::Tablespace, oid, name, sql)))
}

async fn collation(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    // 定序的地區欄位各版本不同，經由 JSON 讀取避免依版本分支
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.collname),
                    c.collprovider::text, c.collisdeterministic,
                    COALESCE(pg_catalog.to_jsonb(c) ->> 'colllocale', pg_catalog.to_jsonb(c) ->> 'colliculocale',
                             pg_catalog.to_jsonb(c) ->> 'collcollate'),
                    pg_catalog.to_jsonb(c) ->> 'collcollate', pg_catalog.to_jsonb(c) ->> 'collctype',
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.collowner)),
                    pg_catalog.obj_description(c.oid, 'pg_collation'), pg_catalog.to_jsonb(c) ->> 'collicurules'
             FROM pg_catalog.pg_collation c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
             WHERE c.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let provider: String = row.get(1);
    let locale: Option<String> = row.get(3);
    let (collate, ctype): (Option<String>, Option<String>) = (row.get(4), row.get(5));
    let mut options = Vec::new();
    match provider.as_str() {
        "i" => {
            options.push("provider = icu".to_owned());
            options.push(format!("locale = {}", literal(locale.as_deref().unwrap_or_default())));
        }
        "b" => {
            options.push("provider = builtin".to_owned());
            options.push(format!("locale = {}", literal(locale.as_deref().unwrap_or_default())));
        }
        "c" => {
            options.push("provider = libc".to_owned());
            if collate == ctype {
                options.push(format!("locale = {}", literal(collate.as_deref().unwrap_or_default())));
            } else {
                options.push(format!("lc_collate = {}", literal(collate.as_deref().unwrap_or_default())));
                options.push(format!("lc_ctype = {}", literal(ctype.as_deref().unwrap_or_default())));
            }
        }
        _ => {
            let sql = format!("-- {name} 是資料庫預設定序，不需要建立\n");
            return Ok(Some(definition(Kind::Collation, oid, name, sql)));
        }
    }
    if !row.get::<_, bool>(2) {
        options.push("deterministic = false".to_owned());
    }
    if let Some(rules) = row.get::<_, Option<String>>(8) {
        options.push(format!("rules = {}", literal(&rules)));
    }
    let sql = format!(
        "CREATE COLLATION {name} (\n    {}\n);\n{}",
        options.join(",\n    "),
        tail("COLLATION", &name, Some(row.get(6)), row.get(7))
    );
    Ok(Some(definition(Kind::Collation, oid, name, sql)))
}

async fn cast(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.format_type(c.castsource, NULL), pg_catalog.format_type(c.casttarget, NULL),
                    c.castmethod::text, NULLIF(c.castfunc, 0)::pg_catalog.regprocedure::text, c.castcontext::text,
                    pg_catalog.obj_description(c.oid, 'pg_cast')
             FROM pg_catalog.pg_cast c
             WHERE c.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name = format!("({} AS {})", row.get::<_, String>(0), row.get::<_, String>(1));
    let method = match (row.get::<_, &str>(2), row.get::<_, Option<String>>(3)) {
        ("f", Some(function)) => format!("WITH FUNCTION {function}"),
        ("i", _) => "WITH INOUT".to_owned(),
        _ => "WITHOUT FUNCTION".to_owned(),
    };
    let context = match row.get::<_, &str>(4) {
        "a" => "\n    AS ASSIGNMENT",
        "i" => "\n    AS IMPLICIT",
        _ => "",
    };
    let mut sql = format!("CREATE CAST {name}\n    {method}{context};\n");
    if let Some(text) = row.get::<_, Option<String>>(5) {
        sql.push_str(&format!("\nCOMMENT ON CAST {name} IS {};\n", literal(&text)));
    }
    Ok(Some(definition(Kind::Cast, oid, name, sql)))
}

async fn trigger(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(t.tgname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.pg_get_triggerdef(t.oid, true), t.tgenabled::text,
                    pg_catalog.obj_description(t.oid, 'pg_trigger')
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE t.oid = $1 AND NOT t.tgisinternal",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, table, body): (String, String, String) = (row.get(0), row.get(1), row.get(2));
    let mut sql = format!("{body};\n");
    if let Some(state) = enable_clause(row.get(3)) {
        sql.push_str(&format!("\nALTER TABLE {table} {state} TRIGGER {name};\n"));
    }
    if let Some(text) = row.get::<_, Option<String>>(4) {
        sql.push_str(&format!("\nCOMMENT ON TRIGGER {name} ON {table} IS {};\n", literal(&text)));
    }
    Ok(Some(definition(Kind::Trigger, oid, format!("{name} ON {table}"), sql)))
}

async fn event_trigger(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(e.evtname), e.evtevent::text,
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname),
                    COALESCE(e.evttags, '{}')::text[], e.evtenabled::text,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(e.evtowner)),
                    pg_catalog.obj_description(e.oid, 'pg_event_trigger')
             FROM pg_catalog.pg_event_trigger e
             JOIN pg_catalog.pg_proc p ON p.oid = e.evtfoid
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE e.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let tags: Vec<String> = row.get(3);
    let mut sql = format!("CREATE EVENT TRIGGER {name} ON {}", row.get::<_, String>(1));
    if !tags.is_empty() {
        let list = tags.iter().map(|t| literal(t)).collect::<Vec<_>>().join(", ");
        sql.push_str(&format!("\n    WHEN TAG IN ({list})"));
    }
    sql.push_str(&format!("\n    EXECUTE FUNCTION {}();\n", row.get::<_, String>(2)));
    if let Some(state) = enable_clause(row.get(4)) {
        sql.push_str(&format!("\nALTER EVENT TRIGGER {name} {state};\n"));
    }
    sql.push_str(&tail("EVENT TRIGGER", &name, row.get(5), row.get(6)));
    Ok(Some(definition(Kind::EventTrigger, oid, name, sql)))
}

async fn language(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(l.lanname), l.lanispl, l.lanpltrusted,
                    NULLIF(l.lanplcallfoid, 0)::pg_catalog.regproc::text,
                    NULLIF(l.laninline, 0)::pg_catalog.regproc::text,
                    NULLIF(l.lanvalidator, 0)::pg_catalog.regproc::text,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(l.lanowner)),
                    pg_catalog.obj_description(l.oid, 'pg_language'),
                    (SELECT pg_catalog.quote_ident(x.extname) FROM pg_catalog.pg_depend d
                     JOIN pg_catalog.pg_extension x ON x.oid = d.refobjid
                     WHERE d.classid = 'pg_catalog.pg_language'::regclass AND d.objid = l.oid
                       AND d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.deptype = 'e')
             FROM pg_catalog.pg_language l
             WHERE l.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    if !row.get::<_, bool>(1) {
        let sql = format!("-- {name} 是內建語言，不需要建立\n");
        return Ok(Some(definition(Kind::Language, oid, name, sql)));
    }
    if let Some(extension) = row.get::<_, Option<String>>(8) {
        let sql = format!("-- {name} 由擴充套件 {extension} 提供\nCREATE EXTENSION IF NOT EXISTS {extension};\n");
        return Ok(Some(definition(Kind::Language, oid, name, sql)));
    }
    let trusted = if row.get::<_, bool>(2) { "TRUSTED " } else { "" };
    let mut sql = format!("CREATE OR REPLACE {trusted}LANGUAGE {name}");
    for (index, word) in [(3, "HANDLER"), (4, "INLINE"), (5, "VALIDATOR")] {
        if let Some(function) = row.get::<_, Option<String>>(index) {
            sql.push_str(&format!("\n    {word} {function}"));
        }
    }
    sql.push_str(";\n");
    sql.push_str(&tail("LANGUAGE", &name, row.get(6), row.get(7)));
    Ok(Some(definition(Kind::Language, oid, name, sql)))
}

async fn policy(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(p.polname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    p.polpermissive,
                    CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE'
                         WHEN 'd' THEN 'DELETE' ELSE 'ALL' END,
                    (SELECT pg_catalog.string_agg(
                                CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(r)) END,
                                ', ' ORDER BY 1)
                     FROM pg_catalog.unnest(p.polroles) r),
                    pg_catalog.pg_get_expr(p.polqual, p.polrelid),
                    pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid),
                    pg_catalog.obj_description(p.oid, 'pg_policy')
             FROM pg_catalog.pg_policy p
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE p.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, table): (String, String) = (row.get(0), row.get(1));
    let kind = if row.get::<_, bool>(2) { "PERMISSIVE" } else { "RESTRICTIVE" };
    let mut sql = format!("CREATE POLICY {name} ON {table}\n    AS {kind}\n    FOR {}", row.get::<_, String>(3));
    if let Some(roles) = row.get::<_, Option<String>>(4) {
        sql.push_str(&format!("\n    TO {roles}"));
    }
    if let Some(using) = row.get::<_, Option<String>>(5) {
        sql.push_str(&format!("\n    USING ({using})"));
    }
    if let Some(check) = row.get::<_, Option<String>>(6) {
        sql.push_str(&format!("\n    WITH CHECK ({check})"));
    }
    sql.push_str(";\n");
    if let Some(text) = row.get::<_, Option<String>>(7) {
        sql.push_str(&format!("\nCOMMENT ON POLICY {name} ON {table} IS {};\n", literal(&text)));
    }
    Ok(Some(definition(Kind::Policy, oid, format!("{name} ON {table}"), sql)))
}

async fn publication(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    // PostgreSQL 15 起每張資料表可限定欄位與列，18 起可選擇是否發布產生欄位
    let version: i32 =
        client.query_one("SELECT pg_catalog.current_setting('server_version_num')::int", &[]).await?.get(0);
    let detail = if version >= 150_000 {
        "|| COALESCE(' (' || (
                SELECT pg_catalog.string_agg(pg_catalog.quote_ident(a.attname), ', ' ORDER BY k.n)
                FROM pg_catalog.unnest(r.prattrs::int2[]) WITH ORDINALITY k(num, n)
                JOIN pg_catalog.pg_attribute a ON a.attrelid = r.prrelid AND a.attnum = k.num) || ')', '')
            || COALESCE(' WHERE (' || pg_catalog.pg_get_expr(r.prqual, r.prrelid) || ')', '')"
    } else {
        ""
    };
    let generated = if version >= 180_000 { "p.pubgencols = 's'" } else { "false" };
    let row = client
        .query_opt(
            &format!("SELECT pg_catalog.quote_ident(p.pubname), p.puballtables,
                    pg_catalog.concat_ws(', ',
                        CASE WHEN p.pubinsert THEN 'insert' END, CASE WHEN p.pubupdate THEN 'update' END,
                        CASE WHEN p.pubdelete THEN 'delete' END, CASE WHEN p.pubtruncate THEN 'truncate' END),
                    p.pubviaroot,
                    (SELECT pg_catalog.string_agg(
                                pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname) {detail},
                                ', ' ORDER BY n.nspname, c.relname)
                     FROM pg_catalog.pg_publication_rel r
                     JOIN pg_catalog.pg_class c ON c.oid = r.prrelid
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     WHERE r.prpubid = p.oid),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.pubowner)),
                    pg_catalog.obj_description(p.oid, 'pg_publication'), {generated}
             FROM pg_catalog.pg_publication p
             WHERE p.oid = $1"),
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut sql = format!("CREATE PUBLICATION {name}");
    if row.get::<_, bool>(1) {
        sql.push_str(" FOR ALL TABLES");
    } else if let Some(tables) = row.get::<_, Option<String>>(4) {
        sql.push_str(&format!("\n    FOR TABLE {tables}"));
    }
    let mut options = vec![format!("publish = {}", literal(&row.get::<_, String>(2)))];
    if row.get::<_, bool>(3) {
        options.push("publish_via_partition_root = true".into());
    }
    if row.get::<_, bool>(7) {
        options.push("publish_generated_columns = stored".into());
    }
    sql.push_str(&format!("\n    WITH ({});\n", options.join(", ")));
    // PostgreSQL 15 起可發布整個 schema
    let schemas = client
        .query_opt("SELECT pg_catalog.to_regclass('pg_catalog.pg_publication_namespace') IS NOT NULL", &[])
        .await?
        .is_some_and(|row| row.get::<_, bool>(0));
    if schemas {
        let rows = client
            .query(
                "SELECT pg_catalog.quote_ident(n.nspname)
                 FROM pg_catalog.pg_publication_namespace x
                 JOIN pg_catalog.pg_namespace n ON n.oid = x.pnnspid
                 WHERE x.pnpubid = $1 ORDER BY 1",
                &[&oid],
            )
            .await?;
        for row in &rows {
            sql.push_str(&format!("\nALTER PUBLICATION {name} ADD TABLES IN SCHEMA {};\n", row.get::<_, String>(0)));
        }
    }
    sql.push_str(&tail("PUBLICATION", &name, row.get(5), row.get(6)));
    Ok(Some(definition(Kind::Publication, oid, name, sql)))
}

/// 把連線字串裡的密碼換成星號
pub fn mask_conninfo(conninfo: &str) -> String {
    // 網址格式的密碼在 帳號:密碼@主機
    if let Some((scheme, rest)) = conninfo.split_once("://")
        && let Some((user, host)) = rest.split_once('@')
        && let Some((user, _)) = user.split_once(':')
    {
        return format!("{scheme}://{user}:********@{}", mask_conninfo(host));
    }
    let mut out = String::new();
    let mut rest = conninfo;
    while let Some(at) = rest.find("password") {
        let (before, after) = rest.split_at(at);
        out.push_str(before);
        let after_key = &after["password".len()..];
        let trimmed = after_key.trim_start();
        let Some(value) = trimmed.strip_prefix('=') else {
            out.push_str("password");
            rest = after_key;
            continue;
        };
        let value = value.trim_start();
        let end = if let Some(quoted) = value.strip_prefix('\'') {
            let mut escaped = false;
            let mut close = quoted.len();
            for (i, c) in quoted.char_indices() {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '\'' {
                    close = i;
                    break;
                }
            }
            (close + 2).min(value.len())
        } else {
            value.find(char::is_whitespace).unwrap_or(value.len())
        };
        out.push_str("password=********");
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

async fn subscription(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(s.subname), s.subconninfo,
                    (SELECT pg_catalog.string_agg(pg_catalog.quote_ident(p), ', ') FROM pg_catalog.unnest(s.subpublications) p),
                    s.subslotname::text, s.subenabled,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(s.subowner)),
                    pg_catalog.obj_description(s.oid, 'pg_subscription'), s.subsynccommit::text,
                    -- 各版本欄位不同，沒有的欄位得到空值
                    CASE pg_catalog.to_jsonb(s) ->> 'substream'
                        WHEN 'true' THEN 'on' WHEN 't' THEN 'on' WHEN 'p' THEN 'parallel' WHEN 'false' THEN 'off' WHEN 'f' THEN 'off' END,
                    pg_catalog.to_jsonb(s) ->> 'suborigin',
                    pg_catalog.to_jsonb(s) ->> 'subbinary' = 'true', pg_catalog.to_jsonb(s) ->> 'subdisableonerr' = 'true',
                    pg_catalog.to_jsonb(s) ->> 'subtwophasestate' IN ('p', 'e'),
                    pg_catalog.to_jsonb(s) ->> 'subpasswordrequired' = 'false',
                    pg_catalog.to_jsonb(s) ->> 'subrunasowner' = 'true', pg_catalog.to_jsonb(s) ->> 'subfailover' = 'true'
             FROM pg_catalog.pg_subscription s
             WHERE s.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let slot = match row.get::<_, Option<String>>(3) {
        Some(slot) => literal(&slot),
        None => "NONE".to_owned(),
    };
    let mut options = vec!["connect = false".to_owned(), format!("slot_name = {slot}")];
    for (index, word, usual) in [(7, "synchronous_commit", "off"), (8, "streaming", ""), (9, "origin", "any")] {
        if let Some(value) = row.get::<_, Option<String>>(index).filter(|v| v != usual) {
            options.push(format!("{word} = {}", literal(&value)));
        }
    }
    for (index, option) in [
        (10, "binary = true"),
        (11, "disable_on_error = true"),
        (12, "two_phase = true"),
        (13, "password_required = false"),
        (14, "run_as_owner = true"),
        (15, "failover = true"),
    ] {
        if row.get::<_, Option<bool>>(index) == Some(true) {
            options.push(option.to_owned());
        }
    }
    let mut sql = format!(
        "-- 連線字串中的密碼已遮蔽，重放前請改成實際密碼\n-- 重放時不連到來源；確認後再啟用\nCREATE SUBSCRIPTION {name}\n    CONNECTION {}\n    PUBLICATION {}\n    WITH ({});\n",
        literal(&mask_conninfo(&row.get::<_, String>(1))),
        row.get::<_, String>(2),
        options.join(", ")
    );
    if row.get::<_, bool>(4) {
        sql.push_str(&format!("\n-- 原本為啟用狀態\n-- ALTER SUBSCRIPTION {name} ENABLE;\n"));
    }
    sql.push_str(&tail("SUBSCRIPTION", &name, row.get(5), row.get(6)));
    Ok(Some(definition(Kind::Subscription, oid, name, sql)))
}

/// 選項陣列轉成 OPTIONS 子句；密碼換成星號
fn options_clause(options: Option<Vec<String>>) -> String {
    let options = options.unwrap_or_default();
    if options.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = options
        .iter()
        .map(|option| {
            let (key, value) = option.split_once('=').unwrap_or((option, ""));
            let value = if key == "password" { "********" } else { value };
            format!("{} {}", quote(key), literal(value))
        })
        .collect();
    format!("\n    OPTIONS ({})", parts.join(", "))
}

async fn fdw(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(w.fdwname),
                    NULLIF(w.fdwhandler, 0)::pg_catalog.regproc::text, NULLIF(w.fdwvalidator, 0)::pg_catalog.regproc::text,
                    w.fdwoptions, pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(w.fdwowner)),
                    pg_catalog.obj_description(w.oid, 'pg_foreign_data_wrapper'),
                    (SELECT pg_catalog.quote_ident(x.extname) FROM pg_catalog.pg_depend d
                     JOIN pg_catalog.pg_extension x ON x.oid = d.refobjid
                     WHERE d.classid = 'pg_catalog.pg_foreign_data_wrapper'::regclass AND d.objid = w.oid
                       AND d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.deptype = 'e')
             FROM pg_catalog.pg_foreign_data_wrapper w
             WHERE w.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    if let Some(extension) = row.get::<_, Option<String>>(6) {
        let sql = format!("-- {name} 由擴充套件 {extension} 提供\nCREATE EXTENSION IF NOT EXISTS {extension};\n");
        return Ok(Some(definition(Kind::Fdw, oid, name, sql)));
    }
    let mut sql = format!("CREATE FOREIGN DATA WRAPPER {name}");
    for (index, word) in [(1, "HANDLER"), (2, "VALIDATOR")] {
        if let Some(function) = row.get::<_, Option<String>>(index) {
            sql.push_str(&format!("\n    {word} {function}"));
        }
    }
    sql.push_str(&options_clause(row.get(3)));
    sql.push_str(";\n");
    sql.push_str(&tail("FOREIGN DATA WRAPPER", &name, row.get(4), row.get(5)));
    Ok(Some(definition(Kind::Fdw, oid, name, sql)))
}

async fn foreign_server(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(s.srvname), s.srvtype, s.srvversion, pg_catalog.quote_ident(w.fdwname),
                    s.srvoptions, pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(s.srvowner)),
                    pg_catalog.obj_description(s.oid, 'pg_foreign_server')
             FROM pg_catalog.pg_foreign_server s
             JOIN pg_catalog.pg_foreign_data_wrapper w ON w.oid = s.srvfdw
             WHERE s.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut sql = format!("CREATE SERVER {name}");
    for (index, word) in [(1, "TYPE"), (2, "VERSION")] {
        if let Some(text) = row.get::<_, Option<String>>(index) {
            sql.push_str(&format!(" {word} {}", literal(&text)));
        }
    }
    sql.push_str(&format!("\n    FOREIGN DATA WRAPPER {}", row.get::<_, String>(3)));
    sql.push_str(&options_clause(row.get(4)));
    sql.push_str(";\n");
    sql.push_str(&tail("SERVER", &name, row.get(5), row.get(6)));
    Ok(Some(definition(Kind::ForeignServer, oid, name, sql)))
}

async fn user_mapping(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT CASE WHEN u.umuser = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(u.usename) END,
                    pg_catalog.quote_ident(u.srvname), u.umoptions
             FROM pg_catalog.pg_user_mappings u WHERE u.umid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (role, server): (String, String) = (row.get(0), row.get(1));
    let options: Option<Vec<String>> = row.get(2);
    let mut sql = String::new();
    if options.as_ref().is_some_and(|o| o.iter().any(|x| x.starts_with("password="))) {
        sql.push_str("-- 密碼已遮蔽，重放前請改成實際密碼\n");
    }
    sql.push_str(&format!("CREATE USER MAPPING FOR {role} SERVER {server}"));
    sql.push_str(&options_clause(options));
    sql.push_str(";\n");
    Ok(Some(definition(Kind::UserMapping, oid, format!("{role} @ {server}"), sql)))
}

async fn foreign_table(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.quote_ident(s.srvname), f.ftoptions,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.relowner)),
                    pg_catalog.obj_description(c.oid, 'pg_class')
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             JOIN pg_catalog.pg_foreign_table f ON f.ftrelid = c.oid
             JOIN pg_catalog.pg_foreign_server s ON s.oid = f.ftserver
             WHERE c.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let columns = client
        .query(
            "SELECT pg_catalog.quote_ident(a.attname), pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull,
                    a.attfdwoptions
             FROM pg_catalog.pg_attribute a
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&oid],
        )
        .await?;
    let lines: Vec<String> = columns
        .iter()
        .map(|c| {
            let mut line = format!("    {} {}", c.get::<_, String>(0), c.get::<_, String>(1));
            let options = options_clause(c.get(3));
            if !options.is_empty() {
                line.push_str(&format!(" {}", options.trim_start()));
            }
            if c.get::<_, bool>(2) {
                line.push_str(" NOT NULL");
            }
            line
        })
        .collect();
    let mut sql =
        format!("CREATE FOREIGN TABLE {name} (\n{}\n)\n    SERVER {}", lines.join(",\n"), row.get::<_, String>(1));
    sql.push_str(&options_clause(row.get(2)));
    sql.push_str(";\n");
    sql.push_str(&tail("FOREIGN TABLE", &name, row.get(3), row.get(4)));
    Ok(Some(definition(Kind::ForeignTable, oid, name, sql)))
}

async fn ts_config(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.cfgname),
                    pg_catalog.quote_ident(pn.nspname) || '.' || pg_catalog.quote_ident(p.prsname),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(x.cfgowner)),
                    pg_catalog.obj_description(x.oid, 'pg_ts_config')
             FROM pg_catalog.pg_ts_config x
             JOIN pg_catalog.pg_namespace n ON n.oid = x.cfgnamespace
             JOIN pg_catalog.pg_ts_parser p ON p.oid = x.cfgparser
             JOIN pg_catalog.pg_namespace pn ON pn.oid = p.prsnamespace
             WHERE x.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut sql = format!("CREATE TEXT SEARCH CONFIGURATION {name} (PARSER = {});\n", row.get::<_, String>(1));
    let maps = client
        .query(
            "SELECT pg_catalog.quote_ident(t.alias),
                    pg_catalog.string_agg(pg_catalog.quote_ident(dn.nspname) || '.' || pg_catalog.quote_ident(d.dictname),
                                          ', ' ORDER BY m.mapseqno)
             FROM pg_catalog.pg_ts_config c
             CROSS JOIN LATERAL pg_catalog.ts_token_type(c.cfgparser) t
             JOIN pg_catalog.pg_ts_config_map m ON m.mapcfg = c.oid AND m.maptokentype = t.tokid
             JOIN pg_catalog.pg_ts_dict d ON d.oid = m.mapdict
             JOIN pg_catalog.pg_namespace dn ON dn.oid = d.dictnamespace
             WHERE c.oid = $1
             GROUP BY t.tokid, t.alias
             ORDER BY t.tokid",
            &[&oid],
        )
        .await?;
    if !maps.is_empty() {
        sql.push('\n');
    }
    for map in &maps {
        sql.push_str(&format!(
            "ALTER TEXT SEARCH CONFIGURATION {name} ADD MAPPING FOR {} WITH {};\n",
            map.get::<_, String>(0),
            map.get::<_, String>(1)
        ));
    }
    sql.push_str(&tail("TEXT SEARCH CONFIGURATION", &name, row.get(2), row.get(3)));
    Ok(Some(definition(Kind::TsConfig, oid, name, sql)))
}

async fn ts_dictionary(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.dictname),
                    pg_catalog.quote_ident(tn.nspname) || '.' || pg_catalog.quote_ident(t.tmplname),
                    x.dictinitoption,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(x.dictowner)),
                    pg_catalog.obj_description(x.oid, 'pg_ts_dict')
             FROM pg_catalog.pg_ts_dict x
             JOIN pg_catalog.pg_namespace n ON n.oid = x.dictnamespace
             JOIN pg_catalog.pg_ts_template t ON t.oid = x.dicttemplate
             JOIN pg_catalog.pg_namespace tn ON tn.oid = t.tmplnamespace
             WHERE x.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut parts = vec![format!("TEMPLATE = {}", row.get::<_, String>(1))];
    if let Some(options) = row.get::<_, Option<String>>(2) {
        parts.push(options);
    }
    let mut sql = format!("CREATE TEXT SEARCH DICTIONARY {name} (\n    {}\n);\n", parts.join(",\n    "));
    sql.push_str(&tail("TEXT SEARCH DICTIONARY", &name, row.get(3), row.get(4)));
    Ok(Some(definition(Kind::TsDictionary, oid, name, sql)))
}

async fn ts_parser(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.prsname),
                    x.prsstart::text, x.prstoken::text, x.prsend::text, x.prslextype::text,
                    NULLIF(x.prsheadline, 0)::pg_catalog.regproc::text,
                    pg_catalog.obj_description(x.oid, 'pg_ts_parser')
             FROM pg_catalog.pg_ts_parser x
             JOIN pg_catalog.pg_namespace n ON n.oid = x.prsnamespace
             WHERE x.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut parts = Vec::new();
    for (index, word) in [(1, "START"), (2, "GETTOKEN"), (3, "END"), (4, "LEXTYPES"), (5, "HEADLINE")] {
        if let Some(function) = row.get::<_, Option<String>>(index) {
            parts.push(format!("{word} = {function}"));
        }
    }
    let mut sql = format!("CREATE TEXT SEARCH PARSER {name} (\n    {}\n);\n", parts.join(",\n    "));
    sql.push_str(&tail("TEXT SEARCH PARSER", &name, None, row.get(6)));
    Ok(Some(definition(Kind::TsParser, oid, name, sql)))
}

async fn ts_template(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.tmplname),
                    NULLIF(x.tmplinit, 0)::pg_catalog.regproc::text, x.tmpllexize::text,
                    pg_catalog.obj_description(x.oid, 'pg_ts_template')
             FROM pg_catalog.pg_ts_template x
             JOIN pg_catalog.pg_namespace n ON n.oid = x.tmplnamespace
             WHERE x.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let mut parts = Vec::new();
    if let Some(init) = row.get::<_, Option<String>>(1) {
        parts.push(format!("INIT = {init}"));
    }
    parts.push(format!("LEXIZE = {}", row.get::<_, String>(2)));
    let mut sql = format!("CREATE TEXT SEARCH TEMPLATE {name} (\n    {}\n);\n", parts.join(",\n    "));
    sql.push_str(&tail("TEXT SEARCH TEMPLATE", &name, None, row.get(3)));
    Ok(Some(definition(Kind::TsTemplate, oid, name, sql)))
}

async fn statistics(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(s.stxname),
                    pg_catalog.pg_get_statisticsobjdef(s.oid),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(s.stxowner)),
                    pg_catalog.obj_description(s.oid, 'pg_statistic_ext')
             FROM pg_catalog.pg_statistic_ext s
             JOIN pg_catalog.pg_namespace n ON n.oid = s.stxnamespace
             WHERE s.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let sql = format!("{};\n{}", row.get::<_, String>(1), tail("STATISTICS", &name, Some(row.get(2)), row.get(3)));
    Ok(Some(definition(Kind::Statistics, oid, name, sql)))
}

/// 結構類物件的建立語句；不屬於結構類時回傳 None
pub async fn definition_of(client: &Client, kind: Kind, oid: u32) -> Result<Option<Definition>, Error> {
    match kind {
        Kind::Sequence => sequence(client, oid).await,
        Kind::Type => pg_type(client, oid).await,
        Kind::Domain => domain(client, oid).await,
        Kind::Extension => extension(client, oid).await,
        Kind::Constraint => constraint(client, oid).await,
        Kind::Rule => rule(client, oid).await,
        Kind::Tablespace => tablespace(client, oid).await,
        Kind::Collation => collation(client, oid).await,
        Kind::Cast => cast(client, oid).await,
        Kind::Statistics => statistics(client, oid).await,
        Kind::Trigger => trigger(client, oid).await,
        Kind::EventTrigger => event_trigger(client, oid).await,
        Kind::Language => language(client, oid).await,
        Kind::Policy => policy(client, oid).await,
        Kind::Publication => publication(client, oid).await,
        Kind::Subscription => subscription(client, oid).await,
        Kind::Fdw => fdw(client, oid).await,
        Kind::ForeignServer => foreign_server(client, oid).await,
        Kind::ForeignTable => foreign_table(client, oid).await,
        Kind::UserMapping => user_mapping(client, oid).await,
        Kind::TsConfig => ts_config(client, oid).await,
        Kind::TsDictionary => ts_dictionary(client, oid).await,
        Kind::TsParser => ts_parser(client, oid).await,
        Kind::TsTemplate => ts_template(client, oid).await,
        Kind::Aggregate => aggregate(client, oid).await,
        Kind::Operator => operator(client, oid).await,
        _ => Ok(None),
    }
}

/// 名稱加引號，供組語句時使用
pub fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote(schema), quote(name))
}
