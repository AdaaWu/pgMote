//! 登入後的外框：頂列與頁面切換

use leptos::prelude::*;

use crate::{
    ctx::{ctx, navigate},
    pages::{
        audit::AuditView,
        auth::{PasswordDialog, logout},
    },
};

#[component]
pub fn Shell() -> impl IntoView {
    let route = ctx().route;
    let changing_password = RwSignal::new(false);
    let on_audit = move || route.get() == "/audit";

    Effect::new(move |_| {
        let path = route.get();
        if path != "/" && path != "/audit" {
            navigate("/");
        }
    });

    view! {
        <div class="shell">
            <header class="topbar">
                <p class="brand">"pg" <span>"Mote"</span></p>
                <nav>
                    <button class="nav-btn" class:active=move || !on_audit() on:click=move |_| navigate("/")>
                        "工作區"
                    </button>
                    <button class="nav-btn" class:active=on_audit on:click=move |_| navigate("/audit")>
                        "稽核紀錄"
                    </button>
                </nav>
                <div class="topbar-end">
                    <button class="btn ghost" on:click=move |_| changing_password.set(true)>
                        "變更密碼"
                    </button>
                    <button class="btn ghost" on:click=move |_| logout()>
                        "登出"
                    </button>
                </div>
            </header>
            <div class="shell-body">
                <div class="shell-pane" class:hidden=on_audit>
                    <section class="page">
                        <h1>"工作區"</h1>
                        <p class="muted">"連線管理、物件瀏覽器與 SQL 工作區會出現在這裡。"</p>
                    </section>
                </div>
                <Show when=on_audit>
                    <div class="shell-pane">
                        <AuditView />
                    </div>
                </Show>
            </div>
            <Show when=move || changing_password.get()>
                <PasswordDialog on_close=move |_| changing_password.set(false) />
            </Show>
        </div>
    }
}
