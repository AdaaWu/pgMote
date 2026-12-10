//! 登入後的外框：頂列與頁面切換

use leptos::prelude::*;

use crate::{
    ctx::{ctx, navigate},
    pages::{
        audit::AuditView,
        auth::{PasswordDialog, logout},
        jobs::JobsView,
    },
    prefs::{Prefs, PrefsDialog},
    ui::Brand,
    workspace::Workspace,
};

#[component]
pub fn Shell() -> impl IntoView {
    let route = ctx().route;
    let changing_password = RwSignal::new(false);
    let prefs = Prefs::new();
    provide_context(prefs);
    let on_audit = move || route.get() == "/audit";
    let on_jobs = move || route.get() == "/jobs";

    Effect::new(move |_| {
        let path = route.get();
        if path != "/" && path != "/audit" && path != "/jobs" {
            navigate("/");
        }
    });

    view! {
        <div class="shell">
            <header class="topbar">
                <Brand />
                <nav>
                    <button class="nav-btn" class:active=move || !on_audit() && !on_jobs() on:click=move |_| navigate("/")>
                        "工作區"
                    </button>
                    <button class="nav-btn" class:active=on_audit on:click=move |_| navigate("/audit")>
                        "稽核紀錄"
                    </button>
                    <button class="nav-btn" class:active=on_jobs on:click=move |_| navigate("/jobs")>
                        "背景程序"
                    </button>
                </nav>
                <div class="topbar-end">
                    <button class="btn ghost" title="主題與查詢列數上限" on:click=move |_| prefs.dialog.set(true)>
                        "偏好設定"
                    </button>
                    <button class="btn ghost" on:click=move |_| changing_password.set(true)>
                        "變更密碼"
                    </button>
                    <button class="btn ghost" on:click=move |_| logout()>
                        "登出"
                    </button>
                </div>
            </header>
            <div class="shell-body">
                <div class="shell-pane" class:hidden=move || on_audit() || on_jobs()>
                    <Workspace />
                </div>
                <Show when=on_audit>
                    <div class="shell-pane">
                        <AuditView />
                    </div>
                </Show>
                <Show when=on_jobs>
                    <div class="shell-pane">
                        <JobsView />
                    </div>
                </Show>
            </div>
            <Show when=move || prefs.dialog.get()>
                <PrefsDialog />
            </Show>
            <Show when=move || changing_password.get()>
                <PasswordDialog on_close=move |_| changing_password.set(false) />
            </Show>
        </div>
    }
}
