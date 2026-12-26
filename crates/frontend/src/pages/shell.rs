//! 登入後的外框：左側功能列、頂列與頁面切換

use crate::i18n::t;
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::AuthState;

use crate::{
    api,
    ctx::{ctx, navigate},
    icons::Icon,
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
    prefs::{Prefs, PrefsDialog, load_flag, save_flag},
    tour::{Tour, TourOverlay},
    ui::Brand,
    workspace::{Palette, Workspace, Ws},
};

/// 一個功能頁：路徑、圖示、名稱
type Page = (&'static str, &'static str, &'static str);

/// 功能列的分組：組名與組內各頁
pub const PAGES: &[(&str, &[Page])] = &[
    ("資料", &[("/", "workspace", "工作區")]),
    ("設計", &[("/erd", "erd", "關聯圖"), ("/compare", "compare", "結構比對")]),
    ("開發", &[("/terminal", "terminal", "終端機"), ("/debugger", "debugger", "除錯器")]),
    (
        "維運",
        &[
            ("/server", "server", "伺服器"),
            ("/backups", "backup", "備份還原"),
            ("/jobs", "jobs", "背景程序"),
            ("/audit", "audit", "稽核紀錄"),
        ],
    ),
];

const RAIL_KEY: &str = "pgmote.rail";

#[component]
fn Rail() -> impl IntoView {
    let route = ctx().route;
    // 沒有記錄時，窄視窗預設只顯示圖示
    let wide = window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1280.0) >= 1280.0;
    let open = RwSignal::new(load_flag(RAIL_KEY).unwrap_or(wide));
    let toggle = move |_| {
        open.update(|value| *value = !*value);
        save_flag(RAIL_KEY, open.get_untracked());
    };
    view! {
        <nav class="rail" class:slim=move || !open.get() data-tour="topbar-nav" aria-label=t("功能頁")>
            {PAGES
                .iter()
                .map(|(group, pages)| {
                    view! {
                        <p class="rail-group">{t(group)}</p>
                        {pages
                            .iter()
                            .map(|(path, icon, label)| {
                                let here = move || route.get() == *path;
                                view! {
                                    <button
                                        class="rail-btn"
                                        class:active=here
                                        aria-current=move || here().then_some("page")
                                        title=move || (!open.get()).then(|| t(label))
                                        on:click=move |_| navigate(path)
                                    >
                                        <Icon name=*icon />
                                        <span class="rail-label">{t(label)}</span>
                                    </button>
                                }
                            })
                            .collect_view()}
                    }
                })
                .collect_view()}
            <span class="spacer"></span>
            <button class="rail-btn" title=move || if open.get() { t("收合功能列") } else { t("展開功能列") } on:click=toggle>
                <Icon name=Signal::derive(move || if open.get() { "collapse" } else { "expand" }) />
                <span class="rail-label">{t("收合")}</span>
            </button>
        </nav>
    }
}

/// 主題切換鈕：依序換成淺色、深色、跟隨系統
#[component]
fn ThemeButton() -> impl IntoView {
    let prefs = expect_context::<Prefs>();
    let theme = move || prefs.current.with(|p| p.theme.clone());
    let icon = Signal::derive(move || match theme().as_str() {
        "light" => "sun",
        "dark" => "moon",
        _ => "auto",
    });
    let label = move || match theme().as_str() {
        "light" => t("主題：淺色"),
        "dark" => t("主題：深色"),
        _ => t("主題：跟隨系統"),
    };
    let next = move |_| {
        prefs.set_theme(match theme().as_str() {
            "light" => "dark",
            "dark" => "system",
            _ => "light",
        })
    };
    view! {
        <button class="top-btn" title=label aria-label=label on:click=next>
            <Icon name=icon />
        </button>
    }
}

#[component]
fn AccountMenu(changing_password: RwSignal<bool>) -> impl IntoView {
    let prefs = expect_context::<Prefs>();
    let open = RwSignal::new(false);
    let outside = window_event_listener(ev::mousedown, move |_| open.set(false));
    let escape = window_event_listener(ev::keydown, move |event| {
        if event.key() == "Escape" {
            open.set(false);
        }
    });
    on_cleanup(move || {
        outside.remove();
        escape.remove();
    });
    let pick = move |action: fn(Prefs, RwSignal<bool>)| {
        open.set(false);
        action(prefs, changing_password);
    };
    view! {
        <div class="menu-anchor" on:mousedown=|event| event.stop_propagation()>
            <button
                class="top-btn labeled"
                data-tour="topbar-prefs"
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|value| *value = !*value)
            >
                <Icon name="settings" />
                <span>{t("設定")}</span>
            </button>
            <Show when=move || open.get()>
                <div class="menu" role="menu">
                    <button class="menu-item" role="menuitem" on:click=move |_| pick(|prefs, _| prefs.dialog.set(true))>
                        <Icon name="settings" />
                        {t("偏好設定")}
                    </button>
                    <button class="menu-item" role="menuitem" on:click=move |_| pick(|_, changing| changing.set(true))>
                        <Icon name="key" />
                        {t("變更密碼")}
                    </button>
                    <hr />
                    <button class="menu-item" role="menuitem" on:click=move |_| pick(|_, _| logout())>
                        <Icon name="logout" />
                        {t("登出")}
                    </button>
                </div>
            </Show>
        </div>
    }
}

