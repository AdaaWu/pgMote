//! pldebugger 擴充套件的函式呼叫；參數一律用綁定變數

use tokio_postgres::{Client, Error};

/// 除錯器在這個資料庫能不能用
pub struct Status {
    pub version: Option<String>,
    pub preloaded: bool,
    pub superuser: bool,
}

pub async fn status(client: &Client) -> Result<Status, Error> {
    let row = client
        .query_one(
            "SELECT (SELECT extversion FROM pg_extension WHERE extname = 'pldbgapi'), \
                    position('plugin_debugger' in current_setting('shared_preload_libraries')) > 0, \
                    coalesce((SELECT rolsuper FROM pg_roles WHERE rolname = current_user), false)",
            &[],
        )
        .await?;
    Ok(Status { version: row.get(0), preloaded: row.get(1), superuser: row.get(2) })
}

/// 參數的傳遞方向
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArgMode {
    /// IN、INOUT、VARIADIC：呼叫時要給值
    Input,
    /// OUT、TABLE：呼叫程序時填 NULL
    Output,
}

pub struct Arg {
    pub mode: ArgMode,
    /// 沒有名稱時為空字串
    pub name: String,
    pub type_name: String,
}

/// 要除錯的函式或程序
pub struct FunctionInfo {
    pub language: String,
    pub is_procedure: bool,
    /// 已加引號的 schema.名稱，可直接放進語句
    pub quoted_name: String,
    /// 給人看的 schema.名稱(參數型別)
    pub signature: String,
    pub args: Vec<Arg>,
    /// 有預設值的 IN 參數數量
    pub defaults: usize,
}

impl FunctionInfo {
    /// 呼叫時要給值的參數數量
    pub fn inputs(&self) -> usize {
        self.args.iter().filter(|arg| arg.mode == ArgMode::Input).count()
    }

    /// 要給值的參數與是否有預設值；預設值在最後幾個
    pub fn input_args(&self) -> Vec<(&Arg, bool)> {
        let required = self.inputs().saturating_sub(self.defaults);
        self.args.iter().filter(|arg| arg.mode == ArgMode::Input).enumerate().map(|(i, arg)| (arg, i >= required)).collect()
    }

    /// 直接模式的呼叫語句；參數以文字綁定再轉成宣告的型別
    /// - 函式：每列轉成文字陣列，最多 1001 列，多的一列用來判斷截斷
    /// - 程序：CALL，OUT 參數填 NULL
    pub fn call_sql(&self, given: usize) -> String {
        let mut parts = Vec::new();
        let mut used = 0;
        for arg in &self.args {
            match arg.mode {
                ArgMode::Input if used < given => {
                    used += 1;
                    parts.push(format!("(${used}::text)::{}", arg.type_name));
                }
                ArgMode::Input => break,
                ArgMode::Output if self.is_procedure => parts.push("NULL".to_owned()),
                ArgMode::Output => {}
            }
        }
        let call = format!("{}({})", self.quoted_name, parts.join(", "));
        if self.is_procedure {
            format!("CALL {call}")
        } else {
            format!(
                "SELECT ARRAY(SELECT key FROM json_each_text(row_to_json(r))), \
                        ARRAY(SELECT value FROM json_each_text(row_to_json(r))) \
                 FROM (SELECT * FROM {call}) r LIMIT 1001"
            )
        }
    }
}

