//! 透過 SFTP 讀寫遠端的存取規則檔與參數檔，套用流程與同機模式相同

use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_core::connect::{self, Connected};
use pgmote_ops::{
    apply::{self, DiffOp},
    hba,
};
use pgmote_shared::{HbaContent, HbaDiffLine, HbaLineError, HbaPreview};
use russh_sftp::{client::SftpSession, protocol::{FileAttributes, OpenFlags}};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};

use crate::{
    audit,
    auth::{Actor, Owner},
    clock, crypto,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    hba_file,
    links::Link,
    ssh::{self, Conn, Profile},
    state::AppState,
};

const MAX_BYTES: usize = 1024 * 1024;
const VERIFY_ATTEMPTS: u32 = 50;
const VERIFY_INTERVAL: Duration = Duration::from_millis(100);

/// 同一時間只套用一次，檢查雜湊與寫入之間不會被另一個請求插進來
static APPLY_LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Serialize)]
pub struct RemoteFile {
    path: String,
    content: String,
    size: usize,
    sha256: String,
}

#[derive(Deserialize)]
pub struct ApplyRequest {
    content: String,
    base_sha256: String,
}

#[derive(Serialize)]
pub struct Applied {
    backup: String,
    reloaded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Hba,
    Conf,
}

impl Kind {
    /// 只接受 hba 與 conf，其餘一律當作不存在
    fn parse(text: &str) -> ApiResult<Self> {
        match text {
            "hba" => Ok(Self::Hba),
            "conf" => Ok(Self::Conf),
            _ => Err(ApiErr::not_found()),
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::Hba => "hba_file",
            Self::Conf => "config_file",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Hba => "hba",
            Self::Conf => "conf",
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    crypto::sha256(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 開啟的 link、SSH 設定與資料庫回報的檔案路徑
struct Target {
    link: Arc<Link>,
    profile: Profile,
    path: String,
}

async fn target(state: &AppState, owner: &crate::auth::SessionId, lid: &str, kind: Kind) -> ApiResult<Target> {
    let link = state.links.get(owner, lid)?;
    if link.info.shared {
        return Err(ApiErr::owner_only());
    }
    let not_configured = || ApiErr::new(StatusCode::CONFLICT, "ssh_not_configured", "這個連線沒有 SSH 設定，或是臨時連線");
    let id = link.info.connection_id.ok_or_else(not_configured)?;
    let profile = ssh::load(state, id).await?.ok_or_else(not_configured)?;

    let client = link.default_client().await?;
    let row = client
        .query_opt("SELECT setting FROM pg_catalog.pg_settings WHERE name = $1", &[&kind.setting()])
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let path = row.and_then(|row| row.get::<_, Option<String>>(0)).unwrap_or_default();
    if !path.starts_with('/') || path.contains('\0') {
        return Err(ApiErr::new(StatusCode::CONFLICT, "ssh_path_unknown", "資料庫沒有回報這個檔案的路徑，需要超級使用者權限"));
    }
    Ok(Target { link, profile, path })
}

async fn open(state: &AppState, who: Actor, target: &Target) -> ApiResult<Conn> {
    match ssh::open(&target.link.params.host, &target.profile).await {
        Ok(conn) => Ok(conn),
        Err(e) => Err(e.into_api(state, who, &target.link.info.name).await),
    }
}

fn sftp_err(what: &str, error: impl std::fmt::Display) -> ApiErr {
    ApiErr::new(StatusCode::BAD_GATEWAY, "ssh_sftp_failed", format!("{what}：{error}"))
}

/// 讀遠端檔，超過上限回 422
async fn read_file(sftp: &SftpSession, path: &str) -> ApiResult<Vec<u8>> {
    let mut file = sftp.open(path).await.map_err(|e| sftp_err("讀不到遠端檔", e))?;
    let mut buffer = Vec::new();
    (&mut file).take(MAX_BYTES as u64 + 1).read_to_end(&mut buffer).await.map_err(|e| sftp_err("讀取遠端檔失敗", e))?;
    let _ = file.close().await;
    if buffer.len() > MAX_BYTES {
        return Err(ApiErr::field("file", "遠端檔超過 1 MiB"));
    }
    Ok(buffer)
}

fn utf8(bytes: Vec<u8>) -> ApiResult<String> {
    String::from_utf8(bytes).map_err(|_| ApiErr::field("file", "遠端檔不是 UTF-8 文字"))
}

/// 原地覆寫，保留擁有者與權限
async fn overwrite(sftp: &SftpSession, path: &str, content: &[u8]) -> Result<(), String> {
    let mut file = sftp.open_with_flags(path, OpenFlags::WRITE | OpenFlags::TRUNCATE).await.map_err(|e| e.to_string())?;
    file.write_all(content).await.map_err(|e| e.to_string())?;
    file.flush().await.map_err(|e| e.to_string())?;
    let _ = file.sync_all().await;
    let _ = file.close().await;
    Ok(())
}

/// 寫入後再讀回，確認遠端內容與預期相同
async fn write_verified(sftp: &SftpSession, path: &str, content: &[u8]) -> Result<(), String> {
    overwrite(sftp, path, content).await?;
    let back = read_file(sftp, path).await.map_err(|e| e.body.message)?;
    if back == content { Ok(()) } else { Err("寫入後讀回的內容與預期不同".into()) }
}

pub async fn read(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, file)): Path<(String, String)>,
) -> ApiResult<Json<RemoteFile>> {
    let kind = Kind::parse(&file)?;
    let target = target(&state, &owner, &lid, kind).await?;
    let conn = open(&state, who, &target).await?;
    let result = read_file(&conn.sftp, &target.path).await;
    conn.close().await;
    let bytes = result?;
    let sha256 = digest(&bytes);
    let size = bytes.len();
    Ok(Json(RemoteFile { path: target.path, content: utf8(bytes)?, size, sha256 }))
}

/// 參數檔的逐行檢查：註解、include，或「名稱 = 值」
fn check_conf(content: &str) -> Vec<HbaLineError> {
    let mut errors = Vec::new();
    for (index, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Err(message) = check_conf_line(line) {
            errors.push(HbaLineError { line: index + 1, message: message.into() });
        }
    }
    errors
}

fn check_conf_line(line: &str) -> Result<(), &'static str> {
    let name_end = line.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(line.len());
    let (name, rest) = line.split_at(name_end);
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return Err("每行必須是 名稱 = 值、註解或 include");
    }
    let rest = rest.trim_start();
    let is_include = ["include", "include_if_exists", "include_dir"].iter().any(|k| name.eq_ignore_ascii_case(k));
    let value = rest.strip_prefix('=').map_or(rest, str::trim_start);
    if value.is_empty() || value.starts_with('#') {
        return Err("缺少值");
    }
    if is_include && !value.starts_with('\'') {
        return Err("include 的路徑必須用單引號包起來");
    }
    let tail = if let Some(quoted) = value.strip_prefix('\'') {
        let bytes = quoted.as_bytes();
        let mut i = 0;
        loop {
            match bytes.get(i) {
                None => return Err("單引號沒有結束"),
                Some(b'\\') => i += 2,
                Some(b'\'') if bytes.get(i + 1) == Some(&b'\'') => i += 2,
                Some(b'\'') => break &quoted[i + 1..],
                Some(_) => i += 1,
            }
        }
    } else {
        let end = value.find(|c: char| c.is_whitespace() || c == '#').unwrap_or(value.len());
        &value[end..]
    };
    let tail = tail.trim();
    if tail.is_empty() || tail.starts_with('#') { Ok(()) } else { Err("值後面有多餘的內容") }
}

