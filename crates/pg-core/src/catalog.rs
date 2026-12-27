//! 物件的 catalog 查詢、相依關係與搜尋

use pgmote_shared::{
    DatabaseItem, Dependencies, DependencyItem, IndexItem, ObjectItem, RoleItem, SchemaItem, SearchItem, SearchResult,
};
use tokio_postgres::{Client, Error};

/// 物件種類
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Database,
    Schema,
    Table,
    View,
    Index,
    Function,
    Role,
    Sequence,
    Type,
    Domain,
    Extension,
    MatView,
    Constraint,
    Rule,
    Tablespace,
    Collation,
    Cast,
    Statistics,
    Trigger,
    EventTrigger,
    Language,
    Policy,
    Publication,
    Subscription,
    Fdw,
    ForeignServer,
    ForeignTable,
    UserMapping,
    TsConfig,
    TsDictionary,
    TsParser,
    TsTemplate,
    Aggregate,
    Operator,
}

/// 全部種類
pub const KINDS: [Kind; 34] = [
    Kind::Database,
    Kind::Schema,
    Kind::Table,
    Kind::View,
    Kind::Index,
    Kind::Function,
    Kind::Role,
    Kind::Sequence,
    Kind::Type,
    Kind::Domain,
    Kind::Extension,
    Kind::MatView,
    Kind::Constraint,
    Kind::Rule,
    Kind::Tablespace,
    Kind::Collation,
    Kind::Cast,
    Kind::Statistics,
    Kind::Trigger,
    Kind::EventTrigger,
    Kind::Language,
    Kind::Policy,
    Kind::Publication,
    Kind::Subscription,
    Kind::Fdw,
    Kind::ForeignServer,
    Kind::ForeignTable,
    Kind::UserMapping,
    Kind::TsConfig,
    Kind::TsDictionary,
    Kind::TsParser,
    Kind::TsTemplate,
    Kind::Aggregate,
    Kind::Operator,
];

impl Kind {
    pub fn parse(text: &str) -> Option<Self> {
        KINDS.into_iter().find(|kind| kind.as_str() == text)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Schema => "schema",
            Self::Table => "table",
            Self::View => "view",
            Self::Index => "index",
            Self::Function => "function",
            Self::Role => "role",
            Self::Sequence => "sequence",
            Self::Type => "type",
            Self::Domain => "domain",
            Self::Extension => "extension",
            Self::MatView => "matview",
            Self::Constraint => "constraint",
            Self::Rule => "rule",
            Self::Tablespace => "tablespace",
            Self::Collation => "collation",
            Self::Cast => "cast",
            Self::Statistics => "statistics",
            Self::Trigger => "trigger",
            Self::EventTrigger => "event_trigger",
            Self::Language => "language",
            Self::Policy => "policy",
            Self::Publication => "publication",
            Self::Subscription => "subscription",
            Self::Fdw => "fdw",
            Self::ForeignServer => "foreign_server",
            Self::ForeignTable => "foreign_table",
            Self::UserMapping => "user_mapping",
            Self::TsConfig => "ts_config",
            Self::TsDictionary => "ts_dictionary",
            Self::TsParser => "ts_parser",
            Self::TsTemplate => "ts_template",
            Self::Aggregate => "aggregate",
            Self::Operator => "operator",
        }
    }

    /// 這種物件在相依目錄中所屬的系統目錄
    pub(crate) fn catalog(self) -> &'static str {
        match self {
            Self::Database => "pg_database",
            Self::Schema => "pg_namespace",
            Self::Table | Self::View | Self::Index | Self::Sequence | Self::MatView => "pg_class",
            Self::Function | Self::Aggregate => "pg_proc",
            Self::Role => "pg_authid",
            Self::Type | Self::Domain => "pg_type",
            Self::Extension => "pg_extension",
            Self::Constraint => "pg_constraint",
            Self::Rule => "pg_rewrite",
            Self::Tablespace => "pg_tablespace",
            Self::Collation => "pg_collation",
            Self::Cast => "pg_cast",
            Self::Statistics => "pg_statistic_ext",
            Self::Trigger => "pg_trigger",
            Self::EventTrigger => "pg_event_trigger",
            Self::Language => "pg_language",
            Self::Policy => "pg_policy",
            Self::Publication => "pg_publication",
            Self::Subscription => "pg_subscription",
            Self::Fdw => "pg_foreign_data_wrapper",
            Self::ForeignServer => "pg_foreign_server",
            Self::ForeignTable => "pg_class",
            Self::UserMapping => "pg_user_mapping",
            Self::TsConfig => "pg_ts_config",
            Self::TsDictionary => "pg_ts_dict",
            Self::TsParser => "pg_ts_parser",
            Self::TsTemplate => "pg_ts_template",
            Self::Operator => "pg_operator",
        }
    }
}

