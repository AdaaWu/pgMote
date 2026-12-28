//! 語系檔的查詢：鍵是繁體中文原文，網頁與指令共用

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Clone, Deserialize)]
pub struct Language {
    pub code: String,
    pub name: String,
    /// 對應的語言代碼開頭，小寫
    #[serde(rename = "match")]
    matches: Vec<String>,
}

/// 依語言代碼挑對得最長的語系，例如 zh-TW
pub fn matching<'a>(all: &'a [Language], wanted: &str) -> Option<&'a Language> {
    let wanted = wanted.to_lowercase();
    all.iter()
        .flat_map(|language| language.matches.iter().map(move |start| (start, language)))
        .filter(|(start, _)| wanted.starts_with(start.as_str()))
        .max_by_key(|(start, _)| start.len())
        .map(|(_, language)| language)
}

pub struct Table {
    pub code: String,
    texts: HashMap<String, String>,
    /// 帶參數的原文拆成固定片段，用來認出伺服器送來的訊息；固定文字多的排前面
    patterns: Vec<(Vec<String>, Vec<usize>, String)>,
}

impl Table {
    pub fn new(code: String, texts: HashMap<String, String>) -> Self {
        let mut patterns: Vec<_> = texts.iter().filter_map(|(key, value)| Some((split(key)?, value.clone()))).collect();
        patterns.sort_by_key(|((parts, _), _)| std::cmp::Reverse(parts.iter().map(String::len).sum::<usize>()));
        let patterns = patterns.into_iter().map(|((parts, slots), value)| (parts, slots, value)).collect();
        Self { code, texts, patterns }
    }

    /// 固定文字；沒有翻譯時是原文
    pub fn text<'a>(&'a self, source: &'a str) -> &'a str {
        self.texts.get(source).map_or(source, String::as_str)
    }

    /// 已經填好參數的訊息：先找完全相同的，再認帶參數的樣板，都沒有就原樣顯示
    pub fn message(&self, text: &str) -> String {
        if let Some(found) = self.texts.get(text) {
            return found.clone();
        }
        for (parts, slots, template) in &self.patterns {
            if let Some(values) = capture(text, parts) {
                return fill(template, |n| slots.iter().position(|slot| *slot == n).map(|i| self.text(values[i]).to_owned()));
            }
        }
        text.to_owned()
    }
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

/// 把 {0}、{1} 換成參數
pub fn fill(template: &str, value: impl Fn(usize) -> Option<String>) -> String {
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
