//! 由 catalog 產生可直接執行的建立語句

use pgmote_shared::Definition;
use tokio_postgres::{Client, Error};

use crate::{
    catalog::Kind,
    ident::{literal, quote},
};

fn definition(kind: Kind, oid: u32, qualified_name: String, sql: String) -> Definition {
    Definition { kind: kind.as_str().into(), oid, qualified_name, sql }
}

fn comment_on(what: &str, name: &str, comment: Option<String>) -> String {
    match comment {
        Some(text) => format!("\nCOMMENT ON {what} {name} IS {};\n", literal(&text)),
        None => String::new(),
    }
}

/// 「名稱=值」清單寫成 WITH (…) 子句
fn with_options(options: Option<Vec<String>>) -> String {
    let list: Vec<String> = options
        .unwrap_or_default()
        .iter()
        .filter_map(|o| o.split_once('='))
        .map(|(key, value)| format!("{key} = {}", literal(value)))
        .collect();
    if list.is_empty() { String::new() } else { format!("WITH ({})", list.join(", ")) }
}

/// 主鍵與唯一約束補上索引的參數與表空間，要放在延後檢查之前
pub(crate) fn index_constraint(body: String, options: Option<Vec<String>>, tablespace: Option<String>) -> String {
    let mut extra = with_options(options);
    if let Some(tablespace) = tablespace {
        extra.push_str(if extra.is_empty() { "USING INDEX TABLESPACE " } else { " USING INDEX TABLESPACE " });
        extra.push_str(&tablespace);
    }
    if extra.is_empty() {
        return body;
    }
    match body.find(" DEFERRABLE") {
        Some(at) => format!("{} {extra}{}", &body[..at], &body[at..]),
        None => format!("{body} {extra}"),
    }
}

/// 資料庫或角色記住的執行期參數；what 是 ALTER 後面的對象
async fn settings(client: &Client, what: &str, database: u32, role: u32) -> Result<String, Error> {
    let rows = client
        .query(
            "SELECT pg_catalog.unnest(s.setconfig)::text,
                    (SELECT pg_catalog.quote_ident(d.datname) FROM pg_catalog.pg_database d WHERE d.oid = s.setdatabase)
             FROM pg_catalog.pg_db_role_setting s
             WHERE s.setrole = $2::oid AND ($1::oid = 0 OR s.setdatabase = $1::oid)
             ORDER BY 2 NULLS FIRST, 1",
            &[&database, &role],
        )
        .await?;
    let mut sql = String::new();
    for row in &rows {
        let entry: String = row.get(0);
        let Some((name, value)) = entry.split_once('=') else { continue };
        let Ok(value) = crate::ops::setting_value(name, value) else { continue };
        let scope = match row.get::<_, Option<String>>(1) {
            Some(db) if database == 0 => format!(" IN DATABASE {db}"),
            _ => String::new(),
        };
        sql.push_str(&format!("ALTER {what}{scope} SET {name} TO {value};\n"));
    }
    Ok(if sql.is_empty() { sql } else { format!("\n{sql}") })
}

