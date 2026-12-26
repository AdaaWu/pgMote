//! 物件操作：由 oid 查出名稱，依操作產生單一語句

use pgmote_shared::DdlAction;
use tokio_postgres::{Client, Error};

use crate::{
    catalog::Kind,
    create::type_shape_ok,
    ident::{literal, quote},
    sqlscan,
};

/// 被操作的物件；名稱都已加引號
#[derive(Debug, Clone)]
pub struct Target {
    pub kind: Kind,
    pub oid: u32,
    /// 完整名稱；函式含參數，約束與規則只有自己的名稱
    pub name: String,
    /// 所在 schema
    pub schema: Option<String>,
    /// 約束與規則所屬的資料表；分割區的上層資料表
    pub table: Option<String>,
    /// 資料表種類、型別種類、函式種類或約束種類的代碼
    pub subkind: String,
    /// 給人看的名稱
    pub display: String,
}

pub enum OpError {
    Field(&'static str, String),
    Pg(Error),
}

impl From<Error> for OpError {
    fn from(error: Error) -> Self {
        Self::Pg(error)
    }
}

pub(crate) type OpResult<T> = Result<T, OpError>;

pub struct Built {
    pub sql: String,
    pub summary: String,
    pub dropped: bool,
}

fn invalid<T>(field: &'static str, message: impl Into<String>) -> OpResult<T> {
    Err(OpError::Field(field, message.into()))
}

pub fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Database => "資料庫",
        Kind::Schema => "schema",
        Kind::Table => "資料表",
        Kind::View => "檢視",
        Kind::Index => "索引",
        Kind::Function => "函式",
        Kind::Role => "角色",
        Kind::Sequence => "序列",
        Kind::Type => "型別",
        Kind::Domain => "Domain",
        Kind::Extension => "擴充套件",
        Kind::MatView => "具體化檢視",
        Kind::Constraint => "約束",
        Kind::Rule => "規則",
        Kind::Tablespace => "表空間",
        Kind::Collation => "定序",
        Kind::Cast => "轉型",
        Kind::Statistics => "擴充統計",
        Kind::Trigger => "觸發器",
        Kind::EventTrigger => "事件觸發器",
        Kind::Language => "程序語言",
        Kind::Policy => "原則",
        Kind::Publication => "發布",
        Kind::Subscription => "訂閱",
        Kind::Fdw => "外部資料包裝器",
        Kind::ForeignServer => "外部伺服器",
        Kind::ForeignTable => "外部資料表",
        Kind::UserMapping => "使用者對應",
        Kind::TsConfig => "全文檢索設定",
        Kind::TsDictionary => "全文檢索字典",
        Kind::TsParser => "全文檢索解析器",
        Kind::TsTemplate => "全文檢索樣板",
        Kind::Aggregate => "彙總函式",
        Kind::Operator => "運算子",
    }
}

/// 由 oid 查出物件
pub async fn resolve(client: &Client, kind: Kind, oid: u32) -> Result<Option<Target>, Error> {
    let sql = match kind {
        Kind::Table | Kind::View | Kind::MatView | Kind::Index | Kind::Sequence | Kind::ForeignTable => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    pg_catalog.quote_ident(n.nspname),
                    (SELECT pg_catalog.quote_ident(pn.nspname) || '.' || pg_catalog.quote_ident(p.relname)
                     FROM pg_catalog.pg_inherits i
                     JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
                     JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
                     WHERE i.inhrelid = c.oid AND c.relispartition),
                    c.relkind::text, n.nspname || '.' || c.relname
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1"
        }
        Kind::Function => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
                        || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
                    pg_catalog.quote_ident(n.nspname), NULL::text, p.prokind::text,
                    n.nspname || '.' || p.proname
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = $1"
        }
        Kind::Schema => {
            "SELECT pg_catalog.quote_ident(n.nspname), NULL::text, NULL::text, ''::text, n.nspname::text
             FROM pg_catalog.pg_namespace n WHERE n.oid = $1"
        }
        Kind::Type | Kind::Domain => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(t.typname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, t.typtype::text, n.nspname || '.' || t.typname
             FROM pg_catalog.pg_type t
             JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
             WHERE t.oid = $1"
        }
        Kind::Extension => {
            "SELECT pg_catalog.quote_ident(e.extname), NULL::text, NULL::text, ''::text, e.extname::text
             FROM pg_catalog.pg_extension e WHERE e.oid = $1"
        }
        Kind::Tablespace => {
            "SELECT pg_catalog.quote_ident(t.spcname), NULL::text, NULL::text, ''::text, t.spcname::text
             FROM pg_catalog.pg_tablespace t WHERE t.oid = $1"
        }
        Kind::Collation => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.collname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, c.collprovider::text, n.nspname || '.' || c.collname
             FROM pg_catalog.pg_collation c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
             WHERE c.oid = $1"
        }
        Kind::Statistics => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(s.stxname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, ''::text, n.nspname || '.' || s.stxname
             FROM pg_catalog.pg_statistic_ext s
             JOIN pg_catalog.pg_namespace n ON n.oid = s.stxnamespace
             WHERE s.oid = $1"
        }
        Kind::Constraint => {
            "SELECT pg_catalog.quote_ident(k.conname), pg_catalog.quote_ident(n.nspname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    k.contype::text, n.nspname || '.' || c.relname || '.' || k.conname
             FROM pg_catalog.pg_constraint k
             JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE k.oid = $1"
        }
        Kind::Rule => {
            "SELECT pg_catalog.quote_ident(r.rulename), pg_catalog.quote_ident(n.nspname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    r.ev_type::text, n.nspname || '.' || c.relname || '.' || r.rulename
             FROM pg_catalog.pg_rewrite r
             JOIN pg_catalog.pg_class c ON c.oid = r.ev_class
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE r.oid = $1 AND r.rulename <> '_RETURN'"
        }
        Kind::Cast => {
            "SELECT '(' || pg_catalog.format_type(c.castsource, NULL) || ' AS '
                        || pg_catalog.format_type(c.casttarget, NULL) || ')',
                    NULL::text, NULL::text, c.castmethod::text,
                    pg_catalog.format_type(c.castsource, NULL) || ' → ' || pg_catalog.format_type(c.casttarget, NULL)
             FROM pg_catalog.pg_cast c WHERE c.oid = $1"
        }
        Kind::Trigger => {
            "SELECT pg_catalog.quote_ident(t.tgname), pg_catalog.quote_ident(n.nspname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    t.tgenabled::text, n.nspname || '.' || c.relname || '.' || t.tgname
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE t.oid = $1 AND NOT t.tgisinternal"
        }
        Kind::EventTrigger => {
            "SELECT pg_catalog.quote_ident(e.evtname), NULL::text, NULL::text, e.evtenabled::text, e.evtname::text
             FROM pg_catalog.pg_event_trigger e WHERE e.oid = $1"
        }
        Kind::Language => {
            "SELECT pg_catalog.quote_ident(l.lanname), NULL::text, NULL::text, ''::text, l.lanname::text
             FROM pg_catalog.pg_language l WHERE l.oid = $1"
        }
        Kind::Policy => {
            "SELECT pg_catalog.quote_ident(p.polname), pg_catalog.quote_ident(n.nspname),
                    pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                    p.polcmd::text, n.nspname || '.' || c.relname || '.' || p.polname
             FROM pg_catalog.pg_policy p
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE p.oid = $1"
        }
        Kind::Publication => {
            "SELECT pg_catalog.quote_ident(p.pubname), NULL::text, NULL::text,
                    CASE WHEN p.puballtables THEN 'all' ELSE '' END, p.pubname::text
             FROM pg_catalog.pg_publication p WHERE p.oid = $1"
        }
        Kind::Subscription => {
            "SELECT pg_catalog.quote_ident(s.subname), NULL::text, NULL::text, ''::text, s.subname::text
             FROM pg_catalog.pg_subscription s WHERE s.oid = $1"
        }
        Kind::Fdw => {
            "SELECT pg_catalog.quote_ident(w.fdwname), NULL::text, NULL::text, ''::text, w.fdwname::text
             FROM pg_catalog.pg_foreign_data_wrapper w WHERE w.oid = $1"
        }
        Kind::ForeignServer => {
            "SELECT pg_catalog.quote_ident(v.srvname), NULL::text, NULL::text, ''::text, v.srvname::text
             FROM pg_catalog.pg_foreign_server v WHERE v.oid = $1"
        }
        Kind::UserMapping => {
            "SELECT CASE WHEN u.umuser = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(u.usename) END,
                    NULL::text, pg_catalog.quote_ident(u.srvname), ''::text, u.usename || ' @ ' || u.srvname
             FROM pg_catalog.pg_user_mappings u WHERE u.umid = $1"
        }
        Kind::TsConfig => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.cfgname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, x.cfgparser::text, n.nspname || '.' || x.cfgname
             FROM pg_catalog.pg_ts_config x JOIN pg_catalog.pg_namespace n ON n.oid = x.cfgnamespace WHERE x.oid = $1"
        }
        Kind::TsDictionary => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.dictname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, ''::text, n.nspname || '.' || x.dictname
             FROM pg_catalog.pg_ts_dict x JOIN pg_catalog.pg_namespace n ON n.oid = x.dictnamespace WHERE x.oid = $1"
        }
        Kind::TsParser => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.prsname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, ''::text, n.nspname || '.' || x.prsname
             FROM pg_catalog.pg_ts_parser x JOIN pg_catalog.pg_namespace n ON n.oid = x.prsnamespace WHERE x.oid = $1"
        }
        Kind::TsTemplate => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.tmplname),
                    pg_catalog.quote_ident(n.nspname), NULL::text, ''::text, n.nspname || '.' || x.tmplname
             FROM pg_catalog.pg_ts_template x JOIN pg_catalog.pg_namespace n ON n.oid = x.tmplnamespace WHERE x.oid = $1"
        }
        Kind::Role => {
            "SELECT pg_catalog.quote_ident(r.rolname), NULL::text, NULL::text, ''::text, r.rolname::text
             FROM pg_catalog.pg_roles r WHERE r.oid = $1"
        }
        Kind::Database => {
            "SELECT pg_catalog.quote_ident(d.datname), NULL::text, NULL::text, ''::text, d.datname::text
             FROM pg_catalog.pg_database d WHERE d.oid = $1"
        }
        Kind::Aggregate => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
                        || '(' || COALESCE(NULLIF(pg_catalog.pg_get_function_identity_arguments(p.oid), ''), '*') || ')',
                    pg_catalog.quote_ident(n.nspname), NULL::text, p.prokind::text,
                    n.nspname || '.' || p.proname
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = $1 AND p.prokind = 'a'"
        }
        Kind::Operator => {
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || o.oprname || ' ('
                        || CASE WHEN o.oprleft = 0 THEN 'NONE' ELSE pg_catalog.format_type(o.oprleft, NULL) END || ', '
                        || pg_catalog.format_type(o.oprright, NULL) || ')',
                    pg_catalog.quote_ident(n.nspname), NULL::text, ''::text, n.nspname || '.' || o.oprname
             FROM pg_catalog.pg_operator o
             JOIN pg_catalog.pg_namespace n ON n.oid = o.oprnamespace
             WHERE o.oid = $1"
        }
    };
    let row = client.query_opt(sql, &[&oid]).await?;
    Ok(row.map(|row| Target {
        kind,
        oid,
        name: row.get(0),
        schema: row.get(1),
        table: row.get(2),
        subkind: row.get(3),
        display: row.get(4),
    }))
}

fn name_ok(field: &'static str, name: &str) -> OpResult<String> {
    if name.is_empty() || name.len() > 63 || name.contains('\0') {
        return invalid(field, "名稱必須是 1 到 63 位元組");
    }
    Ok(quote(name))
}

/// 運算式只能是一個語句
fn expr_ok<'a>(field: &'static str, text: &'a str) -> OpResult<&'a str> {
    let text = text.trim();
    if text.is_empty() || text.len() > 100_000 || text.contains('\0') {
        return invalid(field, "內容必須是 1 到 100000 位元組");
    }
    let parts = sqlscan::split(text);
    if parts.len() != 1 || parts[0].trim() != text {
        return invalid(field, "只能是一個運算式或語句，不可包含分號");
    }
    Ok(text)
}

fn optional_expr<'a>(field: &'static str, text: Option<&'a str>) -> OpResult<Option<&'a str>> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => expr_ok(field, text).map(Some),
        None => Ok(None),
    }
}

fn optional_name(field: &'static str, text: Option<&str>) -> OpResult<Option<String>> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => name_ok(field, text).map(Some),
        None => Ok(None),
    }
}

async fn type_ok(client: &Client, field: &'static str, text: &str) -> OpResult<String> {
    let text = text.trim();
    if !type_shape_ok(text) {
        return invalid(field, "型別的寫法不正確");
    }
    let known: bool = client.query_one("SELECT pg_catalog.to_regtype($1) IS NOT NULL", &[&text]).await?.get(0);
    if !known {
        return invalid(field, format!("資料庫不認得型別「{text}」"));
    }
    Ok(text.to_owned())
}

/// 使用者輸入的資料表名稱，回傳加引號的完整名稱與 oid
async fn table_ok(client: &Client, field: &'static str, text: &str) -> OpResult<(String, u32)> {
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), c.oid
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = pg_catalog.to_regclass($1) AND c.relkind IN ('r', 'p', 'f')",
            &[&text.trim()],
        )
        .await
        .ok()
        .flatten();
    match row {
        Some(row) => Ok((row.get(0), row.get(1))),
        None => invalid(field, format!("找不到資料表「{}」，請寫成 schema.資料表", text.trim())),
    }
}

/// 欄位都在資料表中，回傳加引號的欄位清單
pub(crate) async fn columns_ok(client: &Client, field: &'static str, table: u32, columns: &[String]) -> OpResult<String> {
    if columns.is_empty() || columns.len() > 32 {
        return invalid(field, "欄位必須是 1 到 32 個");
    }
    let rows = client
        .query(
            "SELECT a.attname::text FROM pg_catalog.pg_attribute a
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped",
            &[&table],
        )
        .await?;
    let names: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    if let Some(missing) = columns.iter().find(|c| !names.contains(c)) {
        return invalid(field, format!("資料表沒有欄位「{missing}」"));
    }
    Ok(columns.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", "))
}

fn bound_ok(text: &str) -> OpResult<&str> {
    let text = expr_ok("bound", text)?;
    let upper = text.to_ascii_uppercase();
    if upper != "DEFAULT" && !upper.starts_with("FOR VALUES") {
        return invalid("bound", "分割範圍必須以 FOR VALUES 開頭或等於 DEFAULT");
    }
    Ok(text)
}

/// 函式參數：括號成對且不含分號
fn arguments_ok(text: &str) -> OpResult<&str> {
    balanced("arguments", text)
}

