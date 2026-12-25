//! 多國語系：鍵是程式裡的繁體中文原文，翻譯放在 i18n/{語系}.json
//! - 加新語系：複製一份 JSON 翻好值，並在 i18n/index.json 加一筆，不用改程式
//! - 只下載目前的語系；缺翻譯時顯示原文

use std::{cell::Cell, collections::HashMap, fmt::Display};

use gloo_net::http::Request;
use leptos::prelude::window;
use serde::Deserialize;

const KEY: &str = "pgmote.language";
/// 瀏覽器語言都不支援時使用
const FALLBACK: &str = "en";

#[derive(Clone, Deserialize)]
pub struct Language {
    pub code: String,
    pub name: String,
    /// 對應的瀏覽器語言代碼開頭，小寫
    #[serde(rename = "match")]
    matches: Vec<String>,
}

struct Table {
    code: String,
    texts: HashMap<String, String>,
    /// 帶參數的原文拆成固定片段，用來認出伺服器送來的訊息；固定文字多的排前面
    patterns: Vec<(Vec<String>, Vec<usize>, String)>,
}

thread_local! {
    static TABLE: Cell<Option<&'static Table>> = const { Cell::new(None) };
}

/// 可選的語系
pub fn languages() -> Vec<Language> {
    serde_json::from_str(include_str!("../i18n/index.json")).unwrap_or_default()
}

/// 目前畫面的語系代碼
pub fn current() -> &'static str {
    TABLE.with(Cell::get).map_or("zh-TW", |table| table.code.as_str())
}

/// 上次選的語系；沒選過是 system
pub fn saved() -> String {
    let stored = window().local_storage().ok().flatten().and_then(|s| s.get_item(KEY).ok().flatten());
    stored.unwrap_or_else(|| "system".into())
}

pub fn remember(language: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(KEY, language);
    }
}

/// 把設定值換成實際語系；system 依瀏覽器語言挑對得最長的
pub fn resolve(setting: &str) -> String {
    let all = languages();
    if all.iter().any(|l| l.code == setting) {
        return setting.to_owned();
    }
    for wanted in window().navigator().languages().iter().filter_map(|v| v.as_string()) {
        let wanted = wanted.to_lowercase();
        let best = all
            .iter()
            .flat_map(|l| l.matches.iter().map(move |m| (m, l)))
            .filter(|(m, _)| wanted.starts_with(m.as_str()))
            .max_by_key(|(m, _)| m.len());
        if let Some((_, language)) = best {
            return language.code.clone();
        }
    }
    FALLBACK.to_owned()
}

/// 下載語系檔；失敗時畫面顯示原文
pub async fn load(setting: &str) {
    let code = resolve(setting);
    if let Some(root) = window().document().and_then(|d| d.document_element()) {
        let _ = root.set_attribute("lang", &code);
    }
    let Ok(response) = Request::get(&format!("/i18n/{code}.json")).send().await else { return };
    let Ok(texts) = response.json::<HashMap<String, String>>().await else { return };
    let mut patterns: Vec<_> = texts.iter().filter_map(|(key, value)| Some((split(key)?, value.clone()))).collect();
    patterns.sort_by_key(|((parts, _), _)| std::cmp::Reverse(parts.iter().map(String::len).sum::<usize>()));
    let patterns = patterns.into_iter().map(|((parts, slots), value)| (parts, slots, value)).collect();
    TABLE.with(|cell| cell.set(Some(Box::leak(Box::new(Table { code, texts, patterns })))));
}

/// 把「找不到 {0}」拆成固定片段與參數編號；沒有參數回 None
fn split(key: &str) -> Option<(Vec<String>, Vec<usize>)> {
    let (mut parts, mut slots, mut rest) = (vec![String::new()], Vec::new(), key);
    while let Some(open) = rest.find('{') {
        let close = rest[open..].find('}').map(|i| i + open);
        let slot = close.and_then(|close| rest[open + 1..close].parse::<usize>().ok().map(|n| (close, n)));
        let last = parts.last_mut()?;
        match slot {
            Some((close, n)) => {
                last.push_str(&rest[..open]);
                parts.push(String::new());
                slots.push(n);
                rest = &rest[close + 1..];
            }
            None => {
                last.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    parts.last_mut()?.push_str(rest);
    (!slots.is_empty() && parts.iter().any(|p| !p.trim().is_empty())).then_some((parts, slots))
}

fn fill(template: &str, value: impl Fn(usize) -> Option<String>) -> String {
    let (mut out, mut rest) = (String::new(), template);
    while let Some(open) = rest.find('{') {
        let slot = rest[open..].find('}').and_then(|i| Some((open + i, value(rest[open + 1..open + i].parse().ok()?)?)));
        match slot {
            Some((close, text)) => {
                out.push_str(&rest[..open]);
                out.push_str(&text);
                rest = &rest[close + 1..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 查固定文字
pub fn t(source: &'static str) -> &'static str {
    TABLE.with(Cell::get).and_then(|table| table.texts.get(source)).map_or(source, String::as_str)
}

/// 查帶參數的文字，參數寫成 {0}、{1}
pub fn tf(source: &'static str, args: &[&dyn Display]) -> String {
    fill(t(source), |n| args.get(n).map(|arg| arg.to_string()))
}

/// 翻譯伺服器送來的訊息：先找完全相同的，再認帶參數的樣板，都沒有就原樣顯示
pub fn server_text(text: &str) -> String {
    let Some(table) = TABLE.with(Cell::get) else { return text.to_owned() };
    if let Some(found) = table.texts.get(text) {
        return found.clone();
    }
    for (parts, slots, template) in &table.patterns {
        if let Some(values) = capture(text, parts) {
            return fill(template, |n| slots.iter().position(|slot| *slot == n).map(|i| table.texts.get(values[i]).cloned().unwrap_or_else(|| values[i].to_owned())));
        }
    }
    text.to_owned()
}

/// 翻譯用間隔點接起來的狀態文字，例如「檢查 · 已停用」
pub fn status_text(text: &str) -> String {
    text.split(" · ").map(server_text).collect::<Vec<_>>().join(" · ")
}

/// 翻譯伺服器寫在 SQL 裡的註解行
pub fn sql_comments(sql: &str) -> String {
    let lines = sql.split('\n').map(|line| if line.starts_with("-- ") { server_text(line) } else { line.to_owned() });
    lines.collect::<Vec<_>>().join("\n")
}

fn capture<'a>(text: &'a str, parts: &[String]) -> Option<Vec<&'a str>> {
    let mut rest = text.strip_prefix(parts.first()?.as_str())?;
    let mut values = Vec::new();
    for (index, part) in parts.iter().enumerate().skip(1) {
        let at = if index + 1 == parts.len() { rest.ends_with(part.as_str()).then(|| rest.len() - part.len())? } else { rest.find(part.as_str())? };
        values.push(&rest[..at]);
        rest = &rest[at + part.len()..];
    }
    Some(values)
}
