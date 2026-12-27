//! 工作區：連線側欄與主區

mod chart_view;
mod geometry_view;
mod conn_dialog;
mod conn_list;
mod create_view;
mod data_view;
mod flow;
mod hba_view;
pub mod layout;
mod library;
mod object_view;
mod ops_view;
mod overview;
mod palette;
mod plan_view;
mod share_dialog;
mod shown;
mod sidebar;
mod sql_tab;
mod stats_view;
mod structure_view;
pub mod ssh_section;
mod transfer_view;
mod tree;
mod wizard;

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ConnectionInfo, GroupInfo, Items, LinkInfo, OpenTabRequest, Permission, TabInfo};
use serde::{Deserialize, Serialize};

use crate::{api, ctx::can, icons::{Icon, KindIcon}, ui::ErrorBox};

pub use conn_dialog::place;
pub use conn_list::mark;
pub use object_view::kind_label;
pub use palette::Palette;

/// 物件瀏覽器中的一個物件
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectRef {
    pub link_id: String,
    pub link_name: String,
    pub db: String,
    pub kind: String,
    pub oid: u32,
    pub name: String,
}

/// SQL 分頁對應的伺服器端分頁
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SqlRef {
    pub tab_id: String,
    pub link_id: String,
    pub link_name: String,
    pub database: String,
    pub autocommit: bool,
    pub tx: String,
    /// 開啟時帶入編輯器的文字；之後的內容另外記
    #[serde(skip)]
    pub initial_sql: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum TabKind {
    Object(ObjectRef),
    Sql(SqlRef),
    Hba { link_id: String, link_name: String, database: String },
    Wizard { link_id: String, link_name: String, database: String },
    Create { link_id: String, link_name: String, database: String },
}

impl TabKind {
    fn link_id(&self) -> &str {
        match self {
            Self::Object(object) => &object.link_id,
            Self::Sql(sql) => &sql.link_id,
            Self::Hba { link_id, .. } | Self::Wizard { link_id, .. } | Self::Create { link_id, .. } => link_id,
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Object(object) => object.name.clone(),
            Self::Sql(sql) => format!("{} @ {}", sql.database, sql.link_name),
            Self::Hba { link_name, .. } => tf("存取規則 @ {0}", &[link_name]),
            Self::Wizard { link_name, .. } => tf("新增使用者 @ {0}", &[link_name]),
            Self::Create { database, .. } => tf("建立物件 @ {0}", &[database]),
        }
    }

    /// 圖示名稱，物件用它的種類
    fn icon(&self) -> String {
        match self {
            Self::Object(object) => object.kind.clone(),
            Self::Sql(_) => "sql".into(),
            Self::Hba { .. } => "rules".into(),
            Self::Wizard { .. } => "user_add".into(),
            Self::Create { .. } => "create".into(),
        }
    }

    /// 這個分頁所在的連線與資料庫
    fn location(&self) -> (&str, &str) {
        match self {
            Self::Object(object) => (&object.link_id, &object.db),
            Self::Sql(sql) => (&sql.link_id, &sql.database),
            Self::Hba { link_id, database, .. }
            | Self::Wizard { link_id, database, .. }
            | Self::Create { link_id, database, .. } => (link_id, database),
        }
    }
}

/// 主區的一個分頁
#[derive(Clone, PartialEq)]
pub struct Tab {
    pub id: u32,
    pub title: String,
    pub kind: TabKind,
}

/// 主區請側欄做的事
#[derive(Clone, Copy, PartialEq)]
pub enum SideRequest {
    Open(i64),
    New,
    Temp,
}

/// 工作區共用的資料
#[derive(Clone, Copy)]
pub struct Ws {
    pub connections: RwSignal<Vec<ConnectionInfo>>,
    pub groups: RwSignal<Vec<GroupInfo>>,
    pub links: RwSignal<Vec<LinkInfo>>,
    pub error: RwSignal<Option<ApiError>>,
    /// 開不了 SQL 分頁的原因，顯示在分頁列下方
    refused: RwSignal<Option<ApiError>>,
    pub tabs: RwSignal<Vec<Tab>>,
    /// None 表示總覽
    pub active: RwSignal<Option<u32>>,
    /// 快捷鍵送給某個分頁的指令
    pub command: RwSignal<Option<(u32, &'static str)>>,
    pub palette: RwSignal<bool>,
    /// 側欄最近展開的連線與資料庫
    pub tree_db: RwSignal<Option<(String, String)>>,
    /// 剛變動過物件的連線，後面是遞增的序號
    pub changed: RwSignal<(String, u32)>,
    /// 連線側欄是否展開
    pub sidebar: RwSignal<bool>,
    pub request: RwSignal<Option<SideRequest>>,
    /// 草稿區，所有 SQL 分頁共用
    pub scratch: RwSignal<String>,
    /// 上次的分頁已經接回，之後的變動才寫回瀏覽器
    restored: RwSignal<bool>,
    next_tab: StoredValue<u32>,
}

impl Ws {
    pub fn new() -> Self {
        Self {
            connections: RwSignal::new(Vec::new()),
            groups: RwSignal::new(Vec::new()),
            links: RwSignal::new(Vec::new()),
            error: RwSignal::new(None),
            refused: RwSignal::new(None),
            tabs: RwSignal::new(Vec::new()),
            active: RwSignal::new(None),
            command: RwSignal::new(None),
            palette: RwSignal::new(false),
            tree_db: RwSignal::new(None),
            changed: RwSignal::new((String::new(), 0)),
            sidebar: RwSignal::new(true),
            request: RwSignal::new(None),
            scratch: RwSignal::new(layout::scratch()),
            restored: RwSignal::new(false),
            next_tab: StoredValue::new(1),
        }
    }

    /// 物件有變動，請物件樹更新
    pub fn touch(self, link_id: &str) {
        if self.changed.try_get_untracked().is_some() {
            self.changed.update(|(id, serial)| {
                *id = link_id.to_owned();
                *serial += 1;
            });
        }
    }

    pub fn reload_connections(self) {
        spawn_local(async move {
            match api::get::<Items<ConnectionInfo>>("/api/connections").await {
                Ok(list) => self.connections.set(list.items),
                Err(e) => self.error.set(Some(e)),
            }
        });
    }

    /// 分組跟著連線管理的權限，沒有權限的帳號不會有分組
    pub fn reload_groups(self) {
        if !can(Permission::ConnectionsManage) {
            return;
        }
        spawn_local(async move {
            match api::get::<Items<GroupInfo>>("/api/groups").await {
                Ok(list) => self.groups.set(list.items),
                Err(e) => self.error.set(Some(e)),
            }
        });
    }

    /// 分頁所在連線的顏色樣式
    fn tab_mark(self, id: u32) -> String {
        let link = self.tabs.with(|tabs| tabs.iter().find(|tab| tab.id == id).map(|tab| tab.kind.link_id().to_owned()));
        let connection = self.links.with(|links| links.iter().find(|known| Some(&known.id) == link.as_ref())?.connection_id);
        let color = self.connections.with(|list| list.iter().find(|c| Some(c.id) == connection)?.meta.color.clone());
        mark(color.as_deref())
    }

    pub fn reload_links(self) {
        spawn_local(async move {
            match api::get::<Items<LinkInfo>>("/api/links").await {
                Ok(list) => {
                    // 連線關閉後，屬於它的分頁一併關閉
                    let alive = list.items.iter().map(|link| link.id.clone()).collect::<Vec<_>>();
                    self.tabs.update(|tabs| tabs.retain(|tab| alive.iter().any(|id| id == tab.kind.link_id())));
                    self.fix_active();
                    self.links.set(list.items);
                }
                Err(e) => self.error.set(Some(e)),
            }
        });
    }
}

impl Ws {
    fn fix_active(self) {
        // 登出後才收到回應時狀態已經不在
        let (Some(tabs), Some(current)) = (self.tabs.try_get_untracked(), self.active.try_get_untracked()) else { return };
        // 沒有選中的分頁代表正在看總覽
        if current.is_some() && !tabs.iter().any(|tab| Some(tab.id) == current) {
            self.active.set(tabs.last().map(|tab| tab.id));
        }
    }

    /// 選單預設的資料庫：側欄最近看的，沒有就用連線設定的
    pub fn preferred_db(self, link_id: &str) -> Option<String> {
        let seen = self.tree_db.try_get_untracked().flatten().filter(|(id, _)| id == link_id).map(|(_, db)| db);
        seen.or_else(|| self.links.try_with_untracked(|links| links.iter().find(|link| link.id == link_id).map(|link| link.database.clone())).flatten())
    }

    /// 選單預設的連線：側欄最近看的，沒有就用第一條
    pub fn preferred_link(self, links: &[LinkInfo]) -> String {
        let seen = self.tree_db.try_get_untracked().flatten().map(|(id, _)| id).filter(|id| links.iter().any(|link| link.id == *id));
        seen.or_else(|| links.first().map(|link| link.id.clone())).unwrap_or_default()
    }

    /// 切到總覽並顯示這條連線的預設資料庫
    pub fn show_overview(self, link: &LinkInfo) {
        self.tree_db.set(Some((link.id.clone(), link.database.clone())));
        self.active.set(None);
    }

    /// 開新分頁，回傳它的編號
    fn open_tab(self, kind: TabKind) -> u32 {
        let Some(id) = self.next_tab.try_get_value() else { return 0 };
        let title = kind.title();
        self.next_tab.set_value(id + 1);
        self.tabs.update(|tabs| tabs.push(Tab { id, title, kind }));
        self.active.set(Some(id));
        id
    }

    /// 開啟連線的存取規則分頁；已經開著就切過去
    pub fn open_hba(self, link: &LinkInfo) {
        let kind =
            TabKind::Hba { link_id: link.id.clone(), link_name: link.name.clone(), database: link.database.clone() };
        self.open_unique(kind);
    }

    /// 開啟連線的使用者與網段精靈；已經開著就切過去
    pub fn open_wizard(self, link: &LinkInfo) {
        let kind =
            TabKind::Wizard { link_id: link.id.clone(), link_name: link.name.clone(), database: link.database.clone() };
        self.open_unique(kind);
    }

    /// 開啟建立精靈；同一個資料庫已經開著就切過去
    pub fn open_create(self, link: &LinkInfo, database: String) {
        self.open_unique(TabKind::Create { link_id: link.id.clone(), link_name: link.name.clone(), database });
    }

    fn open_unique(self, kind: TabKind) {
        let existing = self.tabs.with_untracked(|tabs| tabs.iter().find(|tab| tab.kind == kind).map(|tab| tab.id));
        match existing {
            Some(id) => self.active.set(Some(id)),
            None => {
                self.open_tab(kind);
            }
        }
    }

    /// 開啟物件的定義分頁；已經開著就切過去
    pub fn open_object(self, object: ObjectRef) {
        self.open_unique(TabKind::Object(object));
    }

    fn sql_tab(self, info: TabInfo, link_name: String, initial_sql: String) -> u32 {
        self.open_tab(
            TabKind::Sql(SqlRef {
                tab_id: info.id,
                link_id: info.link_id,
                link_name,
                database: info.database,
                autocommit: info.autocommit,
                tx: info.tx,
                initial_sql,
            }),
        )
    }

    /// SQL 分頁換到另一條連線或資料庫，或交易設定改變
    pub fn update_sql(self, id: u32, sql: &SqlRef) {
        self.tabs.update(|tabs| {
            if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                tab.kind = TabKind::Sql(SqlRef { initial_sql: String::new(), ..sql.clone() });
                tab.title = tab.kind.title();
            }
        });
    }

    /// 在指定連線與資料庫開一個 SQL 分頁
    pub fn open_sql(self, link: LinkInfo, database: String) {
        self.open_sql_text(link, database, String::new());
    }

    /// 在指定連線與資料庫開 SQL 分頁並帶入文字，不執行
    pub fn open_sql_with(self, link_id: &str, database: String, text: String) {
        if let Some(link) = self.links.get_untracked().into_iter().find(|link| link.id == link_id) {
            self.open_sql_text(link, database, text);
        }
    }

    fn open_sql_text(self, link: LinkInfo, database: String, text: String) {
        spawn_local(async move {
            let url = format!("/api/links/{}/tabs", api::enc(&link.id));
            match api::post::<_, TabInfo>(&url, &OpenTabRequest { database }).await {
                Ok(info) => {
                    self.refused.set(None);
                    self.sql_tab(info, link.name, text);
                }
                Err(e) => self.refused.set(Some(e)),
            }
        });
    }

    /// 依目前分頁的位置開 SQL 分頁；沒有分頁時用第一條連線的預設資料庫
    pub fn open_sql_here(self) {
        let active = self.active.get_untracked();
        let here = self.tabs.with_untracked(|tabs| {
            tabs.iter().find(|tab| Some(tab.id) == active).map(|tab| {
                let (link, db) = tab.kind.location();
                (link.to_owned(), db.to_owned())
            })
        });
        let links = self.links.get_untracked();
        let target = match here {
            Some((link_id, db)) => links.into_iter().find(|link| link.id == link_id).map(|link| (link, db)),
            None => links.into_iter().next().map(|link| {
                let db = link.database.clone();
                (link, db)
            }),
        };
        if let Some((link, db)) = target {
            self.open_sql(link, db);
        }
    }

    /// 重新整理頁面後照原本的順序接回分頁
    fn restore(self) {
        spawn_local(async move {
            let (Ok(links), Ok(tabs)) =
                (api::get::<Items<LinkInfo>>("/api/links").await, api::get::<Items<TabInfo>>("/api/tabs").await)
            else {
                return;
            };
            let saved = layout::load();
            let known = saved.is_some();
            let saved = saved.unwrap_or_default();
            let mut waiting = tabs.items;
            let mut active = None;
            for (index, kind) in saved.tabs.into_iter().enumerate() {
                let Some(link) = links.items.iter().find(|link| link.id == kind.link_id()) else { continue };
                let id = match kind {
                    TabKind::Sql(sql) => {
                        let info = match waiting.iter().position(|info| info.id == sql.tab_id) {
                            Some(at) => waiting.remove(at),
                            // 伺服器端的分頁已經收掉，開一個新的接著用
                            None => {
                                let url = format!("/api/links/{}/tabs", api::enc(&link.id));
                                let Ok(info) = api::post::<_, TabInfo>(&url, &OpenTabRequest { database: sql.database }).await
                                else {
                                    continue;
                                };
                                layout::move_draft(&sql.tab_id, &info.id);
                                info
                            }
                        };
                        self.sql_tab(info, link.name.clone(), String::new())
                    }
                    kind => self.open_tab(kind),
                };
                if saved.active == Some(index) {
                    active = Some(id);
                }
            }
            for info in waiting {
                if let Some(link) = links.items.iter().find(|link| link.id == info.link_id) {
                    self.sql_tab(info, link.name.clone(), String::new());
                }
            }
            if self.restored.try_get_untracked().is_none() {
                return;
            }
            if known {
                self.active.set(active);
            }
            self.restored.set(true);
        });
    }

    fn switch_tab(self, step: isize) {
        let tabs = self.tabs.get_untracked();
        if tabs.is_empty() {
            return;
        }
        let current = tabs.iter().position(|tab| Some(tab.id) == self.active.get_untracked()).unwrap_or(0);
        let next = (current as isize + step).rem_euclid(tabs.len() as isize) as usize;
        self.active.set(Some(tabs[next].id));
    }

    /// 關閉所有分頁，等伺服器端的也收掉
    pub async fn close_all(self) {
        for tab in self.tabs.get_untracked() {
            if let TabKind::Sql(sql) = tab.kind {
                let _ = api::delete::<serde_json::Value>(&format!("/api/tabs/{}", api::enc(&sql.tab_id))).await;
            }
        }
        self.restored.set(false);
        self.tabs.set(Vec::new());
        self.active.set(None);
    }

    pub fn close_tab(self, id: u32) {
        let index = self.tabs.with_untracked(|tabs| tabs.iter().position(|tab| tab.id == id));
        let Some(index) = index else { return };
        if let Some(TabKind::Sql(sql)) = self.tabs.with_untracked(|tabs| tabs.get(index).map(|tab| tab.kind.clone())) {
            spawn_local(async move {
                let _ = api::delete::<serde_json::Value>(&format!("/api/tabs/{}", api::enc(&sql.tab_id))).await;
                layout::drop_draft(&sql.tab_id);
            });
        }
        self.refused.set(None);
        self.tabs.update(|tabs| {
            tabs.remove(index);
        });
        if self.active.get_untracked() == Some(id) {
            let tabs = self.tabs.get_untracked();
            self.active.set(tabs.get(index).or(tabs.last()).map(|tab| tab.id));
        }
    }
}

#[component]
fn TabBar() -> impl IntoView {
    let ws = expect_context::<Ws>();
    view! {
        <div class="tabbar" role="tablist">
            <button
                class="tab"
                role="tab"
                data-tour="tab-overview"
                class:active=move || ws.active.get().is_none()
                on:click=move |_| ws.active.set(None)
            >
                <Icon name="overview" />
                <span class="tab-title">{t("總覽")}</span>
            </button>
            <For each=move || ws.tabs.get() key=|tab| tab.id let:tab>
                {
                    let id = tab.id;
                    let icon = tab.kind.icon();
                    view! {
                        <div
                            class=move || {
                                let active = if ws.active.get() == Some(id) { " active" } else { "" };
                                format!("tab{active}{}", ws.tab_mark(id))
                            }
                            role="tab"
                            on:click=move |_| ws.active.set(Some(id))
                            on:auxclick=move |_| ws.close_tab(id)
                        >
                            <KindIcon kind=icon />
                            <span class="tab-title">
                                {move || ws.tabs.with(|tabs| tabs.iter().find(|tab| tab.id == id).map(|tab| tab.title.clone()))}
                            </span>
                            <button
                                class="icon-btn"
                                aria-label=t("關閉分頁")
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    ws.close_tab(id);
                                }
                            >
                                <Icon name="close" />
                            </button>
                        </div>
                    }
                }
            </For>
        </div>
    }
}