/// 放進括號裡的內容：括號成對且不含分號，可以是空的
fn balanced<'a>(field: &'static str, text: &'a str) -> OpResult<&'a str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(text);
    }
    if text.len() > 10_000 || text.contains('\0') {
        return invalid(field, "內容最多 10000 位元組");
    }
    let mut depth = 0_i32;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return invalid(field, "括號沒有成對");
        }
    }
    if depth != 0 {
        return invalid(field, "括號沒有成對");
    }
    expr_ok(field, text)
}

/// 已存在的函式，可寫 schema.名稱；參數由資料庫在執行時比對
async fn function_ok(client: &Client, field: &'static str, text: &str) -> OpResult<String> {
    let text = text.trim();
    let (schema, name) = text.split_once('.').unwrap_or(("", text));
    let found: Option<String> = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname)
             FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.proname = $2 AND (n.nspname = $1 OR ($1 = '' AND pg_catalog.pg_function_is_visible(p.oid)))
             LIMIT 1",
            &[&schema, &name],
        )
        .await?
        .map(|row| row.get(0));
    match found {
        Some(found) => Ok(found),
        None => invalid(field, format!("找不到函式「{text}」，請寫成 schema.函式名稱")),
    }
}

async fn optional_function(client: &Client, field: &'static str, text: Option<&str>) -> OpResult<Option<String>> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => function_ok(client, field, text).await.map(Some),
        None => Ok(None),
    }
}

fn operator_name_ok(field: &'static str, text: &str) -> OpResult<()> {
    let ok = (1..=63).contains(&text.len())
        && text.chars().all(|c| "+-*/<>=~!@#%^&|`?".contains(c))
        && !text.contains("--")
        && !text.contains("/*");
    if ok { Ok(()) } else { invalid(field, "運算子只能用 + - * / < > = ~ ! @ # % ^ & | ` ? 組成，不可含 -- 與 /*") }
}

/// 參照另一個運算子，可寫 schema.運算子
fn operator_ref(field: &'static str, text: Option<&str>) -> OpResult<Option<String>> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else { return Ok(None) };
    let (schema, name) = text.split_once('.').unwrap_or(("", text));
    operator_name_ok(field, name)?;
    Ok(Some(if schema.is_empty() {
        format!("OPERATOR({name})")
    } else {
        format!("OPERATOR({}.{name})", name_ok(field, schema)?)
    }))
}

async fn tablespace_ok(client: &Client, text: &str) -> OpResult<String> {
    let found: Option<String> = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(t.spcname) FROM pg_catalog.pg_tablespace t WHERE t.spcname = $1",
            &[&text.trim()],
        )
        .await?
        .map(|row| row.get(0));
    match found {
        Some(name) => Ok(name),
        None => invalid("tablespace", format!("找不到表空間「{}」", text.trim())),
    }
}

/// 參數名稱：英數、底線，可帶一層前綴；不加引號
fn setting_name_ok(field: &'static str, text: &str) -> OpResult<String> {
    let text = text.trim();
    if !crate::ident::is_setting(text) {
        return invalid(field, "參數名稱只能用英數與底線，可帶一層前綴");
    }
    Ok(text.to_owned())
}

/// 內容是識別字清單的參數，每一項要分開加引號
const LIST_SETTINGS: &[&str] = &[
    "search_path",
    "temp_tablespaces",
    "session_preload_libraries",
    "shared_preload_libraries",
    "local_preload_libraries",
    "unix_socket_directories",
];

pub(crate) fn setting_value(name: &str, value: &str) -> OpResult<String> {
    if value.len() > 10_000 || value.contains('\0') {
        return invalid("value", "參數值最多 10000 位元組");
    }
    if !LIST_SETTINGS.contains(&name.to_ascii_lowercase().as_str()) {
        return Ok(literal(value));
    }
    let parts: Vec<String> = value
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| literal(&p.strip_prefix('"').and_then(|p| p.strip_suffix('"')).unwrap_or(p).replace("\"\"", "\"")))
        .collect();
    Ok(if parts.is_empty() { "''".into() } else { parts.join(", ") })
}

/// 「名稱=值」拆成要設定與要還原的兩組
fn storage_ok(lines: &[String]) -> OpResult<(Vec<String>, Vec<String>)> {
    let (mut set, mut reset) = (Vec::new(), Vec::new());
    for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let key = setting_name_ok("options", key)?;
        let value = value.trim();
        if value.len() > 1000 || value.contains('\0') {
            return invalid("options", "參數值最多 1000 位元組");
        }
        if value.is_empty() { reset.push(key) } else { set.push(format!("{key} = {}", literal(value))) }
    }
    if set.is_empty() && reset.is_empty() {
        return invalid("options", "至少填一個參數，寫成 名稱=值");
    }
    Ok((set, reset))
}

fn parallel_ok(text: Option<&str>) -> OpResult<Option<&'static str>> {
    Ok(match text.map(str::trim).filter(|t| !t.is_empty()) {
        None => None,
        Some("unsafe") => Some("UNSAFE"),
        Some("restricted") => Some("RESTRICTED"),
        Some("safe") => Some("SAFE"),
        Some(_) => return invalid("parallel", "必須是 unsafe、restricted、safe 之一"),
    })
}

fn reference_action(field: &'static str, rule: &str) -> OpResult<&'static str> {
    Ok(match rule {
        "no_action" => "NO ACTION",
        "restrict" => "RESTRICT",
        "cascade" => "CASCADE",
        "set_null" => "SET NULL",
        "set_default" => "SET DEFAULT",
        _ => return invalid(field, "動作不在允許清單內"),
    })
}

/// 欄位的自動編號
fn identity_ok(text: Option<&str>) -> OpResult<Option<&'static str>> {
    Ok(match text.map(str::trim).filter(|t| !t.is_empty()) {
        None => None,
        Some("always") => Some("ALWAYS"),
        Some("by_default") => Some("BY DEFAULT"),
        Some(_) => return invalid("identity", "必須是 always 或 by_default"),
    })
}

/// 回傳型別：已知型別，或 SETOF 型別、TABLE(…)
async fn returns_ok(client: &Client, text: &str) -> OpResult<String> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("SETOF ") {
        let inner = &text[text.len() - rest.len()..];
        return Ok(format!("SETOF {}", type_ok(client, "returns", inner).await?));
    }
    if upper.starts_with("TABLE") && text.ends_with(')') {
        let inner = text[5..].trim_start();
        let Some(inner) = inner.strip_prefix('(').and_then(|i| i.strip_suffix(')')) else {
            return invalid("returns", "寫成 TABLE(欄位 型別, …)");
        };
        let columns = arguments_ok(inner).map_err(|_| OpError::Field("returns", "TABLE 內的欄位寫法不正確".into()))?;
        return Ok(format!("TABLE({columns})"));
    }
    type_ok(client, "returns", text).await
}

async fn language_ok(client: &Client, text: &str) -> OpResult<String> {
    let text = text.trim();
    let found: Option<String> = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(l.lanname) FROM pg_catalog.pg_language l WHERE l.lanname = $1",
            &[&text],
        )
        .await?
        .map(|row| row.get(0));
    match found {
        Some(name) => Ok(name),
        None => invalid("language", format!("資料庫沒有程序語言「{text}」")),
    }
}

/// 函式本體用不與內容衝突的錢號引號包住
fn dollar_quote(body: &str) -> OpResult<String> {
    if body.trim().is_empty() || body.len() > 1_000_000 || body.contains('\0') {
        return invalid("body", "本體必須是 1 到 1000000 位元組");
    }
    let mut tag = String::new();
    let mut n = 0;
    while body.contains(&format!("${tag}$")) {
        n += 1;
        tag = format!("pgmote{n}");
    }
    Ok(format!("${tag}$\n{}\n${tag}$", body.trim_matches('\n')))
}

/// 觸發器要呼叫的函式，必須存在、沒有參數且回傳指定型別
async fn trigger_function_ok(client: &Client, text: &str, returns: &str) -> OpResult<String> {
    let text = text.trim().trim_end_matches("()");
    let row = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname),
                    p.prorettype::pg_catalog.regtype::text
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = pg_catalog.to_regprocedure($1 || '()')",
            &[&text],
        )
        .await
        .ok()
        .flatten();
    match row {
        Some(row) if row.get::<_, String>(1) == returns => Ok(row.get(0)),
        Some(_) => invalid("function", format!("函式必須回傳 {returns}")),
        None => invalid("function", "找不到沒有參數的這個函式，請寫成 schema.函式名稱"),
    }
}

/// 原則套用的角色：已存在的角色或保留字
async fn roles_ok(client: &Client, roles: &[String]) -> OpResult<String> {
    let mut list = Vec::new();
    for role in roles.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
        let upper = role.to_ascii_uppercase();
        if ["PUBLIC", "CURRENT_USER", "SESSION_USER", "CURRENT_ROLE"].contains(&upper.as_str()) {
            list.push(upper);
            continue;
        }
        let exists: bool = client
            .query_one("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1)", &[&role])
            .await?
            .get(0);
        if !exists {
            return invalid("roles", format!("找不到角色「{role}」"));
        }
        list.push(quote(role));
    }
    Ok(list.join(", "))
}

fn publish_ok(publish: &[String]) -> OpResult<Option<String>> {
    if publish.is_empty() {
        return Ok(None);
    }
    if publish.iter().any(|p| !["insert", "update", "delete", "truncate"].contains(&p.as_str())) {
        return invalid("publish", "必須是 insert、update、delete、truncate");
    }
    Ok(Some(publish.join(", ")))
}

/// 發布的列條件、欄位清單與整個 schema 從 PostgreSQL 15 開始支援
async fn publication_15(client: &Client, field: &'static str) -> OpResult<()> {
    let version: i32 =
        client.query_one("SELECT pg_catalog.current_setting('server_version_num')::int", &[]).await?.get(0);
    if version < 150_000 { invalid(field, "需要 PostgreSQL 15 以上") } else { Ok(()) }
}

/// 已存在的 schema，回傳加引號的名稱
async fn schema_ok(client: &Client, field: &'static str, name: &str) -> OpResult<String> {
    let name = name.trim();
    let quoted = name_ok(field, name)?;
    let known: bool = client
        .query_one("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname = $1::text)", &[&name])
        .await?
        .get(0);
    if known { Ok(quoted) } else { invalid(field, format!("找不到 schema「{name}」")) }
}

/// 「名稱=值」逐行解析；值為空代表移除
fn options_ok(lines: &[String]) -> OpResult<Vec<(String, String, Option<String>)>> {
    let mut list = Vec::new();
    for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() || key.len() > 63 || key.contains('\0') {
            return invalid("options", "選項名稱必須是 1 到 63 位元組");
        }
        if value.len() > 10_000 || value.contains('\0') {
            return invalid("options", "選項值最多 10000 位元組");
        }
        let value = (!value.is_empty()).then(|| literal(value));
        list.push((key.to_owned(), quote(key), value));
    }
    Ok(list)
}

/// 建立時的 OPTIONS 子句
fn create_options(lines: &[String]) -> OpResult<String> {
    let list = options_ok(lines)?;
    if list.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::new();
    for (_, key, value) in list {
        let Some(value) = value else {
            return invalid("options", "建立時每個選項都要有值");
        };
        parts.push(format!("{key} {value}"));
    }
    Ok(format!("\nOPTIONS ({})", parts.join(", ")))
}

async fn server_ok(client: &Client, text: &str) -> OpResult<String> {
    let found: Option<String> = client
        .query_opt(
            "SELECT pg_catalog.quote_ident(s.srvname) FROM pg_catalog.pg_foreign_server s WHERE s.srvname = $1",
            &[&text.trim()],
        )
        .await?
        .map(|row| row.get(0));
    match found {
        Some(name) => Ok(name),
        None => invalid("server", format!("找不到外部伺服器「{}」", text.trim())),
    }
}

/// 全文檢索物件名稱：可寫 schema.名稱，沒寫 schema 時找 pg_catalog 與 public
async fn ts_lookup(client: &Client, field: &'static str, catalog: &str, text: &str) -> OpResult<String> {
    let (table, name_col, nsp_col) = match catalog {
        "config" => ("pg_ts_config", "cfgname", "cfgnamespace"),
        "dict" => ("pg_ts_dict", "dictname", "dictnamespace"),
        "parser" => ("pg_ts_parser", "prsname", "prsnamespace"),
        _ => ("pg_ts_template", "tmplname", "tmplnamespace"),
    };
    let text = text.trim();
    let (schema, name) = text.split_once('.').unwrap_or(("", text));
    let sql = format!(
        "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(x.{name_col})
         FROM pg_catalog.{table} x JOIN pg_catalog.pg_namespace n ON n.oid = x.{nsp_col}
         WHERE x.{name_col} = $2 AND (n.nspname = $1 OR ($1 = '' AND n.nspname IN ('pg_catalog', 'public')))
         ORDER BY n.nspname = 'pg_catalog' DESC LIMIT 1"
    );
    let found: Option<String> = client.query_opt(&sql, &[&schema, &name]).await?.map(|row| row.get(0));
    match found {
        Some(found) => Ok(found),
        None => invalid(field, format!("找不到「{text}」")),
    }
}

/// 只有名稱的函式，回傳可放進語句的寫法
async fn regproc_ok(client: &Client, field: &'static str, text: &str) -> OpResult<String> {
    let found: Option<String> = client
        .query_one("SELECT pg_catalog.to_regproc($1)::text", &[&text.trim()])
        .await
        .ok()
        .and_then(|row| row.get(0));
    match found {
        Some(found) => Ok(found),
        None => invalid(field, format!("找不到函式「{}」", text.trim())),
    }
}

const TABLE_PRIVILEGES: &[&str] = &["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER"];
const SEQUENCE_PRIVILEGES: &[&str] = &["USAGE", "SELECT", "UPDATE"];

/// 權限清單：依物件允許的權限，ALL 代表全部
fn privileges_ok(privileges: &[String], allowed: &[&str]) -> OpResult<String> {
    let mut list: Vec<String> = Vec::new();
    for privilege in privileges.iter().map(|p| p.trim().to_ascii_uppercase()).filter(|p| !p.is_empty()) {
        let privilege = if privilege == "TEMP" { "TEMPORARY".to_owned() } else { privilege };
        if privilege == "ALL" || privilege == "ALL PRIVILEGES" {
            return Ok("ALL PRIVILEGES".into());
        }
        if !allowed.contains(&privilege.as_str()) {
            return invalid("privileges", format!("這種物件可用的權限：{}、ALL", allowed.join("、")));
        }
        if !list.contains(&privilege) {
            list.push(privilege);
        }
    }
    if list.is_empty() {
        return invalid("privileges", "至少選一個權限");
    }
    Ok(list.join(", "))
}

/// 授權對象：已存在的角色或 PUBLIC
async fn grantees_ok(client: &Client, roles: &[String]) -> OpResult<String> {
    let list = roles_ok(client, roles).await.map_err(|e| match e {
        OpError::Field(_, message) => OpError::Field("roles", message),
        other => other,
    })?;
    if list.is_empty() {
        return invalid("roles", "至少填一個角色或 PUBLIC");
    }
    Ok(list)
}

