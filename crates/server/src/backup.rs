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
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::Notify,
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

fn safe_part(text: &str) -> String {
    let part: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    part.chars().take(40).collect()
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

/// 執行工具：stderr 與 stdout 逐行寫進輸出，收到終止通知就結束子程序
async fn run_tool(job: &Arc<Job>, notify: &Notify, mut command: Command) -> Result<(), String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| format!("無法啟動工具：{e}"))?;
    let pump = |stream: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| {
        let job = job.clone();
        tokio::spawn(async move {
            let Some(stream) = stream else { return };
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                job.push(line);
            }
        })
    };
    let out = pump(child.stdout.take().map(|s| Box::new(s) as _));
    let err = pump(child.stderr.take().map(|s| Box::new(s) as _));
    let status = tokio::select! {
        status = child.wait() => status.map_err(|e| e.to_string())?,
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
        ("globals" | "server", "plain") => ("pg_dumpall", "sql"),
        ("globals" | "server", _) => return Err(ApiErr::field("format", "全域物件與整台伺服器只能備份成純文字 SQL")),
        ("database", _) => return Err(ApiErr::field("format", "格式必須是 custom、plain、tar")),
        _ => return Err(ApiErr::field("scope", "範圍必須是 database、globals、server")),
    };
    let section = request.section.as_deref().unwrap_or("all");
    if !matches!(section, "all" | "schema" | "data") {
        return Err(ApiErr::field("section", "內容必須是 all、schema、data"));
    }
    if request.scope != "database" && (!schemas.is_empty() || !tables.is_empty()) {
        return Err(ApiErr::field("schemas", "只有單一資料庫的備份可以指定物件範圍"));
    }
    if request.scope == "globals" && section != "all" {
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
            if request.scope == "globals" {
                command.arg("--globals-only");
            }
        }
    }
    match section {
        "schema" => {
            command.arg("--schema-only");
        }
        "data" => {
            command.arg("--data-only");
        }
        _ => {}
    }
    if request.no_owner {
        command.arg("--no-owner");
    }
    if request.no_privileges {
        command.arg("--no-privileges");
    }
    for schema in &schemas {
        command.arg("--schema").arg(schema);
    }
    for table in &tables {
        command.arg("--table").arg(table);
    }

    let title = format!("備份 {} → {file_name}", if request.scope == "database" { database.clone() } else { request.scope.clone() });
    let (job, notify) = start_job(&state, owner, "backup", title, &link, &database)?;
    job.push(format!("{} {}", path.display(), command.as_std().get_args().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")));
    let info = job.info();
    let link_name = link.info.name.clone();
    tokio::spawn(async move {
        let result = run_tool(&job, &notify, command).await;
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
    if !matches!(section, "all" | "schema" | "data") {
        return Err(ApiErr::field("section", "內容必須是 all、schema、data"));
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
    if !archive && (section != "all" || request.clean || request.no_owner) {
        return Err(ApiErr::field("name", "純文字 SQL 備份只能整份執行，不能選內容、先刪除或略過擁有者"));
    }
    let path = tool(&state.config, if archive { "pg_restore" } else { "psql" })?;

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
    if archive {
        command.arg("--verbose").arg("--dbname").arg(dbname(&database));
        if request.clean {
            command.arg("--clean").arg("--if-exists");
        }
        if request.no_owner {
            command.arg("--no-owner");
        }
        if request.single_transaction {
            command.arg("--single-transaction").arg("--exit-on-error");
        }
        match section {
            "schema" => {
                command.arg("--schema-only");
            }
            "data" => {
                command.arg("--data-only");
            }
            _ => {}
        }
        command.arg(&source);
    } else {
        command.arg("--no-psqlrc").arg("--set").arg("ON_ERROR_STOP=1").arg("--dbname").arg(dbname(&database));
        if request.single_transaction {
            command.arg("--single-transaction");
        }
        command.arg("--file").arg(&source);
    }

    let (job, notify) = start_job(&state, owner, "restore", format!("還原 {name} → {database}"), &link, &database)?;
    let info = job.info();
    let link_name = link.info.name.clone();
    tokio::spawn(async move {
        let result = run_tool(&job, &notify, command).await;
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
