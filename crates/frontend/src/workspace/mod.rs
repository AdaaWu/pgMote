//! 工作區：連線側欄與主區

mod conn_dialog;
mod sidebar;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ConnectionInfo, Items, LinkInfo};

use crate::api;

/// 工作區共用的資料
#[derive(Clone, Copy)]
pub struct Ws {
    pub connections: RwSignal<Vec<ConnectionInfo>>,
    pub links: RwSignal<Vec<LinkInfo>>,
    pub error: RwSignal<Option<ApiError>>,
}

impl Ws {
    fn new() -> Self {
        Self { connections: RwSignal::new(Vec::new()), links: RwSignal::new(Vec::new()), error: RwSignal::new(None) }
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
                Ok(list) => self.links.set(list.items),
                Err(e) => self.error.set(Some(e)),
            }
        });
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
                <section class="page">
                    <h1>"工作區"</h1>
                    <p class="muted">"從左側開啟連線。物件瀏覽器與 SQL 工作區會出現在這裡。"</p>
                </section>
            </main>
        </div>
    }
}
