//! EPAS 專屬物件：清單、定義與語句；照官方文件撰寫，沒有在真的 EDB 上跑過

use pgmote_shared::{Definition, EdbStatement, KindCount, ObjectItem, PackageMember};
use tokio_postgres::{Client, Error};

use crate::{
    dbms_scheduler,
    ident::{literal, quote},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdbKind {
    Package,
    Synonym,
    CompoundTrigger,
    ResourceGroup,
}

impl EdbKind {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "package" => Self::Package,
            "synonym" => Self::Synonym,
            "compound_trigger" => Self::CompoundTrigger,
            "resource_group" => Self::ResourceGroup,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Synonym => "synonym",
            Self::CompoundTrigger => "compound_trigger",
            Self::ResourceGroup => "resource_group",
        }
    }

    /// 清單需要上層 schema 或資料表
    pub fn needs_parent(self) -> bool {
        self != Self::ResourceGroup
    }

    /// 可用的語句樣板
    pub fn has_action(self, action: &str) -> bool {
        let actions: &[&str] = match self {
            Self::Package => &["replace_spec", "replace_body", "drop_body", "drop"],
            Self::Synonym => &["replace", "owner", "drop"],
            Self::CompoundTrigger => &["replace", "enable", "disable", "rename", "drop"],
            Self::ResourceGroup => &["limits", "rename", "drop"],
        };
        actions.contains(&action)
    }
}

pub async fn list(client: &Client, kind: EdbKind, parent: u32) -> Result<Vec<ObjectItem>, Error> {
    let sql = match kind {
        EdbKind::Package => {
            "SELECT n.oid, n.nspname::text, pg_catalog.pg_get_userbyid(n.nspowner)::text, NULL::text
             FROM pg_catalog.pg_namespace n
             WHERE n.nspparent = $1 AND n.nspobjecttype = 0 AND NOT n.nspcompoundtrigger
             ORDER BY 2"
        }
        EdbKind::Synonym => {
            "SELECT s.oid, s.synname::text, pg_catalog.pg_get_userbyid(s.synowner)::text,
                    pg_catalog.concat_ws('.', NULLIF(s.synobjschema::text, ''), s.synobjname::text)
                    || COALESCE('@' || NULLIF(s.synlink, ''), '')
             FROM pg_catalog.pg_synonym s
             WHERE s.synnamespace = $1
             ORDER BY 2"
        }
        EdbKind::CompoundTrigger => {
            "SELECT t.oid, t.tgname::text, pg_catalog.pg_get_userbyid(c.relowner)::text,
                    CASE t.tgenabled WHEN 'D' THEN '已停用' END
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             WHERE t.tgrelid = $1 AND NOT t.tgisinternal AND t.tgpackageoid <> 0
             ORDER BY 2"
        }
        EdbKind::ResourceGroup => {
            "SELECT g.oid, g.rgrpname::text, ''::text, NULL::text
             FROM pg_catalog.edb_resource_group g
             WHERE $1::oid = 0
             ORDER BY 2"
        }
    };
    let parent = if kind.needs_parent() { parent } else { 0 };
    let rows = client.query(sql, &[&parent]).await?;
    Ok(rows
        .iter()
        .map(|row| ObjectItem {
            oid: row.get(0),
            kind: kind.as_str().to_owned(),
            name: row.get(1),
            owner: row.get(2),
            signature: None,
            estimated_rows: None,
            note: row.get(3),
        })
        .collect())
}

/// Package 與 Compound Trigger 佔用的 schema，不是使用者建的
pub async fn implicit_schemas(client: &Client) -> Result<Vec<u32>, Error> {
    let rows = client.query("SELECT n.oid FROM pg_catalog.pg_namespace n WHERE n.nspparent <> 0", &[]).await?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// EPAS 內建、當成系統 schema 顯示的名稱
pub fn is_catalog_schema(name: &str) -> bool {
    matches!(name, "sys" | "dbms_job_procedure" | "pgagent")
}

pub async fn counts(client: &Client, schema: u32) -> Result<Vec<KindCount>, Error> {
    let row = client
        .query_one(
            "SELECT (SELECT count(*) FROM pg_catalog.pg_namespace n
                     WHERE n.nspparent = $1 AND n.nspobjecttype = 0 AND NOT n.nspcompoundtrigger),
                    (SELECT count(*) FROM pg_catalog.pg_synonym s WHERE s.synnamespace = $1)",
            &[&schema],
        )
        .await?;
    let item = |kind: EdbKind, at: usize| KindCount { kind: kind.as_str().to_owned(), count: row.get(at) };
    Ok(vec![item(EdbKind::Package, 0), item(EdbKind::Synonym, 1)])
}

