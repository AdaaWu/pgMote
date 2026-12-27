//! 每個帳號的檔案空間：路徑檢查、容量上限、寫入中的暫存檔

pub mod api;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use axum::http::StatusCode;
use pgmote_shared::{BackupFile, Permission, file_name_ok};
use tokio::io::AsyncWriteExt;

use crate::{
    accounts,
    auth::Account,
    clock,
    config::Config,
    crypto,
    error::{ApiErr, ApiResult},
    storage::{self, Store},
};

/// 備份檔的預設資料夾；有備份權限就能用
pub const BACKUPS: &str = "backups";
/// 目錄格式備份的結尾，只有備份工具能產生；它的目錄檔可以指到資料夾外，收別人給的內容等於能讀任意檔案
const BUNDLE: &str = ".pgdir";
/// 寫入中的檔案；點開頭的名稱使用者存取不到
const PARTIAL: &str = ".partial";
const MAX_PATH: usize = 600;
const RECHECK: u64 = 16 * 1024 * 1024;
const WATCH_EVERY: Duration = Duration::from_secs(5);

fn space_root(config: &Config, user: i64) -> PathBuf {
    config.data_dir.join("files").join(user.to_string())
}

fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(|e| format!("無法建立資料夾 {}：{e}", path.display()))?;
    storage::tighten(path, 0o700)
}

pub fn io_error(error: io::Error) -> ApiErr {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => ApiErr::not_found(),
        io::ErrorKind::AlreadyExists => taken(),
        io::ErrorKind::DirectoryNotEmpty => ApiErr::conflict("資料夾裡還有檔案"),
        io::ErrorKind::StorageFull => {
            ApiErr::new(StatusCode::INSUFFICIENT_STORAGE, "disk_full", "pgMote 主機的磁碟空間不足")
        }
        _ => ApiErr::internal(error),
    }
}

fn taken() -> ApiErr {
    ApiErr::conflict("同名的檔案或資料夾已存在")
}

/// 備份資料夾以外的位置要有檔案權限
pub fn reach(account: &Account, path: &str) -> ApiResult<()> {
    if path == BACKUPS || path.starts_with("backups/") { Ok(()) } else { account.require(Permission::Files) }
}

fn mtime(meta: &fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |t| t.as_secs())
}

pub fn modified(meta: &fs::Metadata) -> String {
    clock::format(mtime(meta))
}

/// 看路徑的最後一段；不分大小寫的檔案系統認得別種寫法
pub fn is_bundle(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(BUNDLE)
}

fn size_of(dir: &Path) -> u64 {
    let mut total = 0;
    walk(dir, &mut |_, meta| total += meta.len());
    total
}

/// 不跟隨符號連結，讀不到的略過
fn walk(dir: &Path, visit: &mut impl FnMut(&Path, &fs::Metadata)) {
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                pending.push(entry.path());
            } else if meta.is_file() {
                visit(&entry.path(), &meta);
            }
        }
    }
}

#[derive(Clone)]
pub struct Space {
    root: PathBuf,
    quota: u64,
}

impl Space {
    pub fn open(config: &Config, user: i64) -> ApiResult<Self> {
        let root = space_root(config, user);
        for dir in [root.join(BACKUPS), root.join(PARTIAL)] {
            private_dir(&dir).map_err(ApiErr::internal)?;
        }
        Ok(Self { root, quota: config.files_quota })
    }