fn syntax_errors(kind: Kind, content: &str) -> Vec<HbaLineError> {
    match kind {
        Kind::Hba => hba::parse(content)
            .err()
            .map(|errors| errors.into_iter().map(|e| HbaLineError { line: e.line, message: e.message }).collect())
            .unwrap_or_default(),
        Kind::Conf => check_conf(content),
    }
}

fn build_preview(kind: Kind, current: &str, content: &str) -> HbaPreview {
    match kind {
        Kind::Hba => hba_file::build_preview(current, content),
        Kind::Conf => HbaPreview {
            diff: apply::line_diff(current, content)
                .into_iter()
                .map(|(op, text)| HbaDiffLine {
                    op: match op {
                        DiffOp::Same => "same",
                        DiffOp::Add => "add",
                        DiffOp::Remove => "remove",
                    }
                    .into(),
                    text: text.into(),
                })
                .collect(),
            errors: check_conf(content),
            shadowed: Vec::new(),
            unchanged: current == content,
        },
    }
}

fn check_size(content: &str) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check(content.len() <= MAX_BYTES, "content", "內容最多 1 MiB");
    fields.finish()
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, file)): Path<(String, String)>,
    ApiJson(request): ApiJson<HbaContent>,
) -> ApiResult<Json<HbaPreview>> {
    let kind = Kind::parse(&file)?;
    check_size(&request.content)?;
    let target = target(&state, &owner, &lid, kind).await?;
    let conn = open(&state, who, &target).await?;
    let result = read_file(&conn.sftp, &target.path).await;
    conn.close().await;
    let current = utf8(result?)?;
    Ok(Json(build_preview(kind, &current, &request.content)))
}

fn apply_failed(stage: &str, message: &str, restored: bool, backup: Option<&str>, details: Vec<String>) -> ApiErr {
    let mut error = ApiErr::new(StatusCode::BAD_GATEWAY, "ssh_apply_failed", message);
    error.body.stage = Some(stage.into());
    error.body.restored = Some(restored);
    error.body.details = details;
    error.body.backup = backup.map(str::to_owned);
    error
}