/// 物件目前的授權，依 ACL 還原成 GRANT 與 REVOKE
async fn grants(client: &Client, kind: Kind, oid: u32, name: &str) -> Result<String, Error> {
    let (what, catalog, acl, owner, public) = match kind {
        Kind::Table | Kind::View | Kind::MatView | Kind::ForeignTable => ("TABLE", "pg_class", "relacl", "relowner", false),
        Kind::Sequence => ("SEQUENCE", "pg_class", "relacl", "relowner", false),
        Kind::Function | Kind::Aggregate => ("ROUTINE", "pg_proc", "proacl", "proowner", true),
        Kind::Schema => ("SCHEMA", "pg_namespace", "nspacl", "nspowner", false),
        Kind::Database => ("DATABASE", "pg_database", "datacl", "datdba", true),
        Kind::Type => ("TYPE", "pg_type", "typacl", "typowner", true),
        Kind::Domain => ("DOMAIN", "pg_type", "typacl", "typowner", true),
        Kind::Language => ("LANGUAGE", "pg_language", "lanacl", "lanowner", true),
        Kind::Fdw => ("FOREIGN DATA WRAPPER", "pg_foreign_data_wrapper", "fdwacl", "fdwowner", false),
        Kind::ForeignServer => ("FOREIGN SERVER", "pg_foreign_server", "srvacl", "srvowner", false),
        Kind::Tablespace => ("TABLESPACE", "pg_tablespace", "spcacl", "spcowner", false),
        _ => return Ok(String::new()),
    };
    let target = format!("{what} {}", name.replace("(*)", "()"));
    let grantee = "CASE WHEN a.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(a.grantee)) END";
    let mut sql = String::new();
    let mut push = |privileges: &str, to: &str, option: bool| {
        let option = if option { " WITH GRANT OPTION" } else { "" };
        sql.push_str(&format!("GRANT {privileges} ON {target} TO {to}{option};\n"));
    };

    let rows = client
        .query(
            &format!(
                "SELECT {grantee}, pg_catalog.string_agg(a.privilege_type, ', ' ORDER BY a.privilege_type), a.is_grantable
                 FROM pg_catalog.{catalog} o, pg_catalog.aclexplode(o.{acl}) a
                 WHERE o.oid = $1 AND a.grantee <> o.{owner}
                 GROUP BY 1, 3 ORDER BY 1, 3"
            ),
            &[&oid],
        )
        .await?;
    for row in &rows {
        push(row.get(1), row.get(0), row.get(2));
    }
    if catalog == "pg_class" && kind != Kind::Sequence {
        let columns = client
            .query(
                &format!(
                    "SELECT {grantee}, a.privilege_type,
                            pg_catalog.string_agg(pg_catalog.quote_ident(t.attname), ', ' ORDER BY t.attnum), a.is_grantable
                     FROM pg_catalog.pg_attribute t, pg_catalog.aclexplode(t.attacl) a
                     WHERE t.attrelid = $1 AND NOT t.attisdropped
                     GROUP BY 1, 2, 4 ORDER BY 1, 2, 4"
                ),
                &[&oid],
            )
            .await?;
        for row in &columns {
            push(&format!("{} ({})", row.get::<_, String>(1), row.get::<_, String>(2)), row.get(0), row.get(3));
        }
    }
    // 這些種類預設開放給 PUBLIC，被收回時要寫出來
    if public && !rows.iter().any(|row| row.get::<_, &str>(0) == "PUBLIC") {
        let changed: bool = client
            .query_one(&format!("SELECT o.{acl} IS NOT NULL FROM pg_catalog.{catalog} o WHERE o.oid = $1"), &[&oid])
            .await?
            .get(0);
        if changed {
            sql = format!("REVOKE ALL ON {target} FROM PUBLIC;\n{sql}");
        }
    }
    Ok(if sql.is_empty() { sql } else { format!("\n{sql}") })
}

/// 安全標籤；多數資料庫沒有安裝提供者
async fn security_labels(client: &Client, kind: Kind, oid: u32) -> Result<String, Error> {
    let rows = client
        .query(
            &format!(
                "SELECT pg_catalog.quote_ident(l.provider), l.label FROM pg_catalog.pg_seclabels l
                 WHERE l.objoid = $1 AND l.objsubid = 0 AND l.classoid = 'pg_catalog.{}'::regclass ORDER BY 1",
                kind.catalog()
            ),
            &[&oid],
        )
        .await?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let target = crate::ops::resolve(client, kind, oid).await?;
    let Some(Ok(what)) = target.as_ref().map(crate::ops::object_ref) else { return Ok(String::new()) };
    let lines: Vec<String> = rows
        .iter()
        .map(|r| format!("SECURITY LABEL FOR {} ON {what} IS {};\n", r.get::<_, String>(0), literal(r.get(1))))
        .collect();
    Ok(format!("\n{}", lines.concat()))
}

