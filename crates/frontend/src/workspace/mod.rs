//! 工作區：連線側欄與主區

mod conn_dialog;
mod object_view;
mod sidebar;
mod tree;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ConnectionInfo, Items, LinkInfo};

use crate::api;

/// 物件瀏覽器中的一個物件
#[derive(Clone, PartialEq)]
pub struct ObjectRef {
    pub link_id: String,
    pub link_name: String,
    pub db: String,
    pub kind: String,
    pub oid: u32,
    pub name: String,
}

#[derive(Clone, PartialEq)]
pub enum TabKind {
    Object(ObjectRef),
}

impl TabKind {
    fn link_id(&self) -> &str {
        match self {
            Self::Object(object) => &object.link_id,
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

/// 工作區共用的資料
#[derive(Clone, Copy)]
pub struct Ws {
    pub connections: RwSignal<Vec<ConnectionInfo>>,
    pub links: RwSignal<Vec<LinkInfo>>,
    pub error: RwSignal<Option<ApiError>>,
    pub tabs: RwSignal<Vec<Tab>>,
    pub active: RwSignal<Option<u32>>,
    next_tab: StoredValue<u32>,
}

impl Ws {
    fn new() -> Self {
        Self {
            connections: RwSignal::new(Vec::new()),
            links: RwSignal::new(Vec::new()),
            error: RwSignal::new(None),
            tabs: RwSignal::new(Vec::new()),
            active: RwSignal::new(None),
            next_tab: StoredValue::new(1),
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
        let tabs = self.tabs.get_untracked();
        let current = self.active.get_untracked();
        if !tabs.iter().any(|tab| Some(tab.id) == current) {
            self.active.set(tabs.last().map(|tab| tab.id));
        }
    }

    /// 開新分頁，回傳它的編號
    pub fn open_tab(self, title: String, kind: TabKind) -> u32 {
        let id = self.next_tab.get_value();
        self.next_tab.set_value(id + 1);
        self.tabs.update(|tabs| tabs.push(Tab { id, title, kind }));
        self.active.set(Some(id));
        id
    }

    /// 開啟物件的定義分頁；已經開著就切過去
    pub fn open_object(self, object: ObjectRef) {
        let kind = TabKind::Object(object.clone());
        let existing = self.tabs.with_untracked(|tabs| tabs.iter().find(|tab| tab.kind == kind).map(|tab| tab.id));
        match existing {
            Some(id) => self.active.set(Some(id)),
            None => {
                self.open_tab(object.name, kind);
            }
        }
    }

    pub fn close_tab(self, id: u32) {
        let index = self.tabs.with_untracked(|tabs| tabs.iter().position(|tab| tab.id == id));
        let Some(index) = index else { return };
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
            <For each=move || ws.tabs.get() key=|tab| tab.id let:tab>
                {
                    let id = tab.id;
                    let icon = match &tab.kind {
                        TabKind::Object(object) => tree::kind_icon(&object.kind),
                    };
                    view! {
                        <div
                            class="tab"
                            role="tab"
                            class:active=move || ws.active.get() == Some(id)
                            on:click=move |_| ws.active.set(Some(id))
                            on:auxclick=move |_| ws.close_tab(id)
                        >
                            <span class="kind-icon">{icon}</span>
                            <span class="tab-title">{tab.title.clone()}</span>
                            <button
                                class="icon-btn"
                                aria-label="關閉分頁"
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    ws.close_tab(id);
                                }
                            >
                                "×"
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
    let ws = Ws::new();
    provide_context(ws);
    ws.reload_connections();
    ws.reload_links();

    view! {
        <div class="workspace">
            <sidebar::Sidebar />
            <main class="main-area">
                <TabBar />
                <div class="tab-panes">
                    <Show when=move || ws.tabs.with(Vec::is_empty)>
                        <section class="page welcome">
                            <h1>"工作區"</h1>
                            <p class="muted">"從左側開啟連線，展開物件樹或用搜尋找到物件，點選後在這裡看它的定義。"</p>
                        </section>
                    </Show>
                    <For each=move || ws.tabs.get() key=|tab| tab.id let:tab>
                        {
                            let id = tab.id;
                            view! {
                                <div class="tab-pane" class:hidden=move || ws.active.get() != Some(id)>
                                    {match tab.kind.clone() {
                                        TabKind::Object(object) => view! { <object_view::ObjectView object=object /> }.into_any(),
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