/// 成員關係用的角色：必須已存在，不接受 PUBLIC
async fn member_list(client: &Client, roles: &[String]) -> OpResult<String> {
    let mut list = Vec::new();
    for role in roles.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
        let exists: bool = client
            .query_one("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1)", &[&role])
            .await?
            .get(0);
        if !exists {
            return invalid("roles", format!("找不到角色「{role}」"));
        }
        list.push(quote(role));
    }
    Ok(list.join(", "))
}

/// 連線上限與有效期限
async fn limit_options(client: &Client, limit: Option<i64>, valid_until: Option<&str>) -> OpResult<Vec<String>> {
    let mut options = Vec::new();
    if let Some(limit) = limit {
        if !(-1..=1_000_000).contains(&limit) {
            return invalid("connection_limit", "連線上限必須介於 -1（不限）到 1000000");
        }
        options.push(format!("CONNECTION LIMIT {limit}"));
    }
    if let Some(until) = valid_until.map(str::trim).filter(|u| !u.is_empty()) {
        let ok = until.eq_ignore_ascii_case("infinity")
            || client.query_one("SELECT $1::text::timestamptz", &[&until]).await.is_ok();
        if !ok {
            return invalid("valid_until", "有效期限必須是時間，例如 2027-12-31，或 infinity");
        }
        options.push(format!("VALID UNTIL {}", literal(until)));
    }
    Ok(options)
}

/// 密碼先算成 SCRAM 驗證碼，語句裡不出現明文
fn verifier(password: &str) -> OpResult<String> {
    if password.len() > 1000 || password.contains('\0') {
        return invalid("password", "密碼最多 1000 位元組");
    }
    Ok(literal(&postgres_protocol::password::scram_sha_256(password.as_bytes())))
}

/// ALTER、DROP、COMMENT 用的物件關鍵字；約束、規則、轉型另外處理
fn word(target: &Target) -> Option<&'static str> {
    Some(match target.kind {
        Kind::Table => "TABLE",
        Kind::View => "VIEW",
        Kind::MatView => "MATERIALIZED VIEW",
        Kind::Index => "INDEX",
        Kind::Sequence => "SEQUENCE",
        Kind::Function if target.subkind == "p" => "PROCEDURE",
        Kind::Function => "FUNCTION",
        Kind::Schema => "SCHEMA",
        Kind::Type => "TYPE",
        Kind::Domain => "DOMAIN",
        Kind::Extension => "EXTENSION",
        Kind::Collation => "COLLATION",
        Kind::Statistics => "STATISTICS",
        Kind::Tablespace => "TABLESPACE",
        Kind::EventTrigger => "EVENT TRIGGER",
        Kind::Language => "LANGUAGE",
        Kind::Publication => "PUBLICATION",
        Kind::Subscription => "SUBSCRIPTION",
        Kind::Fdw => "FOREIGN DATA WRAPPER",
        Kind::ForeignServer => "SERVER",
        Kind::ForeignTable => "FOREIGN TABLE",
        Kind::TsConfig => "TEXT SEARCH CONFIGURATION",
        Kind::TsDictionary => "TEXT SEARCH DICTIONARY",
        Kind::TsParser => "TEXT SEARCH PARSER",
        Kind::TsTemplate => "TEXT SEARCH TEMPLATE",
        Kind::Role => "ROLE",
        Kind::Database => "DATABASE",
        Kind::Aggregate => "AGGREGATE",
        Kind::Operator => "OPERATOR",
        _ => return None,
    })
}

/// COMMENT、SECURITY LABEL 用的對象寫法
pub(crate) fn object_ref(t: &Target) -> OpResult<String> {
    let table = t.table.as_deref().unwrap_or_default();
    Ok(match (t.kind, word(t)) {
        (Kind::Constraint, _) => format!("CONSTRAINT {} ON {table}", t.name),
        (Kind::Rule, _) => format!("RULE {} ON {table}", t.name),
        (Kind::Trigger, _) => format!("TRIGGER {} ON {table}", t.name),
        (Kind::Policy, _) => format!("POLICY {} ON {table}", t.name),
        (Kind::Cast, _) => format!("CAST {}", t.name),
        (_, Some(word)) => format!("{word} {}", t.name),
        _ => return invalid("action", "這種物件不支援這個操作"),
    })
}

fn need<'a>(target: Option<&'a Target>, kinds: &[Kind]) -> OpResult<&'a Target> {
    match target {
        Some(target) if kinds.contains(&target.kind) => Ok(target),
        _ => invalid("action", "這種物件不支援這個操作"),
    }
}

fn some(target: Option<&Target>) -> OpResult<&Target> {
    match target {
        Some(target) => Ok(target),
        None => invalid("action", "這種物件不支援這個操作"),
    }
}

fn built(sql: String, summary: String) -> OpResult<Built> {
    Ok(Built { sql, summary, dropped: false })
}