pub async fn databases(client: &Client) -> Result<Vec<DatabaseItem>, Error> {
    let rows = client
        .query(
            "SELECT d.oid, d.datname, pg_catalog.pg_get_userbyid(d.datdba),
                    pg_catalog.pg_encoding_to_char(d.encoding)::text, d.datistemplate,
                    d.datallowconn AND pg_catalog.has_database_privilege(d.oid, 'CONNECT')
             FROM pg_catalog.pg_database d
             ORDER BY d.datname",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| DatabaseItem {
            oid: row.get(0),
            name: row.get(1),
            owner: row.get(2),
            encoding: row.get(3),
            is_template: row.get(4),
            can_connect: row.get(5),
            hidden: false,
        })
        .collect())
}

pub async fn roles(client: &Client) -> Result<Vec<RoleItem>, Error> {
    let rows = client
        .query(
            "SELECT r.oid, r.rolname, r.rolcanlogin, r.rolsuper
             FROM pg_catalog.pg_roles r
             WHERE r.rolname !~ '^pg_'
             ORDER BY r.rolname",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| RoleItem { oid: row.get(0), name: row.get(1), can_login: row.get(2), is_superuser: row.get(3) })
        .collect())
}

pub async fn schemas(client: &Client) -> Result<Vec<SchemaItem>, Error> {
    let rows = client
        .query(
            "SELECT n.oid, n.nspname, pg_catalog.pg_get_userbyid(n.nspowner),
                    (n.nspname ~ '^pg_' OR n.nspname = 'information_schema') AS is_system
             FROM pg_catalog.pg_namespace n
             WHERE n.nspname !~ '^pg_(toast|temp)'
             ORDER BY is_system, n.nspname",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| SchemaItem { oid: row.get(0), name: row.get(1), owner: row.get(2), is_system: row.get(3), hidden: false })
        .collect())
}

/// 列出 schema 內的資料表、檢視或函式
pub async fn objects(client: &Client, schema_oid: u32, kind: Kind) -> Result<Vec<ObjectItem>, Error> {
    if kind == Kind::Function {
        let rows = client
            .query(
                "SELECT p.oid, p.proname, pg_catalog.pg_get_userbyid(p.proowner),
                        pg_catalog.pg_get_function_identity_arguments(p.oid) AS signature
                 FROM pg_catalog.pg_proc p
                 WHERE p.pronamespace = $1 AND p.prokind IN ('f', 'p', 'w')
                 ORDER BY p.proname, signature",
                &[&schema_oid],
            )
            .await?;
        return Ok(rows
            .iter()
            .map(|row| ObjectItem {
                oid: row.get(0),
                kind: "function".into(),
                name: row.get(1),
                owner: row.get(2),
                signature: Some(row.get(3)),
                estimated_rows: None,
                note: None,
            })
            .collect());
    }

    let relkinds: &[&str] = if kind == Kind::Table { &["r", "p"] } else { &["v"] };
    let rows = client
        .query(
            "SELECT c.oid, c.relname, pg_catalog.pg_get_userbyid(c.relowner),
                    CASE WHEN c.reltuples < 0 OR c.relkind = 'v' THEN NULL ELSE c.reltuples::int8 END,
                    CASE WHEN c.relkind = 'p' THEN '分割表' END
             FROM pg_catalog.pg_class c
             WHERE c.relnamespace = $1 AND c.relkind::text = ANY($2::text[]) AND NOT c.relispartition
             ORDER BY c.relname",
            &[&schema_oid, &relkinds],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| ObjectItem {
            oid: row.get(0),
            kind: kind.as_str().into(),
            name: row.get(1),
            owner: row.get(2),
            signature: None,
            estimated_rows: row.get(3),
            note: row.get(4),
        })
        .collect())
}