/// 不是函式或程序時為 None
pub async fn function_info(client: &Client, oid: u32) -> Result<Option<FunctionInfo>, Error> {
    let row = client
        .query_opt(
            "SELECT l.lanname::text, p.prokind = 'p', \
                    quote_ident(n.nspname) || '.' || quote_ident(p.proname), \
                    n.nspname || '.' || p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', \
                    ARRAY(SELECT format_type(t, NULL) FROM unnest(coalesce(p.proallargtypes, p.proargtypes::oid[])) \
                          WITH ORDINALITY u(t, i) ORDER BY i), \
                    coalesce(p.proargmodes::text[], array_fill('i'::text, ARRAY[p.pronargs::int])), \
                    p.pronargdefaults::int, coalesce(p.proargnames, '{}'::text[]) \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace JOIN pg_language l ON l.oid = p.prolang \
             WHERE p.oid = $1 AND p.prokind IN ('f', 'p')",
            &[&oid],
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let types: Vec<String> = row.get(4);
    let modes: Vec<String> = row.get(5);
    let names: Vec<String> = row.get(7);
    let args = types
        .into_iter()
        .zip(modes)
        .enumerate()
        .map(|(i, (type_name, mode))| Arg {
            mode: if matches!(mode.as_str(), "o" | "t") { ArgMode::Output } else { ArgMode::Input },
            name: names.get(i).cloned().unwrap_or_default(),
            type_name,
        })
        .collect();
    let defaults: i32 = row.get(6);
    Ok(Some(FunctionInfo {
        language: row.get(0),
        is_procedure: row.get(1),
        quoted_name: row.get(2),
        signature: row.get(3),
        args,
        defaults: defaults.max(0) as usize,
    }))
}

/// 目標連線：讓這條連線下次呼叫這個函式時停在開頭
pub async fn oid_debug(client: &Client, oid: u32) -> Result<(), Error> {
    client.execute("SELECT pldbg_oid_debug($1)", &[&oid]).await.map(|_| ())
}

/// 直接模式：連上目標的工作槽，回傳除錯代號
pub async fn attach(client: &Client, port: i32) -> Result<i32, Error> {
    client.query_one("SELECT pldbg_attach_to_port($1)", &[&port]).await.map(|row| row.get(0))
}

/// 間接模式：開一個等待目標的監聽，回傳除錯代號
pub async fn create_listener(client: &Client) -> Result<i32, Error> {
    client.query_one("SELECT pldbg_create_listener()", &[]).await.map(|row| row.get(0))
}

/// 間接模式：任一個連線呼叫到這個函式就停在開頭
pub async fn set_global_breakpoint(client: &Client, session: i32, oid: u32) -> Result<bool, Error> {
    client
        .query_one("SELECT pldbg_set_global_breakpoint($1, $2, -1, NULL)", &[&session, &oid])
        .await
        .map(|row| row.get(0))
}

/// 間接模式：等到有連線呼叫，回傳目標的程序代號
pub async fn wait_for_target(client: &Client, session: i32) -> Result<i32, Error> {
    client.query_one("SELECT pldbg_wait_for_target($1)", &[&session]).await.map(|row| row.get(0))
}

pub async fn wait_for_breakpoint(client: &Client, session: i32) -> Result<(), Error> {
    client.execute("SELECT 1 FROM pldbg_wait_for_breakpoint($1)", &[&session]).await.map(|_| ())
}

/// 逐步與繼續；回傳的行號比堆疊多 1，不採用，停住後另抓堆疊
#[derive(Clone, Copy)]
pub enum Step {
    Into,
    Over,
    Continue,
}

pub async fn step(client: &Client, session: i32, step: Step) -> Result<(), Error> {
    let sql = match step {
        Step::Into => "SELECT 1 FROM pldbg_step_into($1)",
        Step::Over => "SELECT 1 FROM pldbg_step_over($1)",
        Step::Continue => "SELECT 1 FROM pldbg_continue($1)",
    };
    client.execute(sql, &[&session]).await.map(|_| ())
}

/// 目標已跑完，除錯連線被關閉
pub fn is_terminated(error: &Error) -> bool {
    error.as_db_error().is_some_and(|db| db.message().contains("debugger connection terminated"))
}

pub struct Frame {
    pub level: i32,
    pub function: String,
    pub oid: u32,
    pub line: i32,
    pub args: String,
}

pub async fn stack(client: &Client, session: i32) -> Result<Vec<Frame>, Error> {
    let rows = client
        .query("SELECT level, targetname, func, linenumber, coalesce(args, '') FROM pldbg_get_stack($1) ORDER BY level", &[&session])
        .await?;
    Ok(rows
        .iter()
        .map(|row| Frame { level: row.get(0), function: row.get(1), oid: row.get(2), line: row.get(3), args: row.get(4) })
        .collect())
}

pub struct Variable {
    pub name: String,
    pub class: String,
    pub type_name: String,
    pub value: Option<String>,
}

/// 目前所選堆疊層的變數
pub async fn variables(client: &Client, session: i32) -> Result<Vec<Variable>, Error> {
    let rows = client
        .query("SELECT name, varclass::text, format_type(dtype, NULL), value FROM pldbg_get_variables($1)", &[&session])
        .await?;
    Ok(rows
        .iter()
        .map(|row| Variable { name: row.get(0), class: row.get(1), type_name: row.get(2), value: row.get(3) })
        .collect())
}

pub async fn source(client: &Client, session: i32, oid: u32) -> Result<String, Error> {
    client.query_one("SELECT pldbg_get_source($1, $2)", &[&session, &oid]).await.map(|row| row.get(0))
}

pub async fn set_breakpoint(client: &Client, session: i32, oid: u32, line: i32) -> Result<bool, Error> {
    client.query_one("SELECT pldbg_set_breakpoint($1, $2, $3)", &[&session, &oid, &line]).await.map(|row| row.get(0))
}

pub async fn drop_breakpoint(client: &Client, session: i32, oid: u32, line: i32) -> Result<bool, Error> {
    client.query_one("SELECT pldbg_drop_breakpoint($1, $2, $3)", &[&session, &oid, &line]).await.map(|row| row.get(0))
}

/// 改目前所選堆疊層的變數值；行號用 -1，帶宣告行會失敗
pub async fn deposit(client: &Client, session: i32, name: &str, value: &str) -> Result<bool, Error> {
    client
        .query_one("SELECT pldbg_deposit_value($1, $2, -1, $3)", &[&session, &name, &value])
        .await
        .map(|row| row.get(0))
}

pub async fn select_frame(client: &Client, session: i32, frame: i32) -> Result<(), Error> {
    client.execute("SELECT 1 FROM pldbg_select_frame($1, $2)", &[&session, &frame]).await.map(|_| ())
}

/// 中止目標正在執行的函式
pub async fn abort_target(client: &Client, session: i32) -> Result<(), Error> {
    client.execute("SELECT 1 FROM pldbg_abort_target($1)", &[&session]).await.map(|_| ())
}
