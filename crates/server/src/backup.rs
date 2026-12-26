//! 備份與還原：偵測官方工具，以參數陣列執行並登記成背景程序

use std::{
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    Extension, Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use pgmote_core::connect::{ConnParams, SslMode};
use pgmote_shared::{BackupFile, BackupRequest, Empty, Items, JobInfo, RestoreRequest, ToolInfo};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    process::{ChildStdin, Command},
    sync::Notify,
    task::JoinHandle,
};

use crate::{
    audit,
    auth::{ClientIp, Owner},
    clock,
    config::Config,
    error::{ApiErr, ApiJson, ApiResult},
    jobs::{Job, Stop},
    links::Link,
    state::AppState,
    storage,
    tunnel::Forward,
};

const TOOLS: [&str; 4] = ["pg_dump", "pg_dumpall", "pg_restore", "psql"];

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() }
}

/// 目錄下各版本子目錄，新版本在前
fn versioned(parent: &str, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else { return Vec::new() };
    let mut found: Vec<(f64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let version = name.strip_prefix(prefix)?;
            let number: f64 = version.split(|c: char| !c.is_ascii_digit() && c != '.').next()?.parse().ok()?;
            Some((number, entry.path().join(suffix)))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().map(|(_, path)| path).collect()
}

/// 依序找工具：設定檔指定的目錄（指定了就只找這裡）、PATH、常見安裝位置
pub(crate) fn locate(config: &Config, name: &str) -> Option<PathBuf> {
    let file = exe(name);
    if let Some(dir) = &config.tools_dir {
        return Some(dir.join(&file)).filter(|p| p.is_file());
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(versioned("/usr/lib/postgresql", "", "bin"));
    dirs.extend(versioned("/usr", "pgsql-", "bin"));
    dirs.extend(versioned("/opt/homebrew/opt", "postgresql@", "bin"));
    dirs.extend(versioned("/usr/local/opt", "postgresql@", "bin"));
    dirs.extend(["/opt/homebrew/opt/libpq/bin", "/usr/local/opt/libpq/bin"].map(PathBuf::from));
    dirs.extend(versioned("/Applications/Postgres.app/Contents/Versions", "", "bin"));
    dirs.extend(versioned("C:\\Program Files\\PostgreSQL", "", "bin"));
    dirs.into_iter().map(|dir| dir.join(&file)).find(|p| p.is_file())
}

async fn version_of(path: &FsPath) -> Option<String> {
    let output = tokio::time::timeout(Duration::from_secs(5), Command::new(path).arg("--version").output()).await.ok()?.ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()).filter(|v| !v.is_empty())
}

pub async fn tools(State(state): State<AppState>) -> Json<Items<ToolInfo>> {
    let mut items = Vec::new();
    for name in TOOLS {
        let path = locate(&state.config, name);
        let version = match &path {
            Some(path) => version_of(path).await,
            None => None,
        };
        items.push(ToolInfo { name: name.into(), path: path.map(|p| p.display().to_string()), version });
    }
    Json(Items { items })
}

fn backup_dir(config: &Config) -> ApiResult<PathBuf> {
    let dir = config.data_dir.join("backups");
    std::fs::create_dir_all(&dir).map_err(ApiErr::internal)?;
    storage::tighten(&dir, 0o700).map_err(ApiErr::internal)?;
    Ok(dir)
}

/// 檔名只允許英數、點、減號、底線，不可是 . 開頭
fn name_ok(name: &str) -> ApiResult<&str> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b));
    if ok { Ok(name) } else { Err(ApiErr::field("name", "檔名只能有英數、點、減號、底線，且不可以點開頭")) }
}

/// 檔名只留英數、減號、底線；全是其他文字時用固定名稱
fn safe_part(text: &str) -> String {
    let keep = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let words: Vec<&str> = text.split(|c| !keep(c)).filter(|word| !word.is_empty()).collect();
    let part: String = words.join("-").chars().take(40).collect();
    if part.is_empty() { "pgmote".to_owned() } else { part }
}

/// 環境變數清單、要在結束後刪除的暫存檔、走 SSH 通道時的本機臨時埠
pub(crate) type ToolEnv = (Vec<(String, String)>, Vec<PathBuf>, Option<Forward>);

