//! 檔案空間的端點

use std::{
    fs,
    path::{Path, PathBuf},
};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{Stream, StreamExt};
use pgmote_shared::{Empty, FileEntry, FileList, FileMkdir, FileRename, file_name_ok};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::{Space, io_error, modified, taken};
use crate::{
    audit,
    auth::{Account, Actor},
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
    transfer::disposition,
};

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    path: String,
    name: String,
    #[serde(default)]
    overwrite: bool,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Query(query): Query<PathQuery>,
) -> ApiResult<Json<FileList>> {
    let space = Space::open(&state.config, account.id)?;
    let folder = space.folder("path", &query.path)?;
    let mut items: Vec<FileEntry> = fs::read_dir(&folder)
        .map_err(io_error)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok().filter(|name| file_name_ok(name))?;
            let meta = entry.metadata().ok().filter(|meta| meta.is_file() || meta.is_dir())?;
            let dir = meta.is_dir();
            Some(FileEntry { name, dir, size: if dir { 0 } else { meta.len() }, modified_at: modified(&meta) })
        })
        .collect();
    items.sort_by_cached_key(|item| (!item.dir, item.name.to_lowercase()));
    let used = space.used().await?;
    let upload_limit = state.config.import_body_limit as u64;
    Ok(Json(FileList { path: query.path, used, quota: space.quota, upload_limit, items }))
}

pub fn chunks(file: tokio::fs::File) -> impl Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    futures_util::stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(n) => {
                buffer.truncate(n);
                Some((Ok(buffer.into()), file))
            }
            Err(e) => Some((Err(e), file)),
        }
    })
}

pub async fn attachment(path: &Path) -> ApiResult<Response> {
    let file = tokio::fs::File::open(path).await.map_err(io_error)?;
    let size = file.metadata().await.map_err(io_error)?.len();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // 檔案在下載途中可能變大，只送開始時的大小
    let body = Body::from_stream(chunks(file).scan(size, |left, chunk| {
        let chunk = chunk.map(|mut bytes| {
            bytes.truncate(usize::try_from(*left).unwrap_or(usize::MAX));
            *left -= bytes.len() as u64;
            bytes
        });
        std::future::ready(chunk.as_ref().map_or(true, |bytes| !bytes.is_empty()).then_some(chunk))
    }));
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    headers.insert(header::CONTENT_DISPOSITION, disposition(&name));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub async fn download(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Query(query): Query<PathQuery>,
) -> ApiResult<Response> {
    let space = Space::open(&state.config, account.id)?;
    attachment(&space.file("path", &query.path)?).await
}

/// 寫完才出現在目的地
pub async fn receive(state: &AppState, space: &Space, target: &Path, overwrite: bool, body: Body) -> ApiResult<FileEntry> {
    let limit = state.config.import_body_limit as u64;
    let mut incoming = space.incoming().await?;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ApiErr::new(StatusCode::BAD_REQUEST, "upload_failed", "檔案上傳中斷"))?;
        if incoming.written + chunk.len() as u64 > limit {
            return Err(ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "檔案超過上傳上限"));
        }
        incoming.write(&chunk).await?;
    }
    let size = incoming.finish(target, overwrite).await?;
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let modified_at = modified(&fs::metadata(target).map_err(io_error)?);
    Ok(FileEntry { name, dir: false, size, modified_at })
}

pub fn join(folder: &str, name: &str) -> ApiResult<String> {
    if !file_name_ok(name) {
        return Err(ApiErr::field(
            "name",
            "名稱只能有文字、數字、空白、點、減號、底線、括號，不可以點或空白開頭或結尾",
        ));
    }
    Ok(if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") })
}

pub async fn upload(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> ApiResult<(StatusCode, Json<FileEntry>)> {
    let space = Space::open(&state.config, account.id)?;
    let target = space.target("path", &join(&query.path, &query.name)?, query.overwrite)?;
    let entry = receive(&state, &space, &target, query.overwrite, body).await?;
    Ok((StatusCode::CREATED, Json(entry)))
}

pub async fn mkdir(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    ApiJson(request): ApiJson<FileMkdir>,
) -> ApiResult<(StatusCode, Json<Empty>)> {
    let space = Space::open(&state.config, account.id)?;
    let path = space.entry("path", &request.path)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&path).map_err(io_error)?;
    Ok((StatusCode::CREATED, Json(Empty {})))
}

/// 只改大小寫時，不分大小寫的檔案系統會說目的地已存在
fn same_place(from: &Path, to: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).ok();
    real(from).is_some_and(|from: PathBuf| Some(from) == real(to))
}

pub async fn rename(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Extension(who): Extension<Actor>,
    ApiJson(request): ApiJson<FileRename>,
) -> ApiResult<Json<Empty>> {
    let space = Space::open(&state.config, account.id)?;
    let from = space.entry("from", &request.from)?;
    let to = space.entry("to", &request.to)?;
    fs::symlink_metadata(&from).map_err(io_error)?;
    if to != from && to.starts_with(&from) {
        return Err(ApiErr::field("to", "不能把資料夾搬進自己裡面"));
    }
    if fs::symlink_metadata(&to).is_ok() && !same_place(&from, &to) {
        return Err(taken());
    }
    let result = fs::rename(&from, &to);
    let target = format!("{} → {}", request.from, request.to);
    audit::record(&state, "file.renamed", result.is_ok(), who, None, Some(target)).await;
    result.map_err(io_error)?;
    Ok(Json(Empty {}))
}

pub async fn remove(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Extension(who): Extension<Actor>,
    Query(query): Query<PathQuery>,
) -> ApiResult<Json<Empty>> {
    let space = Space::open(&state.config, account.id)?;
    let path = space.entry("path", &query.path)?;
    let meta = fs::symlink_metadata(&path).map_err(io_error)?;
    let result = tokio::task::spawn_blocking(move || match (meta.is_dir(), query.recursive) {
        (true, true) => fs::remove_dir_all(&path),
        (true, false) => fs::remove_dir(&path),
        _ => fs::remove_file(&path),
    })
    .await
    .map_err(ApiErr::internal)?;
    audit::record(&state, "file.deleted", result.is_ok(), who, None, Some(query.path)).await;
    result.map_err(io_error)?;
    Ok(Json(Empty {}))
}
