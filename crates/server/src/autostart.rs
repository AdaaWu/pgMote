//! 開機自動執行：macOS 用 LaunchAgent，Linux 用 systemd 使用者服務，都以目前的使用者執行

#![cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]

use std::{
    env, fs,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf, absolute},
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};

use crate::{
    accounts,
    config::{self, Config, TlsMode},
    console::{message, t, tf},
    storage::{Store, write_private},
};

#[cfg(not(target_os = "macos"))]
const UNSUPPORTED: &str = "這個系統不支援開機自動執行，請自行設定開機時執行 pgmote";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Off,
    /// 已設定，但現在沒有在執行
    Stopped,
    Running,
}

impl Status {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Off => t("開機自動執行：關閉"),
            Self::Stopped => t("開機自動執行：已開啟，但現在沒有在執行"),
            Self::Running => t("開機自動執行：已開啟，正在執行"),
        }
    }
}

/// 監聽位址已經有程式在用
pub fn listening(config: &Config) -> bool {
    let ip = match config.bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    TcpStream::connect_timeout(&SocketAddr::new(ip, config.bind.port()), Duration::from_secs(1)).is_ok()
}

/// 在這台電腦上開啟用的網址
pub fn url(config: &Config) -> String {
    let scheme = if config.tls_mode == TlsMode::Off { "http" } else { "https" };
    if config.bind.ip().is_unspecified() {
        return format!("{scheme}://localhost:{}", config.bind.port());
    }
    format!("{scheme}://{}", config.bind)
}

/// 服務要執行的程式與環境變數；環境變數沒有密碼
struct Service {
    program: String,
    env: Vec<(&'static str, String)>,
}

fn text(path: PathBuf) -> Result<String, String> {
    let shown = path.display().to_string();
    let text = path.into_os_string().into_string().ok().filter(|text| !text.contains(char::is_control));
    text.ok_or_else(|| format!("路徑 {shown} 含有服務檔不能用的字元"))
}

fn full(path: &Path) -> Result<String, String> {
    text(absolute(path).map_err(|e| e.to_string())?)
}

impl Service {
    fn new(config: &Config) -> Result<Self, String> {
        let program = text(env::current_exe().map_err(|e| format!("找不到執行檔的位置：{e}"))?)?;
        let mut set = vec![("PGMOTE_DATA_DIR", full(&config.data_dir)?)];
        if let Some(path) = env::var_os("PGMOTE_CONFIG").filter(|v| !v.is_empty()) {
            set.push(("PGMOTE_CONFIG", full(Path::new(&path))?));
        }
        // 找 pg_dump 要用 PATH，終端機顯示中文要用 LANG
        for name in ["PATH", "LANG"] {
            if let Some(value) = env::var_os(name).filter(|v| !v.is_empty()) {
                set.push((name, text(value.into())?));
            }
        }
        Ok(Self { program, env: set })
    }
}

/// 執行系統指令，失敗時回傳它印的錯誤
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(args).stdin(Stdio::null()).output();
    let output = output.map_err(|e| format!("無法執行 {program}：{e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(format!("{program} {} 失敗：{error}", args.join(" ")))
}

fn write_unit(path: &Path, content: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("服務檔的位置不正確")?;
    fs::create_dir_all(dir).map_err(|e| format!("無法建立 {}：{e}", dir.display()))?;
    write_private(path, content.as_bytes())
}

fn remove_unit(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("無法刪除 {}：{e}", path.display())),
        _ => Ok(()),
    }
}