    /// 檔案空間的每次存取都要經過這裡
    pub fn resolve(&self, field: &str, path: &str) -> ApiResult<PathBuf> {
        let mut full = self.root.clone();
        if path.is_empty() {
            return Ok(full);
        }
        if path.len() > MAX_PATH || !path.split('/').all(file_name_ok) {
            return Err(ApiErr::field(
                field,
                "路徑不正確：名稱只能有文字、數字、空白、點、減號、底線、括號，不可以點或空白開頭或結尾",
            ));
        }
        if path.rsplit_once('/').is_some_and(|(parent, _)| parent.split('/').any(is_bundle)) {
            return Err(ApiErr::field(field, "目錄格式的備份是一個整體，不能單獨存取裡面的檔案"));
        }
        for segment in path.split('/') {
            full.push(segment);
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(ApiErr::field(field, "路徑經過符號連結，不能使用"));
                }
                Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                    return Err(io_error(e));
                }
                _ => {}
            }
        }
        Ok(full)
    }

    /// 不能是最上層
    pub fn entry(&self, field: &str, path: &str) -> ApiResult<PathBuf> {
        if path.is_empty() {
            return Err(ApiErr::field(field, "請指定檔案或資料夾"));
        }
        self.resolve(field, path)
    }

    pub fn file(&self, field: &str, path: &str) -> ApiResult<PathBuf> {
        let full = self.entry(field, path)?;
        if is_bundle(path) {
            return Err(ApiErr::field(field, "目錄格式的備份只能下載、還原、改名或刪除"));
        }
        if full.is_file() { Ok(full) } else { Err(ApiErr::not_found()) }
    }

    /// 目錄格式的備份；其他檔案回 None
    pub fn bundle(&self, field: &str, path: &str) -> ApiResult<Option<PathBuf>> {
        if !is_bundle(path) {
            return Ok(None);
        }
        let full = self.entry(field, path)?;
        if full.is_dir() { Ok(Some(full)) } else { Err(ApiErr::not_found()) }
    }

    /// 要新增的檔案或資料夾
    pub fn fresh(&self, field: &str, path: &str) -> ApiResult<PathBuf> {
        if is_bundle(path) {
            return Err(ApiErr::field(field, "「.pgdir」結尾只給目錄格式的備份用，請換一個名稱"));
        }
        self.entry(field, path)
    }

    pub fn folder(&self, field: &str, path: &str) -> ApiResult<PathBuf> {
        let full = self.resolve(field, path)?;
        if full.is_dir() && !is_bundle(path) { Ok(full) } else { Err(ApiErr::not_found()) }
    }

    /// 上一層要存在，同名檔案要明確說要覆蓋
    pub fn target(&self, field: &str, path: &str, overwrite: bool) -> ApiResult<PathBuf> {
        let full = self.fresh(field, path)?;
        if !full.parent().is_some_and(Path::is_dir) {
            return Err(ApiErr::not_found());
        }
        free(&full, overwrite)?;
        Ok(full)
    }

    /// 路徑相對於這個資料夾；名稱不合規則的略過，目錄格式的備份合成一筆
    pub fn files_under(&self, folder: &str) -> ApiResult<Vec<BackupFile>> {
        let base = self.folder("path", folder)?;
        let mut found = BTreeMap::<String, BackupFile>::new();
        walk(&base, &mut |path, meta| {
            let parts: Option<Vec<&str>> =
                path.strip_prefix(&base).ok().and_then(|rest| rest.iter().map(|part| part.to_str()).collect());
            if let Some(parts) = parts.filter(|parts| parts.iter().all(|part| file_name_ok(part))) {
                let end = parts.iter().position(|part| is_bundle(part)).map_or(parts.len(), |at| at + 1);
                let name = parts[..end].join("/");
                let modified_at = modified(meta);
                let one = BackupFile { name: name.clone(), size: 0, modified_at: modified_at.clone() };
                let file = found.entry(name).or_insert(one);
                file.size += meta.len();
                file.modified_at = modified_at.max(std::mem::take(&mut file.modified_at));
            }
        });
        Ok(found.into_values().collect())
    }

    pub fn partial_dir(&self) -> PathBuf {
        self.root.join(PARTIAL)
    }

    pub fn partial_name(&self) -> PathBuf {
        self.partial_dir().join(crypto::b64url(&crypto::random_bytes::<12>()))
    }

    /// 只有擁有者可讀寫
    pub fn partial(&self) -> ApiResult<PathBuf> {
        let path = self.partial_name();
        storage::write_private(&path, b"").map_err(ApiErr::internal)?;
        Ok(path)
    }

    /// 包含還在寫的檔案
    pub async fn used(&self) -> ApiResult<u64> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || size_of(&root)).await.map_err(ApiErr::internal)
    }

    pub async fn room(&self) -> ApiResult<()> {
        if self.used().await? < self.quota { Ok(()) } else { Err(self.full()) }
    }

    async fn within(&self) -> ApiResult<()> {
        if self.used().await? <= self.quota { Ok(()) } else { Err(self.full()) }
    }

    fn full(&self) -> ApiErr {
        let gib = self.quota as f64 / (1u64 << 30) as f64;
        let message = format!("檔案空間超過上限 {gib:.2} GiB：請刪除不用的檔案，或請管理員調高設定檔 [files] 的 quota");
        ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "quota_exceeded", message)
    }

    /// 外部工具寫入期間盯著容量，超過才回傳
    pub async fn overflow(&self) -> ApiErr {
        loop {
            tokio::time::sleep(WATCH_EVERY).await;
            if let Err(e) = self.within().await {
                return e;
            }
        }
    }

    /// 寫完的暫存檔搬到目的地，回傳大小
    pub async fn place(&self, partial: &Path, target: &Path, overwrite: bool) -> ApiResult<u64> {
        self.within().await?;
        free(target, overwrite)?;
        let size = fs::metadata(partial).map_err(io_error)?.len();
        fs::rename(partial, target).map_err(io_error)?;
        Ok(size)
    }

    pub async fn incoming(&self) -> ApiResult<Incoming> {
        self.room().await?;
        let path = self.partial()?;
        let file = tokio::fs::OpenOptions::new().write(true).open(&path).await;
        let mut incoming = Incoming { space: self.clone(), path, file: None, written: 0, checked: 0 };
        incoming.file = Some(file.map_err(io_error)?);
        Ok(incoming)
    }
}