/// 依操作產生語句；所有名稱都經過引號處理，運算式限定一個語句
pub async fn build(client: &Client, target: Option<&Target>, action: &DdlAction) -> OpResult<Built> {
    let label = |t: &Target| format!("{} {}", kind_label(t.kind), t.display);
    match action {
        DdlAction::Drop { cascade, force } => {
            let t = some(target)?;
            if *force && t.kind != Kind::Database {
                return invalid("force", "只有資料庫可以先中斷其他連線再刪除");
            }
            let cascade_text = if *cascade { " CASCADE" } else { "" };
            let sql = match (t.kind, word(t)) {
                (Kind::Constraint, _) => {
                    format!(
                        "ALTER TABLE {} DROP CONSTRAINT {}{cascade_text};",
                        t.table.as_deref().unwrap_or_default(),
                        t.name
                    )
                }
                (Kind::Rule, _) => {
                    format!("DROP RULE {} ON {}{cascade_text};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Cast, _) => format!("DROP CAST {}{cascade_text};", t.name),
                (Kind::Trigger, _) => {
                    format!("DROP TRIGGER {} ON {}{cascade_text};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Policy, _) => {
                    format!("DROP POLICY {} ON {}{cascade_text};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::UserMapping | Kind::Subscription, _) if *cascade => {
                    return invalid("cascade", "這種物件不支援連帶刪除");
                }
                (Kind::UserMapping, _) => {
                    format!("DROP USER MAPPING FOR {} SERVER {};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Tablespace, _) if *cascade => return invalid("cascade", "表空間不支援連帶刪除"),
                (Kind::Database, _) if *cascade => return invalid("cascade", "資料庫不支援連帶刪除"),
                (Kind::Database, _) if *force => format!("DROP DATABASE {} WITH (FORCE);", t.name),
                (Kind::Role, _) if *cascade => return invalid("cascade", "角色不支援連帶刪除，請先轉移或清除擁有的物件"),
                (_, Some(word)) => format!("DROP {word} {}{cascade_text};", t.name),
                _ => return invalid("action", "這種物件不支援這個操作"),
            };
            Ok(Built { sql, summary: format!("刪除{}", label(t)), dropped: true })
        }
        DdlAction::Rename { name } => {
            let t = some(target)?;
            let new = name_ok("name", name)?;
            let sql = match (t.kind, word(t)) {
                (Kind::Constraint, _) => format!(
                    "ALTER TABLE {} RENAME CONSTRAINT {} TO {new};",
                    t.table.as_deref().unwrap_or_default(),
                    t.name
                ),
                (Kind::Rule, _) => {
                    format!("ALTER RULE {} ON {} RENAME TO {new};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Policy, _) => {
                    format!("ALTER POLICY {} ON {} RENAME TO {new};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Trigger, _) => {
                    format!("ALTER TRIGGER {} ON {} RENAME TO {new};", t.name, t.table.as_deref().unwrap_or_default())
                }
                (Kind::Extension | Kind::Cast | Kind::Operator, _) => return invalid("action", "這種物件不支援改名"),
                (_, Some(word)) => format!("ALTER {word} {} RENAME TO {new};", t.name),
                _ => return invalid("action", "這種物件不支援這個操作"),
            };
            built(sql, format!("改名{}", label(t)))
        }
        DdlAction::Owner { role } => {
            let t = need(
                target,
                &[
                    Kind::Table,
                    Kind::View,
                    Kind::MatView,
                    Kind::Sequence,
                    Kind::Function,
                    Kind::Schema,
                    Kind::Type,
                    Kind::Domain,
                    Kind::Collation,
                    Kind::Statistics,
                    Kind::Tablespace,
                    Kind::EventTrigger,
                    Kind::Language,
                    Kind::Publication,
                    Kind::Subscription,
                    Kind::Fdw,
                    Kind::ForeignServer,
                    Kind::ForeignTable,
                    Kind::TsConfig,
                    Kind::TsDictionary,
                    Kind::Database,
                    Kind::Aggregate,
                    Kind::Operator,
                ],
            )?;
            let role = name_ok("role", role)?;
            built(
                format!("ALTER {} {} OWNER TO {role};", word(t).unwrap_or_default(), t.name),
                format!("變更擁有者{}", label(t)),
            )
        }
        DdlAction::SetSchema { schema } => {
            let t = need(
                target,
                &[
                    Kind::Table,
                    Kind::View,
                    Kind::MatView,
                    Kind::Sequence,
                    Kind::Function,
                    Kind::Type,
                    Kind::Domain,
                    Kind::Collation,
                    Kind::Statistics,
                    Kind::Extension,
                    Kind::ForeignTable,
                    Kind::TsConfig,
                    Kind::TsDictionary,
                    Kind::TsParser,
                    Kind::TsTemplate,
                    Kind::Aggregate,
                    Kind::Operator,
                ],
            )?;
            let schema = name_ok("schema", schema)?;
            built(
                format!("ALTER {} {} SET SCHEMA {schema};", word(t).unwrap_or_default(), t.name),
                format!("搬移 schema {}", label(t)),
            )
        }
        DdlAction::Comment { text } => {
            let t = some(target)?;
            let value = match text.as_deref().filter(|t| !t.is_empty()) {
                Some(text) if text.len() > 100_000 || text.contains('\0') => {
                    return invalid("text", "註解最多 100000 位元組");
                }
                Some(text) => literal(text),
                None => "NULL".to_owned(),
            };
            let what = object_ref(t)?;
            built(format!("COMMENT ON {what} IS {value};"), format!("修改註解{}", label(t)))
        }
        DdlAction::CreateSequence { name, data_type, start, increment, min, max, cache, cycle } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            let mut sql = format!("CREATE SEQUENCE {}.{name}", t.name);
            if let Some(data_type) = data_type.as_deref().filter(|d| !d.is_empty()) {
                if !["smallint", "integer", "bigint"].contains(&data_type) {
                    return invalid("data_type", "型別必須是 smallint、integer、bigint 之一");
                }
                sql.push_str(&format!(" AS {data_type}"));
            }
            if *increment == Some(0) {
                return invalid("increment", "遞增量不可為 0");
            }
            for (value, words) in [
                (start, "START WITH"),
                (increment, "INCREMENT BY"),
                (min, "MINVALUE"),
                (max, "MAXVALUE"),
                (cache, "CACHE"),
            ] {
                if let Some(value) = value {
                    sql.push_str(&format!(" {words} {value}"));
                }
            }
            if *cycle {
                sql.push_str(" CYCLE");
            }
            sql.push(';');
            built(sql, format!("建立序列 {}.{}", t.display, name.trim_matches('"')))
        }
        DdlAction::AlterSequence { increment, min, max, cache, restart, cycle } => {
            let t = need(target, &[Kind::Sequence])?;
            if *increment == Some(0) {
                return invalid("increment", "遞增量不可為 0");
            }
            let mut parts = Vec::new();
            for (value, words) in [
                (increment, "INCREMENT BY"),
                (min, "MINVALUE"),
                (max, "MAXVALUE"),
                (cache, "CACHE"),
                (restart, "RESTART WITH"),
            ] {
                if let Some(value) = value {
                    parts.push(format!("{words} {value}"));
                }
            }
            if let Some(cycle) = cycle {
                parts.push(if *cycle { "CYCLE".into() } else { "NO CYCLE".into() });
            }
            if parts.is_empty() {
                return invalid("action", "至少要修改一個設定");
            }
            built(format!("ALTER SEQUENCE {} {};", t.name, parts.join(" ")), format!("修改{}", label(t)))
        }
        DdlAction::CreateEnum { name, labels } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            if labels.len() > 1000 {
                return invalid("labels", "列舉值最多 1000 個");
            }
            let mut seen = std::collections::HashSet::new();
            for label in labels {
                if label.is_empty() || label.len() > 63 || label.contains('\0') {
                    return invalid("labels", "列舉值必須是 1 到 63 位元組");
                }
                if !seen.insert(label) {
                    return invalid("labels", format!("列舉值「{label}」重複"));
                }
            }
            let values: Vec<String> = labels.iter().map(|l| literal(l)).collect();
            built(
                format!("CREATE TYPE {}.{name} AS ENUM ({});", t.name, values.join(", ")),
                format!("建立列舉型別 {}.{}", t.display, name.trim_matches('"')),
            )
        }
        DdlAction::CreateComposite { name, attributes } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            if attributes.is_empty() || attributes.len() > 200 {
                return invalid("attributes", "屬性必須是 1 到 200 個");
            }
            let mut lines = Vec::new();
            for line in attributes {
                let Some((attr, type_name)) = line.trim().split_once(char::is_whitespace) else {
                    return invalid("attributes", "每行寫屬性名稱、空白、型別");
                };
                let attr = name_ok("attributes", attr)?;
                let type_name = type_ok(client, "attributes", type_name).await?;
                lines.push(format!("{attr} {type_name}"));
            }
            built(
                format!("CREATE TYPE {}.{name} AS ({});", t.name, lines.join(", ")),
                format!("建立複合型別 {}.{}", t.display, name.trim_matches('"')),
            )
        }
        DdlAction::CreateRange { name, subtype } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            let subtype = type_ok(client, "subtype", subtype).await?;
            built(
                format!("CREATE TYPE {}.{name} AS RANGE (SUBTYPE = {subtype});", t.name),
                format!("建立範圍型別 {}.{}", t.display, name.trim_matches('"')),
            )
        }
        DdlAction::CreateDomain { name, base_type, default, not_null, check } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            let base = type_ok(client, "base_type", base_type).await?;
            let mut sql = format!("CREATE DOMAIN {}.{name} AS {base}", t.name);
            if let Some(default) = optional_expr("default", default.as_deref())? {
                sql.push_str(&format!(" DEFAULT {default}"));
            }
            if *not_null {
                sql.push_str(" NOT NULL");
            }
            if let Some(check) = optional_expr("check", check.as_deref())? {
                sql.push_str(&format!(" CHECK ({check})"));
            }
            sql.push(';');
            built(sql, format!("建立 Domain {}.{}", t.display, name.trim_matches('"')))
        }
        DdlAction::CreateExtension { name, schema, version, cascade } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let mut sql = format!("CREATE EXTENSION {quoted}");
            if let Some(schema) = optional_name("schema", schema.as_deref())? {
                sql.push_str(&format!(" SCHEMA {schema}"));
            }
            if let Some(version) = version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                if version.len() > 63 {
                    return invalid("version", "版本必須是 1 到 63 位元組");
                }
                sql.push_str(&format!(" VERSION {}", literal(version)));
            }
            if *cascade {
                sql.push_str(" CASCADE");
            }
            sql.push(';');
            built(sql, format!("安裝擴充套件 {name}"))
        }
        DdlAction::CreateMatview { name, query, no_data } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            let query = expr_ok("query", query)?;
            let data = if *no_data { "WITH NO DATA" } else { "WITH DATA" };
            built(
                format!("CREATE MATERIALIZED VIEW {}.{name} AS\n{query}\n{data};", t.name),
                format!("建立具體化檢視 {}.{}", t.display, name.trim_matches('"')),
            )
        }
        DdlAction::CreatePartition { name, bound } => {
            let t = need(target, &[Kind::Table])?;
            if t.subkind != "p" {
                return invalid("action", "只有分割表可以新增分割區");
            }
            let name = name_ok("name", name)?;
            let bound = bound_ok(bound)?;
            built(
                format!(
                    "CREATE TABLE {}.{name} PARTITION OF {} {bound};",
                    t.schema.as_deref().unwrap_or_default(),
                    t.name
                ),
                format!("新增分割區{}", label(t)),
            )
        }
        DdlAction::AttachPartition { table, bound } => {
            let t = need(target, &[Kind::Table])?;
            if t.subkind != "p" {
                return invalid("action", "只有分割表可以掛上分割區");
            }
            let (child, _) = table_ok(client, "table", table).await?;
            let bound = bound_ok(bound)?;
            built(
                format!("ALTER TABLE {} ATTACH PARTITION {child} {bound};", t.name),
                format!("掛上分割區{}", label(t)),
            )
        }
        DdlAction::CreateFunction { name, arguments, returns, language, body, volatility, security_definer } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let arguments = arguments_ok(arguments)?;
            let returns = returns_ok(client, returns).await?;
            let language = language_ok(client, language).await?;
            let body = dollar_quote(body)?;
            let mut sql =
                format!("CREATE FUNCTION {}.{quoted}({arguments})\nRETURNS {returns}\nLANGUAGE {language}", t.name);
            match volatility.as_deref().unwrap_or("") {
                "" | "volatile" => {}
                "stable" => sql.push_str("\nSTABLE"),
                "immutable" => sql.push_str("\nIMMUTABLE"),
                _ => return invalid("volatility", "必須是 volatile、stable、immutable 之一"),
            }
            if *security_definer {
                sql.push_str("\nSECURITY DEFINER");
            }
            sql.push_str(&format!("\nAS {body};"));
            built(sql, format!("建立函式 {}.{name}", t.display))
        }
        DdlAction::CreateProcedure { name, arguments, language, body } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let arguments = arguments_ok(arguments)?;
            let language = language_ok(client, language).await?;
            let body = dollar_quote(body)?;
            built(
                format!("CREATE PROCEDURE {}.{quoted}({arguments})\nLANGUAGE {language}\nAS {body};", t.name),
                format!("建立程序 {}.{name}", t.display),
            )
        }
        DdlAction::CreateTriggerFunction { name, body, for_event } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let body = dollar_quote(body)?;
            let returns = if *for_event { "event_trigger" } else { "trigger" };
            built(
                format!("CREATE FUNCTION {}.{quoted}()\nRETURNS {returns}\nLANGUAGE plpgsql\nAS {body};", t.name),
                format!("建立觸發函式 {}.{name}", t.display),
            )
        }
        DdlAction::CreateTrigger { name, timing, events, for_each_row, condition, function } => {
            let t = need(target, &[Kind::Table, Kind::View])?;
            let quoted = name_ok("name", name)?;
            let timing = match timing.as_str() {
                "before" => "BEFORE",
                "after" => "AFTER",
                "instead_of" => "INSTEAD OF",
                _ => return invalid("timing", "時機必須是 before、after、instead_of 之一"),
            };
            if events.is_empty() {
                return invalid("events", "至少選一個事件");
            }
            let mut words = Vec::new();
            for event in events {
                let word = match event.as_str() {
                    "insert" => "INSERT",
                    "update" => "UPDATE",
                    "delete" => "DELETE",
                    "truncate" => "TRUNCATE",
                    _ => return invalid("events", "事件必須是 insert、update、delete、truncate"),
                };
                if !words.contains(&word) {
                    words.push(word);
                }
            }
            let function = trigger_function_ok(client, function, "trigger").await?;
            let level = if *for_each_row { "ROW" } else { "STATEMENT" };
            let mut sql =
                format!("CREATE TRIGGER {quoted}\n{timing} {} ON {}\nFOR EACH {level}", words.join(" OR "), t.name);
            if let Some(condition) = optional_expr("condition", condition.as_deref())? {
                sql.push_str(&format!("\nWHEN ({condition})"));
            }
            sql.push_str(&format!("\nEXECUTE FUNCTION {function}();"));
            built(sql, format!("建立觸發器{}", label(t)))
        }
        DdlAction::EnableTrigger { enabled } => {
            let t = need(target, &[Kind::Trigger])?;
            let word = if *enabled { "ENABLE" } else { "DISABLE" };
            built(
                format!("ALTER TABLE {} {word} TRIGGER {};", t.table.as_deref().unwrap_or_default(), t.name),
                format!("{}{}", if *enabled { "啟用" } else { "停用" }, label(t)),
            )
        }
        DdlAction::CreateEventTrigger { name, event, tags, function } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            if !["ddl_command_start", "ddl_command_end", "sql_drop", "table_rewrite"].contains(&event.as_str()) {
                return invalid("event", "事件必須是 ddl_command_start、ddl_command_end、sql_drop、table_rewrite 之一");
            }
            let function = trigger_function_ok(client, function, "event_trigger").await?;
            let mut sql = format!("CREATE EVENT TRIGGER {quoted} ON {event}");
            let tags: Vec<&str> = tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect();
            if !tags.is_empty() {
                if tags.iter().any(|t| t.len() > 63 || !t.chars().all(|c| c.is_ascii_alphabetic() || c == ' ')) {
                    return invalid("tags", "指令標籤只能是英文字母與空白，例如 CREATE TABLE");
                }
                let list = tags.iter().map(|t| literal(&t.to_ascii_uppercase())).collect::<Vec<_>>().join(", ");
                sql.push_str(&format!("\nWHEN TAG IN ({list})"));
            }
            sql.push_str(&format!("\nEXECUTE FUNCTION {function}();"));
            built(sql, format!("建立事件觸發器 {name}"))
        }
        DdlAction::EnableEventTrigger { enabled } => {
            let t = need(target, &[Kind::EventTrigger])?;
            let word = if *enabled { "ENABLE" } else { "DISABLE" };
            built(
                format!("ALTER EVENT TRIGGER {} {word};", t.name),
                format!("{}{}", if *enabled { "啟用" } else { "停用" }, label(t)),
            )
        }
        DdlAction::CreateLanguage { name, trusted, handler, inline, validator } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let function = async |field: &'static str, text: &str, args: &str| -> OpResult<String> {
                let found: Option<String> = client
                    .query_one("SELECT pg_catalog.to_regprocedure($1 || $2)::text", &[&text.trim(), &args])
                    .await?
                    .get(0);
                match found {
                    Some(found) => Ok(found.split('(').next().unwrap_or_default().to_owned()),
                    None => invalid(field, format!("找不到函式「{}」", text.trim())),
                }
            };
            let trusted = if *trusted { "TRUSTED " } else { "" };
            let mut sql =
                format!("CREATE {trusted}LANGUAGE {quoted}\nHANDLER {}", function("handler", handler, "()").await?);
            if let Some(text) = inline.as_deref().filter(|t| !t.trim().is_empty()) {
                sql.push_str(&format!("\nINLINE {}", function("inline", text, "(internal)").await?));
            }
            if let Some(text) = validator.as_deref().filter(|t| !t.trim().is_empty()) {
                sql.push_str(&format!("\nVALIDATOR {}", function("validator", text, "(oid)").await?));
            }
            sql.push(';');
            built(sql, format!("建立程序語言 {name}"))
        }
        DdlAction::CreatePolicy { name, command, permissive, roles, using, with_check } => {
            let t = need(target, &[Kind::Table])?;
            let quoted = name_ok("name", name)?;
            let command = match command.as_str() {
                "all" | "select" | "insert" | "update" | "delete" => command.to_ascii_uppercase(),
                _ => return invalid("command", "指令必須是 all、select、insert、update、delete 之一"),
            };
            let using = optional_expr("using", using.as_deref())?;
            let with_check = optional_expr("with_check", with_check.as_deref())?;
            if command == "INSERT" && using.is_some() {
                return invalid("using", "INSERT 原則只能用 WITH CHECK");
            }
            if (command == "SELECT" || command == "DELETE") && with_check.is_some() {
                return invalid("with_check", "SELECT 與 DELETE 原則只能用 USING");
            }
            let kind = if *permissive { "PERMISSIVE" } else { "RESTRICTIVE" };
            let mut sql = format!("CREATE POLICY {quoted} ON {}\nAS {kind}\nFOR {command}", t.name);
            let roles = roles_ok(client, roles).await?;
            if !roles.is_empty() {
                sql.push_str(&format!("\nTO {roles}"));
            }
            if let Some(using) = using {
                sql.push_str(&format!("\nUSING ({using})"));
            }
            if let Some(check) = with_check {
                sql.push_str(&format!("\nWITH CHECK ({check})"));
            }
            sql.push(';');
            built(sql, format!("建立原則{}", label(t)))
        }
        DdlAction::RowSecurity { enabled, force } => {
            let t = need(target, &[Kind::Table])?;
            let sql = match (enabled, force) {
                (true, true) => format!("ALTER TABLE {} ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;", t.name),
                (true, false) => {
                    format!("ALTER TABLE {} ENABLE ROW LEVEL SECURITY, NO FORCE ROW LEVEL SECURITY;", t.name)
                }
                (false, _) => {
                    format!("ALTER TABLE {} DISABLE ROW LEVEL SECURITY, NO FORCE ROW LEVEL SECURITY;", t.name)
                }
            };
            built(sql, format!("設定列層級安全{}", label(t)))
        }
        DdlAction::CreatePublication { name, all_tables, tables, schemas, publish, via_root } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let mut sql = format!("CREATE PUBLICATION {quoted}");
            if *all_tables {
                if !tables.is_empty() || !schemas.is_empty() {
                    return invalid("tables", "全部資料表時不用另外指定資料表");
                }
                sql.push_str(" FOR ALL TABLES");
            } else {
                let mut parts = Vec::new();
                if !tables.is_empty() {
                    let mut list = Vec::new();
                    for table in tables {
                        list.push(table_ok(client, "tables", table).await?.0);
                    }
                    parts.push(format!("TABLE {}", list.join(", ")));
                }
                if !schemas.is_empty() {
                    publication_15(client, "schemas").await?;
                    let mut list = Vec::new();
                    for schema in schemas {
                        list.push(schema_ok(client, "schemas", schema).await?);
                    }
                    parts.push(format!("TABLES IN SCHEMA {}", list.join(", ")));
                }
                if !parts.is_empty() {
                    sql.push_str(&format!(" FOR {}", parts.join(", ")));
                }
            }
            let mut options = Vec::new();
            if let Some(publish) = publish_ok(publish)? {
                options.push(format!("publish = {}", literal(&publish)));
            }
            if *via_root {
                options.push("publish_via_partition_root = true".into());
            }
            if !options.is_empty() {
                sql.push_str(&format!(" WITH ({})", options.join(", ")));
            }
            sql.push(';');
            built(sql, format!("建立發布 {name}"))
        }
        DdlAction::PublicationAddTable { table, columns, filter } => {
            let t = need(target, &[Kind::Publication])?;
            if t.subkind == "all" {
                return invalid("action", "全部資料表的發布不能個別加入或移除資料表");
            }
            let (table, oid) = table_ok(client, "table", table).await?;
            let mut sql = format!("ALTER PUBLICATION {} ADD TABLE {table}", t.name);
            if !columns.is_empty() {
                publication_15(client, "columns").await?;
                sql.push_str(&format!(" ({})", columns_ok(client, "columns", oid, columns).await?));
            }
            if let Some(filter) = optional_expr("filter", filter.as_deref())? {
                publication_15(client, "filter").await?;
                sql.push_str(&format!(" WHERE ({filter})"));
            }
            built(format!("{sql};"), format!("加入資料表{}", label(t)))
        }
        DdlAction::PublicationDropTable { table } => {
            let t = need(target, &[Kind::Publication])?;
            if t.subkind == "all" {
                return invalid("action", "全部資料表的發布不能個別加入或移除資料表");
            }
            let (table, _) = table_ok(client, "table", table).await?;
            built(format!("ALTER PUBLICATION {} DROP TABLE {table};", t.name), format!("移除資料表{}", label(t)))
        }
        DdlAction::PublicationSchema { schema, remove } => {
            let t = need(target, &[Kind::Publication])?;
            if t.subkind == "all" {
                return invalid("action", "全部資料表的發布不能個別加入或移除資料表");
            }
            publication_15(client, "schema").await?;
            let schema = schema_ok(client, "schema", schema).await?;
            let (word, what) = if *remove { ("DROP", "移除") } else { ("ADD", "加入") };
            built(
                format!("ALTER PUBLICATION {} {word} TABLES IN SCHEMA {schema};", t.name),
                format!("{what} schema {}", label(t)),
            )
        }
        DdlAction::PublicationOptions { publish, via_root } => {
            let t = need(target, &[Kind::Publication])?;
            let mut options = Vec::new();
            if let Some(publish) = publish_ok(publish)? {
                options.push(format!("publish = {}", literal(&publish)));
            }
            if let Some(via_root) = via_root {
                options.push(format!("publish_via_partition_root = {via_root}"));
            }
            if options.is_empty() {
                return invalid("publish", "至少改一項");
            }
            built(
                format!("ALTER PUBLICATION {} SET ({});", t.name, options.join(", ")),
                format!("修改發布選項{}", label(t)),
            )
        }
        DdlAction::CreateSubscription { name, conninfo, publications, connect } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let conninfo = conninfo.trim();
            if conninfo.is_empty() || conninfo.len() > 10_000 || conninfo.contains(['\n', '\r', '\0']) {
                return invalid("conninfo", "連線字串必須是 1 到 10000 位元組且不可換行");
            }
            let mut list = Vec::new();
            for publication in publications.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
                list.push(name_ok("publications", publication)?);
            }
            if list.is_empty() {
                return invalid("publications", "至少填一個發布名稱");
            }
            let mut sql = format!(
                "CREATE SUBSCRIPTION {quoted}\nCONNECTION {}\nPUBLICATION {}",
                literal(conninfo),
                list.join(", ")
            );
            if !*connect {
                sql.push_str("\nWITH (connect = false)");
            }
            sql.push(';');
            built(sql, format!("建立訂閱 {name}"))
        }
        DdlAction::EnableSubscription { enabled } => {
            let t = need(target, &[Kind::Subscription])?;
            let word = if *enabled { "ENABLE" } else { "DISABLE" };
            built(
                format!("ALTER SUBSCRIPTION {} {word};", t.name),
                format!("{}{}", if *enabled { "啟用" } else { "停用" }, label(t)),
            )
        }
        DdlAction::RefreshSubscription => {
            let t = need(target, &[Kind::Subscription])?;
            built(format!("ALTER SUBSCRIPTION {} REFRESH PUBLICATION;", t.name), format!("重新整理{}", label(t)))
        }
        DdlAction::DetachSlot => {
            let t = need(target, &[Kind::Subscription])?;
            built(format!("ALTER SUBSCRIPTION {} SET (slot_name = NONE);", t.name), format!("解除複寫槽{}", label(t)))
        }
        DdlAction::CreateFdw { name, handler, validator, options } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let mut sql = format!("CREATE FOREIGN DATA WRAPPER {quoted}");
            for (field, value, args, word) in
                [("handler", handler, "()", "HANDLER"), ("validator", validator, "(text[], oid)", "VALIDATOR")]
            {
                if let Some(text) = value.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                    let found: Option<String> = client
                        .query_one("SELECT pg_catalog.to_regprocedure($1 || $2)::text", &[&text, &args])
                        .await?
                        .get(0);
                    let Some(found) = found else {
                        return invalid(field, format!("找不到函式「{text}」"));
                    };
                    sql.push_str(&format!("\n{word} {}", found.split('(').next().unwrap_or_default()));
                }
            }
            sql.push_str(&create_options(options)?);
            sql.push(';');
            built(sql, format!("建立外部資料包裝器 {name}"))
        }
        DdlAction::CreateServer { name, fdw, server_type, version, options } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let fdw_name: Option<String> = client
                .query_opt(
                    "SELECT pg_catalog.quote_ident(w.fdwname) FROM pg_catalog.pg_foreign_data_wrapper w WHERE w.fdwname = $1",
                    &[&fdw.trim()],
                )
                .await?
                .map(|row| row.get(0));
            let Some(fdw_name) = fdw_name else {
                return invalid("fdw", format!("找不到外部資料包裝器「{}」", fdw.trim()));
            };
            let mut sql = format!("CREATE SERVER {quoted}");
            for (value, word) in [(server_type, "TYPE"), (version, "VERSION")] {
                if let Some(text) = value.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                    if text.len() > 200 {
                        return invalid("server_type", "最多 200 位元組");
                    }
                    sql.push_str(&format!(" {word} {}", literal(text)));
                }
            }
            sql.push_str(&format!("\nFOREIGN DATA WRAPPER {fdw_name}"));
            sql.push_str(&create_options(options)?);
            sql.push(';');
            built(sql, format!("建立外部伺服器 {name}"))
        }
        DdlAction::CreateUserMapping { role, options } => {
            let t = need(target, &[Kind::ForeignServer])?;
            let role = roles_ok(client, std::slice::from_ref(role)).await?;
            if role.is_empty() || role.contains(',') {
                return invalid("role", "填一個角色名稱、PUBLIC 或 CURRENT_USER");
            }
            let mut sql = format!("CREATE USER MAPPING FOR {role} SERVER {}", t.name);
            sql.push_str(&create_options(options)?);
            sql.push(';');
            built(sql, format!("建立使用者對應{}", label(t)))
        }
        DdlAction::ImportForeignSchema { remote_schema, local_schema, limit_to } => {
            let t = need(target, &[Kind::ForeignServer])?;
            let remote = name_ok("remote_schema", remote_schema.trim())?;
            let local = name_ok("local_schema", local_schema.trim())?;
            let mut sql = format!("IMPORT FOREIGN SCHEMA {remote}");
            let names: Vec<&str> = limit_to.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect();
            if !names.is_empty() {
                let mut list = Vec::new();
                for name in names {
                    list.push(name_ok("limit_to", name)?);
                }
                sql.push_str(&format!("\nLIMIT TO ({})", list.join(", ")));
            }
            sql.push_str(&format!("\nFROM SERVER {}\nINTO {local};", t.name));
            built(sql, format!("匯入外部 schema{}", label(t)))
        }
        DdlAction::CreateForeignTable { name, server, columns, options } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let server = server_ok(client, server).await?;
            if columns.is_empty() || columns.len() > 1600 {
                return invalid("columns", "欄位必須是 1 到 1600 個");
            }
            let mut lines = Vec::new();
            for line in columns.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
                let Some((column, type_name)) = line.split_once(char::is_whitespace) else {
                    return invalid("columns", "每行寫欄位名稱、空白、型別");
                };
                let column = name_ok("columns", column)?;
                let type_name = type_ok(client, "columns", type_name).await?;
                lines.push(format!("    {column} {type_name}"));
            }
            let mut sql =
                format!("CREATE FOREIGN TABLE {}.{quoted} (\n{}\n)\nSERVER {server}", t.name, lines.join(",\n"));
            sql.push_str(&create_options(options)?);
            sql.push(';');
            built(sql, format!("建立外部資料表 {}.{name}", t.display))
        }
        DdlAction::SetOptions { options } => {
            let t = need(
                target,
                &[Kind::Fdw, Kind::ForeignServer, Kind::UserMapping, Kind::ForeignTable, Kind::TsDictionary],
            )?;
            let list = options_ok(options)?;
            if list.is_empty() {
                return invalid("options", "至少填一個選項");
            }
            if t.kind == Kind::TsDictionary {
                let parts: Vec<String> = list
                    .into_iter()
                    .map(|(_, key, value)| match value {
                        Some(value) => format!("{key} = {value}"),
                        None => key,
                    })
                    .collect();
                return built(
                    format!("ALTER TEXT SEARCH DICTIONARY {} ({});", t.name, parts.join(", ")),
                    format!("修改選項{}", label(t)),
                );
            }
            let current_sql = match t.kind {
                Kind::Fdw => "SELECT w.fdwoptions FROM pg_catalog.pg_foreign_data_wrapper w WHERE w.oid = $1",
                Kind::ForeignServer => "SELECT v.srvoptions FROM pg_catalog.pg_foreign_server v WHERE v.oid = $1",
                Kind::UserMapping => "SELECT u.umoptions FROM pg_catalog.pg_user_mappings u WHERE u.umid = $1",
                _ => "SELECT f.ftoptions FROM pg_catalog.pg_foreign_table f WHERE f.ftrelid = $1",
            };
            let current: Vec<String> = client
                .query_opt(current_sql, &[&t.oid])
                .await?
                .and_then(|row| row.get::<_, Option<Vec<String>>>(0))
                .unwrap_or_default();
            let keys: Vec<&str> = current.iter().map(|o| o.split_once('=').map_or(o.as_str(), |(k, _)| k)).collect();
            let mut parts = Vec::new();
            for (raw, key, value) in list {
                let exists = keys.contains(&raw.as_str());
                parts.push(match (exists, value) {
                    (true, Some(value)) => format!("SET {key} {value}"),
                    (false, Some(value)) => format!("ADD {key} {value}"),
                    (true, None) => format!("DROP {key}"),
                    (false, None) => return invalid("options", format!("選項「{raw}」原本就沒有設定")),
                });
            }
            let what = match t.kind {
                Kind::UserMapping => {
                    format!("USER MAPPING FOR {} SERVER {}", t.name, t.table.as_deref().unwrap_or_default())
                }
                _ => format!("{} {}", word(t).unwrap_or_default(), t.name),
            };
            built(format!("ALTER {what} OPTIONS ({});", parts.join(", ")), format!("修改選項{}", label(t)))
        }
        DdlAction::CreateTsConfig { name, copy_from, parser } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let copy_from = copy_from.as_deref().filter(|c| !c.trim().is_empty());
            let parser = parser.as_deref().filter(|p| !p.trim().is_empty());
            let source = match (copy_from, parser) {
                (Some(config), None) => format!("COPY = {}", ts_lookup(client, "copy_from", "config", config).await?),
                (None, Some(parser)) => format!("PARSER = {}", ts_lookup(client, "parser", "parser", parser).await?),
                _ => return invalid("copy_from", "複製來源與解析器要填其中一個"),
            };
            built(
                format!("CREATE TEXT SEARCH CONFIGURATION {}.{quoted} ({source});", t.name),
                format!("建立全文檢索設定 {}.{name}", t.display),
            )
        }
        DdlAction::CreateTsDictionary { name, template, options } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let template = ts_lookup(client, "template", "template", template).await?;
            let mut parts = vec![format!("TEMPLATE = {template}")];
            for (_, key, value) in options_ok(options)? {
                let Some(value) = value else {
                    return invalid("options", "建立時每個選項都要有值");
                };
                parts.push(format!("{key} = {value}"));
            }
            built(
                format!("CREATE TEXT SEARCH DICTIONARY {}.{quoted} ({});", t.name, parts.join(", ")),
                format!("建立全文檢索字典 {}.{name}", t.display),
            )
        }
        DdlAction::CreateTsParser { name, start, gettoken, end, lextypes, headline } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let mut parts = Vec::new();
            for (field, word, text) in [
                ("start", "START", start),
                ("gettoken", "GETTOKEN", gettoken),
                ("end", "END", end),
                ("lextypes", "LEXTYPES", lextypes),
            ] {
                parts.push(format!("{word} = {}", regproc_ok(client, field, text).await?));
            }
            if let Some(text) = headline.as_deref().filter(|h| !h.trim().is_empty()) {
                parts.push(format!("HEADLINE = {}", regproc_ok(client, "headline", text).await?));
            }
            built(
                format!("CREATE TEXT SEARCH PARSER {}.{quoted} ({});", t.name, parts.join(", ")),
                format!("建立全文檢索解析器 {}.{name}", t.display),
            )
        }
        DdlAction::CreateTsTemplate { name, init, lexize } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let mut parts = Vec::new();
            if let Some(text) = init.as_deref().filter(|i| !i.trim().is_empty()) {
                parts.push(format!("INIT = {}", regproc_ok(client, "init", text).await?));
            }
            parts.push(format!("LEXIZE = {}", regproc_ok(client, "lexize", lexize).await?));
            built(
                format!("CREATE TEXT SEARCH TEMPLATE {}.{quoted} ({});", t.name, parts.join(", ")),
                format!("建立全文檢索樣板 {}.{name}", t.display),
            )
        }
        DdlAction::TsMapping { mode, token_types, dictionaries } => {
            let t = need(target, &[Kind::TsConfig])?;
            let parser: u32 = t.subkind.parse().unwrap_or_default();
            let rows = client.query("SELECT alias FROM pg_catalog.ts_token_type($1::oid)", &[&parser]).await?;
            let known: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
            let tokens: Vec<&str> = token_types.iter().map(|x| x.trim()).filter(|x| !x.is_empty()).collect();
            if tokens.is_empty() {
                return invalid("token_types", "至少填一個詞元類型");
            }
            if let Some(unknown) = tokens.iter().find(|x| !known.iter().any(|k| k == *x)) {
                return invalid("token_types", format!("解析器沒有詞元類型「{unknown}」，可用：{}", known.join(", ")));
            }
            let tokens = tokens.iter().map(|x| quote(x)).collect::<Vec<_>>().join(", ");
            let mut dicts = Vec::new();
            for dict in dictionaries.iter().map(|d| d.trim()).filter(|d| !d.is_empty()) {
                dicts.push(ts_lookup(client, "dictionaries", "dict", dict).await?);
            }
            let sql = match mode.as_str() {
                "add" | "alter" if dicts.is_empty() => return invalid("dictionaries", "至少填一個字典"),
                "add" => format!(
                    "ALTER TEXT SEARCH CONFIGURATION {} ADD MAPPING FOR {tokens} WITH {};",
                    t.name,
                    dicts.join(", ")
                ),
                "alter" => {
                    format!(
                        "ALTER TEXT SEARCH CONFIGURATION {} ALTER MAPPING FOR {tokens} WITH {};",
                        t.name,
                        dicts.join(", ")
                    )
                }
                "drop" => format!("ALTER TEXT SEARCH CONFIGURATION {} DROP MAPPING IF EXISTS FOR {tokens};", t.name),
                _ => return invalid("mode", "必須是 add、alter、drop 之一"),
            };
            built(sql, format!("修改詞元對應{}", label(t)))
        }
        DdlAction::Vacuum { full, freeze, analyze, verbose } => {
            let mut options = Vec::new();
            for (on, word) in [(full, "FULL"), (freeze, "FREEZE"), (analyze, "ANALYZE"), (verbose, "VERBOSE")] {
                if *on {
                    options.push(word);
                }
            }
            let options = if options.is_empty() { String::new() } else { format!(" ({})", options.join(", ")) };
            let sql = match target {
                None => format!("VACUUM{options};"),
                Some(t) if matches!(t.kind, Kind::Table | Kind::MatView) => format!("VACUUM{options} {};", t.name),
                _ => return invalid("action", "只有資料表、具體化檢視或整個資料庫可以 VACUUM"),
            };
            built(sql, format!("清理{}", target.map(label).unwrap_or_else(|| "整個資料庫".into())))
        }
        DdlAction::Analyze { verbose } => {
            let verbose = if *verbose { " (VERBOSE)" } else { "" };
            let sql = match target {
                None => format!("ANALYZE{verbose};"),
                Some(t) if matches!(t.kind, Kind::Table | Kind::MatView | Kind::ForeignTable) => {
                    format!("ANALYZE{verbose} {};", t.name)
                }
                _ => return invalid("action", "只有資料表、具體化檢視或整個資料庫可以 ANALYZE"),
            };
            built(sql, format!("更新統計{}", target.map(label).unwrap_or_else(|| "整個資料庫".into())))
        }
        DdlAction::Reindex { concurrently, verbose } => {
            let concurrently = if *concurrently { " CONCURRENTLY" } else { "" };
            let verbose = if *verbose { " (VERBOSE)" } else { "" };
            let sql = match target {
                None => {
                    let db: String = client
                        .query_one("SELECT pg_catalog.quote_ident(pg_catalog.current_database())", &[])
                        .await?
                        .get(0);
                    format!("REINDEX{verbose} DATABASE{concurrently} {db};")
                }
                Some(t) => match t.kind {
                    Kind::Index => format!("REINDEX{verbose} INDEX{concurrently} {};", t.name),
                    Kind::Table | Kind::MatView => format!("REINDEX{verbose} TABLE{concurrently} {};", t.name),
                    Kind::Schema => format!("REINDEX{verbose} SCHEMA{concurrently} {};", t.name),
                    _ => return invalid("action", "只有索引、資料表、schema 或資料庫可以重建索引"),
                },
            };
            built(sql, format!("重建索引{}", target.map(label).unwrap_or_else(|| "整個資料庫".into())))
        }
        DdlAction::Cluster { index } => {
            let t = need(target, &[Kind::Table, Kind::MatView])?;
            let sql = match index.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
                Some(index) => {
                    let found: Option<String> = client
                        .query_opt(
                            "SELECT pg_catalog.quote_ident(c.relname) FROM pg_catalog.pg_index i
                             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
                             WHERE i.indrelid = $1 AND c.relname = $2",
                            &[&t.oid, &index],
                        )
                        .await?
                        .map(|row| row.get(0));
                    let Some(found) = found else {
                        return invalid("index", format!("這張資料表沒有索引「{index}」"));
                    };
                    format!("CLUSTER {} USING {found};", t.name)
                }
                None => format!("CLUSTER {};", t.name),
            };
            built(sql, format!("依索引重排{}", label(t)))
        }
        DdlAction::Truncate { cascade, restart_identity } => {
            let t = need(target, &[Kind::Table])?;
            let mut sql = format!("TRUNCATE TABLE {}", t.name);
            if *restart_identity {
                sql.push_str(" RESTART IDENTITY");
            }
            if *cascade {
                sql.push_str(" CASCADE");
            }
            sql.push(';');
            built(sql, format!("清空資料{}", label(t)))
        }
        DdlAction::CreateRole {
            name,
            login,
            password,
            superuser,
            createdb,
            createrole,
            replication,
            bypassrls,
            connection_limit,
            valid_until,
            member_of,
        } => {
            if target.is_some_and(|t| t.kind != Kind::Role) {
                return invalid("action", "這種物件不支援這個操作");
            }
            let name = name_ok("name", name)?;
            let mut options = vec![if *login { "LOGIN" } else { "NOLOGIN" }.to_owned()];
            for (on, word) in [
                (*superuser, "SUPERUSER"),
                (*createdb, "CREATEDB"),
                (*createrole, "CREATEROLE"),
                (*replication, "REPLICATION"),
                (*bypassrls, "BYPASSRLS"),
            ] {
                if on {
                    options.push(word.to_owned());
                }
            }
            options.extend(limit_options(client, *connection_limit, valid_until.as_deref()).await?);
            if let Some(password) = password.as_deref().filter(|p| !p.is_empty()) {
                options.push(format!("PASSWORD {}", verifier(password)?));
            }
            let groups = member_list(client, member_of).await?;
            if !groups.is_empty() {
                options.push(format!("IN ROLE {groups}"));
            }
            built(format!("CREATE ROLE {name} WITH {};", options.join(" ")), format!("建立角色 {name}"))
        }
        DdlAction::AlterRole {
            login,
            superuser,
            createdb,
            createrole,
            inherit,
            replication,
            bypassrls,
            connection_limit,
            valid_until,
        } => {
            let t = need(target, &[Kind::Role])?;
            let mut options = Vec::new();
            for (flag, word) in [
                (login, "LOGIN"),
                (superuser, "SUPERUSER"),
                (createdb, "CREATEDB"),
                (createrole, "CREATEROLE"),
                (inherit, "INHERIT"),
                (replication, "REPLICATION"),
                (bypassrls, "BYPASSRLS"),
            ] {
                match flag {
                    Some(true) => options.push(word.to_owned()),
                    Some(false) => options.push(format!("NO{word}")),
                    None => {}
                }
            }
            options.extend(limit_options(client, *connection_limit, valid_until.as_deref()).await?);
            if options.is_empty() {
                return invalid("action", "至少要改一個屬性");
            }
            built(format!("ALTER ROLE {} WITH {};", t.name, options.join(" ")), format!("修改屬性{}", label(t)))
        }
        DdlAction::SetPassword { password } => {
            let t = need(target, &[Kind::Role])?;
            let Some(password) = password.as_deref().filter(|p| !p.is_empty()) else {
                return invalid("password", "密碼不可空白");
            };
            built(format!("ALTER ROLE {} WITH PASSWORD {};", t.name, verifier(password)?), format!("變更密碼{}", label(t)))
        }
        DdlAction::GrantMembership { roles, admin } => {
            let t = need(target, &[Kind::Role])?;
            let groups = member_list(client, roles).await?;
            if groups.is_empty() {
                return invalid("roles", "至少填一個群組角色");
            }
            let admin = if *admin { " WITH ADMIN OPTION" } else { "" };
            built(format!("GRANT {groups} TO {}{admin};", t.name), format!("加入群組{}", label(t)))
        }
        DdlAction::RevokeMembership { roles } => {
            let t = need(target, &[Kind::Role])?;
            let groups = member_list(client, roles).await?;
            if groups.is_empty() {
                return invalid("roles", "至少填一個群組角色");
            }
            built(format!("REVOKE {groups} FROM {};", t.name), format!("移出群組{}", label(t)))
        }
        DdlAction::ReassignOwned { role } => {
            let t = need(target, &[Kind::Role])?;
            let to = member_list(client, std::slice::from_ref(role)).await?;
            if to.is_empty() {
                return invalid("role", "請填接手的角色");
            }
            built(format!("REASSIGN OWNED BY {} TO {to};", t.name), format!("轉移擁有物件{}", label(t)))
        }
        DdlAction::DropOwned { cascade } => {
            let t = need(target, &[Kind::Role])?;
            let cascade = if *cascade { " CASCADE" } else { "" };
            built(format!("DROP OWNED BY {}{cascade};", t.name), format!("清除擁有物件與授權{}", label(t)))
        }
        DdlAction::GrantPrivileges { privileges, roles, scope, columns, grant_option, revoke } => {
            let scope = scope.as_deref().filter(|s| !s.is_empty()).unwrap_or("object");
            let (what, allowed): (String, &[&str]) = match (target, scope) {
                (None, "object") => {
                    let db: String =
                        client.query_one("SELECT pg_catalog.quote_ident(pg_catalog.current_database())", &[]).await?.get(0);
                    (format!("DATABASE {db}"), &["CREATE", "CONNECT", "TEMPORARY"])
                }
                (Some(t), "object") => match t.kind {
                    Kind::Database => (format!("DATABASE {}", t.name), &["CREATE", "CONNECT", "TEMPORARY"]),
                    Kind::Aggregate => (format!("ROUTINE {}", t.name.replace("(*)", "()")), &["EXECUTE"]),
                    Kind::Schema => (format!("SCHEMA {}", t.name), &["USAGE", "CREATE"]),
                    Kind::Table | Kind::View | Kind::MatView | Kind::ForeignTable => (format!("TABLE {}", t.name), TABLE_PRIVILEGES),
                    Kind::Sequence => (format!("SEQUENCE {}", t.name), SEQUENCE_PRIVILEGES),
                    Kind::Function => (format!("ROUTINE {}", t.name), &["EXECUTE"]),
                    Kind::Type => (format!("TYPE {}", t.name), &["USAGE"]),
                    Kind::Domain => (format!("DOMAIN {}", t.name), &["USAGE"]),
                    Kind::Language => (format!("LANGUAGE {}", t.name), &["USAGE"]),
                    Kind::Fdw => (format!("FOREIGN DATA WRAPPER {}", t.name), &["USAGE"]),
                    Kind::ForeignServer => (format!("FOREIGN SERVER {}", t.name), &["USAGE"]),
                    Kind::Tablespace => (format!("TABLESPACE {}", t.name), &["CREATE"]),
                    _ => return invalid("action", "這種物件不支援這個操作"),
                },
                (Some(t), "all_tables") if t.kind == Kind::Schema => (format!("ALL TABLES IN SCHEMA {}", t.name), TABLE_PRIVILEGES),
                (Some(t), "all_sequences") if t.kind == Kind::Schema => {
                    (format!("ALL SEQUENCES IN SCHEMA {}", t.name), SEQUENCE_PRIVILEGES)
                }
                (Some(t), "all_functions") if t.kind == Kind::Schema => {
                    (format!("ALL ROUTINES IN SCHEMA {}", t.name), &["EXECUTE"])
                }
                _ => return invalid("scope", "範圍必須是 object，或在 schema 上用 all_tables、all_sequences、all_functions"),
            };
            let columns: Vec<String> = columns.iter().map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
            let privileges = if columns.is_empty() {
                privileges_ok(privileges, allowed)?
            } else {
                let Some(t) = target.filter(|t| {
                    scope == "object" && matches!(t.kind, Kind::Table | Kind::View | Kind::MatView | Kind::ForeignTable)
                }) else {
                    return invalid("columns", "只有資料表類的單一物件可以指定欄位");
                };
                let columns = columns_ok(client, "columns", t.oid, &columns).await?;
                privileges_ok(privileges, &["SELECT", "INSERT", "UPDATE", "REFERENCES"])?
                    .split(", ")
                    .map(|p| format!("{p} ({columns})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let grantees = grantees_ok(client, roles).await?;
            let sql = if *revoke {
                format!("REVOKE {privileges} ON {what} FROM {grantees};")
            } else {
                let option = if *grant_option { " WITH GRANT OPTION" } else { "" };
                format!("GRANT {privileges} ON {what} TO {grantees}{option};")
            };
            let verb = if *revoke { "撤銷權限" } else { "授權" };
            built(sql, format!("{verb} {what}"))
        }
        DdlAction::DefaultPrivileges { scope, privileges, roles, for_role, revoke } => {
            let t = need(target, &[Kind::Schema])?;
            let (objects, allowed): (&str, &[&str]) = match scope.as_str() {
                "tables" => ("TABLES", TABLE_PRIVILEGES),
                "sequences" => ("SEQUENCES", SEQUENCE_PRIVILEGES),
                "functions" => ("FUNCTIONS", &["EXECUTE"]),
                "types" => ("TYPES", &["USAGE"]),
                _ => return invalid("scope", "範圍必須是 tables、sequences、functions、types"),
            };
            let privileges = privileges_ok(privileges, allowed)?;
            let grantees = grantees_ok(client, roles).await?;
            let owner = match for_role.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                Some(role) => format!(" FOR ROLE {}", member_list(client, &[role.to_owned()]).await?),
                None => String::new(),
            };
            let body = if *revoke {
                format!("REVOKE {privileges} ON {objects} FROM {grantees}")
            } else {
                format!("GRANT {privileges} ON {objects} TO {grantees}")
            };
            built(
                format!("ALTER DEFAULT PRIVILEGES{owner} IN SCHEMA {} {body};", t.name),
                format!("設定預設權限{}", label(t)),
            )
        }
        DdlAction::CreateDatabase { name, owner, template, encoding, locale, tablespace, connection_limit } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let mut parts = Vec::new();
            if let Some(owner) = optional_name("owner", owner.as_deref())? {
                parts.push(format!("OWNER = {owner}"));
            }
            if let Some(template) = optional_name("template", template.as_deref())? {
                parts.push(format!("TEMPLATE = {template}"));
            }
            for (field, word, value) in [("encoding", "ENCODING", encoding), ("locale", "LOCALE", locale)] {
                if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                    if value.len() > 63 || value.contains('\0') {
                        return invalid(field, "內容必須是 1 到 63 位元組");
                    }
                    parts.push(format!("{word} = {}", literal(value)));
                }
            }
            if let Some(tablespace) = tablespace.as_deref().filter(|t| !t.trim().is_empty()) {
                parts.push(format!("TABLESPACE = {}", tablespace_ok(client, tablespace).await?));
            }
            if let Some(limit) = connection_limit {
                if !(-1..=1_000_000).contains(limit) {
                    return invalid("connection_limit", "連線上限必須介於 -1（不限）到 1000000");
                }
                parts.push(format!("CONNECTION LIMIT = {limit}"));
            }
            let options = if parts.is_empty() { String::new() } else { format!("\n    WITH {}", parts.join("\n    ")) };
            built(format!("CREATE DATABASE {quoted}{options};"), format!("建立資料庫 {name}"))
        }
        DdlAction::AlterDatabase { allow_connections, is_template, connection_limit } => {
            let t = need(target, &[Kind::Database])?;
            let mut parts = Vec::new();
            if let Some(allow) = allow_connections {
                parts.push(format!("ALLOW_CONNECTIONS {allow}"));
            }
            if let Some(is_template) = is_template {
                parts.push(format!("IS_TEMPLATE {is_template}"));
            }
            if let Some(limit) = connection_limit {
                if !(-1..=1_000_000).contains(limit) {
                    return invalid("connection_limit", "連線上限必須介於 -1（不限）到 1000000");
                }
                parts.push(format!("CONNECTION LIMIT {limit}"));
            }
            if parts.is_empty() {
                return invalid("action", "至少要修改一個設定");
            }
            built(format!("ALTER DATABASE {} WITH {};", t.name, parts.join(" ")), format!("修改{}", label(t)))
        }
        DdlAction::SetConfig { name, value } => {
            let t = need(target, &[Kind::Database, Kind::Role, Kind::Function])?;
            let name = setting_name_ok("name", name)?;
            let what = format!("ALTER {} {}", word(t).unwrap_or_default(), t.name);
            match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                Some(value) => {
                    let value = setting_value(&name, value)?;
                    built(format!("{what} SET {name} TO {value};"), format!("設定參數 {name}：{}", label(t)))
                }
                None => built(format!("{what} RESET {name};"), format!("還原參數 {name}：{}", label(t))),
            }
        }
        DdlAction::SetStorage { options } => {
            let t = need(target, &[Kind::Table, Kind::View, Kind::MatView, Kind::Index, Kind::Tablespace])?;
            let (set, reset) = storage_ok(options)?;
            if t.kind == Kind::Tablespace && !set.is_empty() && !reset.is_empty() {
                return invalid("options", "表空間的設定與還原要分兩次做");
            }
            let mut parts = Vec::new();
            if !set.is_empty() {
                parts.push(format!("SET ({})", set.join(", ")));
            }
            if !reset.is_empty() {
                parts.push(format!("RESET ({})", reset.join(", ")));
            }
            built(
                format!("ALTER {} {} {};", word(t).unwrap_or_default(), t.name, parts.join(", ")),
                format!("修改儲存參數{}", label(t)),
            )
        }
        DdlAction::SetTablespace { tablespace } => {
            let t = need(target, &[Kind::Table, Kind::Index, Kind::MatView, Kind::Database])?;
            let tablespace = tablespace_ok(client, tablespace).await?;
            built(
                format!("ALTER {} {} SET TABLESPACE {tablespace};", word(t).unwrap_or_default(), t.name),
                format!("搬移表空間{}", label(t)),
            )
        }
        DdlAction::SetLogged { logged } => {
            let t = need(target, &[Kind::Table, Kind::Sequence])?;
            let words = if *logged { "LOGGED" } else { "UNLOGGED" };
            built(
                format!("ALTER {} {} SET {words};", word(t).unwrap_or_default(), t.name),
                format!("變更寫入記錄方式{}", label(t)),
            )
        }
        DdlAction::Inherit { table, remove } => {
            let t = need(target, &[Kind::Table, Kind::ForeignTable])?;
            let (parent, _) = table_ok(client, "table", table).await?;
            let words = if *remove { "NO INHERIT" } else { "INHERIT" };
            built(
                format!("ALTER {} {} {words} {parent};", word(t).unwrap_or_default(), t.name),
                format!("變更繼承{}", label(t)),
            )
        }
        DdlAction::AddColumn { name, type_name, not_null, default, identity, generated, collation } => {
            let t = need(target, &[Kind::Table, Kind::ForeignTable])?;
            let column = name_ok("name", name)?;
            let type_name = type_ok(client, "type_name", type_name).await?;
            let mut line = format!("{column} {type_name}");
            if let Some(collation) = collation.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                let (schema, name) = collation.split_once('.').unwrap_or(("", collation));
                let found: Option<String> = client
                    .query_opt(
                        "SELECT pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.collname)
                         FROM pg_catalog.pg_collation c JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
                         WHERE c.collname = $2 AND (n.nspname = $1 OR ($1 = '' AND pg_catalog.pg_collation_is_visible(c.oid)))
                         LIMIT 1",
                        &[&schema, &name],
                    )
                    .await?
                    .map(|row| row.get(0));
                let Some(found) = found else {
                    return invalid("collation", format!("找不到定序「{collation}」"));
                };
                line.push_str(&format!(" COLLATE {found}"));
            }
            let default = optional_expr("default", default.as_deref())?;
            let identity = identity_ok(identity.as_deref())?;
            let generated = optional_expr("generated", generated.as_deref())?;
            if [default.is_some(), identity.is_some(), generated.is_some()].into_iter().filter(|x| *x).count() > 1 {
                return invalid("default", "預設值、自動編號、計算欄位只能選一種");
            }
            if let Some(default) = default {
                line.push_str(&format!(" DEFAULT {default}"));
            }
            if let Some(identity) = identity {
                line.push_str(&format!(" GENERATED {identity} AS IDENTITY"));
            }
            if let Some(generated) = generated {
                line.push_str(&format!(" GENERATED ALWAYS AS ({generated}) STORED"));
            }
            if *not_null {
                line.push_str(" NOT NULL");
            }
            built(
                format!("ALTER {} {} ADD COLUMN {line};", word(t).unwrap_or_default(), t.name),
                format!("新增欄位 {name}：{}", label(t)),
            )
        }
        DdlAction::AlterColumn {
            column,
            type_name,
            using,
            not_null,
            default,
            drop_default,
            identity,
            statistics,
            storage,
            compression,
            options,
        } => {
            let t = need(target, &[Kind::Table, Kind::ForeignTable])?;
            let quoted = columns_ok(client, "column", t.oid, std::slice::from_ref(column)).await?;
            let default = optional_expr("default", default.as_deref())?;
            if *drop_default && default.is_some() {
                return invalid("default", "清除預設值時不可再填預設值");
            }
            let mut parts = Vec::new();
            let type_name = type_name.as_deref().filter(|t| !t.trim().is_empty());
            // 換型別時舊的預設值轉不過去就會失敗，所以先清除
            if *drop_default {
                parts.push("DROP DEFAULT".to_owned());
            }
            if let Some(type_name) = type_name {
                let mut part = format!("TYPE {}", type_ok(client, "type_name", type_name).await?);
                if let Some(using) = optional_expr("using", using.as_deref())? {
                    part.push_str(&format!(" USING {using}"));
                }
                parts.push(part);
            } else if using.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                return invalid("using", "只有換型別時才需要轉換運算式");
            }
            if let Some(default) = default {
                parts.push(format!("SET DEFAULT {default}"));
            }
            if let Some(not_null) = not_null {
                parts.push(if *not_null { "SET NOT NULL".into() } else { "DROP NOT NULL".into() });
            }
            match identity.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
                Some("drop") => parts.push("DROP IDENTITY IF EXISTS".into()),
                other => {
                    if let Some(identity) = identity_ok(other)? {
                        let exists: bool = client
                            .query_one(
                                "SELECT a.attidentity <> '' FROM pg_catalog.pg_attribute a
                                 WHERE a.attrelid = $1 AND a.attname = $2",
                                &[&t.oid, column],
                            )
                            .await?
                            .get(0);
                        parts.push(if exists {
                            format!("SET GENERATED {identity}")
                        } else {
                            format!("ADD GENERATED {identity} AS IDENTITY")
                        });
                    }
                }
            }
            if let Some(statistics) = statistics {
                if !(-1..=10_000).contains(statistics) {
                    return invalid("statistics", "統計取樣目標必須介於 -1（預設）到 10000");
                }
                parts.push(format!("SET STATISTICS {statistics}"));
            }
            if let Some(storage) = storage.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if !["plain", "external", "extended", "main"].contains(&storage) {
                    return invalid("storage", "必須是 plain、external、extended、main 之一");
                }
                parts.push(format!("SET STORAGE {}", storage.to_ascii_uppercase()));
            }
            if let Some(compression) = compression.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                if !["default", "pglz", "lz4"].contains(&compression) {
                    return invalid("compression", "必須是 default、pglz、lz4 之一");
                }
                parts.push(format!("SET COMPRESSION {compression}"));
            }
            if options.iter().any(|o| !o.trim().is_empty()) {
                let known = |line: &String| {
                    let name = line.split('=').next().unwrap_or_default().trim();
                    name.is_empty() || ["n_distinct", "n_distinct_inherited"].contains(&name)
                };
                if !options.iter().all(known) {
                    return invalid("options", "欄位只能設定 n_distinct 與 n_distinct_inherited");
                }
                let (set, reset) = storage_ok(options)?;
                if !set.is_empty() {
                    parts.push(format!("SET ({})", set.join(", ")));
                }
                if !reset.is_empty() {
                    parts.push(format!("RESET ({})", reset.join(", ")));
                }
            }
            if parts.is_empty() {
                return invalid("action", "至少要修改一個設定");
            }
            let parts: Vec<String> = parts.into_iter().map(|p| format!("ALTER COLUMN {quoted} {p}")).collect();
            built(
                format!("ALTER {} {}\n    {};", word(t).unwrap_or_default(), t.name, parts.join(",\n    ")),
                format!("修改欄位 {column}：{}", label(t)),
            )
        }
        DdlAction::RenameColumn { column, name } => {
            let t = need(target, &[Kind::Table, Kind::View, Kind::MatView, Kind::ForeignTable])?;
            let quoted = columns_ok(client, "column", t.oid, std::slice::from_ref(column)).await?;
            let new = name_ok("name", name)?;
            built(
                format!("ALTER {} {} RENAME COLUMN {quoted} TO {new};", word(t).unwrap_or_default(), t.name),
                format!("欄位 {column} 改名：{}", label(t)),
            )
        }
        DdlAction::DropColumn { column, cascade } => {
            let t = need(target, &[Kind::Table, Kind::ForeignTable])?;
            let quoted = columns_ok(client, "column", t.oid, std::slice::from_ref(column)).await?;
            let cascade = if *cascade { " CASCADE" } else { "" };
            built(
                format!("ALTER {} {} DROP COLUMN {quoted}{cascade};", word(t).unwrap_or_default(), t.name),
                format!("刪除欄位 {column}：{}", label(t)),
            )
        }
        DdlAction::CommentColumn { column, text } => {
            let t = need(target, &[Kind::Table, Kind::View, Kind::MatView, Kind::ForeignTable])?;
            let quoted = columns_ok(client, "column", t.oid, std::slice::from_ref(column)).await?;
            let value = match text.as_deref().filter(|t| !t.is_empty()) {
                Some(text) if text.len() > 100_000 || text.contains('\0') => {
                    return invalid("text", "註解最多 100000 位元組");
                }
                Some(text) => literal(text),
                None => "NULL".to_owned(),
            };
            built(
                format!("COMMENT ON COLUMN {}.{quoted} IS {value};", t.name),
                format!("修改欄位 {column} 的註解：{}", label(t)),
            )
        }
        DdlAction::CreateIndex {
            name,
            columns,
            method,
            unique,
            include,
            condition,
            fillfactor,
            tablespace,
            concurrently,
        } => {
            let t = need(target, &[Kind::Table, Kind::MatView])?;
            let quoted = name_ok("name", name)?;
            let columns = balanced("columns", columns)?;
            if columns.is_empty() {
                return invalid("columns", "至少填一個欄位或運算式");
            }
            let method = method.as_deref().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("btree");
            if !crate::create::INDEX_METHODS.contains(&method) {
                return invalid("method", "不是支援的索引方法");
            }
            let mut sql = format!(
                "CREATE {}INDEX {}{quoted} ON {} USING {method} ({columns})",
                if *unique { "UNIQUE " } else { "" },
                if *concurrently { "CONCURRENTLY " } else { "" },
                t.name
            );
            let include: Vec<String> = include.iter().map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
            if !include.is_empty() {
                sql.push_str(&format!("\n    INCLUDE ({})", columns_ok(client, "include", t.oid, &include).await?));
            }
            if let Some(fillfactor) = fillfactor {
                if !(10..=100).contains(fillfactor) {
                    return invalid("fillfactor", "填充率必須介於 10 到 100");
                }
                sql.push_str(&format!("\n    WITH (fillfactor = {fillfactor})"));
            }
            if let Some(tablespace) = tablespace.as_deref().filter(|t| !t.trim().is_empty()) {
                sql.push_str(&format!("\n    TABLESPACE {}", tablespace_ok(client, tablespace).await?));
            }
            if let Some(condition) = optional_expr("condition", condition.as_deref())? {
                sql.push_str(&format!("\n    WHERE {condition}"));
            }
            sql.push(';');
            built(sql, format!("建立索引 {name}：{}", label(t)))
        }
        DdlAction::CreateView { name, query, replace, security_barrier, security_invoker, check_option } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let query = expr_ok("query", query)?;
            let mut options = Vec::new();
            if *security_barrier {
                options.push("security_barrier = true".to_owned());
            }
            if *security_invoker {
                options.push("security_invoker = true".to_owned());
            }
            if let Some(check) = check_option.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                if !["local", "cascaded"].contains(&check) {
                    return invalid("check_option", "必須是 local 或 cascaded");
                }
                options.push(format!("check_option = {check}"));
            }
            let options = if options.is_empty() { String::new() } else { format!(" WITH ({})", options.join(", ")) };
            let create = if *replace { "CREATE OR REPLACE VIEW" } else { "CREATE VIEW" };
            built(format!("{create} {}.{quoted}{options} AS\n{query};", t.name), format!("建立檢視 {}.{name}", t.display))
        }
        DdlAction::AlterFunction { volatility, strict, security_definer, leakproof, parallel, cost, rows } => {
            let t = need(target, &[Kind::Function])?;
            let mut parts: Vec<String> = Vec::new();
            if let Some(volatility) = volatility.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                if !["immutable", "stable", "volatile"].contains(&volatility) {
                    return invalid("volatility", "必須是 immutable、stable、volatile 之一");
                }
                parts.push(volatility.to_ascii_uppercase());
            }
            if let Some(strict) = strict {
                parts.push(if *strict { "STRICT".into() } else { "CALLED ON NULL INPUT".into() });
            }
            if let Some(definer) = security_definer {
                parts.push(if *definer { "SECURITY DEFINER".into() } else { "SECURITY INVOKER".into() });
            }
            if let Some(leakproof) = leakproof {
                parts.push(if *leakproof { "LEAKPROOF".into() } else { "NOT LEAKPROOF".into() });
            }
            if let Some(parallel) = parallel_ok(parallel.as_deref())? {
                parts.push(format!("PARALLEL {parallel}"));
            }
            for (field, word, value) in [("cost", "COST", cost), ("rows", "ROWS", rows)] {
                if let Some(value) = value {
                    if !(1..=1_000_000_000).contains(value) {
                        return invalid(field, "必須是 1 到 1000000000");
                    }
                    parts.push(format!("{word} {value}"));
                }
            }
            if parts.is_empty() {
                return invalid("action", "至少要修改一個設定");
            }
            built(
                format!("ALTER {} {}\n    {};", word(t).unwrap_or_default(), t.name, parts.join("\n    ")),
                format!("修改{}", label(t)),
            )
        }
        DdlAction::CreateAggregate {
            name,
            arguments,
            sfunc,
            stype,
            finalfunc,
            combinefunc,
            initcond,
            sortop,
            parallel,
        } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let arguments = match arguments.trim() {
                "" | "*" => "*",
                text => arguments_ok(text)?,
            };
            let mut parts = vec![
                format!("SFUNC = {}", function_ok(client, "sfunc", sfunc).await?),
                format!("STYPE = {}", type_ok(client, "stype", stype).await?),
            ];
            if let Some(function) = optional_function(client, "finalfunc", finalfunc.as_deref()).await? {
                parts.push(format!("FINALFUNC = {function}"));
            }
            if let Some(function) = optional_function(client, "combinefunc", combinefunc.as_deref()).await? {
                parts.push(format!("COMBINEFUNC = {function}"));
            }
            if let Some(initcond) = initcond.as_deref().filter(|i| !i.is_empty()) {
                if initcond.len() > 10_000 || initcond.contains('\0') {
                    return invalid("initcond", "初始值最多 10000 位元組");
                }
                parts.push(format!("INITCOND = {}", literal(initcond)));
            }
            if let Some(operator) = operator_ref("sortop", sortop.as_deref())? {
                parts.push(format!("SORTOP = {operator}"));
            }
            if let Some(parallel) = parallel_ok(parallel.as_deref())? {
                parts.push(format!("PARALLEL = {parallel}"));
            }
            built(
                format!("CREATE AGGREGATE {}.{quoted}({arguments}) (\n    {}\n);", t.name, parts.join(",\n    ")),
                format!("建立彙總函式 {}.{name}", t.display),
            )
        }
        DdlAction::CreateOperator {
            name,
            function,
            left,
            right,
            commutator,
            negator,
            restrict,
            join,
            hashes,
            merges,
        } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name.trim();
            operator_name_ok("name", name)?;
            let mut parts = vec![format!("FUNCTION = {}", function_ok(client, "function", function).await?)];
            if let Some(left) = left.as_deref().filter(|l| !l.trim().is_empty()) {
                parts.push(format!("LEFTARG = {}", type_ok(client, "left", left).await?));
            }
            parts.push(format!("RIGHTARG = {}", type_ok(client, "right", right).await?));
            if let Some(operator) = operator_ref("commutator", commutator.as_deref())? {
                parts.push(format!("COMMUTATOR = {operator}"));
            }
            if let Some(operator) = operator_ref("negator", negator.as_deref())? {
                parts.push(format!("NEGATOR = {operator}"));
            }
            if let Some(function) = optional_function(client, "restrict", restrict.as_deref()).await? {
                parts.push(format!("RESTRICT = {function}"));
            }
            if let Some(function) = optional_function(client, "join", join.as_deref()).await? {
                parts.push(format!("JOIN = {function}"));
            }
            for (on, word) in [(hashes, "HASHES"), (merges, "MERGES")] {
                if *on {
                    parts.push(word.into());
                }
            }
            built(
                format!("CREATE OPERATOR {}.{name} (\n    {}\n);", t.name, parts.join(",\n    ")),
                format!("建立運算子 {}.{name}", t.display),
            )
        }
        DdlAction::CreateBaseType { name, input, output, receive, send, length, like } => {
            let t = need(target, &[Kind::Schema])?;
            let quoted = name_ok("name", name)?;
            let summary = format!("建立型別 {}.{name}", t.display);
            let mut parts = Vec::new();
            for (field, word, value) in [
                ("input", "INPUT", input),
                ("output", "OUTPUT", output),
                ("receive", "RECEIVE", receive),
                ("send", "SEND", send),
            ] {
                if let Some(function) = optional_function(client, field, value.as_deref()).await? {
                    parts.push(format!("{word} = {function}"));
                }
            }
            if let Some(length) = length {
                if *length != -1 && !(1..=32_767).contains(length) {
                    return invalid("length", "長度必須是 1 到 32767，或 -1 代表變動長度");
                }
                parts.push(if *length == -1 { "INTERNALLENGTH = VARIABLE".into() } else { format!("INTERNALLENGTH = {length}") });
            }
            if let Some(like) = like.as_deref().filter(|l| !l.trim().is_empty()) {
                parts.push(format!("LIKE = {}", type_ok(client, "like", like).await?));
            }
            if parts.is_empty() {
                return built(format!("CREATE TYPE {}.{quoted};", t.name), summary);
            }
            let given = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
            if !given(input) || !given(output) {
                return invalid("input", "輸入與輸出函式要一起填；都不填就建立殼型別");
            }
            built(format!("CREATE TYPE {}.{quoted} (\n    {}\n);", t.name, parts.join(",\n    ")), summary)
        }
        DdlAction::SecurityLabel { provider, label: text } => {
            let t = some(target)?;
            let provider = name_ok("provider", provider.trim())?;
            let value = match text.as_deref().filter(|t| !t.is_empty()) {
                Some(text) if text.len() > 10_000 || text.contains('\0') => {
                    return invalid("label", "標籤最多 10000 位元組");
                }
                Some(text) => literal(text),
                None => "NULL".to_owned(),
            };
            built(
                format!("SECURITY LABEL FOR {provider} ON {} IS {value};", object_ref(t)?),
                format!("設定安全標籤{}", label(t)),
            )
        }
        DdlAction::ResetStats => {
            let t = need(target, &[Kind::Table, Kind::MatView, Kind::Index, Kind::Function])?;
            let function = if t.kind == Kind::Function {
                "pg_stat_reset_single_function_counters"
            } else {
                "pg_stat_reset_single_table_counters"
            };
            built(
                format!("SELECT pg_catalog.{function}({});", t.oid),
                format!("重設統計{}", label(t)),
            )
        }
        DdlAction::DetachPartition => {
            let t = need(target, &[Kind::Table])?;
            let Some(parent) = t.table.as_deref() else {
                return invalid("action", "這張資料表不是分割區");
            };
            built(format!("ALTER TABLE {parent} DETACH PARTITION {};", t.name), format!("卸離分割區{}", label(t)))
        }
        DdlAction::AddConstraint {
            name,
            constraint_type,
            columns,
            expression,
            ref_table,
            ref_columns,
            on_delete,
            on_update,
            not_valid,
            deferrable,
            initially_deferred,
            method,
            condition,
        } => {
            let t = need(target, &[Kind::Table])?;
            let name = name_ok("name", name)?;
            let mut body = match constraint_type.as_str() {
                "check" => {
                    let expression = expr_ok("expression", expression.as_deref().unwrap_or_default())?;
                    format!("CHECK ({expression})")
                }
                "unique" => format!("UNIQUE ({})", columns_ok(client, "columns", t.oid, columns).await?),
                "primary_key" => format!("PRIMARY KEY ({})", columns_ok(client, "columns", t.oid, columns).await?),
                "foreign_key" => {
                    let local = columns_ok(client, "columns", t.oid, columns).await?;
                    let (parent, parent_oid) =
                        table_ok(client, "ref_table", ref_table.as_deref().unwrap_or_default()).await?;
                    let mut body = format!("FOREIGN KEY ({local}) REFERENCES {parent}");
                    if !ref_columns.is_empty() {
                        if ref_columns.len() != columns.len() {
                            return invalid("ref_columns", "參照欄位數量必須與本表欄位相同");
                        }
                        body.push_str(&format!(
                            " ({})",
                            columns_ok(client, "ref_columns", parent_oid, ref_columns).await?
                        ));
                    }
                    if let Some(rule) = on_update.as_deref().filter(|r| !r.is_empty()) {
                        body.push_str(&format!(" ON UPDATE {}", reference_action("on_update", rule)?));
                    }
                    if let Some(rule) = on_delete.as_deref().filter(|r| !r.is_empty()) {
                        body.push_str(&format!(" ON DELETE {}", reference_action("on_delete", rule)?));
                    }
                    body
                }
                "exclude" => {
                    let elements = balanced("expression", expression.as_deref().unwrap_or_default())?;
                    if elements.is_empty() {
                        return invalid("expression", "寫成「欄位 WITH 運算子」，例如 room WITH =, during WITH &&");
                    }
                    let method = method.as_deref().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("gist");
                    if !crate::create::INDEX_METHODS.contains(&method) {
                        return invalid("method", "不是支援的索引方法");
                    }
                    let mut body = format!("EXCLUDE USING {method} ({elements})");
                    if let Some(condition) = optional_expr("condition", condition.as_deref())? {
                        body.push_str(&format!(" WHERE ({condition})"));
                    }
                    body
                }
                _ => {
                    return invalid(
                        "constraint_type",
                        "約束種類必須是 check、unique、primary_key、foreign_key、exclude 之一",
                    );
                }
            };
            if *initially_deferred && !*deferrable {
                return invalid("initially_deferred", "要先勾選可延後檢查");
            }
            if *deferrable {
                if constraint_type == "check" {
                    return invalid("deferrable", "檢查約束不能延後檢查");
                }
                body.push_str(" DEFERRABLE");
                body.push_str(if *initially_deferred { " INITIALLY DEFERRED" } else { " INITIALLY IMMEDIATE" });
            }
            if *not_valid {
                if !matches!(constraint_type.as_str(), "check" | "foreign_key") {
                    return invalid("not_valid", "只有檢查與外鍵約束可以先不驗證");
                }
                body.push_str(" NOT VALID");
            }
            built(format!("ALTER TABLE {} ADD CONSTRAINT {name} {body};", t.name), format!("新增約束{}", label(t)))
        }
        DdlAction::ValidateConstraint => {
            let t = need(target, &[Kind::Constraint])?;
            built(
                format!("ALTER TABLE {} VALIDATE CONSTRAINT {};", t.table.as_deref().unwrap_or_default(), t.name),
                format!("驗證{}", label(t)),
            )
        }
        DdlAction::CreateRule { name, event, condition, instead, command } => {
            let t = need(target, &[Kind::Table])?;
            let name = name_ok("name", name)?;
            let event = match event.as_str() {
                "select" => "SELECT",
                "insert" => "INSERT",
                "update" => "UPDATE",
                "delete" => "DELETE",
                _ => return invalid("event", "事件必須是 select、insert、update、delete 之一"),
            };
            let mut sql = format!("CREATE RULE {name} AS ON {event} TO {}", t.name);
            if let Some(condition) = optional_expr("condition", condition.as_deref())? {
                sql.push_str(&format!(" WHERE {condition}"));
            }
            let command = expr_ok("command", command)?;
            sql.push_str(&format!(" DO {}{command};", if *instead { "INSTEAD " } else { "" }));
            built(sql, format!("新增規則{}", label(t)))
        }
        DdlAction::CreateTablespace { name, location, owner } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let quoted = name_ok("name", name)?;
            let location = location.trim();
            if !location.starts_with('/') || location.len() > 1000 || location.contains('\0') {
                return invalid("location", "位置必須是伺服器上的絕對路徑");
            }
            let mut sql = format!("CREATE TABLESPACE {quoted}");
            if let Some(owner) = optional_name("owner", owner.as_deref())? {
                sql.push_str(&format!(" OWNER {owner}"));
            }
            sql.push_str(&format!(" LOCATION {};", literal(location)));
            built(sql, format!("建立表空間 {name}"))
        }
        DdlAction::CreateCollation { name, provider, locale, nondeterministic } => {
            let t = need(target, &[Kind::Schema])?;
            let name = name_ok("name", name)?;
            if !matches!(provider.as_str(), "icu" | "libc") {
                return invalid("provider", "提供者必須是 icu 或 libc");
            }
            let locale = locale.trim();
            if locale.is_empty() || locale.len() > 200 || locale.contains('\0') {
                return invalid("locale", "地區必須是 1 到 200 位元組");
            }
            let mut options = vec![format!("provider = {provider}"), format!("locale = {}", literal(locale))];
            if *nondeterministic {
                options.push("deterministic = false".into());
            }
            built(
                format!("CREATE COLLATION {}.{name} ({});", t.name, options.join(", ")),
                format!("建立定序 {}.{}", t.display, name.trim_matches('"')),
            )
        }
        DdlAction::CreateCast { source, target: to, method, function, context } => {
            if target.is_some() {
                return invalid("action", "這種物件不支援這個操作");
            }
            let source = type_ok(client, "source", source).await?;
            let to = type_ok(client, "target", to).await?;
            let method = match method.as_str() {
                "function" => {
                    let text = function.as_deref().unwrap_or_default().trim();
                    let found: Option<String> = client
                        .query_one("SELECT pg_catalog.to_regprocedure($1)::text", &[&text])
                        .await
                        .ok()
                        .and_then(|row| row.get(0));
                    match found {
                        Some(function) => format!("WITH FUNCTION {function}"),
                        None => return invalid("function", "找不到函式，請寫成 名稱(參數型別)"),
                    }
                }
                "binary" => "WITHOUT FUNCTION".to_owned(),
                "inout" => "WITH INOUT".to_owned(),
                _ => return invalid("method", "轉換方式必須是 function、binary、inout 之一"),
            };
            let context = match context.as_str() {
                "explicit" => "",
                "assignment" => " AS ASSIGNMENT",
                "implicit" => " AS IMPLICIT",
                _ => return invalid("context", "使用時機必須是 explicit、assignment、implicit 之一"),
            };
            built(format!("CREATE CAST ({source} AS {to}) {method}{context};"), format!("建立轉型 {source} → {to}"))
        }
        DdlAction::CreateStatistics { name, kinds, columns } => {
            let t = need(target, &[Kind::Table])?;
            let name = name_ok("name", name)?;
            if kinds.iter().any(|k| !["ndistinct", "dependencies", "mcv"].contains(&k.as_str())) {
                return invalid("kinds", "統計種類必須是 ndistinct、dependencies、mcv");
            }
            if columns.len() < 2 {
                return invalid("columns", "擴充統計至少要兩個欄位");
            }
            let list = columns_ok(client, "columns", t.oid, columns).await?;
            let kinds = if kinds.is_empty() { String::new() } else { format!(" ({})", kinds.join(", ")) };
            built(
                format!(
                    "CREATE STATISTICS {}.{name}{kinds} ON {list} FROM {};",
                    t.schema.as_deref().unwrap_or_default(),
                    t.name
                ),
                format!("建立擴充統計{}", label(t)),
            )
        }
        DdlAction::AddEnumValue { label: value, before } => {
            let t = need(target, &[Kind::Type])?;
            if t.subkind != "e" {
                return invalid("action", "只有列舉型別可以新增值");
            }
            if value.is_empty() || value.len() > 63 {
                return invalid("label", "列舉值必須是 1 到 63 位元組");
            }
            let mut sql = format!("ALTER TYPE {} ADD VALUE IF NOT EXISTS {}", t.name, literal(value));
            if let Some(before) = before.as_deref().filter(|b| !b.is_empty()) {
                sql.push_str(&format!(" BEFORE {}", literal(before)));
            }
            sql.push(';');
            built(sql, format!("新增列舉值{}", label(t)))
        }
        DdlAction::RenameEnumValue { from, to } => {
            let t = need(target, &[Kind::Type])?;
            if t.subkind != "e" {
                return invalid("action", "只有列舉型別可以改列舉值");
            }
            if to.is_empty() || to.len() > 63 {
                return invalid("to", "列舉值必須是 1 到 63 位元組");
            }
            built(
                format!("ALTER TYPE {} RENAME VALUE {} TO {};", t.name, literal(from), literal(to)),
                format!("改列舉值{}", label(t)),
            )
        }
        DdlAction::AddAttribute { name, type_name } => {
            let t = need(target, &[Kind::Type])?;
            if t.subkind != "c" {
                return invalid("action", "只有複合型別可以新增屬性");
            }
            let name = name_ok("name", name)?;
            let type_name = type_ok(client, "type_name", type_name).await?;
            built(format!("ALTER TYPE {} ADD ATTRIBUTE {name} {type_name};", t.name), format!("新增屬性{}", label(t)))
        }
        DdlAction::DropAttribute { name } => {
            let t = need(target, &[Kind::Type])?;
            if t.subkind != "c" {
                return invalid("action", "只有複合型別可以刪除屬性");
            }
            let name = name_ok("name", name)?;
            built(format!("ALTER TYPE {} DROP ATTRIBUTE {name};", t.name), format!("刪除屬性{}", label(t)))
        }
        DdlAction::DomainDefault { default } => {
            let t = need(target, &[Kind::Domain])?;
            let sql = match optional_expr("default", default.as_deref())? {
                Some(default) => format!("ALTER DOMAIN {} SET DEFAULT {default};", t.name),
                None => format!("ALTER DOMAIN {} DROP DEFAULT;", t.name),
            };
            built(sql, format!("修改預設值{}", label(t)))
        }
        DdlAction::DomainNotNull { not_null } => {
            let t = need(target, &[Kind::Domain])?;
            let words = if *not_null { "SET NOT NULL" } else { "DROP NOT NULL" };
            built(format!("ALTER DOMAIN {} {words};", t.name), format!("修改非空限制{}", label(t)))
        }
        DdlAction::AddDomainCheck { name, expression } => {
            let t = need(target, &[Kind::Domain])?;
            let name = name_ok("name", name)?;
            let expression = expr_ok("expression", expression)?;
            built(
                format!("ALTER DOMAIN {} ADD CONSTRAINT {name} CHECK ({expression});", t.name),
                format!("新增檢查條件{}", label(t)),
            )
        }
        DdlAction::DropConstraint { name } => {
            let t = need(target, &[Kind::Domain])?;
            let name = name_ok("name", name)?;
            built(format!("ALTER DOMAIN {} DROP CONSTRAINT {name};", t.name), format!("刪除檢查條件{}", label(t)))
        }
        DdlAction::UpdateExtension { version } => {
            let t = need(target, &[Kind::Extension])?;
            let mut sql = format!("ALTER EXTENSION {} UPDATE", t.name);
            if let Some(version) = version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                if version.len() > 63 {
                    return invalid("version", "版本必須是 1 到 63 位元組");
                }
                sql.push_str(&format!(" TO {}", literal(version)));
            }
            sql.push(';');
            built(sql, format!("更新{}", label(t)))
        }
        DdlAction::Refresh { concurrently, no_data } => {
            let t = need(target, &[Kind::MatView])?;
            if *concurrently && *no_data {
                return invalid("concurrently", "同時更新不能搭配不填入資料");
            }
            built(
                format!(
                    "REFRESH MATERIALIZED VIEW {}{}{};",
                    if *concurrently { "CONCURRENTLY " } else { "" },
                    t.name,
                    if *no_data { " WITH NO DATA" } else { "" }
                ),
                format!("重新整理{}", label(t)),
            )
        }
    }
}
