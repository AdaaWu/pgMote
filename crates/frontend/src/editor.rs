//! SQL 編輯器橋接：呼叫首頁載入的 CodeMirror 打包檔

use crate::i18n::t;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_namespace = pgmoteEditor)]
extern "C" {
    #[wasm_bindgen(js_name = create)]
    fn js_create(
        parent: &web_sys::HtmlElement,
        doc: &str,
        nonce: &str,
        hint: &str,
        on_run: &JsValue,
        on_cancel: &JsValue,
        on_shortcut: &JsValue,
        on_change: &JsValue,
    ) -> u32;
    #[wasm_bindgen(js_name = destroy)]
    fn js_destroy(id: u32);
    #[wasm_bindgen(js_name = getText)]
    fn js_get_text(id: u32) -> String;
    #[wasm_bindgen(js_name = setText)]
    fn js_set_text(id: u32, text: &str);
    #[wasm_bindgen(js_name = focus)]
    fn js_focus(id: u32);
    #[wasm_bindgen(js_name = setTheme)]
    fn js_set_theme(id: u32, dark: bool);
    #[wasm_bindgen(js_name = getStatement)]
    fn js_get_statement(id: u32) -> JsValue;
    #[wasm_bindgen(js_name = markPosition)]
    fn js_mark_position(id: u32, from: u32, position: u32);
    #[wasm_bindgen(js_name = insertText)]
    fn js_insert_text(id: u32, text: &str);
    #[wasm_bindgen(js_name = setSchema)]
    fn js_set_schema(id: u32, namespace: &JsValue);
    #[wasm_bindgen(js_name = changeCase)]
    fn js_change_case(id: u32, upper: bool) -> bool;
    #[wasm_bindgen(js_name = toggleComment)]
    fn js_toggle_comment(id: u32);
    #[wasm_bindgen(js_name = openSearch)]
    fn js_open_search(id: u32);
}

/// 要執行的文字與它在編輯器中的起點
pub struct Statement {
    pub text: String,
    pub from: u32,
}

thread_local! {
    /// 目前存在的編輯器，切換主題時逐一更新
    static LIVE: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 主題改變後更新所有編輯器
pub fn refresh_theme() {
    let dark = prefers_dark();
    LIVE.with(|live| live.borrow().iter().for_each(|id| js_set_theme(*id, dark)));
}

type RunCallback = Closure<dyn Fn(String)>;
type CancelCallback = Closure<dyn Fn() -> bool>;
type ShortcutCallback = Closure<dyn Fn(u32) -> bool>;

/// 一個編輯器實例；釋放時一併銷毀
pub struct Editor {
    id: u32,
    _callbacks: (RunCallback, CancelCallback, ShortcutCallback, RunCallback),
}

fn style_nonce() -> String {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector("meta[name=csp-nonce]").ok().flatten())
        .and_then(|m| m.get_attribute("content"))
        .unwrap_or_default()
}

fn prefers_dark() -> bool {
    let root = web_sys::window().and_then(|w| w.document()).and_then(|d| d.document_element());
    match root.and_then(|r| r.get_attribute("data-theme")).as_deref() {
        Some("dark") => true,
        Some("light") => false,
        _ => web_sys::window()
            .and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten())
            .is_some_and(|m| m.matches()),
    }
}

impl Editor {
    pub fn new(
        parent: &web_sys::HtmlElement,
        doc: &str,
        on_run: impl Fn(String) + 'static,
        on_cancel: impl Fn() -> bool + 'static,
        on_shortcut: impl Fn(u32) -> bool + 'static,
        on_change: impl Fn(String) + 'static,
    ) -> Self {
        let on_run = RunCallback::new(on_run);
        let on_cancel = CancelCallback::new(on_cancel);
        let on_shortcut = ShortcutCallback::new(on_shortcut);
        let on_change = RunCallback::new(on_change);
        let id = js_create(parent, doc, &style_nonce(), t("輸入 SQL，Ctrl+Enter 執行游標所在語句"), on_run.as_ref(), on_cancel.as_ref(), on_shortcut.as_ref(), on_change.as_ref());
        js_set_theme(id, prefers_dark());
        LIVE.with(|live| live.borrow_mut().push(id));
        Self { id, _callbacks: (on_run, on_cancel, on_shortcut, on_change) }
    }

    pub fn text(&self) -> String {
        js_get_text(self.id)
    }

    pub fn set_text(&self, text: &str) {
        js_set_text(self.id, text);
    }

    pub fn focus(&self) {
        js_focus(self.id);
    }

    pub fn statement(&self) -> Statement {
        let value = js_get_statement(self.id);
        let field = |name: &str| js_sys::Reflect::get(&value, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED);
        Statement {
            text: field("text").as_string().unwrap_or_default(),
            from: field("from").as_f64().unwrap_or(0.0) as u32,
        }
    }

    pub fn mark_position(&self, from: u32, position: u32) {
        js_mark_position(self.id, from, position);
    }

    /// 在游標處插入文字
    pub fn insert(&self, text: &str) {
        js_insert_text(self.id, text);
    }

    /// 選取的文字轉大寫或小寫；沒有選取時回傳 false
    pub fn change_case(&self, upper: bool) -> bool {
        js_change_case(self.id, upper)
    }

    pub fn toggle_comment(&self) {
        js_toggle_comment(self.id);
    }

    pub fn open_search(&self) {
        js_open_search(self.id);
    }

    /// 設定補全清單：schema 對應資料表，資料表對應欄位
    pub fn set_schema(&self, namespace: &JsValue) {
        js_set_schema(self.id, namespace);
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        LIVE.with(|live| live.borrow_mut().retain(|id| *id != self.id));
        js_destroy(self.id);
    }
}