/// 套用期間保留的資料庫連線，重載後仍可用來還原
struct Db {
    held: Connected,
    reload_requested_at: f64,
}

async fn epoch(client: &pgmote_core::tokio_postgres::Client, expression: &str) -> Result<f64, String> {
    let sql = format!("SELECT extract(epoch FROM {expression})::float8");
    client.query_one(&sql, &[]).await.map(|row| row.get(0)).map_err(|e| e.to_string())
}

impl Db {
    async fn reload(&mut self) -> Result<(), String> {
        self.reload_requested_at = epoch(&self.held.client, "clock_timestamp()").await?;
        let row = self.held.client.query_one("SELECT pg_reload_conf()", &[]).await.map_err(|e| e.to_string())?;
        if row.get::<_, bool>(0) { Ok(()) } else { Err("伺服器沒有接受重載要求".into()) }
    }

    /// 資料庫讀到的檔案內容必須等於剛寫入的；無法讀取時略過
    async fn same_file(&self, path: &str, expected: &[u8]) -> Result<(), String> {
        for _ in 0..VERIFY_ATTEMPTS {
            match self.held.client.query_one("SELECT pg_read_binary_file($1)", &[&path]).await {
                Ok(row) if row.get::<_, Vec<u8>>(0) == expected => return Ok(()),
                Ok(_) => tokio::time::sleep(VERIFY_INTERVAL).await,
                Err(_) => return Ok(()),
            }
        }
        Err("資料庫讀到的檔案與寫入的不同，SSH 的主機可能不是資料庫所在的主機".into())
    }

    async fn file_errors(&self, kind: Kind, path: &str) -> Result<Vec<String>, String> {
        let client = &self.held.client;
        match kind {
            Kind::Hba => {
                let sql = "SELECT line_number, error FROM pg_hba_file_rules WHERE error IS NOT NULL ORDER BY line_number";
                let rows = client.query(sql, &[]).await.map_err(|e| e.to_string())?;
                Ok(rows.iter().map(|r| format!("第 {} 行：{}", r.get::<_, i32>(0), r.get::<_, String>(1))).collect())
            }
            Kind::Conf => {
                let sql = "SELECT sourceline, name, error FROM pg_file_settings
                           WHERE error IS NOT NULL AND sourcefile = $1
                           ORDER BY sourceline";
                let rows = client.query(sql, &[&path]).await.map_err(|e| e.to_string())?;
                Ok(rows
                    .iter()
                    .map(|r| format!("第 {} 行 {}：{}", r.get::<_, i32>(0), r.get::<_, String>(1), r.get::<_, String>(2)))
                    .collect())
            }
        }
    }

    /// 開新連線，確認連得上而且已載入重載後的設定
    async fn verify(&self, params: &connect::ConnParams) -> Result<(), String> {
        for _ in 0..VERIFY_ATTEMPTS {
            let fresh = connect::connect(params).await.map_err(|f| f.message)?;
            if epoch(&fresh.client, "pg_conf_load_time()").await? > self.reload_requested_at {
                return Ok(());
            }
            tokio::time::sleep(VERIFY_INTERVAL).await;
        }
        Err("重載沒有在時限內生效".into())
    }
}

/// 備份檔路徑：原檔名加 UTC 時間；同一秒內重複套用時加序號
fn backup_path(path: &str, attempt: u32) -> String {
    let stamp = clock::now().replace(['-', ':'], "").replace('T', "-").trim_end_matches('Z').to_owned();
    if attempt == 0 { format!("{path}.pgmote-{stamp}.bak") } else { format!("{path}.pgmote-{stamp}-{attempt}.bak") }
}