pub async fn members(client: &Client, oid: u32) -> Result<Vec<PackageMember>, Error> {
    let mut items: Vec<PackageMember> = client
        .query(
            "SELECT CASE p.prokind WHEN 'p' THEN 'procedure' ELSE 'function' END, p.proname::text,
                    pg_catalog.pg_get_function_identity_arguments(p.oid),
                    CASE WHEN p.prokind <> 'p' THEN pg_catalog.pg_get_function_result(p.oid) END,
                    p.proaccess::text = '+'
             FROM pg_catalog.pg_proc p WHERE p.pronamespace = $1
             ORDER BY 1, 2, 3",
            &[&oid],
        )
        .await?
        .iter()
        .map(|row| PackageMember {
            kind: row.get(0),
            name: row.get(1),
            detail: row.get(2),
            returns: row.get(3),
            public: row.get::<_, Option<bool>>(4).unwrap_or_default(),
        })
        .collect();
    let variables = client
        .query(
            "SELECT v.varname::text, pg_catalog.format_type(v.vartype, NULL), v.varaccess::text = '+'
             FROM pg_catalog.edb_variable v WHERE v.varpackage = $1
             ORDER BY v.varseq",
            &[&oid],
        )
        .await?;
    items.extend(variables.iter().map(|row| PackageMember {
        kind: "variable".into(),
        name: row.get(0),
        detail: row.get(1),
        returns: None,
        public: row.get::<_, Option<bool>>(2).unwrap_or_default(),
    }));
    Ok(items)
}

struct Package {
    /// 含 schema 的名稱
    name: String,
    short: String,
    head: String,
    body: Option<String>,
    definer: bool,
    comment: Option<String>,
}

impl Package {
    async fn read(client: &Client, oid: u32) -> Result<Option<Self>, Error> {
        let row = client
            .query_opt(
                "SELECT pg_catalog.quote_ident(s.nspname) || '.' || pg_catalog.quote_ident(n.nspname),
                        pg_catalog.quote_ident(n.nspname),
                        pg_catalog.edb_get_packageheaddef(n.oid)::text, pg_catalog.edb_get_packagebodydef(n.oid)::text,
                        n.nspsecdef, pg_catalog.obj_description(n.oid, 'pg_namespace')
                 FROM pg_catalog.pg_namespace n
                 JOIN pg_catalog.pg_namespace s ON s.oid = n.nspparent
                 WHERE n.oid = $1 AND n.nspobjecttype = 0 AND NOT n.nspcompoundtrigger",
                &[&oid],
            )
            .await?;
        Ok(row.map(|row| Self {
            name: row.get(0),
            short: row.get(1),
            head: row.get::<_, Option<String>>(2).unwrap_or_default(),
            body: row.get::<_, Option<String>>(3).filter(|body| !body.trim().is_empty()),
            definer: row.get::<_, Option<bool>>(4).unwrap_or(true),
            comment: row.get(5),
        }))
    }

    fn spec(&self) -> String {
        let auth = if self.definer { "" } else { " AUTHID CURRENT_USER" };
        format!("CREATE OR REPLACE PACKAGE {}{auth} IS\n{}\nEND {};\n", self.name, inner(&self.head), self.short)
    }

    fn body(&self) -> String {
        let body = self.body.as_deref().map_or("    NULL;", inner);
        format!("CREATE OR REPLACE PACKAGE BODY {} IS\n{body}\nEND {};\n", self.name, self.short)
    }
}

fn inner(text: &str) -> &str {
    text.trim_matches(['\n', '\r']).trim_end()
}

struct CompoundTrigger {
    short: String,
    table: String,
    source: String,
    enabled: String,
    comment: Option<String>,
}

impl CompoundTrigger {
    async fn read(client: &Client, oid: u32) -> Result<Option<Self>, Error> {
        let row = client
            .query_opt(
                "SELECT pg_catalog.quote_ident(t.tgname),
                        pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                        pg_catalog.pg_get_triggerdef(t.oid), t.tgenabled::text,
                        pg_catalog.obj_description(t.oid, 'pg_trigger')
                 FROM pg_catalog.pg_trigger t
                 JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE t.oid = $1 AND t.tgpackageoid <> 0",
                &[&oid],
            )
            .await?;
        Ok(row.map(|row| Self {
            short: row.get(0),
            table: row.get(1),
            source: row.get(2),
            enabled: row.get(3),
            comment: row.get(4),
        }))
    }

    fn sql(&self) -> String {
        let source = self.source.trim();
        let body = source.strip_prefix("CREATE TRIGGER").map(|rest| format!("CREATE OR REPLACE TRIGGER{rest}"));
        let body = body.unwrap_or_else(|| source.to_owned());
        format!("{};\n", body.trim_end_matches(';'))
    }
}

