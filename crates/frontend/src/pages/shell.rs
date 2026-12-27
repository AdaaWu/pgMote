//! 登入後的外框：左側功能列、頂列與頁面切換

use crate::i18n::t;
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{AuthSource, AuthState, Permission};

use crate::{
    ai::{Ai, AiSettingsDialog},
    api,
    ctx::{can, ctx, navigate},
    icons::Icon,
    pages::{
        audit::AuditView,
        auth::{PasswordDialog, logout},
        backups::BackupsView,
        batch::BatchView,
        cloud::CloudView,
        compare::CompareView,
        debugger::{DebuggerView, Debugs},
        erd::ErdView,
        files::FilesView,
        jobs::JobsView,
        mfa::MfaDialog,
        server::ServerView,
        terminal::TerminalView,
        users::{UsersView, role_label},
    },
    prefs::{Prefs, PrefsDialog, load_flag, save_flag},
    tour::{Tour, TourOverlay},
    ui::Brand,
    workspace::{Palette, Workspace, Ws},
};

/// 一個功能頁：路徑、圖示、名稱、需要的權限
type Page = (&'static str, &'static str, &'static str, Option<Permission>);

/// 功能列的分組：組名與組內各頁
const PAGES: &[(&str, &[Page])] = &[
    ("資料", &[("/", "workspace", "工作區", None)]),
    ("設計", &[("/erd", "erd", "關聯圖", None), ("/compare", "compare", "結構比對", None)]),
    (
        "開發",
        &[
            ("/terminal", "terminal", "終端機", Some(Permission::Terminal)),
            ("/debugger", "debugger", "除錯器", Some(Permission::Debugger)),
        ],
    ),
    (
        "維運",
        &[
            ("/server", "server", "伺服器", None),
            ("/backups", "backup", "備份還原", Some(Permission::Backup)),
            ("/files", "files", "我的檔案", Some(Permission::Files)),
            ("/batch", "batch", "批次", None),
            ("/cloud", "cloud", "雲端", Some(Permission::Cloud)),
            ("/jobs", "jobs", "背景程序", None),
            ("/audit", "audit", "稽核紀錄", Some(Permission::AuditView)),
            ("/users", "users", "帳號與角色", Some(Permission::UsersManage)),
        ],
    ),
];

/// 目前帳號看得到的頁，整組都看不到就不列那一組
pub fn pages() -> Vec<(&'static str, Vec<Page>)> {
    let allowed = |page: &&Page| page.3.is_none_or(can);
    let groups = PAGES.iter().map(|(group, pages)| (*group, pages.iter().filter(allowed).copied().collect::<Vec<_>>()));
    groups.filter(|(_, pages)| !pages.is_empty()).collect()
}

/// 這個路徑是目前帳號能看的頁
pub fn page_allowed(path: &str) -> bool {
    pages().iter().any(|(_, pages)| pages.iter().any(|page| page.0 == path))
}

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
            {pages()
                .into_iter()
                .map(|(group, pages)| {
                    view! {
                        <p class="rail-group">{t(group)}</p>
                        {pages
                            .into_iter()
                            .map(|(path, icon, label, _)| {
                                let here = move || route.get() == path;
                                view! {
                                    <button
                                        class="rail-btn"
                                        class:active=here
                                        aria-current=move || here().then_some("page")
                                        title=move || (!open.get()).then(|| t(label))
                                        on:click=move |_| navigate(path)
                                    >
                                        <Icon name=icon />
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
fn AccountMenu(changing_password: RwSignal<bool>, mfa: RwSignal<bool>) -> impl IntoView {
    let ai = expect_context::<Ai>();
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
    let show = move |dialog: RwSignal<bool>| {
        open.set(false);
        dialog.set(true);
    };
    let user = ctx().user;
    // 外部帳號的密碼與驗證由公司的登入服務管
    let source = user.with_untracked(|user| user.as_ref().map_or(AuthSource::Local, |user| user.source));
    let name = move || user.with(|user| user.as_ref().map(|user| user.display_name.clone()).unwrap_or_default());
    let who = move || {
        user.with(|user| user.as_ref().map(|user| format!("{} · {}", user.username, role_label(&user.role_name))))
    };
    view! {
        <div class="menu-anchor" on:mousedown=|event| event.stop_propagation()>
            <button
                class="top-btn labeled account"
                data-tour="topbar-prefs"
                title=t("你的帳號與設定")
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|value| *value = !*value)
            >
                <Icon name="role" />
                <span class="account-name">{name}</span>
            </button>
            <Show when=move || open.get()>
                <div class="menu" role="menu">
                    <p class="menu-head">
                        <strong>{name}</strong>
                        <span class="muted">{who}</span>
                    </p>
                    <hr />
                    <button class="menu-item" role="menuitem" on:click=move |_| show(prefs.dialog)>
                        <Icon name="settings" />
                        {t("偏好設定")}
                    </button>
                    {(source == AuthSource::Local)
                        .then(|| {
                            view! {
                                <button class="menu-item" role="menuitem" on:click=move |_| show(changing_password)>
                                    <Icon name="key" />
                                    {t("變更密碼")}
                                </button>
                            }
                        })}
                    {source
                        .asks_password()
                        .then(|| {
                            view! {
                                <button class="menu-item" role="menuitem" on:click=move |_| show(mfa)>
                                    <Icon name="shield" />
                                    {t("兩階段驗證")}
                                </button>
                            }
                        })}
                    {can(Permission::Ai)
                        .then(|| {
                            view! {
                                <button class="menu-item" role="menuitem" on:click=move |_| show(ai.dialog)>
                                    <Icon name="ai" />
                                    {t("AI 設定")}
                                </button>
                            }
                        })}
                    <hr />
                    <button class="menu-item" role="menuitem" on:click=move |_| logout()>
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
            if let Ok(state) = api::get::<AuthState>("/api/auth/state").await {
                ctx().signed(state);
            }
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
    let mfa = RwSignal::new(false);
    let prefs = Prefs::new();
    let ws = Ws::new();
    provide_context(prefs);
    provide_context(ws);
    provide_context(Debugs::new());
    let ai = Ai::new();
    provide_context(ai);
    report_activity();
    let tour = Tour::new();
    let on = move |path: &'static str| move || route.get() == path && page_allowed(path);

    Effect::new(move |_| {
        let path = route.get();
        if !page_allowed(&path) {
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
                    <AccountMenu changing_password=changing_password mfa=mfa />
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
                    <Show when=on("/users")>
                        <div class="shell-pane">
                            <UsersView />
                        </div>
                    </Show>
                    <Show when=on("/batch")>
                        <div class="shell-pane">
                            <BatchView />
                        </div>
                    </Show>
                    <Show when=on("/cloud")>
                        <div class="shell-pane">
                            <CloudView />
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
                    <Show when=on("/files")>
                        <div class="shell-pane">
                            <FilesView />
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
            <Show when=move || mfa.get()>
                <MfaDialog on_close=move |_| mfa.set(false) />
            </Show>
            <Show when=move || ai.dialog.get()>
                <AiSettingsDialog />
            </Show>
        </div>
    }
}