/// 連線參數與角色寫成工具的啟動選項；空白與反斜線要跳脫
fn pg_options(params: &ConnParams) -> String {
    let role = params.role.iter().map(|role| ("role", role.as_str()));
    params
        .settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .chain(role)
        .map(|(name, value)| {
            let value: String =
                value.chars().flat_map(|c| (c == '\\' || c.is_whitespace()).then_some('\\').into_iter().chain([c])).collect();
            format!("-c {name}={value}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 交給工具的連線環境變數；憑證內容寫成暫存檔，回傳的暫存檔要在結束後刪除
pub(crate) fn tool_env(params: &ConnParams, temp_dir: &FsPath) -> ApiResult<ToolEnv> {
    let mut env = vec![
        ("PGHOST".to_owned(), params.host.clone()),
        ("PGUSER".to_owned(), params.username.clone()),
        ("PGCONNECT_TIMEOUT".to_owned(), params.connect_timeout.map_or(10, |t| t.as_secs()).to_string()),
    ];
    if !params.settings.iter().any(|(name, _)| name == "application_name") {
        env.push(("PGAPPNAME".to_owned(), "pgMote".to_owned()));
    }
    let options = pg_options(params);
    if !options.is_empty() {
        env.push(("PGOPTIONS".to_owned(), options));
    }
    // 主機名稱照原樣，驗證憑證才會比對到正確的名字
    let forward = match &params.dialer {
        Some(dialer) => {
            let forward = Forward::open(dialer.clone(), params.host.clone(), params.port).map_err(ApiErr::internal)?;
            env.push(("PGHOSTADDR".to_owned(), "127.0.0.1".to_owned()));
            Some(forward)
        }
        None => None,
    };
    let port = forward.as_ref().map_or(params.port, |forward| forward.port);
    env.push(("PGPORT".to_owned(), port.to_string()));
    if let Some(password) = &params.password {
        env.push(("PGPASSWORD".to_owned(), password.to_string()));
    }
    let mode = match params.ssl_mode {
        SslMode::Disable => "disable",
        SslMode::Prefer => "prefer",
        SslMode::Require => "require",
        SslMode::VerifyCa => "verify-ca",
        SslMode::VerifyFull => "verify-full",
    };
    env.push(("PGSSLMODE".to_owned(), mode.to_owned()));
    let mut temps = Vec::new();
    let write = |key: &str, content: &str, env: &mut Vec<(String, String)>, temps: &mut Vec<PathBuf>| -> ApiResult<()> {
        let path = temp_dir.join(format!(".tmp-{}", crate::crypto::b64url(&crate::crypto::random_bytes::<12>())));
        storage::write_private(&path, content.as_bytes()).map_err(ApiErr::internal)?;
        env.push((key.to_owned(), path.display().to_string()));
        temps.push(path);
        Ok(())
    };
    match &params.root_cert {
        Some(pem) => write("PGSSLROOTCERT", pem, &mut env, &mut temps)?,
        None if matches!(params.ssl_mode, SslMode::VerifyCa | SslMode::VerifyFull) => {
            env.push(("PGSSLROOTCERT".to_owned(), "system".to_owned()));
        }
        None => {}
    }
    if let (Some(cert), Some(key)) = (&params.client_cert, &params.client_key) {
        write("PGSSLCERT", cert, &mut env, &mut temps)?;
        write("PGSSLKEY", key, &mut env, &mut temps)?;
    }
    Ok((env, temps, forward))
}

/// psql 有沒有受限模式（\restrict）；各大版本從這個小版本起才有
fn can_restrict(version: &str) -> bool {
    let (major, minor) = numbers(version);
    match major {
        13 => minor >= 22,
        14 => minor >= 19,
        15 => minor >= 14,
        16 => minor >= 10,
        17 => minor >= 6,
        _ => major >= 18,
    }
}

/// 版本字串裡的大版本與小版本
fn numbers(version: &str) -> (u32, u32) {
    let number = version.split(' ').find(|w| w.starts_with(|c: char| c.is_ascii_digit())).unwrap_or_default();
    let mut parts = number.split(|c: char| !c.is_ascii_digit()).map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// 新版工具寫在開頭的設定，17 之前的伺服器不認得
const NEW_SETTING: &[u8] = b"SET transaction_timeout = 0;\n";
/// 檔案開頭（或切換資料庫後）幾行內才找上面的設定，避免動到資料
const HEAD_LINES: u32 = 100;

/// 要送進 psql 的內容
enum Source {
    File(PathBuf),
    /// 由 pg_restore 把封存檔轉成 SQL
    Tool(Box<Command>),
}

struct Script {
    source: Source,
    /// 伺服器比 17 舊
    old_server: bool,
}

/// 備份檔裡以反斜線開頭的行
enum Meta {
    /// 官方工具自己寫的受限模式記號，略過
    Skip,
    /// 切換資料庫，只接受官方工具輸出的寫法
    Connect,
    Other,
}

fn meta_line(line: &str) -> Meta {
    let line = line.trim_end_matches(['\r', '\n']);
    let Some((word, rest)) = line.split_once(' ') else { return Meta::Other };
    let simple = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.".contains(&b));
    match word {
        "\\restrict" | "\\unrestrict" if rest.len() >= 20 && rest.bytes().all(|b| b.is_ascii_alphanumeric()) => Meta::Skip,
        "\\connect" if simple(rest) => Meta::Connect,
        "\\connect" => {
            let name = rest.strip_prefix("-reuse-previous=on \"dbname='").and_then(|r| r.strip_suffix("'\""));
            match name {
                Some(name) if !name.contains(['\\', '\'', '"', ':', '`']) => Meta::Connect,
                _ => Meta::Other,
            }
        }
        _ => Meta::Other,
    }
}

/// 把 SQL 送進受限模式的 psql；內容不知道這次的金鑰，解不開限制
async fn feed(source: impl AsyncRead + Unpin, old_server: bool, stdin: &mut ChildStdin) -> std::io::Result<()> {
    let key = crate::crypto::b64url(&crate::crypto::random_bytes::<24>()).replace(['-', '_'], "x");
    let mut out = BufWriter::new(stdin);
    out.write_all(format!("\\restrict {key}\n").as_bytes()).await?;
    let mut reader = BufReader::with_capacity(64 * 1024, source);
    let mut line_start = true;
    let mut lines = 0;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            break;
        }
        if !line_start || chunk[0] != b'\\' {
            let end = chunk.iter().position(|b| *b == b'\n').map_or(chunk.len(), |at| at + 1);
            line_start = chunk[end - 1] == b'\n';
            if !(old_server && lines < HEAD_LINES && chunk[..end] == *NEW_SETTING) {
                out.write_all(&chunk[..end]).await?;
            }
            lines = lines.saturating_add(1);
            reader.consume(end);
            continue;
        }
        let mut line = Vec::new();
        (&mut reader).take(1024).read_until(b'\n', &mut line).await?;
        line_start = line.ends_with(b"\n");
        // 超過長度上限而被切斷的行一律當成一般內容，由 psql 判斷
        let meta = std::str::from_utf8(&line).ok().filter(|_| line_start).map_or(Meta::Other, meta_line);
        match meta {
            Meta::Skip => {}
            Meta::Connect => {
                lines = 0;
                out.write_all(format!("\\unrestrict {key}\n").as_bytes()).await?;
                out.write_all(&line).await?;
                out.write_all(format!("\\restrict {key}\n").as_bytes()).await?;
            }
            Meta::Other => out.write_all(&line).await?,
        }
    }
    out.flush().await
}

fn pump<S: AsyncRead + Unpin + Send + 'static>(job: &Arc<Job>, stream: Option<S>) -> JoinHandle<()> {
    let job = job.clone();
    tokio::spawn(async move {
        let Some(stream) = stream else { return };
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            job.push(line);
        }
    })
}

/// 送出全部內容；回傳 None 代表 psql 提早結束，原因看它的結束碼
async fn send_script(job: &Arc<Job>, script: Script, stdin: &mut ChildStdin) -> Result<(), Option<String>> {
    let reading = |e: std::io::Error| {
        (e.kind() != std::io::ErrorKind::BrokenPipe).then(|| format!("讀取備份檔失敗：{e}"))
    };
    match script.source {
        Source::File(path) => {
            let file = tokio::fs::File::open(path).await.map_err(reading)?;
            feed(file, script.old_server, stdin).await.map_err(reading)
        }
        Source::Tool(mut command) => {
            command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            let mut child = command.spawn().map_err(|e| Some(format!("無法啟動工具：{e}")))?;
            let messages = pump(job, child.stderr.take());
            if let Some(output) = child.stdout.take() {
                feed(output, script.old_server, stdin).await.map_err(reading)?;
            }
            let status = child.wait().await.map_err(|e| Some(e.to_string()))?;
            let _ = messages.await;
            if status.success() { Ok(()) } else { Err(Some(format!("工具結束碼 {}", status.code().unwrap_or(-1)))) }
        }
    }
}

/// 執行工具：stderr 與 stdout 逐行寫進輸出，收到終止通知就結束子程序；有 SQL 內容就從標準輸入送
async fn run_tool(job: &Arc<Job>, notify: &Notify, mut command: Command, script: Option<Script>) -> Result<(), String> {
    command.stdin(if script.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| format!("無法啟動工具：{e}"))?;
    let out = pump(job, child.stdout.take());
    let err = pump(job, child.stderr.take());
    let mut stdin = child.stdin.take();
    let feeding = async {
        if let (Some(script), Some(pipe)) = (script, stdin.as_mut()) {
            match send_script(job, script, pipe).await {
                Err(Some(message)) => return message,
                _ => drop(stdin.take()),
            }
        }
        std::future::pending().await
    };
    let status = tokio::select! {
        status = child.wait() => status.map_err(|e| e.to_string())?,
        // 內容送到一半失敗時直接中止，不能讓工具以為讀完了而提交
        error = feeding => {
            let _ = child.kill().await;
            let _ = (out.await, err.await);
            return Err(error);
        }
        _ = notify.notified() => {
            let _ = child.kill().await;
            let _ = (out.await, err.await);
            return Err("已終止".into());
        }
    };
    let _ = (out.await, err.await);
    if status.success() { Ok(()) } else { Err(format!("工具結束碼 {}", status.code().unwrap_or(-1))) }
}

fn tool(config: &Config, name: &str) -> ApiResult<PathBuf> {
    locate(config, name).ok_or_else(|| {
        ApiErr::field("tool", format!("找不到 {name}：請安裝 PostgreSQL 用戶端工具，或在設定檔 [tools] bin_dir 指定目錄"))
    })
}

/// 資料庫名稱包成連線字串，避免名稱本身被當成連線字串解析
pub(crate) fn dbname(database: &str) -> String {
    format!("dbname='{}'", database.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn names_ok(field: &str, names: &[String]) -> ApiResult<Vec<String>> {
    let list: Vec<String> = names.iter().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect();
    if list.iter().any(|n| n.len() > 200 || n.contains('\0') || n.starts_with('-')) {
        return Err(ApiErr::field(field, "名稱過長、含空字元或以 - 開頭"));
    }
    Ok(list)
}

/// pg_dump 與 pg_dumpall 都接受的開關
const DUMP_FLAGS: &[&str] = &[
    "no-tablespaces",
    "no-comments",
    "no-publications",
    "no-subscriptions",
    "no-security-labels",
    "no-toast-compression",
    "no-table-access-method",
    "no-unlogged-table-data",
    "inserts",
    "column-inserts",
    "on-conflict-do-nothing",
    "clean",
    "if-exists",
    "disable-triggers",
    "disable-dollar-quoting",
    "quote-all-identifiers",
    "use-set-session-authorization",
    "load-via-partition-root",
    "no-policies",
    "no-data",
    "no-schema",
    "no-statistics",
    "statistics",
    "sequence-data",
];
/// 只有 pg_dump 接受的開關
const DATABASE_FLAGS: &[&str] = &["create", "blobs", "no-blobs", "enable-row-security"];
/// 只有 pg_dumpall 接受的開關
const SERVER_FLAGS: &[&str] = &["no-role-passwords"];
const RESTORE_FLAGS: &[&str] = &[
    "create",
    "exit-on-error",
    "no-policies",
    "no-data",
    "no-schema",
    "no-statistics",
    "no-privileges",
    "no-tablespaces",
    "no-comments",
    "no-publications",
    "no-subscriptions",
    "no-security-labels",
    "no-table-access-method",
    "no-data-for-failed-tables",
    "disable-triggers",
    "enable-row-security",
    "use-set-session-authorization",
];

/// 開關只能是清單內的名稱，直接對應到工具的長選項
fn flags_ok(flags: &[String], allowed: &[&[&'static str]]) -> ApiResult<Vec<String>> {
    let mut list = Vec::new();
    for flag in flags {
        if !allowed.iter().any(|group| group.contains(&flag.as_str())) {
            return Err(ApiErr::field("flags", format!("這種備份不支援選項「{flag}」")));
        }
        list.push(format!("--{flag}"));
    }
    Ok(list)
}

fn number_ok(field: &str, value: Option<i64>, min: i64, max: i64) -> ApiResult<Option<i64>> {
    match value {
        Some(value) if !(min..=max).contains(&value) => {
            Err(ApiErr::field(field, format!("必須介於 {min} 到 {max}")))
        }
        value => Ok(value),
    }
}

/// 要輸出的內容換成工具選項
fn section_args(section: &str) -> ApiResult<Vec<String>> {
    match section {
        "all" => return Ok(Vec::new()),
        "schema" | "data" | "statistics" => return Ok(vec![format!("--{section}-only")]),
        _ => {}
    }
    let parts: Vec<&str> = section.split(',').collect();
    if parts.iter().any(|p| !matches!(*p, "pre-data" | "data" | "post-data")) {
        return Err(ApiErr::field("section", "內容必須是 all、schema、data、statistics，或 pre-data、data、post-data 的組合"));
    }
    Ok(parts.iter().map(|p| format!("--section={p}")).collect())
}

fn role_ok(role: Option<&str>) -> ApiResult<Option<String>> {
    match role.map(str::trim).filter(|r| !r.is_empty()) {
        Some(role) if role.len() > 63 || role.contains('\0') => Err(ApiErr::field("role", "名稱必須是 1 到 63 位元組")),
        role => Ok(role.map(|r| format!("--role={r}"))),
    }
}

/// 開始一個外部工具的背景程序
fn start_job(state: &AppState, owner: [u8; 32], kind: &'static str, title: String, link: &Link, db: &str) -> ApiResult<(Arc<Job>, Arc<Notify>)> {
    let notify = Arc::new(Notify::new());
    let job = state.jobs.start(owner, kind, title, link, db, Stop::Process(notify.clone()))?;
    Ok((job, notify))
}

pub async fn backup(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<BackupRequest>,
) -> ApiResult<(StatusCode, Json<JobInfo>)> {
    let link = state.links.get(&owner, &lid)?;
    let database = request.database.clone().unwrap_or_else(|| link.params.database.clone());
    if database.is_empty() || database.len() > 63 || database.contains('\0') {
        return Err(ApiErr::field("database", "資料庫名稱必須是 1 到 63 位元組"));
    }
    let schemas = names_ok("schemas", &request.schemas)?;
    let tables = names_ok("tables", &request.tables)?;
    let (tool_name, ext) = match (request.scope.as_str(), request.format.as_str()) {
        ("database", "custom") => ("pg_dump", "dump"),
        ("database", "plain") => ("pg_dump", "sql"),
        ("database", "tar") => ("pg_dump", "tar"),
        ("globals" | "roles" | "tablespaces" | "server", "plain") => ("pg_dumpall", "sql"),
        ("globals" | "roles" | "tablespaces" | "server", _) => return Err(ApiErr::field("format", "全域物件與整台伺服器只能備份成純文字 SQL")),
        ("database", _) => return Err(ApiErr::field("format", "格式必須是 custom、plain、tar")),
        _ => return Err(ApiErr::field("scope", "範圍必須是 database、globals、roles、tablespaces、server")),
    };
    let section = request.section.as_deref().unwrap_or("all");
    let section_arg = section_args(section)?;
    let exclude_databases = names_ok("exclude_databases", &request.exclude_databases)?;
    if request.scope != "server" && !exclude_databases.is_empty() {
        return Err(ApiErr::field("exclude_databases", "只有整台伺服器的備份可以略過資料庫"));
    }
    let exclude_schemas = names_ok("exclude_schemas", &request.exclude_schemas)?;
    let exclude_tables = names_ok("exclude_tables", &request.exclude_tables)?;
    let exclude_table_data = names_ok("exclude_table_data", &request.exclude_table_data)?;
    let excluded = !exclude_schemas.is_empty() || !exclude_tables.is_empty() || !exclude_table_data.is_empty();
    let single = request.scope == "database";
    let mut extra = flags_ok(&request.flags, if single { &[DUMP_FLAGS, DATABASE_FLAGS] } else { &[DUMP_FLAGS, SERVER_FLAGS] })?;
    extra.extend(role_ok(request.role.as_deref())?);
    if let Some(encoding) = request.encoding.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        if encoding.len() > 30 || !encoding.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(ApiErr::field("encoding", "編碼名稱不正確，例如 UTF8"));
        }
        extra.push(format!("--encoding={encoding}"));
    }
    if let Some(level) = number_ok("compress", request.compress, 0, 9)? {
        if request.format != "custom" {
            return Err(ApiErr::field("compress", "只有自訂格式可以設定壓縮程度"));
        }
        extra.push(format!("--compress={level}"));
    }
    if let Some(rows) = number_ok("rows_per_insert", request.rows_per_insert, 1, 100_000)? {
        extra.push(format!("--rows-per-insert={rows}"));
    }
    if let Some(seconds) = number_ok("lock_wait", request.lock_wait, 1, 3600)? {
        extra.push(format!("--lock-wait-timeout={}", seconds * 1000));
    }
    if let Some(digits) = number_ok("extra_float_digits", request.extra_float_digits, -15, 3)? {
        extra.push(format!("--extra-float-digits={digits}"));
    }
    if !single && section.contains("-data") {
        return Err(ApiErr::field("section", "只有單一資料庫的備份可以分段"));
    }
    if !single && (!schemas.is_empty() || !tables.is_empty() || excluded) {
        return Err(ApiErr::field("schemas", "只有單一資料庫的備份可以指定物件範圍"));
    }
    if !matches!(request.scope.as_str(), "database" | "server") && section != "all" {
        return Err(ApiErr::field("section", "全域物件備份沒有結構與資料之分"));
    }
    let path = tool(&state.config, tool_name)?;
    let dir = backup_dir(&state.config)?;
    let stamp = clock::now().replace([':', '-'], "").replace('T', "-").trim_end_matches('Z').to_owned();
    let label = if request.scope == "database" { safe_part(&database) } else { request.scope.clone() };
    // 同一秒內的多份備份靠隨機尾碼區分
    let suffix = crate::crypto::b64url(&crate::crypto::random_bytes::<3>()).replace(['-', '_'], "x");
    let file_name = format!("{}-{label}-{stamp}-{suffix}.{ext}", safe_part(&link.info.name));
    let target = dir.join(&file_name);
    if target.exists() {
        return Err(ApiErr::conflict("同名備份檔已存在，請稍後再試"));
    }

    let params = link.params.with_database(&database);
    let (env, temps, forward) = tool_env(&params, &dir)?;
    let mut command = Command::new(&path);
    command.env_clear();
    for key in ["PATH", "HOME", "LANG", "SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.envs(env);
    command.arg("--verbose").arg("--file").arg(&target);
    match tool_name {
        "pg_dump" => {
            command.arg(format!("--format={}", &request.format[..1])).arg("--dbname").arg(dbname(&database));
        }
        _ => {
            command.arg("--dbname").arg(dbname(&database));
            match request.scope.as_str() {
                "globals" => {
                    command.arg("--globals-only");
                }
                "roles" => {
                    command.arg("--roles-only");
                }
                "tablespaces" => {
                    command.arg("--tablespaces-only");
                }
                _ => {}
            }
            for name in &exclude_databases {
                command.arg("--exclude-database").arg(name);
            }
        }
    }
    command.args(section_arg).args(extra);
    if request.no_owner {
        command.arg("--no-owner");
    }
    if request.no_privileges {
        command.arg("--no-privileges");
    }
    for schema in &schemas {
        command.arg("--schema").arg(schema);
    }
    let children = if request.with_children { "-and-children" } else { "" };
    for (option, names) in [
        (format!("--table{children}"), &tables),
        ("--exclude-schema".to_owned(), &exclude_schemas),
        (format!("--exclude-table{children}"), &exclude_tables),
        (format!("--exclude-table-data{children}"), &exclude_table_data),
    ] {
        for name in names {
            command.arg(&option).arg(name);
        }
    }

    let title = format!("備份 {} → {file_name}", if request.scope == "database" { database.clone() } else { request.scope.clone() });
    let (job, notify) = start_job(&state, owner, "backup", title, &link, &database)?;
    job.push(format!("{} {}", path.display(), command.as_std().get_args().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")));
    let info = job.info();
    let link_name = link.info.name.clone();
    tokio::spawn(async move {
        let result = run_tool(&job, &notify, command, None).await;
        drop(forward);
        for temp in temps {
            let _ = std::fs::remove_file(temp);
        }
        if result.is_err() {
            let _ = std::fs::remove_file(&target);
        }
        let ok = result.is_ok();
        job.finish(result.map(|_| format!("已寫入 {file_name}")));
        audit::record(&state, "backup.created", ok, ip, Some(link_name), Some(format!("{} {file_name}", request.scope))).await;
    });
    Ok((StatusCode::ACCEPTED, Json(info)))
}

pub async fn restore(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<RestoreRequest>,
) -> ApiResult<(StatusCode, Json<JobInfo>)> {
    let link = state.links.get(&owner, &lid)?;
    let name = name_ok(&request.name)?.to_owned();
    let database = request.database.clone();
    if database.is_empty() || database.len() > 63 || database.contains('\0') {
        return Err(ApiErr::field("database", "資料庫名稱必須是 1 到 63 位元組"));
    }
    let section = request.section.as_deref().unwrap_or("all");
    let section_arg = section_args(section)?;
    let mut extra = flags_ok(&request.flags, &[RESTORE_FLAGS])?;
    extra.extend(role_ok(request.role.as_deref())?);
    if let Some(jobs) = number_ok("jobs", request.jobs, 1, 64)? {
        if request.single_transaction && jobs > 1 {
            return Err(ApiErr::field("jobs", "同時執行多個工作時不能包在單一交易"));
        }
        extra.push(format!("--jobs={jobs}"));
    }
    let mut picked = Vec::new();
    for (field, option, names) in [
        ("schemas", "--schema", &request.schemas),
        ("exclude_schemas", "--exclude-schema", &request.exclude_schemas),
        ("tables", "--table", &request.tables),
        ("indexes", "--index", &request.indexes),
        ("functions", "--function", &request.functions),
        ("triggers", "--trigger", &request.triggers),
    ] {
        for name in names_ok(field, names)? {
            picked.push(option.to_owned());
            picked.push(name);
        }
    }
    let dir = backup_dir(&state.config)?;
    let source = dir.join(&name);
    if !source.is_file() {
        return Err(ApiErr::not_found());
    }
    // 自訂與 tar 格式的檔頭分別是 PGDMP 與 ustar
    let mut head = [0u8; 512];
    let read = {
        use std::io::Read;
        std::fs::File::open(&source).and_then(|mut f| f.read(&mut head)).map_err(ApiErr::internal)?
    };
    let archive = head[..read.min(5)] == *b"PGDMP" || (read >= 262 && &head[257..262] == b"ustar");
    if !archive && (section != "all" || request.clean || request.no_owner || !extra.is_empty() || !picked.is_empty()) {
        return Err(ApiErr::field("name", "純文字 SQL 備份只能整份執行，不能選內容、先刪除或設定其他選項"));
    }
    let path = tool(&state.config, if archive { "pg_restore" } else { "psql" })?;
    let old_server = numbers(&link.info.server_version).0 < 17;
    // 新版 pg_restore 直接還原到舊伺服器會停在不認得的設定，改成輸出 SQL 再由 psql 執行
    let convert = archive && old_server && version_of(&path).await.is_some_and(|v| numbers(&v).0 >= 17);
    let psql = if archive && !convert { None } else { Some(tool(&state.config, "psql")?) };
    if let Some(psql) = &psql
        && !version_of(psql).await.is_some_and(|v| can_restrict(&v))
    {
        return Err(ApiErr::field(
            "tool",
            "這個 psql 太舊，擋不住 SQL 檔裡的主機指令，請更新到 13.22、14.19、15.14、16.10、17.6 以上或 18",
        ));
    }

    let params = link.params.with_database(&database);
    let (env, temps, forward) = tool_env(&params, &dir)?;
    let clean = |path: &FsPath| {
        let mut command = Command::new(path);
        command.env_clear();
        for key in ["PATH", "HOME", "LANG", "SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
    };
    let mut command = clean(&path);
    if archive {
        command.arg("--verbose");
        if convert {
            command.arg("--file").arg("-");
        } else {
            command.envs(env.clone()).arg("--dbname").arg(dbname(&database));
        }
        if request.clean {
            command.arg("--clean").arg("--if-exists");
        }
        if request.no_owner {
            command.arg("--no-owner");
        }
        if request.single_transaction && !convert {
            command.arg("--single-transaction").arg("--exit-on-error");
        }
        command.args(section_arg).args(extra).args(picked).arg(&source);
    }
    let mut script = None;
    if let Some(psql) = &psql {
        let source = if convert { Source::Tool(Box::new(command)) } else { Source::File(source) };
        script = Some(Script { source, old_server });
        command = clean(psql);
        command.envs(env).arg("--no-psqlrc").arg("--set").arg("ON_ERROR_STOP=1").arg("--dbname").arg(dbname(&database));
        if request.single_transaction {
            command.arg("--single-transaction");
        }
        // 內容從標準輸入送，檔案裡的反斜線指令會被 psql 拒絕
        command.arg("--file").arg("-");
    }

    let (job, notify) = start_job(&state, owner, "restore", format!("還原 {name} → {database}"), &link, &database)?;
    if convert {
        job.push("伺服器比還原工具舊：先轉成 SQL 再由 psql 執行，一次一個工作，遇到第一個錯誤就停止".into());
    }
    let info = job.info();
    let link_name = link.info.name.clone();
    tokio::spawn(async move {
        let result = run_tool(&job, &notify, command, script).await;
        drop(forward);
        for temp in temps {
            let _ = std::fs::remove_file(temp);
        }
        let ok = result.is_ok();
        job.finish(result.map(|_| format!("已還原到 {database}")));
        audit::record(&state, "backup.restored", ok, ip, Some(link_name), Some(format!("{name} → {database}"))).await;
    });
    Ok((StatusCode::ACCEPTED, Json(info)))
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Items<BackupFile>>> {
    let dir = backup_dir(&state.config)?;
    let mut items: Vec<BackupFile> = std::fs::read_dir(&dir)
        .map_err(ApiErr::internal)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            name_ok(&name).ok()?;
            let secs = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            Some(BackupFile { name, size: meta.len(), modified_at: clock::format(secs) })
        })
        .collect();
    items.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
    Ok(Json(Items { items }))
}

pub async fn download(State(state): State<AppState>, Path(name): Path<String>) -> ApiResult<Response> {
    let name = name_ok(&name)?.to_owned();
    let path = backup_dir(&state.config)?.join(&name);
    let file = tokio::fs::File::open(&path).await.map_err(|_| ApiErr::not_found())?;
    let stream = tokio_util_stream(file);
    let mut response = Body::from_stream(stream).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")).map_err(ApiErr::internal)?,
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// 把檔案切成區塊串流
fn tokio_util_stream(file: tokio::fs::File) -> impl futures_util::Stream<Item = std::io::Result<Vec<u8>>> {
    futures_util::stream::unfold(file, |mut file| async move {
        use tokio::io::AsyncReadExt;
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(n) => {
                buffer.truncate(n);
                Some((Ok(buffer), file))
            }
            Err(e) => Some((Err(e), file)),
        }
    })
}

pub async fn remove(
    State(state): State<AppState>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path(name): Path<String>,
) -> ApiResult<Json<Empty>> {
    let name = name_ok(&name)?.to_owned();
    let path = backup_dir(&state.config)?.join(&name);
    if !path.is_file() {
        return Err(ApiErr::not_found());
    }
    let result = std::fs::remove_file(&path);
    audit::record(&state, "backup.deleted", result.is_ok(), ip, None, Some(name)).await;
    result.map_err(ApiErr::internal)?;
    Ok(Json(Empty {}))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    name: String,
}

pub async fn upload(
    State(state): State<AppState>,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> ApiResult<(StatusCode, Json<BackupFile>)> {
    let name = name_ok(&query.name)?.to_owned();
    let dir = backup_dir(&state.config)?;
    let path = dir.join(&name);
    let partial = dir.join(format!(".part-{}", crate::crypto::b64url(&crate::crypto::random_bytes::<12>())));
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&partial).await.map_err(ApiErr::internal)?;
    let limit = state.config.import_body_limit;
    let mut total = 0usize;
    let mut stream = body.into_data_stream();
    let written: ApiResult<()> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ApiErr::new(StatusCode::BAD_REQUEST, "upload_failed", "檔案上傳中斷"))?;
            total += chunk.len();
            if total > limit {
                return Err(ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "檔案超過上傳上限"));
            }
            file.write_all(&chunk).await.map_err(ApiErr::internal)?;
        }
        file.flush().await.map_err(ApiErr::internal)?;
        file.sync_all().await.map_err(ApiErr::internal)?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    // 不覆蓋既有檔案
    if path.exists() {
        let _ = std::fs::remove_file(&partial);
        return Err(ApiErr::conflict("同名備份檔已存在"));
    }
    std::fs::rename(&partial, &path).map_err(ApiErr::internal)?;
    Ok((StatusCode::CREATED, Json(BackupFile { name, size: total as u64, modified_at: clock::now() })))
}
