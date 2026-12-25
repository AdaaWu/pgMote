// 錯誤型別與後端共用、畫面狀態的列舉都不在熱路徑上，不另外裝箱
#![allow(clippy::result_large_err, clippy::large_enum_variant)]

mod api;
mod ctx;
mod editor;
mod grid;
mod guide;
mod pages;
mod prefs;
mod tour;
mod proto;
mod ui;
mod workspace;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{AuthStage, AuthState};

use crate::pages::{
    auth::{Login, Setup},
    shell::Shell,
};

#[component]
fn App() -> impl IntoView {
    let ctx = ctx::init();
    let boot_error = RwSignal::new(None::<String>);

    spawn_local(async move {
        match api::get::<AuthState>("/api/auth/state").await {
            Ok(state) => ctx.stage.set(Some(state.state)),
            Err(e) => boot_error.set(Some(e.message)),
        }
    });

    move || match ctx.stage.get() {
        None => view! {
            <main class="auth-page">
                <p class="muted">{move || boot_error.get().unwrap_or_else(|| "連線中…".into())}</p>
            </main>
        }
        .into_any(),
        Some(AuthStage::SetupRequired) => view! { <Setup /> }.into_any(),
        Some(AuthStage::LoginRequired) => view! { <Login /> }.into_any(),
        Some(AuthStage::Authenticated) => view! { <Shell /> }.into_any(),
    }
}

fn main() {
    // 程式中止時把原因與位置印到瀏覽器主控台
    std::panic::set_hook(Box::new(|info| leptos::logging::error!("{info}")));

    // 網址帶 #proto-grid 時顯示資料表渲染原型
    let hash = window().location().hash().unwrap_or_default();
    if hash == "#proto-grid" {
        mount_to_body(proto::GridProto);
        return;
    }

    prefs::apply_saved_theme();
    mount_to_body(App);
}
