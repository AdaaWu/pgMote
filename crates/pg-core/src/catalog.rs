//! 七種物件的 catalog 查詢、相依關係與搜尋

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
}

impl Kind {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "database" => Self::Database,
            "schema" => Self::Schema,
            "table" => Self::Table,
            "view" => Self::View,
            "index" => Self::Index,
            "function" => Self::Function,
            "role" => Self::Role,
            _ => return None,
        })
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
        }
    }

    /// 這種物件在相依目錄中所屬的系統目錄
    fn catalog(self) -> &'static str {
        match self {
            Self::Database => "pg_database",
            Self::Schema => "pg_namespace",
            Self::Table | Self::View | Self::Index => "pg_class",
            Self::Function => "pg_proc",
            Self::Role => "pg_authid",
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
        .map(|row| SchemaItem { oid: row.get(0), name: row.get(1), owner: row.get(2), is_system: row.get(3) })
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
            })
            .collect());
    }

    let relkinds: &[&str] = if kind == Kind::Table { &["r", "p"] } else { &["v", "m"] };
    let rows = client
        .query(
            "SELECT c.oid, c.relname, pg_catalog.pg_get_userbyid(c.relowner),
                    CASE WHEN c.reltuples < 0 OR c.relkind = 'v' THEN NULL ELSE c.reltuples::int8 END
             FROM pg_catalog.pg_class c
             WHERE c.relnamespace = $1 AND c.relkind::text = ANY($2::text[])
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
    SELECT CASE WHEN c.relkind IN ('r', 'p') THEN 'table' WHEN c.relkind IN ('v', 'm') THEN 'view' ELSE 'index' END
               AS kind,
           c.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname) AS qualified_name,
           x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_class c ON x.classid = 'pg_catalog.pg_class'::regclass AND c.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'i', 'I')
    UNION ALL
    SELECT 'function', p.oid,
           pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
               || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           x.deptype
    FROM resolved x
    JOIN pg_catalog.pg_proc p ON x.classid = 'pg_catalog.pg_proc'::regclass AND p.oid = x.objid
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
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
        Kind::Database => return Ok(Dependencies { depends_on: Vec::new(), dependents: Vec::new() }),
        Kind::Role => (
            None,
            // 角色的相依記在跨資料庫的共用目錄，只取目前資料庫內的物件
            "SELECT s.classid, s.objid, 'n'::\"char\" AS deptype
             FROM pg_catalog.pg_shdepend s
             WHERE s.refclassid = 'pg_catalog.pg_authid'::regclass AND s.refobjid = $1
               AND s.dbid = (SELECT d.oid FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database())"
                .to_owned(),
        ),
        Kind::Table | Kind::View => (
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
pub async fn search(client: &Client, text: &str, limit: i64) -> Result<SearchResult, Error> {
    let rows = client
        .query(
            "SELECT o.kind, o.oid, o.schema, o.name
             FROM (
                 SELECT 'schema' AS kind, n.oid, n.nspname AS schema, n.nspname AS name
                 FROM pg_catalog.pg_namespace n
                 UNION ALL
                 SELECT CASE WHEN c.relkind IN ('r', 'p') THEN 'table'
                             WHEN c.relkind IN ('v', 'm') THEN 'view'
                             ELSE 'index' END,
                        c.oid, n.nspname, c.relname
                 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'i', 'I')
                 UNION ALL
                 SELECT 'function', p.oid, n.nspname, p.proname
                 FROM pg_catalog.pg_proc p
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
                 WHERE p.prokind IN ('f', 'p', 'w')
             ) o
             WHERE o.schema !~ '^pg_' AND o.schema <> 'information_schema'
               AND pg_catalog.strpos(pg_catalog.lower(o.name), pg_catalog.lower($1)) > 0
             ORDER BY (pg_catalog.lower(o.name) = pg_catalog.lower($1)) DESC,
                      (pg_catalog.strpos(pg_catalog.lower(o.name), pg_catalog.lower($1)) = 1) DESC,
                      o.name, o.schema, o.kind, o.oid
             LIMIT $2",
            &[&text, &(limit + 1)],
        )
        .await?;
    let truncated = rows.len() as i64 > limit;
    let items = rows
        .iter()
        .take(limit as usize)
        .map(|row| SearchItem { kind: row.get(0), oid: row.get(1), schema: row.get(2), name: row.get(3) })
        .collect();
    Ok(SearchResult { items, truncated })
}
