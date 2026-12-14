//! 登入後的外框：頂列與頁面切換

use leptos::prelude::*;

use crate::{
    ctx::{ctx, navigate},
    pages::{
        audit::AuditView,
        auth::{PasswordDialog, logout},
        backups::BackupsView,
        compare::CompareView,
        debugger::{DebuggerView, Debugs},
        erd::ErdView,
        jobs::JobsView,
        server::ServerView,
        terminal::TerminalView,
    },
    prefs::{Prefs, PrefsDialog},
    tour::{Tour, TourOverlay},
    ui::Brand,
    workspace::{Workspace, Ws},
};

#[component]
pub fn Shell() -> impl IntoView {
    let route = ctx().route;
    let changing_password = RwSignal::new(false);
    let prefs = Prefs::new();
    provide_context(prefs);
    provide_context(Ws::new());
    provide_context(Debugs::new());
    let tour = Tour::new();
    let on_audit = move || route.get() == "/audit";
    let on_jobs = move || route.get() == "/jobs";
    let on_backups = move || route.get() == "/backups";
    let on_server = move || route.get() == "/server";
    let on_erd = move || route.get() == "/erd";
    let on_compare = move || route.get() == "/compare";
    let on_terminal = move || route.get() == "/terminal";
    let on_debugger = move || route.get() == "/debugger";

    Effect::new(move |_| {
        let path = route.get();
        if path != "/" && path != "/audit" && path != "/jobs" && path != "/backups" && path != "/server" && path != "/erd" && path != "/compare" && path != "/terminal" && path != "/debugger" {
            navigate("/");
        }
    });

    view! {
        <div class="shell">
            <header class="topbar">
                <Brand />
                <nav data-tour="topbar-nav">
                    <button class="nav-btn" class:active=move || !on_audit() && !on_jobs() && !on_backups() && !on_server() && !on_erd() && !on_compare() && !on_terminal() && !on_debugger() on:click=move |_| navigate("/")>
                        "工作區"
                    </button>
                    <button class="nav-btn" class:active=on_audit on:click=move |_| navigate("/audit")>
                        "稽核紀錄"
                    </button>
                    <button class="nav-btn" class:active=on_jobs on:click=move |_| navigate("/jobs")>
                        "背景程序"
                    </button>
                    <button class="nav-btn" class:active=on_backups on:click=move |_| navigate("/backups")>
                        "備份還原"
                    </button>
                    <button class="nav-btn" class:active=on_server on:click=move |_| navigate("/server")>
                        "伺服器"
                    </button>
                    <button class="nav-btn" class:active=on_erd on:click=move |_| navigate("/erd")>
                        "ERD"
                    </button>
                    <button class="nav-btn" class:active=on_compare on:click=move |_| navigate("/compare")>
                        "結構比對"
                    </button>
                    <button class="nav-btn" class:active=on_terminal on:click=move |_| navigate("/terminal")>
                        "終端機"
                    </button>
                    <button class="nav-btn" class:active=on_debugger on:click=move |_| navigate("/debugger")>
                        "除錯器"
                    </button>
                </nav>
                <div class="topbar-end">
                    <button class="btn ghost" title="完整導覽與各章教學" data-tour="topbar-tour" on:click=move |_| tour.open_catalog()>
                        "新手教學"
                    </button>
                    <button class="btn ghost" title="主題與查詢列數上限" data-tour="topbar-prefs" on:click=move |_| prefs.dialog.set(true)>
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
            <TourOverlay tour=tour />
            <div class="shell-body">
                <div class="shell-pane" class:hidden=move || on_audit() || on_jobs() || on_backups() || on_server() || on_erd() || on_compare() || on_terminal() || on_debugger()>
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
                <Show when=on_backups>
                    <div class="shell-pane">
                        <BackupsView />
                    </div>
                </Show>
                <Show when=on_erd>
                    <div class="shell-pane">
                        <ErdView />
                    </div>
                </Show>
                <Show when=on_compare>
                    <div class="shell-pane">
                        <CompareView />
                    </div>
                </Show>
                <Show when=on_terminal>
                    <div class="shell-pane">
                        <TerminalView />
                    </div>
                </Show>
                <Show when=on_debugger>
                    <div class="shell-pane">
                        <DebuggerView />
                    </div>
                </Show>
                <Show when=on_server>
                    <div class="shell-pane">
                        <ServerView />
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
