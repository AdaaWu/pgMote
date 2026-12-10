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

async fn view(client: &Client, oid: u32, kind: Kind) -> Result<Option<Definition>, Error> {
    let materialized = kind == Kind::MatView;
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    c.relispopulated, pg_catalog.pg_get_viewdef(c.oid, true),
                    pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(c.relowner)),
                    pg_catalog.obj_description(c.oid, 'pg_class')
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
    let mut sql = format!("{create} {name} AS\n{body}{data};\n\nALTER {what} {name} OWNER TO {owner};\n");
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
                    pg_catalog.obj_description(c.oid, 'pg_class')
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND c.relkind IN ('i', 'I')",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let (name, body): (String, String) = (row.get(0), row.get(1));
    let mut sql = format!("{body};\n");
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
    let sql = format!(
        "SELECT d.datname, pg_catalog.pg_get_userbyid(d.datdba), pg_catalog.pg_encoding_to_char(d.encoding)::text,
                d.datcollate::text, d.datctype::text, d.datconnlimit, d.datistemplate, {provider}, {locale},
                pg_catalog.shobj_description(d.oid, 'pg_database')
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
        }
        ("b", Some(locale)) => {
            lines.push("    LOCALE_PROVIDER = builtin".into());
            lines.push(format!("    BUILTIN_LOCALE = {}", literal(&locale)));
        }
        _ => {}
    }
    lines.push("    TEMPLATE = template0".into());
    let limit: i32 = row.get(5);
    if limit >= 0 {
        lines.push(format!("    CONNECTION LIMIT = {limit}"));
    }
    if row.get::<_, bool>(6) {
        lines.push("    IS_TEMPLATE = true".into());
    }
    let mut sql = format!("{};\n", lines.join("\n"));
    sql.push_str(&comment_on("DATABASE", &quoted, row.get(9)));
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
            "SELECT g.rolname
             FROM pg_catalog.pg_auth_members m
             JOIN pg_catalog.pg_roles g ON g.oid = m.roleid
             WHERE m.member = $1
             ORDER BY g.rolname",
            &[&oid],
        )
        .await?;
    if !groups.is_empty() {
        sql.push('\n');
    }
    for group in &groups {
        sql.push_str(&format!("GRANT {} TO {quoted};\n", quote(&group.get::<_, String>(0))));
    }
    sql.push_str(&comment_on("ROLE", &quoted, row.get(10)));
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
                     WHERE i.inhrelid = c.oid)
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
        let mut line = format!("    {column_name} {data_type}");
        if let Some(collation) = column.get::<_, Option<String>>(6) {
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
        if column.get::<_, bool>(2) && !is_serial {
            line.push_str(" NOT NULL");
        }
        items.push(line);
        if let Some(text) = column.get::<_, Option<String>>(7) {
            column_comments.push(format!("COMMENT ON COLUMN {name}.{column_name} IS {};\n", literal(&text)));
        }
    }

    // 非空約束從 18 起也存在約束目錄，這裡只取五種具名約束，避免重複輸出
    let constraints = client
        .query(
            "SELECT pg_catalog.quote_ident(k.conname), pg_catalog.pg_get_constraintdef(k.oid, true)
             FROM pg_catalog.pg_constraint k
             WHERE k.conrelid = $1 AND k.contype IN ('p', 'u', 'c', 'f', 'x') AND k.conislocal
             ORDER BY CASE k.contype WHEN 'p' THEN 0 WHEN 'u' THEN 1 WHEN 'c' THEN 2 WHEN 'x' THEN 3 ELSE 4 END,
                      k.conname",
            &[&oid],
        )
        .await?;
    for constraint in &constraints {
        items.push(format!("    CONSTRAINT {} {}", constraint.get::<_, String>(0), constraint.get::<_, String>(1)));
    }

    let mut sql = match (&partition_bound, &parents) {
        (Some(bound), Some(parent)) => {
            let body = if items.is_empty() { String::new() } else { format!(" (\n{}\n)", items.join(",\n")) };
            format!("CREATE {persistence}TABLE {name} PARTITION OF {parent}{body}\n    {bound}")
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

    sql.push_str(&format!("\nALTER TABLE {name} OWNER TO {owner};\n"));
    sql.push_str(&comment_on("TABLE", &name, head.get(3)));
    if !column_comments.is_empty() && head.get::<_, Option<String>>(3).is_none() {
        sql.push('\n');
    }
    for comment in column_comments {
        sql.push_str(&comment);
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

/// 取得物件的建立語句；物件不存在時回傳 None
pub async fn definition_of(
    client: &Client,
    kind: Kind,
    oid: u32,
    version_num: i32,
) -> Result<Option<Definition>, Error> {
    match kind {
        Kind::Database => database(client, oid, version_num).await,
        Kind::Schema => schema(client, oid).await,
        Kind::Table => table(client, oid).await,
        Kind::View | Kind::MatView => view(client, oid, kind).await,
        Kind::Index => index(client, oid).await,
        Kind::Function => function(client, oid).await,
        Kind::Role => role(client, oid).await,
        _ => crate::structure::definition_of(client, kind, oid).await,
    }
}