pub async fn indexes(client: &Client, table_oid: u32) -> Result<Vec<IndexItem>, Error> {
    let rows = client
        .query(
            "SELECT i.indexrelid, c.relname, i.indisprimary, i.indisunique, i.indisvalid, am.amname,
                    (SELECT pg_catalog.string_agg(pg_catalog.pg_get_indexdef(i.indexrelid, k, true), ', ' ORDER BY k)
                     FROM pg_catalog.generate_series(1, i.indnkeyatts::int4) AS k)
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
             JOIN pg_catalog.pg_am am ON am.oid = c.relam
             WHERE i.indrelid = $1
             ORDER BY c.relname",
            &[&table_oid],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| IndexItem {
            oid: row.get(0),
            name: row.get(1),
            is_primary: row.get(2),
            is_unique: row.get(3),
            is_valid: row.get(4),
            method: row.get(5),
            columns: row.get::<_, Option<String>>(6).unwrap_or_default(),
        })
        .collect())
}

/// 把相依目錄的列轉回七種物件；附屬物件（規則、預設值、約束）轉回它所屬的資料表
const RESOLVE: &str = "
resolved AS (
    SELECT CASE r.classid
               WHEN 'pg_catalog.pg_rewrite'::regclass
                   THEN (SELECT w.ev_class FROM pg_catalog.pg_rewrite w WHERE w.oid = r.objid)
               WHEN 'pg_catalog.pg_attrdef'::regclass
                   THEN (SELECT a.adrelid FROM pg_catalog.pg_attrdef a WHERE a.oid = r.objid)
               WHEN 'pg_catalog.pg_constraint'::regclass
                   THEN (SELECT NULLIF(k.conrelid, 0) FROM pg_catalog.pg_constraint k WHERE k.oid = r.objid)
               ELSE r.objid
           END AS objid,
           CASE WHEN r.classid IN ('pg_catalog.pg_rewrite'::regclass, 'pg_catalog.pg_attrdef'::regclass,
                                   'pg_catalog.pg_constraint'::regclass)
                THEN 'pg_catalog.pg_class'::regclass
                ELSE r.classid
           END AS classid,
           CASE r.deptype WHEN 'i' THEN 'internal' WHEN 'n' THEN 'normal' WHEN 'e' THEN 'normal' ELSE 'auto' END
               AS deptype
    FROM raw r
),
named AS (
    SELECT CASE WHEN c.relkind IN ('r', 'p') THEN 'table' WHEN c.relkind = 'v' THEN 'view'
                WHEN c.relkind = 'm' THEN 'matview' WHEN c.relkind = 'S' THEN 'sequence'
                WHEN c.relkind = 'f' THEN 'foreign_table' ELSE 'index' END
               AS kind,
           c.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname) AS qualified_name,
           x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_class c ON x.classid = 'pg_catalog.pg_class'::regclass AND c.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'i', 'I', 'S', 'f')
    UNION ALL
    SELECT CASE WHEN t.typtype = 'd' THEN 'domain' ELSE 'type' END, t.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(t.typname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_type t ON x.classid = 'pg_catalog.pg_type'::regclass AND t.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
    WHERE t.typtype IN ('d', 'e', 'r') OR (t.typtype = 'c'
          AND (SELECT k.relkind FROM pg_catalog.pg_class k WHERE k.oid = t.typrelid) = 'c')
          OR (t.typtype = 'b' AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type y WHERE y.typarray = t.oid))
    UNION ALL
    SELECT 'extension', e.oid, pg_catalog.quote_ident(e.extname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_extension e ON x.classid = 'pg_catalog.pg_extension'::regclass AND e.oid = x.objid
    UNION ALL
    SELECT 'collation', l.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(l.collname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_collation l ON x.classid = 'pg_catalog.pg_collation'::regclass AND l.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = l.collnamespace
    UNION ALL
    SELECT 'statistics', st.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(st.stxname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_statistic_ext st ON x.classid = 'pg_catalog.pg_statistic_ext'::regclass AND st.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = st.stxnamespace
    UNION ALL
    SELECT CASE WHEN p.prokind = 'a' THEN 'aggregate' ELSE 'function' END, p.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
               || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_proc p ON x.classid = 'pg_catalog.pg_proc'::regclass AND p.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    UNION ALL
    SELECT 'operator', o.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || o.oprname || ' ('
               || CASE WHEN o.oprleft = 0 THEN 'NONE' ELSE pg_catalog.format_type(o.oprleft, NULL) END || ', '
               || pg_catalog.format_type(o.oprright, NULL) || ')',
           x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_operator o ON x.classid = 'pg_catalog.pg_operator'::regclass AND o.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = o.oprnamespace
    UNION ALL
    SELECT 'trigger', g.oid,
           pg_catalog.quote_ident(g.tgname) || ' ON ' || g.tgrelid::pg_catalog.regclass::text, x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_trigger g ON x.classid = 'pg_catalog.pg_trigger'::regclass AND g.oid = x.objid
    WHERE NOT g.tgisinternal
    UNION ALL
    SELECT 'event_trigger', v.oid, pg_catalog.quote_ident(v.evtname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_event_trigger v ON x.classid = 'pg_catalog.pg_event_trigger'::regclass AND v.oid = x.objid
    UNION ALL
    SELECT 'language', g.oid, pg_catalog.quote_ident(g.lanname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_language g ON x.classid = 'pg_catalog.pg_language'::regclass AND g.oid = x.objid
    UNION ALL
    SELECT 'policy', y.oid,
           pg_catalog.quote_ident(y.polname) || ' ON ' || y.polrelid::pg_catalog.regclass::text, x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_policy y ON x.classid = 'pg_catalog.pg_policy'::regclass AND y.oid = x.objid
    UNION ALL
    SELECT 'publication', b.oid, pg_catalog.quote_ident(b.pubname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_publication b ON x.classid = 'pg_catalog.pg_publication'::regclass AND b.oid = x.objid
    UNION ALL
    SELECT 'fdw', w.oid, pg_catalog.quote_ident(w.fdwname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_foreign_data_wrapper w ON x.classid = 'pg_catalog.pg_foreign_data_wrapper'::regclass AND w.oid = x.objid
    UNION ALL
    SELECT 'foreign_server', v.oid, pg_catalog.quote_ident(v.srvname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_foreign_server v ON x.classid = 'pg_catalog.pg_foreign_server'::regclass AND v.oid = x.objid
    UNION ALL
    SELECT 'ts_config', g.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(g.cfgname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_ts_config g ON x.classid = 'pg_catalog.pg_ts_config'::regclass AND g.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = g.cfgnamespace
    UNION ALL
    SELECT 'ts_dictionary', t.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(t.dictname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_ts_dict t ON x.classid = 'pg_catalog.pg_ts_dict'::regclass AND t.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = t.dictnamespace
    UNION ALL
    SELECT 'schema', n.oid, pg_catalog.quote_ident(n.nspname), x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_namespace n ON x.classid = 'pg_catalog.pg_namespace'::regclass AND n.oid = x.objid
)
SELECT DISTINCT ON (kind, qualified_name, oid) kind, oid, qualified_name, deptype
FROM named
WHERE NOT (kind = $2 AND oid = $1)
ORDER BY kind, qualified_name, oid, (deptype = 'normal') DESC";

async fn dependency_rows(client: &Client, raw: &str, oid: u32, kind: Kind) -> Result<Vec<DependencyItem>, Error> {
    let sql = format!("WITH raw AS ({raw}),{RESOLVE}");
    let rows = client.query(&sql, &[&oid, &kind.as_str()]).await?;
    Ok(rows
        .iter()
        .map(|row| DependencyItem {
            kind: row.get(0),
            oid: row.get(1),
            qualified_name: row.get(2),
            dep_type: row.get(3),
        })
        .collect())
}

/// 取得某物件依賴的物件，以及依賴它的物件
pub async fn dependencies(client: &Client, kind: Kind, oid: u32) -> Result<Dependencies, Error> {
    let catalog = format!("'pg_catalog.{}'::regclass", kind.catalog());
    let (depends_on, dependents) = match kind {
        Kind::Database | Kind::Tablespace | Kind::Subscription => {
            return Ok(Dependencies { depends_on: Vec::new(), dependents: Vec::new() });
        }
        Kind::Role => (
            None,
            // 角色的相依記在跨資料庫的共用目錄，只取目前資料庫內的物件
            "SELECT s.classid, s.objid, 'n'::\"char\" AS deptype
             FROM pg_catalog.pg_shdepend s
             WHERE s.refclassid = 'pg_catalog.pg_authid'::regclass AND s.refobjid = $1
               AND s.dbid = (SELECT d.oid FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database())"
                .to_owned(),
        ),
        Kind::Table | Kind::View | Kind::MatView => (
            Some(format!(
                "SELECT d.refclassid AS classid, d.refobjid AS objid, d.deptype
                 FROM pg_catalog.pg_depend d
                 WHERE (d.classid = {catalog} AND d.objid = $1)
                    OR (d.classid = 'pg_catalog.pg_rewrite'::regclass
                        AND d.objid IN (SELECT w.oid FROM pg_catalog.pg_rewrite w WHERE w.ev_class = $1))
                    OR (d.classid = 'pg_catalog.pg_attrdef'::regclass
                        AND d.objid IN (SELECT a.oid FROM pg_catalog.pg_attrdef a WHERE a.adrelid = $1))
                    OR (d.classid = 'pg_catalog.pg_constraint'::regclass
                        AND d.objid IN (SELECT k.oid FROM pg_catalog.pg_constraint k WHERE k.conrelid = $1))"
            )),
            format!(
                "SELECT d.classid, d.objid, d.deptype
                 FROM pg_catalog.pg_depend d
                 WHERE (d.refclassid = {catalog} AND d.refobjid = $1)
                    OR (d.refclassid = 'pg_catalog.pg_constraint'::regclass
                        AND d.refobjid IN (SELECT k.oid FROM pg_catalog.pg_constraint k WHERE k.conrelid = $1))"
            ),
        ),
        _ => (
            Some(format!(
                "SELECT d.refclassid AS classid, d.refobjid AS objid, d.deptype
                 FROM pg_catalog.pg_depend d
                 WHERE d.classid = {catalog} AND d.objid = $1"
            )),
            format!(
                "SELECT d.classid, d.objid, d.deptype
                 FROM pg_catalog.pg_depend d
                 WHERE d.refclassid = {catalog} AND d.refobjid = $1"
            ),
        ),
    };

    let depends_on = match depends_on {
        Some(raw) => dependency_rows(client, &raw, oid, kind).await?,
        None => Vec::new(),
    };
    let dependents = dependency_rows(client, &dependents, oid, kind).await?;
    Ok(Dependencies { depends_on, dependents })
}

/// 搜尋使用者 schema 內的物件，名稱不分大小寫的部分比對
pub async fn search(client: &Client, text: &str, limit: i64, epas: bool) -> Result<SearchResult, Error> {
    const SQL: &str = "SELECT o.kind, o.oid, o.schema, o.name
             FROM (
                 SELECT 'schema' AS kind, n.oid, n.nspname AS schema, n.nspname AS name
                 FROM pg_catalog.pg_namespace n
                 UNION ALL
                 SELECT CASE WHEN c.relkind IN ('r', 'p') THEN 'table'
                             WHEN c.relkind = 'v' THEN 'view'
                             WHEN c.relkind = 'm' THEN 'matview'
                             WHEN c.relkind = 'S' THEN 'sequence'
                             WHEN c.relkind = 'f' THEN 'foreign_table'
                             ELSE 'index' END,
                        c.oid, n.nspname, c.relname
                 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'i', 'I', 'S', 'f')
                 UNION ALL
                 SELECT CASE WHEN t.typtype = 'd' THEN 'domain' ELSE 'type' END, t.oid, n.nspname, t.typname
                 FROM pg_catalog.pg_type t
                 JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
                 WHERE t.typtype IN ('d', 'e', 'r') OR (t.typtype = 'c'
                       AND (SELECT k.relkind FROM pg_catalog.pg_class k WHERE k.oid = t.typrelid) = 'c')
                       OR (t.typtype = 'b' AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type y WHERE y.typarray = t.oid))
                 UNION ALL
                 SELECT CASE WHEN p.prokind = 'a' THEN 'aggregate' ELSE 'function' END, p.oid, n.nspname, p.proname
                 FROM pg_catalog.pg_proc p
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
                 UNION ALL
                 SELECT 'operator', o.oid, n.nspname, o.oprname
                 FROM pg_catalog.pg_operator o
                 JOIN pg_catalog.pg_namespace n ON n.oid = o.oprnamespace
             ) o
             WHERE o.schema !~ '^pg_' AND o.schema <> 'information_schema'
               AND pg_catalog.strpos(pg_catalog.lower(o.name), pg_catalog.lower($1)) > 0
             ORDER BY (pg_catalog.lower(o.name) = pg_catalog.lower($1)) DESC,
                      (pg_catalog.strpos(pg_catalog.lower(o.name), pg_catalog.lower($1)) = 1) DESC,
                      o.name, o.schema, o.kind, o.oid
             LIMIT $2";
    // EPAS 的 Package 也是 pg_namespace 的一列
    const OWN: &str = "(SELECT * FROM pg_catalog.pg_namespace WHERE nspparent = 0)";
    let sql = if epas { SQL.replace("pg_catalog.pg_namespace", OWN) } else { SQL.to_owned() };
    let rows = client.query(&sql, &[&text, &(limit + 1)]).await?;
    let truncated = rows.len() as i64 > limit;
    let items = rows
        .iter()
        .take(limit as usize)
        .map(|row| SearchItem { kind: row.get(0), oid: row.get(1), schema: row.get(2), name: row.get(3) })
        .collect();
    Ok(SearchResult { items, truncated })
}
