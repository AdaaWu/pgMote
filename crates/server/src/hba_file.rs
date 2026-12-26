//! 同機模式的規則檔：讀取、預覽差異、安全套用

use std::{
    fs::{self, OpenOptions},
    io::ErrorKind,
    path::PathBuf,
};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_ops::{
    apply::{self, ApplyError, DiffOp, Outcome},
    hba,
    pg_server::PgHbaServer,
};
use pgmote_shared::{
    HbaApplied, HbaApplyRequest, HbaContent, HbaDiffLine, HbaFile, HbaInsert, HbaInsertRequest, HbaLineError,
    HbaPreview, HbaShadow,
};
use tokio::sync::Mutex;

use crate::{
    audit,
    auth::{Actor, Owner},
    crypto,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    links::Link,
    state::AppState,
};

const MAX_CONTENT_BYTES: usize = 1024 * 1024;

/// 同一時間只套用一次，避免兩個請求交錯寫同一個檔
static APPLY_LOCK: Mutex<()> = Mutex::const_new(());

/// 同機判斷的結果
enum Located {
    SameHost { path: PathBuf, content: String },
    SqlOnly { path: Option<String>, reason: &'static str },
}

/// 伺服器回報的規則檔位置與內容，和本機同一路徑的檔案比對
async fn locate(link: &Link) -> ApiResult<Located> {
    if link.info.shared {
        return Ok(Located::SqlOnly { path: None, reason: "shared" });
    }
    let client = link.default_client().await?;
    let row = client
        .query_opt("SELECT setting FROM pg_catalog.pg_settings WHERE name = 'hba_file'", &[])
        .await
        .map_err(|e| ApiErr::pg(&e))?;
    let Some(path) = row.map(|row| row.get::<_, String>(0)) else {
        return Ok(Located::SqlOnly { path: None, reason: "no_permission" });
    };
    let server_bytes = match client.query_one("SELECT pg_read_binary_file(current_setting('hba_file'))", &[]).await {
        Ok(row) => row.get::<_, Vec<u8>>(0),
        Err(_) => return Ok(Located::SqlOnly { path: Some(path), reason: "no_permission" }),
    };
    drop(client);

    // 通道另一頭是別台機器，不可去動本機同路徑的檔案
    if link.params.dialer.is_some() {
        return Ok(Located::SqlOnly { path: Some(path), reason: "ssh_tunnel" });
    }
    let local = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(Located::SqlOnly { path: Some(path), reason: "not_found" });
        }
        Err(_) => return Ok(Located::SqlOnly { path: Some(path), reason: "not_writable" }),
    };
    if local != server_bytes {
        return Ok(Located::SqlOnly { path: Some(path), reason: "different_file" });
    }
    if OpenOptions::new().write(true).open(&path).is_err() {
        return Ok(Located::SqlOnly { path: Some(path), reason: "not_writable" });
    }
    match String::from_utf8(local) {
        Ok(content) => Ok(Located::SameHost { path: PathBuf::from(path), content }),
        Err(_) => Ok(Located::SqlOnly { path: Some(path), reason: "not_utf8" }),
    }
}

