//! 虛擬終端裡的 psql 子程序與輸出緩衝（僅 Unix）

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::DirBuilderExt,
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
};

use pgmote_shared::TerminalOutput;
use tokio::{process::Command, sync::Notify};

use crate::{backup::ToolEnv, tunnel::Forward};

/// 輸出緩衝保留的位元組數
const KEEP: usize = 1024 * 1024;
const COLS: u16 = 120;
const ROWS: u16 = 40;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Buffer {
    /// 最後保留的輸出
    kept: Vec<u8>,
    /// 累計輸出位元組數（含已丟掉的）
    total: u64,
    /// 尚未能判斷完整的尾巴：半個控制序列或半個 UTF-8 字
    carry: Vec<u8>,
}

impl Buffer {
    fn push(&mut self, raw: &[u8]) {
        let mut input = std::mem::take(&mut self.carry);
        input.extend_from_slice(raw);
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        while i < input.len() {
            match input[i] {
                b'\r' => i += 1,
                0x1b => {
                    if i + 1 >= input.len() {
                        self.carry = input[i..].to_vec();
                        break;
                    }
                    if input[i + 1] != b'[' {
                        i += 1;
                        continue;
                    }
                    match input[i + 2..].iter().position(|b| (0x40..=0x7e).contains(b)) {
                        Some(end) => i += 2 + end + 1,
                        None if input.len() - i < 64 => {
                            self.carry = input[i..].to_vec();
                            break;
                        }
                        None => i += 2,
                    }
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        // 結尾若是半個 UTF-8 字，留到下一塊
        if self.carry.is_empty() {
            let cut = incomplete_tail(&out);
            if cut > 0 {
                self.carry = out.split_off(out.len() - cut);
            }
        }
        self.total += out.len() as u64;
        self.kept.extend_from_slice(&out);
        if self.kept.len() > KEEP {
            let mut drop = self.kept.len() - KEEP;
            while drop < self.kept.len() && is_continuation(self.kept[drop]) {
                drop += 1;
            }
            self.kept.drain(..drop);
        }
    }

    fn read(&self, after: u64) -> (u64, String) {
        let start = self.total - self.kept.len() as u64;
        let mut from = (after.clamp(start, self.total) - start) as usize;
        while from < self.kept.len() && is_continuation(self.kept[from]) {
            from += 1;
        }
        (self.total, String::from_utf8_lossy(&self.kept[from..]).into_owned())
    }

    /// 最後一行是 psql 的密碼提示：連線密碼、\password 的兩次輸入
    fn secret(&self) -> bool {
        let tail = &self.kept[self.kept.len().saturating_sub(256)..];
        let tail = String::from_utf8_lossy(tail);
        let last = tail.rsplit('\n').next().unwrap_or_default().trim_end().to_ascii_lowercase();
        last.ends_with(':') && (last.contains("password") || last == "enter it again:")
    }
}

fn is_continuation(b: u8) -> bool {
    b & 0xC0 == 0x80
}

/// 結尾不完整的 UTF-8 字有幾個位元組
fn incomplete_tail(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let b = bytes[bytes.len() - back];
        if is_continuation(b) {
            continue;
        }
        let need = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        return if need > back { back } else { 0 };
    }
    0
}

pub struct Terminal {
    buffer: Arc<Mutex<Buffer>>,
    notify: Arc<Notify>,
    writer: Mutex<File>,
    child: Mutex<tokio::process::Child>,
    home: PathBuf,
    temps: Vec<PathBuf>,
    forward: Mutex<Option<Forward>>,
}

fn cloexec(fd: i32) {
    // SAFETY: 對自己持有的有效 fd 設旗標
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
    }
}

/// 開虛擬終端：回傳 (主端, 從端)，從端已設好終端屬性與視窗大小
fn open_pty() -> Result<(OwnedFd, OwnedFd), String> {
    let (mut master, mut slave) = (0, 0);
    let mut size = libc::winsize { ws_row: ROWS, ws_col: COLS, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: 傳入有效的指標，成功後 fd 由 OwnedFd 接手
    let rc = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::addr_of_mut!(size)) };
    if rc != 0 {
        return Err(format!("無法開啟虛擬終端：{}", std::io::Error::last_os_error()));
    }
    // SAFETY: openpty 成功回傳兩個新的 fd
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    cloexec(master.as_raw_fd());
    cloexec(slave.as_raw_fd());
    // SAFETY: termios 以 tcgetattr 填值後只改旗標
    unsafe {
        let mut attrs: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(slave.as_raw_fd(), &mut attrs) != 0 {
            return Err(format!("無法讀取終端屬性：{}", std::io::Error::last_os_error()));
        }
        attrs.c_lflag &= !(libc::ECHO | libc::ICANON);
        attrs.c_lflag |= libc::ISIG;
        attrs.c_cc[libc::VMIN] = 1;
        attrs.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attrs) != 0 {
            return Err(format!("無法設定終端屬性：{}", std::io::Error::last_os_error()));
        }
    }
    Ok((master, slave))
}

