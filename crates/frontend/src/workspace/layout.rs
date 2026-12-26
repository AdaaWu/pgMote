//! 工作區版面：分頁、還沒存檔的文字與草稿，記在目前的瀏覽器分頁，登出就清掉

use leptos::prelude::window;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::TabKind;

const PREFIX: &str = "pgmote.ws.";
const TABS: &str = "pgmote.ws.tabs";
const SCRATCH: &str = "pgmote.ws.scratch";

#[derive(Serialize, Deserialize, Default)]
pub struct Layout {
    pub tabs: Vec<TabKind>,
    /// 選中的是第幾個分頁；None 為總覽
    pub active: Option<usize>,
}

/// SQL 分頁裡還沒存檔的文字
#[derive(Serialize, Deserialize, Default)]
pub struct Draft {
    pub text: String,
    pub file: String,
}

fn storage() -> Option<web_sys::Storage> {
    window().session_storage().ok().flatten()
}

fn read<T: DeserializeOwned>(key: &str) -> Option<T> {
    serde_json::from_str(&storage()?.get_item(key).ok().flatten()?).ok()
}

/// 空間不足時放棄這次紀錄，不影響正在做的事
fn write<T: Serialize>(key: &str, value: &T) {
    if let (Some(storage), Ok(text)) = (storage(), serde_json::to_string(value)) {
        let _ = storage.set_item(key, &text);
    }
}

fn draft_key(tab_id: &str) -> String {
    format!("{PREFIX}sql.{tab_id}")
}

pub fn load() -> Option<Layout> {
    read(TABS)
}

pub fn save(layout: &Layout) {
    write(TABS, layout);
}

pub fn draft(tab_id: &str) -> Option<Draft> {
    read(&draft_key(tab_id))
}

pub fn save_draft(tab_id: &str, draft: &Draft) {
    write(&draft_key(tab_id), draft);
}

pub fn drop_draft(tab_id: &str) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(&draft_key(tab_id));
    }
}

/// 換了伺服器端的分頁，文字跟著過去
pub fn move_draft(from: &str, to: &str) {
    if let Some(found) = draft(from) {
        save_draft(to, &found);
        drop_draft(from);
    }
}

pub fn scratch() -> String {
    read(SCRATCH).unwrap_or_default()
}

pub fn save_scratch(text: &str) {
    write(SCRATCH, &text);
}

/// 清掉工作區留在瀏覽器的全部內容
pub fn forget() {
    let Some(storage) = storage() else { return };
    let count = storage.length().unwrap_or(0);
    let keys = (0..count).filter_map(|index| storage.key(index).ok().flatten()).filter(|key| key.starts_with(PREFIX));
    for key in keys.collect::<Vec<_>>() {
        let _ = storage.remove_item(&key);
    }
}