async fn view(client: &Client, oid: u32, kind: Kind) -> Result<Option<Definition>, Error> {
    let materialized = kind == Kind::MatView;
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    c.relispopulated, pg_catalog.pg_get_viewdef(c.oid, true),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.relowner)),
                    pg_catalog.obj_description(c.oid, 'pg_class'), c.reloptions,
                    (SELECT pg_catalog.quote_ident(s.spcname) FROM pg_catalog.pg_tablespace s WHERE s.oid = c.reltablespace),
                    (SELECT pg_catalog.quote_ident(a.amname) FROM pg_catalog.pg_am a WHERE a.oid = c.relam AND a.amname <> 'heap')
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND c.relkind::text = $2",
            &[&oid, &if materialized { "m" } else { "v" }],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, populated, body, owner): (String, bool, String, String) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    let body = body.trim_end().trim_end_matches(';');
    let (create, what, data) = if materialized {
        ("CREATE MATERIALIZED VIEW", "MATERIALIZED VIEW", if populated { "\nWITH DATA" } else { "\nWITH NO DATA" })
    } else {
        ("CREATE OR REPLACE VIEW", "VIEW", "")
    };
    let mut head = with_options(row.get(5));
    if !head.is_empty() {
        head = format!("\n    {head}");
    }
    if let Some(method) = row.get::<_, Option<String>>(7) {
        head.insert_str(0, &format!("\n    USING {method}"));
    }
    if let Some(tablespace) = row.get::<_, Option<String>>(6) {
        head.push_str(&format!("\n    TABLESPACE {tablespace}"));
    }
    let mut sql = format!("{create} {name}{head} AS\n{body}{data};\n\nALTER {what} {name} OWNER TO {owner};\n");
    if materialized {
        let indexes = client
            .query(
                "SELECT pg_catalog.pg_get_indexdef(i.indexrelid) FROM pg_catalog.pg_index i
                 JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
                 WHERE i.indrelid = $1 ORDER BY c.relname",
                &[&oid],
            )
            .await?;
        if !indexes.is_empty() {
            sql.push('\n');
        }
        for index in &indexes {
            sql.push_str(&format!("{};\n", index.get::<_, String>(0)));
        }
    }
    sql.push_str(&comment_on(what, &name, row.get(4)));
    Ok(Some(definition(kind, oid, name, sql)))
}

async fn function(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
                        || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
                    pg_catalog.pg_get_functiondef(p.oid),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.proowner)),
                    p.prokind = 'p',
                    pg_catalog.obj_description(p.oid, 'pg_proc')
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = $1 AND p.prokind IN ('f', 'p', 'w')",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, body, owner, is_procedure): (String, String, String, bool) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    let what = if is_procedure { "PROCEDURE" } else { "FUNCTION" };
    let mut sql = format!("{};\n\nALTER {what} {name} OWNER TO {owner};\n", body.trim_end());
    sql.push_str(&comment_on(what, &name, row.get(4)));
    Ok(Some(definition(Kind::Function, oid, name, sql)))
}

async fn index(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.pg_get_indexdef(c.oid),
                    pg_catalog.obj_description(c.oid, 'pg_class'),
                    (SELECT pg_catalog.quote_ident(s.spcname) FROM pg_catalog.pg_tablespace s WHERE s.oid = c.reltablespace)
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND c.relkind IN ('i', 'I')",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, body): (String, String) = (row.get(0), row.get(1));
    let mut sql = format!("{body};\n");
    if let Some(tablespace) = row.get::<_, Option<String>>(3) {
        sql.push_str(&format!("\nALTER INDEX {name} SET TABLESPACE {tablespace};\n"));
    }
    sql.push_str(&comment_on("INDEX", &name, row.get(2)));
    Ok(Some(definition(Kind::Index, oid, name, sql)))
}

async fn schema(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(n.nspowner)),
                    pg_catalog.obj_description(n.oid, 'pg_namespace')
             FROM pg_catalog.pg_namespace n
             WHERE n.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, owner): (String, String) = (row.get(0), row.get(1));
    let mut sql = format!("CREATE SCHEMA {name} AUTHORIZATION {owner};\n");
    sql.push_str(&comment_on("SCHEMA", &name, row.get(2)));
    Ok(Some(definition(Kind::Schema, oid, name, sql)))
}