async fn write_backup(sftp: &SftpSession, backup: &str, content: &[u8]) -> Result<(), String> {
    let attributes = FileAttributes { permissions: Some(0o600), ..FileAttributes::default() };
    let mut file = sftp
        .open_with_flags_and_attributes(backup, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE, attributes)
        .await
        .map_err(|e| e.to_string())?;
    file.write_all(content).await.map_err(|e| e.to_string())?;
    file.flush().await.map_err(|e| e.to_string())?;
    let _ = file.sync_all().await;
    let _ = file.close().await;
    Ok(())
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, file)): Path<(String, String)>,
    ApiJson(request): ApiJson<ApplyRequest>,
) -> ApiResult<Json<Applied>> {
    let kind = Kind::parse(&file)?;
    check_size(&request.content)?;
    let mut fields = Fields::default();
    fields.check(
        request.base_sha256.len() == 64 && request.base_sha256.chars().all(|c| c.is_ascii_hexdigit()),
        "base_sha256",
        "base_sha256 必須是 64 個十六進位字元",
    );
    for e in syntax_errors(kind, &request.content) {
        fields.add("content", format!("第 {} 行：{}", e.line, e.message));
    }
    fields.finish()?;

    let target = target(&state, &owner, &lid, kind).await?;
    let name = target.link.info.name.clone();
    let _guard = APPLY_LOCK.lock().await;
    let conn = open(&state, who, &target).await?;
    let result = run_apply(&state, who, &target, kind, &conn.sftp, &request).await;
    conn.close().await;

    match &result {
        Ok(applied) if applied.reloaded => {
            audit::record(&state, "ssh.file_applied", true, who, Some(name), Some(format!("{} {}", kind.label(), applied.backup))).await;
        }
        Ok(_) => {}
        Err(error) => {
            let stage = error.body.stage.clone().unwrap_or_else(|| error.body.code.clone());
            audit::record(&state, "ssh.file_applied", false, who, Some(name), Some(format!("{} {stage}", kind.label()))).await;
        }
    }
    result.map(Json)
}

async fn run_apply(
    state: &AppState,
    who: Actor,
    target: &Target,
    kind: Kind,
    sftp: &SftpSession,
    request: &ApplyRequest,
) -> ApiResult<Applied> {
    let path = target.path.as_str();
    let original = read_file(sftp, path).await?;
    if !digest(&original).eq_ignore_ascii_case(&request.base_sha256) {
        return Err(ApiErr::new(StatusCode::CONFLICT, "ssh_file_changed", "遠端檔在你讀取之後被改過，請重新讀取再修改"));
    }
    if original == request.content.as_bytes() {
        return Ok(Applied { backup: String::new(), reloaded: false });
    }

    let mut backup = String::new();
    let mut last_error = String::new();
    for attempt in 0..5 {
        backup = backup_path(path, attempt);
        match write_backup(sftp, &backup, &original).await {
            Ok(()) => {
                last_error.clear();
                break;
            }
            Err(message) => last_error = message,
        }
    }
    if !last_error.is_empty() {
        return Err(apply_failed("backup_failed", "無法建立備份檔，遠端檔沒有變更", true, None, vec![last_error]));
    }

    let held = connect::connect(&target.link.params).await.map_err(|f| {
        apply_failed("connect_failed", "無法建立套用期間的資料庫連線，遠端檔沒有變更", true, Some(&backup), vec![f.message])
    })?;
    let mut db = Db { held, reload_requested_at: 0.0 };

    // 第 3 到 5 步，任何一步失敗就走還原
    let new_bytes = request.content.as_bytes();
    let failure: Option<(&str, &str, Vec<String>)> = 'steps: {
        if let Err(message) = write_verified(sftp, path, new_bytes).await {
            break 'steps Some(("write_failed", "寫入遠端檔失敗", vec![message]));
        }
        if let Err(message) = db.same_file(path, new_bytes).await {
            break 'steps Some(("write_failed", "資料庫讀到的檔案與寫入的不同", vec![message]));
        }
        let errors = db.file_errors(kind, path).await.unwrap_or_else(|message| vec![message]);
        if !errors.is_empty() {
            break 'steps Some(("file_rejected", "伺服器不接受新的檔案內容", errors));
        }
        if let Err(message) = db.reload().await {
            break 'steps Some(("reload_failed", "重新載入設定失敗", vec![message]));
        }
        if let Err(message) = db.verify(&target.link.params).await {
            break 'steps Some(("verify_failed", "重載後 pgMote 連不上伺服器", vec![message]));
        }
        None
    };
    let Some((stage, message, details)) = failure else {
        return Ok(Applied { backup, reloaded: true });
    };

    // 第 6 步：把原內容寫回並重載
    let name = Some(target.link.info.name.clone());
    match write_verified(sftp, path, &original).await {
        Ok(()) => {
            let reloaded = db.reload().await.is_ok();
            audit::record(state, "ssh.file_restored", true, who, name, Some(format!("{} {backup}", kind.label()))).await;
            let note = if reloaded { message.to_owned() } else { format!("{message}；檔案已還原，但舊設定還沒重新載入，請手動重載") };
            Err(apply_failed(stage, &format!("{note}，已還原原本的內容"), true, Some(&backup), details))
        }
        Err(restore_message) => {
            audit::record(state, "ssh.file_restored", false, who, name, Some(format!("{} {backup}", kind.label()))).await;
            let mut error = ApiErr::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ssh_restore_failed",
                "套用失敗且無法自動還原，請用備份檔手動還原",
            );
            error.body.stage = Some("restore_failed".into());
            error.body.restored = Some(false);
            error.body.details = vec![restore_message];
            error.body.backup = Some(backup);
            Err(error)
        }
    }
}