fn home() -> Result<PathBuf, String> {
    env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from).ok_or_else(|| "找不到家目錄".into())
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use crate::storage::tighten;

    const LABEL: &str = "com.pgmote.server";

    fn path() -> Result<PathBuf, String> {
        Ok(home()?.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }

    fn domain() -> String {
        // SAFETY: getuid 沒有前置條件，也不會失敗
        format!("gui/{}", unsafe { libc::getuid() })
    }

    fn escape(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    pub fn log_hint(config: &Config) -> String {
        config.data_dir.join("pgmote.log").display().to_string()
    }

    pub fn supported() -> Result<(), String> {
        Ok(())
    }

    /// 結束碼不是 0 才重新啟動，正常關閉就不再啟動
    fn plist(service: &Service, log: &str) -> String {
        let pairs = service.env.iter().map(|(name, value)| {
            format!("    <key>{name}</key>\n    <string>{}</string>\n", escape(value))
        });
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{program}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
            program = escape(&service.program),
            env = pairs.collect::<String>(),
            log = escape(log),
        )
    }

    /// macOS 不讓背景程式讀這些資料夾，服務會起不來也沒有紀錄
    fn refuse_guarded(service: &Service) -> Result<(), String> {
        let home = home()?;
        let guarded = ["Documents", "Desktop", "Downloads"].map(|name| home.join(name));
        let files = service.env.iter().filter(|(name, _)| name.starts_with("PGMOTE_")).map(|(_, value)| value);
        for file in files.chain([&service.program]) {
            if guarded.iter().any(|dir| Path::new(file).starts_with(dir)) {
                return Err(format!(
                    "macOS 不讓背景程式讀取文件、桌面、下載項目裡的檔案，請把 {file} 移到其他資料夾，例如 ~/.local/bin"
                ));
            }
        }
        Ok(())
    }

    pub fn enable(config: &Config, service: &Service) -> Result<(), String> {
        refuse_guarded(service)?;
        let log = absolute(&config.data_dir).map_err(|e| e.to_string())?.join("pgmote.log");
        if log.exists() {
            tighten(&log, 0o600)?;
        } else {
            write_private(&log, b"")?;
        }
        let unit = path()?;
        write_unit(&unit, &plist(service, &text(log)?))?;
        let (domain, file) = (domain(), text(unit)?);
        let target = format!("{domain}/{LABEL}");
        let _ = run("launchctl", &["bootout", &target]);
        run("launchctl", &["enable", &target])?;
        // 剛停掉的服務要等一下才能重新載入
        let mut result = Ok(());
        for _ in 0..10 {
            result = run("launchctl", &["bootstrap", &domain, &file]).map(drop);
            if result.is_ok() {
                break;
            }
            sleep(Duration::from_millis(500));
        }
        result
    }

    pub fn disable() -> Result<(), String> {
        let target = format!("{}/{LABEL}", domain());
        if run("launchctl", &["print", &target]).is_ok() {
            run("launchctl", &["bootout", &target])?;
        }
        remove_unit(&path()?)
    }

    pub fn status() -> Result<Status, String> {
        if !path()?.exists() {
            return Ok(Status::Off);
        }
        let running = run("launchctl", &["print", &format!("{}/{LABEL}", domain())])
            .is_ok_and(|text| text.lines().any(|line| line.trim() == "state = running"));
        Ok(if running { Status::Running } else { Status::Stopped })
    }

    pub fn after_enable() {
        println!("  {}", t("登入這台電腦後會自動啟動。"));
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    const UNIT: &str = "pgmote.service";

    fn path() -> Result<PathBuf, String> {
        let base = match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => home()?.join(".config"),
        };
        Ok(base.join("systemd/user").join(UNIT))
    }

    fn escape(text: &str) -> String {
        text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%")
    }

    pub fn log_hint(_: &Config) -> String {
        "journalctl --user -u pgmote".into()
    }

    pub fn supported() -> Result<(), String> {
        run("systemctl", &["--user", "show-environment"]).map(drop).map_err(|_| UNSUPPORTED.into())
    }

    fn unit(service: &Service) -> String {
        let env = service.env.iter().map(|(name, value)| format!("Environment=\"{name}={}\"\n", escape(value)));
        format!(
            "[Unit]
Description=pgMote
StartLimitIntervalSec=0

[Service]
ExecStart=\"{program}\"
{env}Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
",
            program = escape(&service.program).replace('$', "$$"),
            env = env.collect::<String>(),
        )
    }

    pub fn enable(_: &Config, service: &Service) -> Result<(), String> {
        write_unit(&path()?, &unit(service))?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", UNIT])?;
        run("systemctl", &["--user", "restart", UNIT]).map(drop)
    }

    pub fn disable() -> Result<(), String> {
        let unit = path()?;
        if unit.exists() {
            run("systemctl", &["--user", "disable", "--now", UNIT])?;
            remove_unit(&unit)?;
            run("systemctl", &["--user", "daemon-reload"])?;
        }
        Ok(())
    }

    pub fn status() -> Result<Status, String> {
        if !path()?.exists() {
            return Ok(Status::Off);
        }
        let running = run("systemctl", &["--user", "is-active", UNIT]).is_ok();
        Ok(if running { Status::Running } else { Status::Stopped })
    }

    pub fn after_enable() {
        if run("loginctl", &["--no-ask-password", "enable-linger"]).is_ok() {
            println!("  {}", t("開機後會自動啟動，不用先登入。"));
        } else {
            println!("  {}", t("登入這台電腦後會自動啟動。要在開機時就啟動，請執行："));
            println!("    sudo loginctl enable-linger \"$USER\"");
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use super::*;

    pub fn log_hint(_: &Config) -> String {
        String::new()
    }

    pub fn supported() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn enable(_: &Config, _: &Service) -> Result<(), String> {
        supported()
    }

    pub fn disable() -> Result<(), String> {
        supported()
    }

    pub fn status() -> Result<Status, String> {
        supported().map(|()| Status::Off)
    }

    pub fn after_enable() {}
}

pub use system::{status, supported};

/// 設定並立刻在背景啟動，等到開始監聽才算成功；失敗時恢復成沒有設定
pub fn enable(config: &Config) -> Result<(), String> {
    supported()?;
    if listening(config) {
        return Err(format!("{} 已經有程式在用，請先停止它", config.bind));
    }
    let service = Service::new(config)?;
    if let Err(error) = system::enable(config, &service) {
        let _ = system::disable();
        return Err(error);
    }
    for _ in 0..30 {
        if listening(config) {
            system::after_enable();
            return Ok(());
        }
        sleep(Duration::from_millis(500));
    }
    // 先看紀錄再停掉，原因才留得下來
    let _ = system::disable();
    Err(format!("pgMote 沒有在 15 秒內啟動，已取消自動執行。紀錄在：{}", system::log_hint(config)))
}

fn turn_on(config: &Config) -> Result<(), String> {
    config::refuse_root()?;
    if system::status()? != Status::Running {
        let store = Store::open(config)?;
        let unset = store.call_blocking(|conn| accounts::needs_setup(conn)).map_err(|e| format!("讀不到本地儲存：{e}"))?;
        if unset {
            return Err("還沒有設定管理員，請先執行 pgmote setup".into());
        }
        drop(store);
        enable(config)?;
    }
    println!("{}", Status::Running.describe());
    println!("{}", tf("網址：{0}", &[&url(config)]));
    Ok(())
}

/// pgmote autostart on|off|status
pub fn command(config: &Config, action: Option<&str>) -> Result<(), String> {
    let result = match action {
        Some("on") => turn_on(config),
        Some("off") => system::disable().map(|()| println!("{}", Status::Off.describe())),
        None | Some("status") => system::status().map(|status| println!("{}", status.describe())),
        Some(_) => Err("用法：pgmote autostart on|off|status".into()),
    };
    result.map_err(|error| message(&error))
}