#[component]
pub fn Workspace() -> impl IntoView {
    let ws = expect_context::<Ws>();
    ws.reload_groups();
    ws.reload_connections();
    ws.reload_links();
    ws.restore();
    Effect::new(move |_| {
        let (tabs, active) = (ws.tabs.get(), ws.active.get());
        if ws.restored.get() {
            let active = tabs.iter().position(|tab| Some(tab.id) == active);
            layout::save(&layout::Layout { tabs: tabs.into_iter().map(|tab| tab.kind).collect(), active });
        }
    });
    Effect::new(move |_| ws.scratch.with(|text| layout::save_scratch(text)));

    // 分頁快捷鍵；macOS 用 Cmd 取代 Ctrl
    let keys = window_event_listener(ev::keydown, move |event| {
        if !(event.ctrl_key() || event.meta_key()) {
            return;
        }
        let code = event.code();
        let active_sql = || {
            let active = ws.active.get_untracked();
            ws.tabs.with_untracked(|tabs| {
                tabs.iter().find(|tab| Some(tab.id) == active && matches!(tab.kind, TabKind::Sql(_))).map(|tab| tab.id)
            })
        };
        let handled = match (event.alt_key(), event.shift_key(), code.as_str()) {
            (false, false, "KeyK") => {
                ws.palette.update(|open| *open = !*open);
                true
            }
            (true, false, "KeyT") => {
                ws.open_sql_here();
                true
            }
            (true, false, "KeyW") => {
                if let Some(id) = ws.active.get_untracked() {
                    ws.close_tab(id);
                }
                true
            }
            (true, false, "ArrowLeft") => {
                ws.switch_tab(-1);
                true
            }
            (true, false, "ArrowRight") => {
                ws.switch_tab(1);
                true
            }
            (false, false, "KeyO" | "KeyS") => match active_sql() {
                Some(id) => {
                    ws.command.set(Some((id, if code == "KeyO" { "open" } else { "save" })));
                    true
                }
                None => false,
            },
            _ => false,
        };
        if handled {
            event.prevent_default();
        }
    });
    on_cleanup(move || keys.remove());

    view! {
        <div class="workspace">
            <sidebar::Sidebar />
            <main class="main-area">
                <TabBar />
                <Show when=move || ws.refused.with(Option::is_some)>
                    <div class="tab-refused">
                        <ErrorBox error=ws.refused />
                        <button class="icon-btn" aria-label=t("關閉") on:click=move |_| ws.refused.set(None)>
                            <Icon name="close" />
                        </button>
                    </div>
                </Show>
                <div class="tab-panes">
                    <div class="tab-pane" class:hidden=move || ws.active.get().is_some()>
                        <overview::Overview />
                    </div>
                    <For each=move || ws.tabs.get() key=|tab| tab.id let:tab>
                        {
                            let id = tab.id;
                            view! {
                                <div class="tab-pane" class:hidden=move || ws.active.get() != Some(id)>
                                    {match tab.kind.clone() {
                                        TabKind::Object(object) => view! { <object_view::ObjectView object=object /> }.into_any(),
                                        TabKind::Sql(sql) => view! { <sql_tab::SqlTab sql=sql ui_id=id /> }.into_any(),
                                        TabKind::Hba { link_id, link_name, .. } => {
                                            view! { <hba_view::HbaView link_id=link_id link_name=link_name /> }.into_any()
                                        }
                                        TabKind::Wizard { link_id, link_name, database } => {
                                            view! { <wizard::WizardView link_id=link_id link_name=link_name database=database /> }
                                                .into_any()
                                        }
                                        TabKind::Create { link_id, link_name, database } => {
                                            view! { <create_view::CreateView link_id=link_id link_name=link_name database=database /> }
                                                .into_any()
                                        }
                                    }}
                                </div>
                            }
                        }
                    </For>
                </div>
            </main>
        </div>
    }
}
