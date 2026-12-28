//! 多國語系：鍵是程式裡的繁體中文原文，翻譯放在 i18n/{語系}.json
//! - 加新語系：複製一份 JSON 翻好值，並在 i18n/index.json 加一筆，不用改程式
//! - 只下載目前的語系；缺翻譯時顯示原文

use std::{cell::Cell, collections::HashMap, fmt::Display};

use gloo_net::http::Request;
use leptos::prelude::window;
use pgmote_shared::i18n::{Table, fill, matching};
pub use pgmote_shared::i18n::Language;

const KEY: &str = "pgmote.language";
/// 瀏覽器語言都不支援時使用
const FALLBACK: &str = "en";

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
        if let Some(language) = matching(&all, &wanted) {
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
    TABLE.with(|cell| cell.set(Some(Box::leak(Box::new(Table::new(code, texts))))));
}

/// 查固定文字
pub fn t(source: &'static str) -> &'static str {
    TABLE.with(Cell::get).map_or(source, |table| table.text(source))
}

/// 查帶參數的文字，參數寫成 {0}、{1}
pub fn tf(source: &'static str, args: &[&dyn Display]) -> String {
    fill(t(source), |n| args.get(n).map(|arg| arg.to_string()))
}

/// 翻譯伺服器送來的訊息：先找完全相同的，再認帶參數的樣板，都沒有就原樣顯示
pub fn server_text(text: &str) -> String {
    TABLE.with(Cell::get).map_or_else(|| text.to_owned(), |table| table.message(text))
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
