// 錯誤型別與後端共用、畫面狀態的列舉都不在熱路徑上，不另外裝箱
#![allow(clippy::result_large_err, clippy::large_enum_variant)]

mod ai;
mod api;
mod ctx;
mod diagram;
mod edb;
mod editor;
mod files;
mod geometry;
mod grid;
mod guide;
mod i18n;
mod icons;
mod pages;
mod prefs;
mod tour;
mod proto;
mod qr;
mod ui;
mod workspace;

use crate::i18n::t;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{AuthStage, AuthState};

use crate::pages::{
    auth::{FirstPassword, Login, Setup},
    mfa::{MfaLoginPage, MfaSetup},
    shell::Shell,
};

/// 語系檔下載完才開始畫，避免文字先閃一次原文
#[component]
fn App() -> impl IntoView {
    let ready = RwSignal::new(false);
    spawn_local(async move {
        i18n::load(&i18n::saved()).await;
        ready.set(true);
    });
    view! {
        <Show when=move || ready.get()>
            <Main />
        </Show>
    }
}

#[component]
fn Main() -> impl IntoView {
    let ctx = ctx::init();
    let boot_error = RwSignal::new(None::<String>);

    spawn_local(async move {
        match api::get::<AuthState>("/api/auth/state").await {
            Ok(state) => ctx.signed(state),
            Err(e) => boot_error.set(Some(e.message)),
        }
    });

    // 管理員設的密碼只能用來換成自己的，換好才進得去
    let must_change = Memo::new(move |_| ctx.user.with(|user| user.as_ref().is_some_and(|user| user.must_change_password)));
    let must_set_mfa = Memo::new(move |_| ctx.user.with(|user| user.as_ref().is_some_and(|user| user.mfa_setup_required)));
    move || match ctx.stage.get() {
        None => view! {
            <main class="auth-page">
                <p class="muted">{move || boot_error.get().unwrap_or_else(|| t("連線中…").into())}</p>
            </main>
        }
        .into_any(),
        Some(AuthStage::SetupRequired) => view! { <Setup /> }.into_any(),
        Some(AuthStage::LoginRequired) => view! { <Login /> }.into_any(),
        Some(AuthStage::MfaRequired) => view! { <MfaLoginPage /> }.into_any(),
        Some(AuthStage::Authenticated) if must_change.get() => view! { <FirstPassword /> }.into_any(),
        Some(AuthStage::Authenticated) if must_set_mfa.get() => view! { <MfaSetup /> }.into_any(),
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