async fn database(client: &Client, oid: u32, version_num: i32) -> Result<Option<Definition>, Error> {
    // 定序提供者從 15 起才有；ICU 地區設定的欄位在 17 改名
    let (provider, locale) = if version_num >= 170_000 {
        ("d.datlocprovider::text", "d.datlocale")
    } else if version_num >= 150_000 {
        ("d.datlocprovider::text", "d.daticulocale")
    } else {
        ("'c'::text", "NULL::text")
    };
    let rules = if version_num >= 160_000 { "d.daticurules" } else { "NULL::text" };
    let sql = format!(
        "SELECT d.datname, pg_catalog.pg_get_userbyid(d.datdba), pg_catalog.pg_encoding_to_char(d.encoding)::text,
                d.datcollate::text, d.datctype::text, d.datconnlimit, d.datistemplate, {provider}, {locale},
                pg_catalog.shobj_description(d.oid, 'pg_database'), d.datallowconn,
                (SELECT s.spcname::text FROM pg_catalog.pg_tablespace s
                 WHERE s.oid = d.dattablespace AND s.spcname <> 'pg_default'), {rules}
         FROM pg_catalog.pg_database d
         WHERE d.oid = $1"
    );
    let Some(row) = client.query_opt(&sql, &[&oid]).await? else { return Ok(None) };
    let name: String = row.get(0);
    let quoted = quote(&name);
    let mut lines = vec![
        format!("CREATE DATABASE {quoted}"),
        format!("    WITH OWNER = {}", quote(&row.get::<_, String>(1))),
        format!("    ENCODING = {}", literal(&row.get::<_, String>(2))),
        format!("    LC_COLLATE = {}", literal(&row.get::<_, String>(3))),
        format!("    LC_CTYPE = {}", literal(&row.get::<_, String>(4))),
    ];
    let locale: Option<String> = row.get(8);
    match (row.get::<_, String>(7).as_str(), locale) {
        ("i", Some(locale)) => {
            lines.push("    LOCALE_PROVIDER = icu".into());
            lines.push(format!("    ICU_LOCALE = {}", literal(&locale)));
            if let Some(rules) = row.get::<_, Option<String>>(12) {
                lines.push(format!("    ICU_RULES = {}", literal(&rules)));
            }
        }
        ("b", Some(locale)) => {
            lines.push("    LOCALE_PROVIDER = builtin".into());
            lines.push(format!("    BUILTIN_LOCALE = {}", literal(&locale)));
        }
        _ => {}
    }
    lines.push("    TEMPLATE = template0".into());
    if let Some(tablespace) = row.get::<_, Option<String>>(11) {
        lines.push(format!("    TABLESPACE = {}", quote(&tablespace)));
    }
    if !row.get::<_, bool>(10) {
        lines.push("    ALLOW_CONNECTIONS = false".into());
    }
    let limit: i32 = row.get(5);
    if limit >= 0 {
        lines.push(format!("    CONNECTION LIMIT = {limit}"));
    }
    if row.get::<_, bool>(6) {
        lines.push("    IS_TEMPLATE = true".into());
    }
    let mut sql = format!("{};\n", lines.join("\n"));
    sql.push_str(&comment_on("DATABASE", &quoted, row.get(9)));
    sql.push_str(&settings(client, &format!("DATABASE {quoted}"), oid, 0).await?);
    Ok(Some(definition(Kind::Database, oid, quoted, sql)))
}

