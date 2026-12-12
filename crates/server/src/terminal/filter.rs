//! 寫進 psql 前的逐行輸入檢查

use std::fmt;

/// 一行最多的位元組數
const MAX_LINE: usize = 64 * 1024;

/// 不需附加條件的反斜線指令
const ALLOWED: &[&str] = &[
    "l", "z", "sf", "sv", "x", "timing", "a", "t", "f", "H", "C", "T", "echo", "qecho", "warn", "conninfo", "encoding",
    "errverbose", "password", "watch", "gexec", "gdesc", "crosstabview", "if", "elif", "else", "endif", "bind",
    "bind_named", "parse", "close_prepared", "startpipeline", "endpipeline", "syncpipeline", "sendpipeline",
    "flushrequest", "flush", "getresults", "lo_list", "?", "h", "help", "q",
];

/// 要檢查參數的反斜線指令
const CONDITIONAL: &[&str] = &["g", "gx", "set", "unset", "prompt", "pset"];

/// 被擋下的輸入：指令名稱與原因
#[derive(Debug, PartialEq, Eq)]
pub struct Blocked {
    /// 稽核用的指令名稱，不含參數
    pub command: String,
    pub reason: String,
}

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "已擋下 {}：{}", self.command, self.reason)
    }
}

fn blocked(command: &str, reason: &str) -> Blocked {
    Blocked { command: command.to_owned(), reason: reason.to_owned() }
}

/// 檢查一行輸入能不能寫進 psql
pub fn check_line(line: &str) -> Result<(), Blocked> {
    if line.len() > MAX_LINE {
        return Err(blocked("長度", "一行最多 64 KiB"));
    }
    if line.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(blocked("控制字元", "輸入不能含換行與 Tab 以外的控制字元"));
    }
    if line.contains('`') {
        return Err(blocked("`", "網頁終端機不允許用反引號執行主機指令"));
    }
    let mut rest = line;
    while let Some(at) = rest.find('\\') {
        let after = &rest[at + 1..];
        if let Some(next) = after.strip_prefix('\\') {
            rest = next;
            continue;
        }
        let name_end = after.find(|c: char| c.is_whitespace() || c == '\\').unwrap_or(after.len());
        let name = &after[..name_end];
        let args_part = &after[name_end..];
        let args = &args_part[..args_part.find('\\').unwrap_or(args_part.len())];
        check_command(name, args.trim())?;
        rest = args_part;
    }
    Ok(())
}

/// 去掉指令名稱結尾的 +、S、x 修飾
fn base_name(name: &str) -> &str {
    if ALLOWED.contains(&name) || CONDITIONAL.contains(&name) {
        return name;
    }
    name.trim_end_matches(['+', 'S', 'x'])
}

fn check_command(name: &str, args: &str) -> Result<(), Blocked> {
    let shown = format!("\\{name}");
    if name.starts_with('d') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '+') {
        return Ok(());
    }
    let base = base_name(name);
    if base.is_empty() {
        return Err(blocked(&shown, &not_allowed(name)));
    }
    if ALLOWED.contains(&base) {
        return Ok(());
    }
    match base {
        "g" | "gx" if !args.is_empty() => Err(blocked(&shown, "網頁終端機不允許把結果寫到檔案或管線，請只用 \\g 或 \\gx")),
        "g" | "gx" => Ok(()),
        "set" | "unset" => check_variable(&shown, args.split_whitespace().next()),
        "prompt" => check_variable(&shown, args.split_whitespace().last()),
        "pset" => check_pset(&shown, args.split_whitespace().next()),
        _ => Err(blocked(&shown, &not_allowed(name))),
    }
}

fn not_allowed(name: &str) -> String {
    if name.starts_with('!') {
        return "網頁終端機不允許執行主機指令".to_owned();
    }
    match name {
        "c" | "connect" => "網頁終端機不允許切換連線，請另開終端機".to_owned(),
        "copy" | "i" | "ir" | "include" | "include_relative" | "o" | "out" | "w" | "write" | "s" | "e" | "edit"
        | "ef" | "ev" | "cd" | "lo_import" | "lo_export" => "網頁終端機不允許讀寫主機檔案".to_owned(),
        "setenv" | "getenv" | "gset" => "網頁終端機不允許讀寫環境變數或把結果存成變數".to_owned(),
        _ => "這個指令不在網頁終端機的允許清單；字串裡含反斜線請改用 SQL 分頁".to_owned(),
    }
}

/// 變數名稱只能是英數與底線，且不能改提示字串
fn check_variable(shown: &str, name: Option<&str>) -> Result<(), Blocked> {
    let Some(name) = name else { return Ok(()) };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(blocked(shown, "變數名稱只能用英數字與底線"));
    }
    if name.to_ascii_uppercase().starts_with("PROMPT") {
        return Err(blocked(shown, "網頁終端機不允許修改提示字串"));
    }
    Ok(())
}

/// pset 的選項名稱只能是英文與底線，且不能設定分頁程式
fn check_pset(shown: &str, option: Option<&str>) -> Result<(), Blocked> {
    let Some(option) = option else { return Ok(()) };
    if option.is_empty() || !option.chars().all(|c| c.is_ascii_alphabetic() || c == '_') {
        return Err(blocked(shown, "選項名稱只能用英文字母與底線"));
    }
    if option.to_ascii_lowercase().starts_with("pager") {
        return Err(blocked(shown, "網頁終端機不允許使用分頁程式"));
    }
    Ok(())
}