impl Terminal {
    /// 啟動 psql；env 與暫存檔來自 `backup::tool_env`，HOME 為資料目錄下 `terminals/<id>`
    pub fn open(psql: &Path, data_dir: &Path, id: &str, (env, temps, forward): ToolEnv, database: &str) -> Result<Self, String> {
        let home = data_dir.join("terminals").join(id);
        let mut dirs = std::fs::DirBuilder::new();
        dirs.recursive(true).mode(0o700);
        dirs.create(&home).map_err(|e| format!("無法建立終端機目錄：{e}"))?;
        let started = Self::start(psql, &home, env, database);
        match started {
            Ok((child, master)) => {
                let buffer = Arc::new(Mutex::new(Buffer::default()));
                let notify = Arc::new(Notify::new());
                let reader = master.try_clone();
                // 先組好終端機，之後失敗時由 Drop 結束子程序並清掉暫存
                let terminal = Self { buffer, notify, writer: Mutex::new(master), child: Mutex::new(child), home, temps, forward: Mutex::new(forward) };
                let mut reader = reader.map_err(|e| e.to_string())?;
                let (thread_buffer, thread_notify) = (terminal.buffer.clone(), terminal.notify.clone());
                std::thread::Builder::new()
                    .name("pty-reader".into())
                    .spawn(move || {
                        let mut chunk = [0u8; 8192];
                        loop {
                            match reader.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    lock(&thread_buffer).push(&chunk[..n]);
                                    thread_notify.notify_waiters();
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                                Err(_) => break,
                            }
                        }
                        thread_notify.notify_waiters();
                    })
                    .map_err(|e| e.to_string())?;
                Ok(terminal)
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&home);
                for temp in &temps {
                    let _ = std::fs::remove_file(temp);
                }
                Err(e)
            }
        }
    }

    fn start(psql: &Path, home: &Path, env: Vec<(String, String)>, database: &str) -> Result<(tokio::process::Child, File), String> {
        let (master, slave) = open_pty()?;
        let stdio = |fd: &OwnedFd| fd.try_clone().map(Stdio::from).map_err(|e| e.to_string());
        let mut command = Command::new(psql);
        command
            .args(["-X", "-n", "-P", "pager=off", "--dbname"])
            .arg(crate::backup::dbname(database))
            .env_clear()
            .envs(env)
            .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".to_owned()))
            .env("PGCLIENTENCODING", "UTF8")
            // 密碼提示靠英文字樣判斷，訊息固定英文
            .env("LC_MESSAGES", "C")
            .env("TERM", "dumb")
            .env("PAGER", "")
            .env("PSQL_PAGER", "")
            .env("PSQLRC", "/dev/null")
            .env("HOME", home)
            .current_dir(home)
            .stdin(stdio(&slave)?)
            .stdout(stdio(&slave)?)
            .stderr(stdio(&slave)?)
            .kill_on_drop(true);
        // SAFETY: 只呼叫 async-signal-safe 的 setsid 與 ioctl
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().map_err(|e| format!("無法啟動 psql：{e}"))?;
        // 父程序不留從端，子程序結束後主端才讀得到結束
        drop(command);
        drop(slave);
        Ok((child, File::from(master)))
    }

    /// 輸出有變動或子程序結束時喚醒；等待者要先建立 notified() 再檢查 read
    pub fn notify(&self) -> &Notify {
        &self.notify
    }

    /// 寫入一行（自動補換行）；psql 忙碌時可能阻塞，非同步端要放進 spawn_blocking
    pub fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        lock(&self.writer).write_all(&bytes)
    }

    /// 對 psql 的程序群組送中斷訊號，取消執行中的查詢；不經過寫入鎖，寫入卡住時也送得出去
    pub fn interrupt(&self) -> std::io::Result<()> {
        let child = lock(&self.child);
        // 持有鎖時子程序尚未被回收，pid 不會被別的程序重用
        let Some(pid) = child.id() else { return Ok(()) };
        // SAFETY: psql 以 setsid 成為自己群組的領頭，負號表示送給整個群組
        if unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGINT) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// 由伺服器自己把輸入附進輸出（關閉回顯後前端看不到自己輸入的行）
    pub fn append(&self, text: &str) {
        lock(&self.buffer).push(text.as_bytes());
        self.notify.notify_waiters();
    }

    /// 讀取 after 之後的輸出
    pub fn read(&self, after: u64) -> TerminalOutput {
        let (next, data, secret) = {
            let buffer = lock(&self.buffer);
            let (next, data) = buffer.read(after);
            (next, data, buffer.secret())
        };
        TerminalOutput { next, data, running: self.running(), secret }
    }

    pub fn running(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }

    /// 關掉走 SSH 通道用的本機臨時埠
    pub fn close_forward(&self) {
        lock(&self.forward).take();
    }

    /// 結束子程序並刪除 HOME 與憑證暫存檔；可重複呼叫
    pub fn shutdown(&self) {
        let _ = lock(&self.child).start_kill();
        self.close_forward();
        let _ = std::fs::remove_dir_all(&self.home);
        for temp in &self.temps {
            let _ = std::fs::remove_file(temp);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.shutdown();
    }
}