async fn role(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let row = client
        .query_opt(
            "SELECT r.rolname, r.rolcanlogin, r.rolsuper, r.rolinherit, r.rolcreaterole, r.rolcreatedb,
                    r.rolreplication, r.rolbypassrls, r.rolconnlimit, r.rolvaliduntil::text,
                    pg_catalog.shobj_description(r.oid, 'pg_authid')
             FROM pg_catalog.pg_roles r
             WHERE r.oid = $1",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get(0);
    let quoted = quote(&name);
    let flag = |index: usize, on: &'static str, off: &'static str| if row.get::<_, bool>(index) { on } else { off };
    let mut options = vec![
        flag(1, "LOGIN", "NOLOGIN"),
        flag(2, "SUPERUSER", "NOSUPERUSER"),
        flag(3, "INHERIT", "NOINHERIT"),
        flag(4, "CREATEROLE", "NOCREATEROLE"),
        flag(5, "CREATEDB", "NOCREATEDB"),
        flag(6, "REPLICATION", "NOREPLICATION"),
        flag(7, "BYPASSRLS", "NOBYPASSRLS"),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    let limit: i32 = row.get(8);
    if limit >= 0 {
        options.push(format!("CONNECTION LIMIT {limit}"));
    }
    if let Some(until) = row.get::<_, Option<String>>(9) {
        options.push(format!("VALID UNTIL {}", literal(&until)));
    }
    let mut sql =
        format!("-- 密碼不會輸出，建立後請另外設定\nCREATE ROLE {quoted} WITH\n    {};\n", options.join("\n    "));

    let groups = client
        .query(
            // 16 起每筆成員關係可以另外決定要不要繼承與切換
            "SELECT DISTINCT g.rolname, m.admin_option,
                    (pg_catalog.to_jsonb(m) ->> 'inherit_option')::bool IS DISTINCT FROM r.rolinherit
                        AND pg_catalog.to_jsonb(m) ->> 'inherit_option' IS NOT NULL,
                    COALESCE((pg_catalog.to_jsonb(m) ->> 'inherit_option')::bool, true),
                    pg_catalog.to_jsonb(m) ->> 'set_option' = 'false'
             FROM pg_catalog.pg_auth_members m
             JOIN pg_catalog.pg_roles g ON g.oid = m.roleid
             JOIN pg_catalog.pg_roles r ON r.oid = m.member
             WHERE m.member = $1
             ORDER BY g.rolname",
            &[&oid],
        )
        .await?;
    if !groups.is_empty() {
        sql.push('\n');
    }
    for group in &groups {
        let mut options = Vec::new();
        if group.get(1) {
            options.push("ADMIN OPTION");
        }
        if group.get(2) {
            options.push(if group.get(3) { "INHERIT TRUE" } else { "INHERIT FALSE" });
        }
        if group.get::<_, Option<bool>>(4) == Some(true) {
            options.push("SET FALSE");
        }
        let with = if options.is_empty() { String::new() } else { format!(" WITH {}", options.join(", ")) };
        sql.push_str(&format!("GRANT {} TO {quoted}{with};\n", quote(&group.get::<_, String>(0))));
    }
    sql.push_str(&comment_on("ROLE", &quoted, row.get(10)));
    sql.push_str(&settings(client, &format!("ROLE {quoted}"), 0, oid).await?);
    Ok(Some(definition(Kind::Role, oid, quoted, sql)))
}

async fn table(client: &Client, oid: u32) -> Result<Option<Definition>, Error> {
    let head = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    c.relpersistence::text,
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.relowner)),
                    pg_catalog.obj_description(c.oid, 'pg_class'),
                    CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END,
                    CASE WHEN c.relispartition THEN pg_catalog.pg_get_expr(c.relpartbound, c.oid) END,
                    (SELECT pg_catalog.string_agg(
                                pg_catalog.quote_ident(pn.nspname) || '.' || pg_catalog.quote_ident(pc.relname),
                                ', ' ORDER BY i.inhseqno)
                     FROM pg_catalog.pg_inherits i
                     JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
                     JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
                     WHERE i.inhrelid = c.oid),
                    c.reloptions,
                    (SELECT pg_catalog.array_agg('toast.' || o) FROM pg_catalog.pg_class x, pg_catalog.unnest(x.reloptions) o
                     WHERE x.oid = c.reltoastrelid),
                    (SELECT pg_catalog.quote_ident(s.spcname) FROM pg_catalog.pg_tablespace s WHERE s.oid = c.reltablespace),
                    (SELECT pg_catalog.quote_ident(a.amname) FROM pg_catalog.pg_am a WHERE a.oid = c.relam AND a.amname <> 'heap'),
                    CASE WHEN c.reloftype <> 0 THEN pg_catalog.format_type(c.reloftype, NULL) END
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND c.relkind IN ('r', 'p')",
            &[&oid],
        )
        .await?;
    let Some(head) = head else { return Ok(None) };
    let name: String = head.get(0);
    let persistence = match head.get::<_, String>(1).as_str() {
        "u" => "UNLOGGED ",
        "t" => "TEMPORARY ",
        _ => "",
    };
    let owner: String = head.get(2);
    let partition_key: Option<String> = head.get(4);
    let partition_bound: Option<String> = head.get(5);
    let parents: Option<String> = head.get(6);
    let of_type: Option<String> = head.get(11);
    // 18 起非空約束可以先不驗證，或不套用到子資料表
    let loose = client
        .query(
            "SELECT pg_catalog.quote_ident(a.attname), pg_catalog.quote_ident(k.conname), pg_catalog.pg_get_constraintdef(k.oid, true)
             FROM pg_catalog.pg_constraint k
             JOIN pg_catalog.pg_attribute a ON a.attrelid = k.conrelid AND a.attnum = k.conkey[1]
             WHERE k.conrelid = $1 AND k.contype = 'n' AND k.conislocal AND (NOT k.convalidated OR k.connoinherit)
             ORDER BY k.conname",
            &[&oid],
        )
        .await?;

    let columns = client
        .query(
            "SELECT pg_catalog.quote_ident(a.attname),
                    pg_catalog.format_type(a.atttypid, a.atttypmod),
                    a.attnotnull,
                    pg_catalog.pg_get_expr(d.adbin, d.adrelid),
                    a.attidentity::text,
                    a.attgenerated::text,
                    CASE WHEN a.attcollation <> t.typcollation
                         THEN (SELECT pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(co.collname)
                               FROM pg_catalog.pg_collation co
                               JOIN pg_catalog.pg_namespace cn ON cn.oid = co.collnamespace
                               WHERE co.oid = a.attcollation)
                    END,
                    pg_catalog.col_description(a.attrelid, a.attnum),
                    a.attidentity = '' AND a.atttypid IN (21, 23, 20)
                        AND pg_catalog.pg_get_serial_sequence($2, a.attname) IS NOT NULL
                        AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) LIKE 'nextval(%',
                    a.atttypid
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped AND a.attislocal
             ORDER BY a.attnum",
            &[&oid, &name],
        )
        .await?;

    let mut items = Vec::new();
    let mut column_comments = Vec::new();
    for column in &columns {
        let column_name: String = column.get(0);
        let is_serial: bool = column.get::<_, Option<bool>>(8).unwrap_or(false);
        let data_type: String = if is_serial {
            match column.get::<_, u32>(9) {
                21 => "smallserial".into(),
                20 => "bigserial".into(),
                _ => "serial".into(),
            }
        } else {
            column.get(1)
        };
        // 沿用複合型別的資料表，型別與定序由型別決定，只列出另外設定的欄位
        let plain = format!("    {column_name} WITH OPTIONS");
        let mut line = if of_type.is_some() { plain.clone() } else { format!("    {column_name} {data_type}") };
        if of_type.is_none()
            && let Some(collation) = column.get::<_, Option<String>>(6) {
            line.push_str(&format!(" COLLATE {collation}"));
        }
        let default: Option<String> = column.get(3);
        match (column.get::<_, String>(4).as_str(), column.get::<_, String>(5).as_str(), default) {
            ("a", _, _) => line.push_str(" GENERATED ALWAYS AS IDENTITY"),
            ("d", _, _) => line.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
            (_, "s", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) STORED")),
            (_, "v", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) VIRTUAL")),
            (_, _, Some(expr)) if !is_serial => line.push_str(&format!(" DEFAULT {expr}")),
            _ => {}
        }
        if column.get::<_, bool>(2) && !is_serial && !loose.iter().any(|k| k.get::<_, &str>(0) == column_name) {
            line.push_str(" NOT NULL");
        }
        if of_type.is_none() || line != plain {
            items.push(line);
        }
        if let Some(text) = column.get::<_, Option<String>>(7) {
            column_comments.push(format!("COMMENT ON COLUMN {name}.{column_name} IS {};\n", literal(&text)));
        }
    }

    // 非空約束從 18 起也存在約束目錄，這裡只取五種具名約束，避免重複輸出
    let constraints = client
        .query(
            "SELECT pg_catalog.quote_ident(k.conname), pg_catalog.pg_get_constraintdef(k.oid, true), i.reloptions,
                    (SELECT pg_catalog.quote_ident(s.spcname) FROM pg_catalog.pg_tablespace s WHERE s.oid = i.reltablespace)
             FROM pg_catalog.pg_constraint k
             LEFT JOIN pg_catalog.pg_class i ON i.oid = k.conindid AND k.contype IN ('p', 'u')
             WHERE k.conrelid = $1 AND k.contype IN ('p', 'u', 'c', 'f', 'x') AND k.conislocal
             ORDER BY CASE k.contype WHEN 'p' THEN 0 WHEN 'u' THEN 1 WHEN 'c' THEN 2 WHEN 'x' THEN 3 ELSE 4 END,
                      k.conname",
            &[&oid],
        )
        .await?;
    for constraint in &constraints {
        let body = index_constraint(constraint.get(1), constraint.get(2), constraint.get(3));
        items.push(format!("    CONSTRAINT {} {body}", constraint.get::<_, String>(0)));
    }

    let mut sql = match (&partition_bound, &parents) {
        (Some(bound), Some(parent)) => {
            let body = if items.is_empty() { String::new() } else { format!(" (\n{}\n)", items.join(",\n")) };
            format!("CREATE {persistence}TABLE {name} PARTITION OF {parent}{body}\n    {bound}")
        }
        _ if of_type.is_some() => {
            let body = if items.is_empty() { String::new() } else { format!(" (\n{}\n)", items.join(",\n")) };
            format!("CREATE {persistence}TABLE {name} OF {}{body}", of_type.unwrap_or_default())
        }
        _ => {
            let mut text = format!("CREATE {persistence}TABLE {name} (\n{}\n)", items.join(",\n"));
            if let Some(parents) = &parents {
                text.push_str(&format!("\nINHERITS ({parents})"));
            }
            text
        }
    };
    if let Some(key) = partition_key {
        sql.push_str(&format!("\nPARTITION BY {key}"));
    }
    if let Some(method) = head.get::<_, Option<String>>(10) {
        sql.push_str(&format!("\nUSING {method}"));
    }
    let mut options: Vec<String> = head.get::<_, Option<Vec<String>>>(7).unwrap_or_default();
    options.extend(head.get::<_, Option<Vec<String>>>(8).unwrap_or_default());
    let options = with_options(Some(options));
    if !options.is_empty() {
        sql.push_str(&format!("\n{options}"));
    }
    if let Some(tablespace) = head.get::<_, Option<String>>(9) {
        sql.push_str(&format!("\nTABLESPACE {tablespace}"));
    }
    sql.push_str(";\n");

    let indexes = client
        .query(
            "SELECT pg_catalog.pg_get_indexdef(i.indexrelid)
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
             WHERE i.indrelid = $1
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conindid = i.indexrelid)
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_inherits h WHERE h.inhrelid = i.indexrelid)
             ORDER BY c.relname",
            &[&oid],
        )
        .await?;
    if !indexes.is_empty() {
        sql.push('\n');
    }
    for index in &indexes {
        sql.push_str(&format!("{};\n", index.get::<_, String>(0)));
    }

    if !loose.is_empty() {
        sql.push('\n');
    }
    for constraint in &loose {
        let (key, body): (String, String) = (constraint.get(1), constraint.get(2));
        sql.push_str(&format!("ALTER TABLE {name} ADD CONSTRAINT {key} {body};\n"));
    }
    sql.push_str(&format!("\nALTER TABLE {name} OWNER TO {owner};\n"));
    sql.push_str(&comment_on("TABLE", &name, head.get(3)));
    if !column_comments.is_empty() && head.get::<_, Option<String>>(3).is_none() {
        sql.push('\n');
    }
    for comment in column_comments {
        sql.push_str(&comment);
    }
    let tuned = client
        .query(
            "SELECT pg_catalog.quote_ident(a.attname), NULLIF(a.attstattarget, -1)::int4,
                    CASE WHEN a.attstorage <> t.typstorage
                         THEN CASE a.attstorage WHEN 'p' THEN 'PLAIN' WHEN 'e' THEN 'EXTERNAL' WHEN 'x' THEN 'EXTENDED' ELSE 'MAIN' END END,
                    CASE pg_catalog.to_jsonb(a) ->> 'attcompression' WHEN 'p' THEN 'pglz' WHEN 'l' THEN 'lz4' END,
                    -- 伺服器自己維護的選項不輸出
                    (SELECT pg_catalog.string_agg(o, ', ') FROM pg_catalog.unnest(a.attoptions) o WHERE o LIKE 'n\\_distinct%')
             FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
               AND (COALESCE(a.attstattarget, -1) <> -1 OR a.attstorage <> t.typstorage
                    OR pg_catalog.array_to_string(a.attoptions, ',') LIKE '%n\\_distinct%'
                    OR COALESCE(pg_catalog.to_jsonb(a) ->> 'attcompression', '') <> '')
             ORDER BY a.attnum",
            &[&oid],
        )
        .await?;
    if !tuned.is_empty() {
        sql.push('\n');
    }
    for column in &tuned {
        let column_name: String = column.get(0);
        if let Some(target) = column.get::<_, Option<i32>>(1) {
            sql.push_str(&format!("ALTER TABLE {name} ALTER COLUMN {column_name} SET STATISTICS {target};\n"));
        }
        if let Some(storage) = column.get::<_, Option<String>>(2) {
            sql.push_str(&format!("ALTER TABLE {name} ALTER COLUMN {column_name} SET STORAGE {storage};\n"));
        }
        if let Some(compression) = column.get::<_, Option<String>>(3) {
            sql.push_str(&format!("ALTER TABLE {name} ALTER COLUMN {column_name} SET COMPRESSION {compression};\n"));
        }
        if let Some(options) = column.get::<_, Option<String>>(4) {
            sql.push_str(&format!("ALTER TABLE {name} ALTER COLUMN {column_name} SET ({options});\n"));
        }
    }
    let security = client
        .query_one(
            "SELECT c.relrowsecurity, c.relforcerowsecurity FROM pg_catalog.pg_class c WHERE c.oid = $1",
            &[&oid],
        )
        .await?;
    if security.get::<_, bool>(0) {
        sql.push_str(&format!("\nALTER TABLE {name} ENABLE ROW LEVEL SECURITY;\n"));
    }
    if security.get::<_, bool>(1) {
        sql.push_str(&format!("ALTER TABLE {name} FORCE ROW LEVEL SECURITY;\n"));
    }
    Ok(Some(definition(Kind::Table, oid, name, sql)))
}