struct Synonym {
    name: String,
    target: String,
}

impl Synonym {
    async fn read(client: &Client, oid: u32) -> Result<Option<Self>, Error> {
        let row = client
            .query_opt(
                "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(s.synname),
                        COALESCE(pg_catalog.quote_ident(NULLIF(s.synobjschema::text, '')) || '.', '')
                        || pg_catalog.quote_ident(s.synobjname::text)
                        || COALESCE('@' || pg_catalog.quote_ident(NULLIF(s.synlink, '')), '')
                 FROM pg_catalog.pg_synonym s
                 JOIN pg_catalog.pg_namespace n ON n.oid = s.synnamespace
                 WHERE s.oid = $1",
                &[&oid],
            )
            .await?;
        Ok(row.map(|row| Self { name: row.get(0), target: row.get(1) }))
    }

    fn sql(&self) -> String {
        format!("CREATE OR REPLACE SYNONYM {} FOR {};\n", self.name, self.target)
    }
}

struct ResourceGroup {
    name: String,
    cpu: f64,
    dirty: f64,
}

impl ResourceGroup {
    async fn read(client: &Client, oid: u32) -> Result<Option<Self>, Error> {
        let row = client
            .query_opt(
                "SELECT pg_catalog.quote_ident(g.rgrpname), g.rgrpcpuratelimit::float8, g.rgrpdirtyratelimit::float8
                 FROM pg_catalog.edb_resource_group g WHERE g.oid = $1",
                &[&oid],
            )
            .await?;
        Ok(row.map(|row| Self { name: row.get(0), cpu: row.get(1), dirty: row.get(2) }))
    }
}

/// 官方語法一次只能設一項
fn limits(name: &str, cpu: f64, dirty: f64) -> String {
    format!(
        "ALTER RESOURCE GROUP {name} SET cpu_rate_limit = {cpu};\nALTER RESOURCE GROUP {name} SET dirty_rate_limit = {dirty};\n"
    )
}

pub async fn definition(client: &Client, kind: EdbKind, oid: u32) -> Result<Option<Definition>, Error> {
    let found = match kind {
        EdbKind::Package => Package::read(client, oid).await?.map(|p| {
            let mut sql = p.spec();
            if p.body.is_some() {
                sql.push_str(&format!("\n{}", p.body()));
            }
            if let Some(comment) = &p.comment {
                sql.push_str(&format!("\nCOMMENT ON PACKAGE {} IS {};\n", p.name, literal(comment)));
            }
            (p.name, sql)
        }),
        EdbKind::Synonym => Synonym::read(client, oid).await?.map(|s| (s.name.clone(), s.sql())),
        EdbKind::CompoundTrigger => CompoundTrigger::read(client, oid).await?.map(|t| {
            let mut sql = t.sql();
            let state = match t.enabled.as_str() {
                "D" => Some("DISABLE"),
                "A" => Some("ENABLE ALWAYS"),
                "R" => Some("ENABLE REPLICA"),
                _ => None,
            };
            if let Some(state) = state {
                sql.push_str(&format!("\nALTER TABLE {} {state} TRIGGER {};\n", t.table, t.short));
            }
            if let Some(comment) = &t.comment {
                sql.push_str(&format!("\nCOMMENT ON TRIGGER {} ON {} IS {};\n", t.short, t.table, literal(comment)));
            }
            (format!("{} ON {}", t.short, t.table), sql)
        }),
        EdbKind::ResourceGroup => ResourceGroup::read(client, oid).await?.map(|g| {
            let sql = format!("CREATE RESOURCE GROUP {};\n{}", g.name, limits(&g.name, g.cpu, g.dirty));
            (g.name, sql)
        }),
    };
    Ok(found.map(|(qualified_name, sql)| Definition { kind: kind.as_str().to_owned(), oid, qualified_name, sql }))
}