/// 打字與點擊也算活動，每分鐘最多回報一次；否則寫很久的 SQL 會被當成閒置而登出
fn report_activity() {
    let last = StoredValue::new(js_sys::Date::now());
    let active = move || {
        let now = js_sys::Date::now();
        if now - last.get_value() < 60_000.0 {
            return;
        }
        last.set_value(now);
        spawn_local(async {
            let _ = api::get::<AuthState>("/api/auth/state").await;
        });
    };
    let typed = window_event_listener(ev::keydown, move |_| active());
    let clicked = window_event_listener(ev::mousedown, move |_| active());
    on_cleanup(move || {
        typed.remove();
        clicked.remove();
    });
}

#[component]
pub fn Shell() -> impl IntoView {
    let route = ctx().route;
    let changing_password = RwSignal::new(false);
    let prefs = Prefs::new();
    let ws = Ws::new();
    provide_context(prefs);
    provide_context(ws);
    provide_context(Debugs::new());
    report_activity();
    let tour = Tour::new();
    let on = move |path: &'static str| move || route.get() == path;

    Effect::new(move |_| {
        let path = route.get();
        if !PAGES.iter().any(|(_, pages)| pages.iter().any(|(known, ..)| *known == path)) {
            navigate("/");
        }
    });

    view! {
        <div class="shell">
            <header class="topbar">
                <Brand />
                <button class="top-search" on:click=move |_| ws.palette.set(true)>
                    <Icon name="search" />
                    <span>{t("搜尋物件、分頁與指令")}</span>
                    <kbd>{if window().navigator().platform().unwrap_or_default().starts_with("Mac") { "⌘K" } else { "Ctrl+K" }}</kbd>
                </button>
                <div class="topbar-end">
                    <ThemeButton />
                    <button class="top-btn labeled" title=t("完整導覽與各章教學") data-tour="topbar-tour" on:click=move |_| tour.open_catalog()>
                        <Icon name="tour" />
                        <span>{t("教學")}</span>
                    </button>
                    <AccountMenu changing_password=changing_password />
                </div>
            </header>
            <TourOverlay tour=tour />
            <div class="shell-main">
                <Rail />
                <div class="shell-body">
                    // 工作區一直留著，切到別頁再回來時分頁內容都在
                    <div class="shell-pane" class:hidden=move || !on("/")()>
                        <Workspace />
                    </div>
                    <Show when=on("/audit")>
                        <div class="shell-pane">
                            <AuditView />
                        </div>
                    </Show>
                    <Show when=on("/jobs")>
                        <div class="shell-pane">
                            <JobsView />
                        </div>
                    </Show>
                    <Show when=on("/backups")>
                        <div class="shell-pane">
                            <BackupsView />
                        </div>
                    </Show>
                    <Show when=on("/erd")>
                        <div class="shell-pane">
                            <ErdView />
                        </div>
                    </Show>
                    <Show when=on("/compare")>
                        <div class="shell-pane">
                            <CompareView />
                        </div>
                    </Show>
                    <Show when=on("/terminal")>
                        <div class="shell-pane">
                            <TerminalView />
                        </div>
                    </Show>
                    <Show when=on("/debugger")>
                        <div class="shell-pane">
                            <DebuggerView />
                        </div>
                    </Show>
                    <Show when=on("/server")>
                        <div class="shell-pane">
                            <ServerView />
                        </div>
                    </Show>
                </div>
            </div>
            <Show when=move || ws.palette.get()>
                <Palette on_close=move |_| ws.palette.set(false) />
            </Show>
            <Show when=move || prefs.dialog.get()>
                <PrefsDialog />
            </Show>
            <Show when=move || changing_password.get()>
                <PasswordDialog on_close=move |_| changing_password.set(false) />
            </Show>
        </div>
    }
}