fn free(target: &Path, overwrite: bool) -> ApiResult<()> {
    match fs::symlink_metadata(target) {
        Ok(meta) if overwrite && meta.is_file() => Ok(()),
        Ok(_) => Err(taken()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(e)),
    }
}

/// 沒有完成就丟棄時刪除
pub struct Incoming {
    space: Space,
    path: PathBuf,
    file: Option<tokio::fs::File>,
    pub written: u64,
    checked: u64,
}

impl Incoming {
    pub async fn write(&mut self, chunk: &[u8]) -> ApiResult<()> {
        if let Some(file) = &mut self.file {
            file.write_all(chunk).await.map_err(io_error)?;
        }
        self.written += chunk.len() as u64;
        if self.written - self.checked >= RECHECK {
            self.checked = self.written;
            self.space.within().await?;
        }
        Ok(())
    }

    pub async fn finish(mut self, target: &Path, overwrite: bool) -> ApiResult<u64> {
        if let Some(mut file) = self.file.take() {
            file.flush().await.map_err(io_error)?;
            file.sync_all().await.map_err(io_error)?;
        }
        self.space.place(&self.path, target, overwrite).await
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        // 完成時已經搬走，這裡找不到檔案
        let _ = fs::remove_file(&self.path);
    }
}

/// 清掉上次沒寫完的檔案，搬移舊版的共用備份目錄
pub fn prepare(config: &Config, store: &Store) -> Result<(), String> {
    let files = config.data_dir.join("files");
    private_dir(&files)?;
    for entry in fs::read_dir(&files).map_err(|e| format!("讀不到 {}：{e}", files.display()))?.flatten() {
        let partial = entry.path().join(PARTIAL);
        if partial.exists() {
            fs::remove_dir_all(&partial).map_err(|e| format!("無法清除 {}：{e}", partial.display()))?;
        }
    }

    let old = config.data_dir.join("backups");
    let Ok(meta) = fs::symlink_metadata(&old) else { return Ok(()) };
    let admin = store.call_blocking(|conn| accounts::admin_id(conn)).map_err(|e| format!("讀不到本地儲存：{e}"))?;
    let new = space_root(config, admin).join(BACKUPS);
    if !meta.is_dir() {
        eprintln!("{} 不是一般資料夾，沒有自動搬移；請把裡面的備份檔移到 {}", old.display(), new.display());
        return Ok(());
    }
    private_dir(&new)?;
    let mut kept = 0;
    for entry in fs::read_dir(&old).map_err(|e| format!("讀不到 {}：{e}", old.display()))?.flatten() {
        let name = entry.file_name();
        let target = new.join(&name);
        let text = name.to_string_lossy();
        let moved = if text.starts_with(".part-") || text.starts_with(".tmp-") {
            fs::remove_file(entry.path())
        } else if target.exists() {
            Err(io::ErrorKind::AlreadyExists.into())
        } else {
            fs::rename(entry.path(), &target)
        };
        if let Err(e) = moved {
            kept += 1;
            eprintln!("沒有搬移 {}：{e}", entry.path().display());
        }
    }
    if kept == 0 {
        fs::remove_dir(&old).map_err(|e| format!("無法移除 {}：{e}", old.display()))?;
        println!("舊的備份檔已搬到 {}", new.display());
    }
    Ok(())
}

/// 沒有接收的帳號就刪除
pub fn hand_over(config: &Config, user: i64, username: &str, heir: Option<i64>) -> Result<(), String> {
    let root = space_root(config, user);
    if !root.exists() {
        return Ok(());
    }
    let mut count = 0;
    let _ = fs::remove_dir_all(root.join(PARTIAL));
    walk(&root, &mut |_, _| count += 1);
    let Some(heir) = heir.filter(|_| count > 0) else {
        return fs::remove_dir_all(&root).map_err(|e| format!("無法刪除 {}：{e}", root.display()));
    };
    let home = space_root(config, heir);
    private_dir(&home)?;
    let mut name = format!("from-{}", username.trim_end_matches('.'));
    if is_bundle(&name) {
        name.push_str("-files");
    }
    let target = (1..)
        .map(|n| home.join(if n == 1 { name.clone() } else { format!("{name}-{n}") }))
        .find(|path| fs::symlink_metadata(path).is_err())
        .ok_or("找不到可用的資料夾名稱")?;
    fs::rename(&root, &target).map_err(|e| format!("無法把 {} 搬到 {}：{e}", root.display(), target.display()))
}
