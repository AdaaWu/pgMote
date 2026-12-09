use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use pgmote_ops::apply::{ApplyError, HbaServer, Outcome, apply};
use tempfile::TempDir;

const OLD: &str = "local all all peer\n";
const NEW: &str = "local all all peer\nhost app alice 10.0.0.0/8 scram-sha-256\n";

/// 記錄呼叫順序並可指定失敗點的假伺服器
#[derive(Default)]
struct FakeServer {
    calls: Vec<&'static str>,
    file_errors: Vec<String>,
    reload_fails_on: Option<usize>,
    verify_fails: bool,
    reloads: usize,
}

impl HbaServer for FakeServer {
    async fn file_errors(&mut self) -> Result<Vec<String>, String> {
        self.calls.push("file_errors");
        Ok(self.file_errors.clone())
    }

    async fn reload(&mut self) -> Result<(), String> {
        self.calls.push("reload");
        self.reloads += 1;
        if self.reload_fails_on == Some(self.reloads) { Err("reload 失敗".into()) } else { Ok(()) }
    }

    async fn verify(&mut self) -> Result<(), String> {
        self.calls.push("verify");
        if self.verify_fails { Err("連不上".into()) } else { Ok(()) }
    }
}

fn setup() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("pg_hba.conf");
    fs::write(&path, OLD).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    (dir, path)
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();

    names
}

fn backup_of(dir: &Path) -> PathBuf {
    let names = file_names(dir);
    assert_eq!(names.len(), 2, "應只有規則檔與一份備份：{names:?}");

    dir.join(names.iter().find(|n| *n != "pg_hba.conf").unwrap())
}

#[tokio::test]
async fn 成功時寫入新內容並留下備份() {
    let (dir, path) = setup();
    let mut server = FakeServer::default();

    let outcome = apply(&path, NEW, &mut server).await.unwrap();

    let backup = backup_of(dir.path());
    assert_eq!(outcome, Outcome::Applied { backup: backup.clone() });
    assert_eq!(fs::read_to_string(&path).unwrap(), NEW);
    assert_eq!(fs::read_to_string(&backup).unwrap(), OLD);
    assert_eq!(server.calls, vec!["file_errors", "reload", "verify"]);
}

#[tokio::test]
async fn 寫入後保留原檔的權限且備份只有擁有者可讀寫() {
    let (dir, path) = setup();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    apply(&path, NEW, &mut FakeServer::default()).await.unwrap();

    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(fs::metadata(backup_of(dir.path())).unwrap().permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn 內容相同時不寫入也不重載() {
    let (dir, path) = setup();
    let mut server = FakeServer::default();

    let outcome = apply(&path, OLD, &mut server).await.unwrap();

    assert_eq!(outcome, Outcome::Unchanged);
    assert_eq!(file_names(dir.path()), vec!["pg_hba.conf"]);
    assert!(server.calls.is_empty());
}

#[tokio::test]
async fn 新內容語法錯誤時不寫入也不呼叫伺服器() {
    let (dir, path) = setup();
    let mut server = FakeServer::default();

    let error = apply(&path, "hots all all 10.0.0.0/8 md5\n", &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::PreCheck(ref errors) if errors[0].line == 1), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
    assert_eq!(file_names(dir.path()), vec!["pg_hba.conf"]);
    assert!(server.calls.is_empty());
}

#[tokio::test]
async fn 規則檔不存在時回報錯誤且不呼叫伺服器() {
    let dir = TempDir::new().unwrap();
    let mut server = FakeServer::default();

    let error = apply(&dir.path().join("pg_hba.conf"), NEW, &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::Io(_)), "{error:?}");
    assert!(file_names(dir.path()).is_empty());
    assert!(server.calls.is_empty());
}

#[tokio::test]
async fn 伺服器不接受新檔時還原且不重載() {
    let (dir, path) = setup();
    let mut server = FakeServer { file_errors: vec!["invalid CIDR mask".into()], ..Default::default() };

    let error = apply(&path, NEW, &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::FileRejected { ref errors } if errors == &["invalid CIDR mask"]), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
    assert_eq!(server.calls, vec!["file_errors"]);
    assert_eq!(fs::read_to_string(backup_of(dir.path())).unwrap(), OLD);
}

#[tokio::test]
async fn 重載失敗時還原() {
    let (_dir, path) = setup();
    let mut server = FakeServer { reload_fails_on: Some(1), ..Default::default() };

    let error = apply(&path, NEW, &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::ReloadFailed { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
    assert_eq!(server.calls, vec!["file_errors", "reload"]);
}

#[tokio::test]
async fn 驗證失敗時還原並重新載入舊規則() {
    let (_dir, path) = setup();
    let mut server = FakeServer { verify_fails: true, ..Default::default() };

    let error = apply(&path, NEW, &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::VerifyFailed { rules_reloaded: true, .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
    assert_eq!(server.calls, vec!["file_errors", "reload", "verify", "reload"]);
}

#[tokio::test]
async fn 驗證失敗且舊規則重載也失敗時回報尚未重載() {
    let (_dir, path) = setup();
    let mut server = FakeServer { verify_fails: true, reload_fails_on: Some(2), ..Default::default() };

    let error = apply(&path, NEW, &mut server).await.unwrap_err();

    assert!(matches!(error, ApplyError::VerifyFailed { rules_reloaded: false, .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
}

#[tokio::test]
async fn 失敗後目錄只有規則檔與備份() {
    let (dir, path) = setup();
    let mut server = FakeServer { verify_fails: true, ..Default::default() };

    apply(&path, NEW, &mut server).await.unwrap_err();

    assert_eq!(file_names(dir.path()).len(), 2);
}