/// 標成跟著擴充套件移除的關係
async fn extension_links(client: &Client, kind: Kind, oid: u32) -> Result<String, Error> {
    if !matches!(kind, Kind::Function | Kind::Trigger | Kind::MatView | Kind::Index) {
        return Ok(String::new());
    }
    let rows = client
        .query(
            &format!(
                "SELECT pg_catalog.quote_ident(e.extname) FROM pg_catalog.pg_depend d
                 JOIN pg_catalog.pg_extension e ON e.oid = d.refobjid
                 WHERE d.classid = 'pg_catalog.{}'::regclass AND d.objid = $1
                   AND d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.deptype = 'x' ORDER BY 1",
                kind.catalog()
            ),
            &[&oid],
        )
        .await?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let target = crate::ops::resolve(client, kind, oid).await?;
    let Some(Ok(what)) = target.as_ref().map(crate::ops::object_ref) else { return Ok(String::new()) };
    let lines: Vec<String> =
        rows.iter().map(|r| format!("ALTER {what} DEPENDS ON EXTENSION {};\n", r.get::<_, String>(0))).collect();
    Ok(format!("\n{}", lines.concat()))
}

/// 取得物件的建立語句；物件不存在時回傳 None
pub async fn definition_of(
    client: &Client,
    kind: Kind,
    oid: u32,
    version_num: i32,
) -> Result<Option<Definition>, Error> {
    let found = match kind {
        Kind::Database => database(client, oid, version_num).await?,
        Kind::Schema => schema(client, oid).await?,
        Kind::Table => table(client, oid).await?,
        Kind::View | Kind::MatView => view(client, oid, kind).await?,
        Kind::Index => index(client, oid).await?,
        Kind::Function => function(client, oid).await?,
        Kind::Role => role(client, oid).await?,
        _ => crate::structure::definition_of(client, kind, oid).await?,
    };
    let Some(mut found) = found else { return Ok(None) };
    found.sql.push_str(&grants(client, kind, oid, &found.qualified_name).await?);
    found.sql.push_str(&security_labels(client, kind, oid).await?);
    found.sql.push_str(&extension_links(client, kind, oid).await?);
    // 語句裡一律加引號，畫面標題顯示原本的名稱
    if matches!(kind, Kind::Database | Kind::Role)
        && let Some(name) = found.qualified_name.strip_prefix('"').and_then(|n| n.strip_suffix('"'))
    {
        found.qualified_name = name.replace("\"\"", "\"");
    }
    Ok(Some(found))
}
