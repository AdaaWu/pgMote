//! 指令在終端機的輸入與多國語系文字

use std::{
    collections::HashMap,
    env,
    fmt::Display,
    io::{self, BufRead, IsTerminal, Write},
    sync::OnceLock,
};

use pgmote_shared::i18n::{Language, Table, fill, matching};
use zeroize::Zeroizing;

use crate::assets;

/// 系統語言都不支援時使用，和網頁相同
const FALLBACK: &str = "en";

static TABLE: OnceLock<Table> = OnceLock::new();

pub fn languages() -> Vec<Language> {
    assets::text("i18n/index.json").and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// 依環境變數判斷的語系代碼
pub fn system_language(all: &[Language]) -> String {
    let set = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| env::var(name).ok().filter(|v| !v.is_empty()));
    let wanted = set.unwrap_or_default().replace('_', "-");
    matching(all, &wanted).map_or(FALLBACK, |language| language.code.as_str()).to_owned()
}

/// 決定這次執行用的語系，只有第一次有效
pub fn use_language(code: &str) {
    let texts = assets::text(&format!("i18n/{code}.json"));
    let texts = texts.and_then(|text| serde_json::from_str::<HashMap<String, String>>(&text).ok()).unwrap_or_default();
    let _ = TABLE.set(Table::new(code.to_owned(), texts));
}

/// 查固定文字
pub fn t(source: &'static str) -> &'static str {
    TABLE.get().map_or(source, |table| table.text(source))
}

/// 查帶參數的文字，參數寫成 {0}、{1}
pub fn tf(source: &'static str, args: &[&dyn Display]) -> String {
    fill(t(source), |n| args.get(n).map(|arg| arg.to_string()))
}

/// 翻譯已經填好參數的訊息
pub fn message(text: &str) -> String {
    TABLE.get().map_or_else(|| text.to_owned(), |table| table.message(text))
}

/// 列出全部指令
pub fn usage() -> String {
    let commands = [
        ("pgmote", t("啟動伺服器")),
        ("pgmote setup", t("設定精靈：管理員、PostgreSQL 連線、開機自動執行")),
        ("pgmote autostart on|off|status", t("開關與查看開機自動執行")),
        ("pgmote reset-admin", t("忘記管理員密碼時重設")),
        ("pgmote export-key", t("改用外部登入前，寫出資料金鑰檔")),
        ("pgmote copy-store", t("把設定複製到 PostgreSQL")),
        ("pgmote --version", t("顯示版本")),
    ];
    commands.map(|(command, about)| format!("  {command:<32}{about}")).join("\n")
}

/// 指令的文字依系統語言顯示
pub fn use_system_language() {
    use_language(&system_language(&languages()));
}

pub fn is_interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn ask(prompt: &str) -> Result<Zeroizing<String>, String> {
    print!("{prompt}");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = Zeroizing::new(String::new());
    if io::stdin().lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
        return Err("輸入中斷，已停止".into());
    }
    Ok(Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_owned()))
}

/// 直接按 Enter 時用預設值
pub fn ask_or(label: &str, default: &str) -> Result<String, String> {
    let answer = ask(&if default.is_empty() { format!("{label}: ") } else { format!("{label} [{default}]: ") })?;
    let answer = answer.trim();
    Ok(if answer.is_empty() { default.to_owned() } else { answer.to_owned() })
}

pub fn confirm(question: &str, default: bool) -> Result<bool, String> {
    loop {
        let answer = ask(&format!("{question} {}: ", if default { "[Y/n]" } else { "[y/N]" }))?;
        match answer.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("  {}", t("請輸入 y 或 n")),
        }
    }
}

/// 列出選項，回傳選了第幾個；從 0 開始
pub fn choose(label: &str, options: &[&str], default: usize) -> Result<usize, String> {
    for (index, option) in options.iter().enumerate() {
        println!("  {}) {option}", index + 1);
    }
    loop {
        match ask_or(label, &(default + 1).to_string())?.parse::<usize>() {
            Ok(number) if (1..=options.len()).contains(&number) => return Ok(number - 1),
            _ => println!("  {}", tf("請輸入 1 到 {0} 的數字", &[&options.len()])),
        }
    }
}

#[cfg(unix)]
static SHOWN: OnceLock<libc::termios> = OnceLock::new();

/// 輸入密碼時被中斷：先恢復顯示，再照原本的方式結束
#[cfg(unix)]
extern "C" fn restore_and_quit(signal: libc::c_int) {
    // SAFETY: 只呼叫訊號處理允許的函式，SHOWN 在註冊之前就寫好
    unsafe {
        if let Some(shown) = SHOWN.get() {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, shown);
        }
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// 讀密碼時關掉終端機的回顯
#[cfg(unix)]
pub fn ask_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    let quit_signals = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    // SAFETY: termios 是純資料；只在 tcgetattr 成功時才使用它填的內容
    unsafe {
        let mut current = std::mem::zeroed::<libc::termios>();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut current) != 0 {
            return ask(prompt);
        }
        let shown = SHOWN.get_or_init(|| current);
        let mut hidden = *shown;
        hidden.c_lflag &= !libc::ECHO;
        let handler = restore_and_quit as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let before = quit_signals.map(|signal| libc::signal(signal, handler));
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &hidden);
        let answer = ask(prompt);
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, shown);
        for (signal, before) in quit_signals.into_iter().zip(before) {
            libc::signal(signal, before);
        }
        println!();
        answer
    }
}

#[cfg(not(unix))]
pub fn ask_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    println!("{}", t("輸入的密碼會顯示在畫面上，請確認旁邊沒有人。"));
    ask(prompt)
}
