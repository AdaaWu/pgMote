//! 存取規則檔的安全套用流程

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::hba::{self, ParseError};

/// 套用流程需要的伺服器端操作
#[allow(async_fn_in_trait)]
pub trait HbaServer {
    /// 等伺服器讀到的規則檔內容與預期相同
    async fn wait_for_content(&mut self, _expected: &[u8]) -> Result<(), String> {
        Ok(())
    }
    /// 讓伺服器檢查磁碟上的規則檔，回傳錯誤訊息
    async fn file_errors(&mut self) -> Result<Vec<String>, String>;
    /// 重新載入設定
    async fn reload(&mut self) -> Result<(), String>;
    /// 用新連線驗證還連得上
    async fn verify(&mut self) -> Result<(), String>;
}

/// 套用結果
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Applied { backup: PathBuf },
    Unchanged,
}

/// 套用失敗的原因，除 RestoreFailed 外規則檔都已還原
#[derive(Debug)]
pub enum ApplyError {
    /// 新內容語法有錯，沒有寫入
    PreCheck(Vec<ParseError>),
    /// 讀寫檔案失敗，沒有重載
    Io(io::Error),
    /// 伺服器不接受新檔，沒有重載
    FileRejected { errors: Vec<String> },
    /// 重載失敗
    ReloadFailed { message: String },
    /// 重載後連不上，rules_reloaded 表示舊規則是否已重新載入
    VerifyFailed { message: String, rules_reloaded: bool },
    /// 還原失敗，原內容在備份檔
    RestoreFailed { backup: PathBuf, message: String },
}

/// 預檢、備份、寫入、檢查、重載、驗證，失敗就還原
pub async fn apply(path: &Path, new_content: &str, server: &mut impl HbaServer) -> Result<Outcome, ApplyError> {
    hba::parse(new_content).map_err(ApplyError::PreCheck)?;
    let original = fs::read(path).map_err(ApplyError::Io)?;
    if original == new_content.as_bytes() {
        return Ok(Outcome::Unchanged);
    }
    let backup = write_backup(path, &original).map_err(ApplyError::Io)?;
    replace_file(path, new_content.as_bytes()).map_err(ApplyError::Io)?;

    let restore = || {
        replace_file(path, &original)
            .map_err(|e| ApplyError::RestoreFailed { backup: backup.clone(), message: e.to_string() })
    };
    let errors = match server.wait_for_content(new_content.as_bytes()).await {
        Ok(()) => server.file_errors().await.unwrap_or_else(|message| vec![message]),
        Err(message) => vec![message],
    };
    if !errors.is_empty() {
        restore()?;
        return Err(ApplyError::FileRejected { errors });
    }
    if let Err(message) = server.reload().await {
        restore()?;
        return Err(ApplyError::ReloadFailed { message });
    }
    if let Err(message) = server.verify().await {
        restore()?;
        let restored_seen = server.wait_for_content(&original).await.is_ok();
        let rules_reloaded = restored_seen && server.reload().await.is_ok();
        return Err(ApplyError::VerifyFailed { message, rules_reloaded });
    }

    Ok(Outcome::Applied { backup })
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// 建立只有擁有者可讀寫的新檔
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    options.open(path)
}

fn write_backup(path: &Path, content: &[u8]) -> io::Result<PathBuf> {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis());
    let backup = path.with_file_name(format!("{}.pgmote-{millis}.bak", file_name(path)));
    let mut file = create_private(&backup)?;
    file.write_all(content)?;
    file.sync_all()?;

    Ok(backup)
}

/// 原地覆寫並寫入磁碟，保留檔案的擁有者、權限與掛載關係
fn replace_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(content)?;

    file.sync_all()
}

/// 差異的一行
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOp {
    Same,
    Add,
    Remove,
}

/// 以行為單位比對兩份內容；行數超過上限時整份當成替換
pub fn line_diff<'a>(old: &'a str, new: &'a str) -> Vec<(DiffOp, &'a str)> {
    const MAX_LINES: usize = 2000;
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        return a.iter().map(|l| (DiffOp::Remove, *l)).chain(b.iter().map(|l| (DiffOp::Add, *l))).collect();
    }
    // 最長共同子序列，從尾端往前填表
    let mut table = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] { table[i + 1][j + 1] + 1 } else { table[i + 1][j].max(table[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out.push((DiffOp::Same, a[i]));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            out.push((DiffOp::Remove, a[i]));
            i += 1;
        } else {
            out.push((DiffOp::Add, b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| (DiffOp::Remove, *l)));
    out.extend(b[j..].iter().map(|l| (DiffOp::Add, *l)));
    out
}