/// 修改既有物件的語句；動作要先用 `has_action` 檢查
pub async fn script(client: &Client, kind: EdbKind, oid: u32, action: &str) -> Result<Option<String>, Error> {
    const NEW_NAME: &str = "-- 把 new_name 換成新的名稱\n";
    Ok(match kind {
        EdbKind::Package => Package::read(client, oid).await?.map(|p| match action {
            "replace_spec" => p.spec(),
            "replace_body" => p.body(),
            "drop_body" => format!("DROP PACKAGE BODY {};\n", p.name),
            _ => format!("DROP PACKAGE {};\n", p.name),
        }),
        EdbKind::Synonym => Synonym::read(client, oid).await?.map(|s| match action {
            "replace" => s.sql(),
            "owner" => format!("-- 把 new_owner 換成新的擁有者\nALTER SYNONYM {} OWNER TO new_owner;\n", s.name),
            _ => format!("DROP SYNONYM {};\n", s.name),
        }),
        EdbKind::CompoundTrigger => CompoundTrigger::read(client, oid).await?.map(|t| match action {
            "replace" => t.sql(),
            "enable" => format!("ALTER TABLE {} ENABLE TRIGGER {};\n", t.table, t.short),
            "disable" => format!("ALTER TABLE {} DISABLE TRIGGER {};\n", t.table, t.short),
            "rename" => format!("{NEW_NAME}ALTER TRIGGER {} ON {} RENAME TO new_name;\n", t.short, t.table),
            _ => format!("DROP TRIGGER {} ON {};\n", t.short, t.table),
        }),
        EdbKind::ResourceGroup => ResourceGroup::read(client, oid).await?.map(|g| match action {
            "limits" => format!("-- 0 代表不限\n{}", limits(&g.name, g.cpu, g.dirty)),
            "rename" => format!("{NEW_NAME}ALTER RESOURCE GROUP {} RENAME TO new_name;\n", g.name),
            _ => format!("DROP RESOURCE GROUP {};\n", g.name),
        }),
    })
}

/// 不能產生語句的原因：欄位與說明
pub type Invalid = (&'static str, &'static str);

pub(crate) fn name<'a>(field: &'static str, text: &'a str) -> Result<&'a str, Invalid> {
    let text = text.trim();
    if text.is_empty() {
        return Err((field, "不可空白"));
    }
    if text.chars().any(char::is_control) {
        return Err((field, "不可含有控制字元"));
    }
    Ok(text)
}

fn limit(field: &'static str, value: Option<f64>) -> Result<f64, Invalid> {
    match value.unwrap_or_default() {
        v if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err((field, "必須是 0 以上的數字")),
    }
}

/// 建立物件與操作排程器的語句
pub fn statement(request: &EdbStatement) -> Result<String, Invalid> {
    let qualified = |schema: &str, short: &str| -> Result<String, Invalid> {
        Ok(format!("{}.{}", quote(name("schema", schema)?), quote(name("name", short)?)))
    };
    Ok(match request {
        EdbStatement::Package { schema, name: short } => {
            let (full, short) = (qualified(schema, short)?, quote(short.trim()));
            format!(
                "CREATE OR REPLACE PACKAGE {full} IS
    FUNCTION add_one(p_value IN INTEGER) RETURN INTEGER;
END {short};

CREATE OR REPLACE PACKAGE BODY {full} IS
    FUNCTION add_one(p_value IN INTEGER) RETURN INTEGER IS
    BEGIN
        RETURN p_value + 1;
    END;
END {short};
"
            )
        }
        EdbStatement::Synonym { schema, name: short, target_schema, target_name } => {
            let target = format!("{}.{}", quote(name("target_schema", target_schema)?), quote(name("target_name", target_name)?));
            format!("CREATE SYNONYM {} FOR {target};\n", qualified(schema, short)?)
        }
        EdbStatement::CompoundTrigger { schema, table, name: short, events } => {
            if events.is_empty() || events.iter().any(|e| !matches!(e.as_str(), "INSERT" | "UPDATE" | "DELETE" | "TRUNCATE")) {
                return Err(("events", "至少選一個事件"));
            }
            let short = quote(name("name", short)?);
            let table = format!("{}.{}", quote(name("schema", schema)?), quote(name("table", table)?));
            let sections = ["BEFORE STATEMENT", "BEFORE EACH ROW", "AFTER EACH ROW", "AFTER STATEMENT"]
                .map(|at| format!("    {at} IS\n    BEGIN\n        NULL;\n    END {at};\n"))
                .join("\n");
            format!(
                "CREATE OR REPLACE TRIGGER {short}\n    FOR {} ON {table}\n    COMPOUND TRIGGER\n\n{sections}END {short};\n",
                events.join(" OR ")
            )
        }
        EdbStatement::ResourceGroup { name: short, cpu_rate_limit, dirty_rate_limit } => {
            let short = quote(name("name", short)?);
            let (cpu, dirty) = (limit("cpu_rate_limit", *cpu_rate_limit)?, limit("dirty_rate_limit", *dirty_rate_limit)?);
            format!("CREATE RESOURCE GROUP {short};\n{}", limits(&short, cpu, dirty))
        }
        EdbStatement::Program(spec) => dbms_scheduler::program(spec)?,
        EdbStatement::Schedule(spec) => dbms_scheduler::schedule(spec)?,
        EdbStatement::Job(spec) => dbms_scheduler::job(spec)?,
        EdbStatement::Control { target, name, action, force } => dbms_scheduler::control(*target, name, *action, *force)?,
    })
}
