//! 全域畫面狀態：登入階段與目前路徑

use std::cell::Cell;

use leptos::prelude::*;
use pgmote_shared::AuthStage;
use wasm_bindgen::JsValue;

#[derive(Clone, Copy)]
pub struct Ctx {
    /// 尚未查到登入階段時為 None
    pub stage: RwSignal<Option<AuthStage>>,
    pub route: RwSignal<String>,
}

thread_local! {
    static CTX: Cell<Option<Ctx>> = const { Cell::new(None) };
}

fn current_path() -> String {
    window().location().pathname().unwrap_or_else(|_| "/".into())
}

pub fn init() -> Ctx {
    let ctx = Ctx { stage: RwSignal::new(None), route: RwSignal::new(current_path()) };
    CTX.with(|cell| cell.set(Some(ctx)));

    let back = window_event_listener(leptos::ev::popstate, move |_| ctx.route.set(current_path()));
    on_cleanup(move || back.remove());
    ctx
}

pub fn ctx() -> Ctx {
    CTX.with(|cell| cell.get()).expect("畫面狀態在掛載時就已建立")
}

/// 切換路徑並記進瀏覽紀錄
pub fn navigate(path: &str) {
    let ctx = ctx();
    if ctx.route.get_untracked() != path {
        if let Ok(history) = window().history() {
            let _ = history.push_state_with_url(&JsValue::NULL, "", Some(path));
        }
        ctx.route.set(path.to_owned());
    }
}

/// 後端回報登入狀態失效
pub fn session_lost() {
    let ctx = ctx();
    if ctx.stage.get_untracked() == Some(AuthStage::Authenticated) {
        ctx.stage.set(Some(AuthStage::LoginRequired));
    }
}