/// 內容的 SHA-256，64 個小寫十六進位字元
fn digest(content: &str) -> String {
    crypto::sha256(content.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

pub async fn file(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<HbaFile>> {
    let link = state.links.get(&owner, &lid)?;
    Ok(Json(match locate(&link).await? {
        Located::SameHost { path, content } => HbaFile {
            mode: "same_host".into(),
            path: Some(path.display().to_string()),
            sha256: Some(digest(&content)),
            content: Some(content),
            reason: None,
        },
        Located::SqlOnly { path, reason } => {
            HbaFile { mode: "sql_only".into(), path, content: None, sha256: None, reason: Some(reason.into()) }
        }
    }))
}

fn check_content(content: &str) -> ApiResult<()> {
    let mut fields = Fields::default();
    fields.check(content.len() <= MAX_CONTENT_BYTES, "content", "規則檔內容最多 1 MiB");
    fields.finish()
}

fn not_same_host() -> ApiErr {
    ApiErr::new(StatusCode::CONFLICT, "hba_not_same_host", "pgMote 不能直接修改這台伺服器的規則檔")
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<HbaContent>,
) -> ApiResult<Json<HbaPreview>> {
    check_content(&request.content)?;
    let link = state.links.get(&owner, &lid)?;
    let Located::SameHost { content: current, .. } = locate(&link).await? else {
        return Err(not_same_host());
    };

    Ok(Json(build_preview(&current, &request.content)))
}

/// 新內容對目前內容的差異、語法錯誤與遮蔽
pub(crate) fn build_preview(current: &str, content: &str) -> HbaPreview {
    let (errors, shadowed) = match hba::parse(content) {
        Ok(entries) => (
            Vec::new(),
            hba::find_shadowed(&entries).into_iter().map(|s| HbaShadow { line: s.line, by_line: s.by_line }).collect(),
        ),
        Err(errors) => {
            (errors.into_iter().map(|e| HbaLineError { line: e.line, message: e.message }).collect(), Vec::new())
        }
    };
    let diff = apply::line_diff(current, content)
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
        .collect();

    HbaPreview { diff, errors, shadowed, unchanged: current == content }
}

/// 精靈產生的規則行放進目前的規則檔，回傳套用前要確認的內容
pub async fn insert(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<HbaInsertRequest>,
) -> ApiResult<Json<HbaInsert>> {
    let mut fields = Fields::default();
    fields.check(
        !request.line.trim().is_empty() && !request.line.contains(['\n', '\r']) && request.line.len() <= 1024,
        "line",
        "規則行必須是單獨一行，最多 1024 字元",
    );
    fields.finish()?;
    let link = state.links.get(&owner, &lid)?;
    let Located::SameHost { content: current, .. } = locate(&link).await? else {
        return Err(not_same_host());
    };
    let (content, line_number) = hba::insert_rule(&current, request.line.trim()).map_err(|errors| {
        ApiErr::validation(
            errors
                .into_iter()
                .map(|e| pgmote_shared::FieldError { field: "line".into(), message: e.message })
                .collect(),
        )
    })?;
    Ok(Json(HbaInsert {
        preview: build_preview(&current, &content),
        base_sha256: digest(&current),
        content,
        line_number,
    }))
}

fn apply_failed(stage: &str, message: &str, restored: bool, details: Vec<String>) -> ApiErr {
    let mut error = ApiErr::new(StatusCode::BAD_GATEWAY, "hba_apply_failed", message);
    error.body.stage = Some(stage.into());
    error.body.restored = Some(restored);
    error.body.details = details;
    error
}

pub async fn apply_rules(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path(lid): Path<String>,
    ApiJson(request): ApiJson<HbaApplyRequest>,
) -> ApiResult<Json<HbaApplied>> {
    check_content(&request.content)?;
    let mut fields = Fields::default();
    fields.check(
        request.base_sha256.len() == 64 && request.base_sha256.chars().all(|c| c.is_ascii_hexdigit()),
        "base_sha256",
        "base_sha256 必須是 64 個十六進位字元",
    );
    if let Err(errors) = hba::parse(&request.content) {
        for e in errors {
            fields.add("content", format!("第 {} 行：{}", e.line, e.message));
        }
    }
    fields.finish()?;

    let link = state.links.get(&owner, &lid)?;
    let _guard = APPLY_LOCK.lock().await;
    let Located::SameHost { path, content: current } = locate(&link).await? else {
        return Err(not_same_host());
    };
    if !digest(&current).eq_ignore_ascii_case(&request.base_sha256) {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "hba_file_changed",
            "規則檔在你讀取之後被改過，請重新讀取再修改",
        ));
    }

    // 套用前先建立保留連線，還原與再次重載都用它
    let mut server = PgHbaServer::connect_params(link.params.clone()).await.map_err(|message| {
        apply_failed("connect_failed", "無法建立套用期間的保留連線，規則檔沒有變更", true, vec![message])
    })?;
    let result = apply::apply(&path, &request.content, &mut server).await;

    let (ok, target, response) = match result {
        Ok(Outcome::Unchanged) => {
            (true, "unchanged".to_owned(), Ok(HbaApplied { outcome: "unchanged".into(), backup: None }))
        }
        Ok(Outcome::Applied { backup }) => {
            let name = backup.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (true, name, Ok(HbaApplied { outcome: "applied".into(), backup: Some(backup.display().to_string()) }))
        }
        Err(error) => {
            let (stage, err) = match error {
                ApplyError::PreCheck(_) => ("precheck", ApiErr::field("content", "規則檔有語法錯誤")),
                ApplyError::Io(e) => (
                    "write_failed",
                    apply_failed("write_failed", "寫入規則檔失敗，規則檔沒有變更", true, vec![e.to_string()]),
                ),
                ApplyError::FileRejected { errors } => (
                    "file_rejected",
                    apply_failed("file_rejected", "伺服器不接受新的規則檔，已還原原本的規則", true, errors),
                ),
                ApplyError::ReloadFailed { message } => (
                    "reload_failed",
                    apply_failed("reload_failed", "重新載入設定失敗，已還原原本的規則", true, vec![message]),
                ),
                ApplyError::VerifyFailed { message, rules_reloaded } => (
                    "verify_failed",
                    apply_failed(
                        "verify_failed",
                        if rules_reloaded {
                            "新規則讓 pgMote 連不上伺服器，已還原原本的規則"
                        } else {
                            "新規則讓 pgMote 連不上伺服器；檔案已還原，但舊規則還沒重新載入，請手動重載"
                        },
                        true,
                        vec![message],
                    ),
                ),
                ApplyError::RestoreFailed { backup, message } => {
                    let mut err = ApiErr::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "hba_restore_failed",
                        "套用失敗且無法自動還原，請用備份檔手動還原",
                    );
                    err.body.stage = Some("restore_failed".into());
                    err.body.restored = Some(false);
                    err.body.details = vec![message];
                    err.body.backup = Some(backup.display().to_string());
                    ("restore_failed", err)
                }
            };
            (false, stage.to_owned(), Err(err))
        }
    };
    audit::record(&state, "hba.applied", ok, who, Some(link.info.name.clone()), Some(target)).await;
    response.map(Json)
}
