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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::{Space, io_error, is_bundle, modified, mtime, size_of, taken};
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
            let bundle = meta.is_dir() && is_bundle(&name);
            let dir = meta.is_dir() && !bundle;
            let size = if bundle { size_of(&entry.path()) } else { meta.len() };
            Some(FileEntry { name, dir, size: if dir { 0 } else { size }, modified_at: modified(&meta) })
        })
        .collect();
    items.sort_by_cached_key(|item| (!item.dir, item.name.to_lowercase()));
    let used = space.used().await?;
    let upload_limit = state.config.import_body_limit as u64;
    Ok(Json(FileList { path: query.path, used, quota: space.quota, upload_limit, items }))
}

pub fn chunks(source: impl AsyncRead + Unpin + Send + 'static) -> impl Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    futures_util::stream::unfold(source, |mut file| async move {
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
    Ok(as_download(&name, size, body))
}

fn as_download(name: &str, size: u64, body: Body) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    headers.insert(header::CONTENT_DISPOSITION, disposition(name));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// tar 的檔頭；解開後放在同名的資料夾裡
fn tar_header(folder: &str, name: &str, size: u64, mtime: u64) -> [u8; 512] {
    let mut head = [0u8; 512];
    let mut put = |at: usize, bytes: &[u8]| head[at..at + bytes.len()].copy_from_slice(bytes);
    let cut = (0..=folder.len().min(150)).rev().find(|at| folder.is_char_boundary(*at)).unwrap_or(0);
    put(0, &name.as_bytes()[..name.len().min(100)]);
    put(100, b"0000600\0");
    put(108, b"0000000\0");
    put(116, b"0000000\0");
    // 八進位欄位最多 8 GiB，更大的改用二進位寫法
    if size < 1 << 33 {
        put(124, format!("{size:011o}\0").as_bytes());
    } else {
        put(124, &[0x80]);
        put(128, &size.to_be_bytes());
    }
    put(136, format!("{mtime:011o}\0").as_bytes());
    put(148, b"        0");
    put(257, b"ustar\x0000");
    put(345, &folder.as_bytes()[..cut]);
    let sum: u32 = head.iter().map(|byte| u32::from(*byte)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    head
}

/// 目錄格式的備份打包成 tar 送出，不佔暫存空間
pub async fn bundle_attachment(dir: &Path) -> ApiResult<Response> {
    let folder = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let meta = entry.metadata().map_err(io_error)?;
        if let Some(name) = entry.file_name().to_str().filter(|_| meta.is_file()) {
            files.push((name.to_owned(), meta.len(), mtime(&meta), entry.path()));
        }
    }
    files.sort();
    let size = files.iter().map(|(_, size, ..)| 512 + size.next_multiple_of(512)).sum::<u64>() + 1024;
    let (mut sink, source) = tokio::io::duplex(64 * 1024);
    let name = format!("{folder}.tar");
    // 途中失敗或對方取消就停止；長度不足，瀏覽器會當成下載失敗
    tokio::spawn(async move {
        for (name, size, mtime, path) in files {
            sink.write_all(&tar_header(&folder, &name, size, mtime)).await?;
            let sent = tokio::io::copy(&mut tokio::fs::File::open(path).await?.take(size), &mut sink).await?;
            if sent < size {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            let pad = (size.next_multiple_of(512) - size) as usize;
            sink.write_all(&[0; 512][..pad]).await?;
        }
        sink.write_all(&[0; 1024]).await
    });
    Ok(as_download(&name, size, Body::from_stream(chunks(source))))
}

pub async fn download(
    State(state): State<AppState>,
    Extension(account): Extension<Account>,
    Query(query): Query<PathQuery>,
) -> ApiResult<Response> {
    let space = Space::open(&state.config, account.id)?;
    if let Some(dir) = space.bundle("path", &query.path)? {
        return bundle_attachment(&dir).await;
    }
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
    let path = space.fresh("path", &request.path)?;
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
    if is_bundle(&request.from) != is_bundle(&request.to) {
        return Err(ApiErr::field("to", "「.pgdir」結尾只給目錄格式的備份用：備份改名時要保留，其他檔案不能用"));
    }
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
    let whole = query.recursive || is_bundle(&query.path);
    let result = tokio::task::spawn_blocking(move || match (meta.is_dir(), whole) {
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
