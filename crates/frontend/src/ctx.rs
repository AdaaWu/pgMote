//! 全域畫面狀態：登入階段、目前帳號與目前路徑

use std::cell::Cell;

use leptos::prelude::*;
use pgmote_shared::{AuthSource, AuthStage, AuthState, CurrentUser, MfaMethod, Permission};
use wasm_bindgen::JsValue;

#[derive(Clone, Copy)]
pub struct Ctx {
    /// 尚未查到登入階段時為 None
    pub stage: RwSignal<Option<AuthStage>>,
    pub user: RwSignal<Option<CurrentUser>>,
    /// 等待驗證碼時可以用的方式
    pub methods: RwSignal<Vec<MfaMethod>>,
    pub route: RwSignal<String>,
}

thread_local! {
    static CTX: Cell<Option<Ctx>> = const { Cell::new(None) };
}

fn current_path() -> String {
    window().location().pathname().unwrap_or_else(|_| "/".into())
}

pub fn init() -> Ctx {
    let ctx = Ctx {
        stage: RwSignal::new(None),
        user: RwSignal::new(None),
        methods: RwSignal::new(Vec::new()),
        route: RwSignal::new(current_path()),
    };
    CTX.with(|cell| cell.set(Some(ctx)));

    let back = window_event_listener(leptos::ev::popstate, move |_| ctx.route.set(current_path()));
    on_cleanup(move || back.remove());
    ctx
}

pub fn ctx() -> Ctx {
    CTX.with(|cell| cell.get()).expect("畫面狀態在掛載時就已建立")
}

const NAME_KEY: &str = "pgmote.username";
const SOURCE_KEY: &str = "pgmote.login";

fn stored(key: &str) -> Option<String> {
    window().local_storage().ok().flatten().and_then(|storage| storage.get_item(key).ok().flatten())
}

/// 這個瀏覽器上次登入的帳號名稱，登入頁先填好
pub fn last_username() -> String {
    stored(NAME_KEY).unwrap_or_default()
}

/// 上次用哪一種帳號登入
pub fn last_source() -> Option<AuthSource> {
    AuthSource::from_key(&stored(SOURCE_KEY)?)
}

impl Ctx {
    /// 套用伺服器回報的登入狀態；沒有變就不動，畫面不會重建
    pub fn signed(self, state: AuthState) {
        let id = |user: &Option<CurrentUser>| user.as_ref().map(|user| user.id);
        let (old, new) = (self.user.with_untracked(id), id(&state.user));
        // 在別的分頁換了帳號：整頁重來，不留上一個人的內容
        if old.is_some() && new.is_some() && old != new {
            crate::workspace::layout::forget();
            let _ = window().location().reload();
            return;
        }
        if let (Some(user), Ok(Some(storage))) = (&state.user, window().local_storage())
            && user.source.asks_password()
        {
            let _ = storage.set_item(NAME_KEY, &user.username);
            let _ = storage.set_item(SOURCE_KEY, user.source.key());
        }
        if self.user.with_untracked(|user| *user != state.user) {
            self.user.set(state.user);
        }
        self.methods.set(state.methods);
        if self.stage.get_untracked() != Some(state.state) {
            self.stage.set(Some(state.state));
        }
    }
}

/// 目前帳號的角色有沒有這個權限；只用來決定畫面上放什麼，真正的檢查在伺服器
/// 權限改變時伺服器會結束登入狀態，登入期間不會變，不必追蹤
pub fn can(permission: Permission) -> bool {
    ctx().user.with_untracked(|user| user.as_ref().is_some_and(|user| user.can(permission)))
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
        ctx.signed(AuthState::login_required());
    }
}
