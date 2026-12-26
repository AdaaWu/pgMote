//! 側欄的連線清單：分組、標籤篩選、拖曳換組

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{ConnectionInfo, ConnectionMeta, Permission};
use serde::{Deserialize, Serialize};

use super::{
    Ws,
    conn_dialog::{Mode, color_label, place},
    sidebar::{Dialog, activate, close_link},
    tree::LinkTree,
};
use crate::{
    api,
    ctx::can,
    icons::Icon,
    prefs::{load_json, save_json},
};

const FOLD_KEY: &str = "pgmote.folded-groups";
/// 按著移動超過這個距離才算拖曳，單純點擊不受影響
const DRAG_DISTANCE: f64 = 6.0;

/// 連線所在的區段
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Section {
    Group(i64),
    Loose,
    Borrowed,
}

/// 清單上的一列；換組時沿用原本那列，展開的物件樹不會收起
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Row {
    Head(Section),
    Connection(i64),
}

/// 清單各列共用的狀態
#[derive(Clone, Copy)]
struct List {
    ws: Ws,
    dialog: RwSignal<Dialog>,
    /// 目前篩選的標籤
    tag: Memo<Option<String>>,
    folded: RwSignal<Vec<Section>>,
    /// 按下的連線與位置
    pressed: RwSignal<Option<(i64, f64, f64)>>,
    dragging: RwSignal<Option<i64>>,
    over: RwSignal<Option<Section>>,
    /// 剛放開拖曳，接著來的點擊不算
    dropped: StoredValue<bool>,
}

impl List {
    fn section(self, connection: &ConnectionInfo) -> Section {
        if connection.owner.is_some() {
            return Section::Borrowed;
        }
        let known = |id: &i64| self.ws.groups.with(|groups| groups.iter().any(|group| group.id == *id));
        connection.meta.group_id.filter(known).map_or(Section::Loose, Section::Group)
    }

    fn rows(self) -> Vec<Row> {
        let connections = self.ws.connections.get();
        let of = |section: Section| {
            let inside = connections.iter().filter(|connection| self.section(connection) == section);
            inside.map(|connection| Row::Connection(connection.id)).collect::<Vec<_>>()
        };
        let (loose, borrowed) = (of(Section::Loose), of(Section::Borrowed));
        let groups = self.ws.groups.get();
        // 沒有分組也沒有共用時就是一般的清單
        if groups.is_empty() && borrowed.is_empty() {
            return loose;
        }
        let mut rows = Vec::new();
        for group in groups {
            let section = Section::Group(group.id);
            rows.push(Row::Head(section));
            rows.extend(of(section));
        }
        rows.push(Row::Head(Section::Loose));
        rows.extend(loose);
        if !borrowed.is_empty() {
            rows.push(Row::Head(Section::Borrowed));
            rows.extend(borrowed);
        }
        rows
    }

    fn matches(self, connection: &ConnectionInfo) -> bool {
        self.tag.with(|tag| tag.as_ref().is_none_or(|tag| connection.meta.tags.contains(tag)))
    }

    /// 拖曳換組；沒有換到別組就什麼都不做
    fn move_to(self, id: i64, section: Section) {
        let group_id = match section {
            Section::Group(id) => Some(id),
            Section::Loose => None,
            Section::Borrowed => return,
        };
        let ws = self.ws;
        let found = ws.connections.with_untracked(|list| list.iter().find(|c| c.id == id).map(|c| c.meta.clone()));
        let Some(meta) = found.filter(|meta| meta.group_id != group_id) else { return };
        let meta = ConnectionMeta { group_id, ..meta };
        spawn_local(async move {
            match api::put::<_, ConnectionInfo>(&format!("/api/connections/{id}/meta"), &meta).await {
                Ok(_) => ws.reload_connections(),
                Err(e) => ws.error.set(Some(e)),
            }
        });
    }
}

/// 連線顏色對應的樣式，沒有設定就是空的
pub fn mark(color: Option<&str>) -> String {
    color.map(|color| format!(" marked mark-{color}")).unwrap_or_default()
}

#[component]
fn SectionHead(list: List, section: Section) -> impl IntoView {
    let ws = list.ws;
    let group = Memo::new(move |_| {
        let Section::Group(id) = section else { return None };
        ws.groups.with(|groups| groups.iter().find(|group| group.id == id).cloned())
    });
    let count = move || {
        ws.connections.with(|connections| {
            connections.iter().filter(|c| list.section(c) == section && list.matches(c)).count()
        })
    };
    let title = move || match section {
        Section::Group(_) => group.get().map(|group| group.name).unwrap_or_default(),
        Section::Loose => t("未分組").to_owned(),
        Section::Borrowed => t("共用給我").to_owned(),
    };
    let open = move || !list.folded.with(|folded| folded.contains(&section));
    let toggle = move |_| {
        list.folded.update(|folded| match folded.iter().position(|known| *known == section) {
            Some(at) => {
                folded.remove(at);
            }
            None => folded.push(section),
        });
        save_json(FOLD_KEY, &list.folded.get_untracked());
    };
    let hidden = move || count() == 0 && (list.tag.with(Option::is_some) || section == Section::Loose && list.dragging.get().is_none());
    view! {
        <li
            class="conn-group"
            class:hidden=hidden
            class:over=move || list.dragging.get().is_some() && list.over.get() == Some(section)
            on:mouseover=move |_| list.over.set(Some(section))
        >
            <button class="group-toggle" aria-expanded=move || open().to_string() on:click=toggle>
                <span class="caret" class:open=open><Icon name="chevron" /></span>
                <span class="group-name">{title}</span>
                <span class="count">{count}</span>
            </button>
            <Show when=move || group.with(Option::is_some)>
                <button
                    class="icon-btn"
                    title=t("改名或刪除分組")
                    aria-label=t("改名或刪除分組")
                    on:click=move |_| list.dialog.set(Dialog::Group(group.get_untracked()))
                >
                    <Icon name="edit" />
                </button>
            </Show>
        </li>
    }
}

#[component]
fn ConnectionRow(list: List, id: i64) -> impl IntoView {
    let List { ws, dialog, .. } = list;
    let connection = Memo::new(move |_| ws.connections.with(|all| all.iter().find(|c| c.id == id).cloned()));
    let link = Memo::new(move |_| ws.links.with(|links| links.iter().find(|link| link.connection_id == Some(id)).cloned()));
    let opened = move || link.with(Option::is_some);
    let section = move || connection.with(|c| c.as_ref().map(|c| list.section(c)));
    let hidden = move || {
        let filtered = list.tag.with(Option::is_some);
        let folded = section().is_some_and(|section| list.folded.with(|folded| folded.contains(&section)));
        // 沒有分組標題時不受收合影響
        let folded = folded && (ws.groups.with(|groups| !groups.is_empty()) || section() == Some(Section::Borrowed));
        connection.with(|c| c.as_ref().is_some_and(|c| !list.matches(c))) || folded && !filtered
    };
    let open = move || {
        if let Some(connection) = connection.get_untracked() {
            activate(ws, dialog, connection);
        }
    };
    let show = move |make: fn(ConnectionInfo) -> Dialog| {
        move |_| {
            if let Some(connection) = connection.get_untracked() {
                dialog.set(make(connection));
            }
        }
    };
    let class = move || {
        let color = connection.with(|c| c.as_ref().and_then(|c| c.meta.color.clone()));
        let open = if opened() { " open" } else { "" };
        let dragged = if list.dragging.get() == Some(id) { " dragged" } else { "" };
        format!("conn{open}{dragged}{}", mark(color.as_deref()))
    };
    let main = move |connection: ConnectionInfo| {
        let mine = connection.owner.is_none();
        let grouped = mine && can(Permission::ConnectionsManage);
        let color = connection.meta.color.as_deref().map(|color| tf("顏色：{0}", &[&color_label(color)]));
        view! {
            <div
                class="conn-main"
                data-tour-node="conn"
                role="button"
                tabindex="0"
                title=move || if opened() { t("看這條連線的總覽") } else { t("開啟連線") }
                on:mousedown=move |event| {
                    list.dropped.set_value(false);
                    if grouped && event.button() == 0 && ws.groups.with_untracked(|groups| !groups.is_empty()) {
                        list.pressed.set(Some((id, event.client_x() as f64, event.client_y() as f64)));
                    }
                }
                on:click=move |_| {
                    if !list.dropped.get_value() {
                        open();
                    }
                }
                on:keydown=move |event| {
                    if event.key() == "Enter" {
                        open();
                    }
                }
            >
                <span class="dot" title=move || if opened() { t("已開啟") } else { t("未開啟") }></span>
                <span class="sr-only">{move || if opened() { t("已開啟：") } else { t("未開啟：") }}</span>
                <span class="conn-text">
                    <span class="conn-name">
                        {connection.name.clone()}
                        {connection.ssh_tunnel.then(|| view! { " " <span class="tag plain" title=t("經由 SSH 通道連線")>"SSH"</span> })}
                        {connection.shared.then(|| view! { " " <span class="tag info" title=t("有共用給其他人")>{t("已共用")}</span> })}
                    </span>
                    <span class="conn-sub mono">{place(&connection)}</span>
                    {connection.owner.clone().map(|owner| view! { <span class="conn-sub">{tf("由 {0} 共用", &[&owner])}</span> })}
                    {(!connection.meta.tags.is_empty())
                        .then(|| {
                            let tags = connection.meta.tags.clone().into_iter();
                            view! {
                                <span class="conn-tags">
                                    {tags.map(|tag| view! { <span class="tag plain">{tag}</span> }).collect_view()}
                                </span>
                            }
                        })}
                    {color.map(|text| view! { <span class="sr-only">{text}</span> })}
                </span>
            </div>
            <div class="conn-actions" data-tour="conn-actions">
                <Show when=opened>
                    <button
                        class="icon-btn"
                        title=t("關閉連線")
                        aria-label=t("關閉連線")
                        on:click=move |_| {
                            if let Some(link) = link.get_untracked() {
                                close_link(ws, link.id);
                            }
                        }
                    >
                        <Icon name="power" />
                    </button>
                </Show>
                {(!mine)
                    .then(|| {
                        view! {
                            <button
                                class="icon-btn"
                                title=t("換資料庫帳號或密碼")
                                aria-label=t("換資料庫帳號或密碼")
                                on:click=show(Dialog::Login)
                            >
                                <Icon name="key" />
                            </button>
                        }
                    })}
                {(mine && can(Permission::ConnectionsShare))
                    .then(|| {
                        view! {
                            <button class="icon-btn" title=t("共用") aria-label=t("共用") on:click=show(Dialog::Share)>
                                <Icon name="share" />
                            </button>
                        }
                    })}
                {grouped
                    .then(|| {
                        view! {
                            <button
                                class="icon-btn"
                                title=t("編輯")
                                aria-label=t("編輯")
                                on:click=show(|connection| Dialog::Form(Mode::Edit(connection)))
                            >
                                <Icon name="edit" />
                            </button>
                            <button class="icon-btn" title=t("刪除") aria-label=t("刪除") on:click=show(Dialog::Delete)>
                                <Icon name="trash" />
                            </button>
                        }
                    })}
            </div>
        }
    };
    view! {
        <li class="conn-item" class:hidden=hidden on:mouseover=move |_| list.over.set(section())>
            <div class=class>{move || connection.get().map(main)}</div>
            {move || link.get().map(|link| view! { <LinkTree link=link /> })}
        </li>
    }
}

#[component]
pub fn ConnectionList(dialog: RwSignal<Dialog>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let tags = Memo::new(move |_| {
        let mut tags = ws.connections.with(|list| list.iter().flat_map(|c| c.meta.tags.clone()).collect::<Vec<_>>());
        tags.sort();
        tags.dedup();
        tags
    });
    let picked = RwSignal::new(None::<String>);
    let list = List {
        ws,
        dialog,
        // 標籤被移除後就不再篩選
        tag: Memo::new(move |_| picked.get().filter(|tag| tags.with(|tags| tags.contains(tag)))),
        folded: RwSignal::new(load_json(FOLD_KEY).unwrap_or_default()),
        pressed: RwSignal::new(None),
        dragging: RwSignal::new(None),
        over: RwSignal::new(None),
        dropped: StoredValue::new(false),
    };

    let moving = window_event_listener(ev::mousemove, move |event| {
        let Some((id, x, y)) = list.pressed.get_untracked() else { return };
        event.prevent_default();
        let far = (event.client_x() as f64 - x).hypot(event.client_y() as f64 - y) > DRAG_DISTANCE;
        if far && list.dragging.get_untracked().is_none() {
            list.dragging.set(Some(id));
        }
    });
    let released = window_event_listener(ev::mouseup, move |event| {
        if list.pressed.get_untracked().is_none() {
            return;
        }
        list.pressed.set(None);
        let Some(id) = list.dragging.get_untracked() else { return };
        list.dragging.set(None);
        list.dropped.set_value(true);
        // 放在清單外面等於取消
        let target = event.target().and_then(|el| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(el).ok());
        let inside = target.is_some_and(|el| el.closest(".conn-list").ok().flatten().is_some());
        if let Some(section) = list.over.get_untracked().filter(|_| inside) {
            list.move_to(id, section);
        }
    });
    on_cleanup(move || {
        moving.remove();
        released.remove();
    });

    view! {
        <Show when=move || tags.with(|tags| !tags.is_empty())>
            <div class="tag-filter" role="group" aria-label=t("用標籤篩選")>
                {move || {
                    tags.get()
                        .into_iter()
                        .map(|tag| {
                            let (for_class, for_click) = (tag.clone(), tag.clone());
                            let active = move || list.tag.with(|picked| picked.as_ref() == Some(&for_class));
                            view! {
                                <button
                                    class="chip pick"
                                    class:active=active.clone()
                                    aria-pressed=move || active().to_string()
                                    on:click=move |_| {
                                        let same = picked.with_untracked(|picked| picked.as_ref() == Some(&for_click));
                                        picked.set((!same).then(|| for_click.clone()));
                                    }
                                >
                                    {tag}
                                </button>
                            }
                        })
                        .collect_view()
                }}
            </div>
        </Show>
        <ul class="conn-list" class:dragging=move || list.dragging.get().is_some() data-tour="sidebar-conns">
            <For each=move || list.rows() key=|row| *row let:row>
                {match row {
                    Row::Head(section) => view! { <SectionHead list=list section=section /> }.into_any(),
                    Row::Connection(id) => view! { <ConnectionRow list=list id=id /> }.into_any(),
                }}
            </For>
            <TemporaryLinks list=list />
        </ul>
    }
}

#[component]
fn TemporaryLinks(list: List) -> impl IntoView {
    let ws = list.ws;
    let links = move || ws.links.get().into_iter().filter(|link| link.connection_id.is_none()).collect::<Vec<_>>();
    view! {
        <For each=links key=|link| link.id.clone() let:link>
            {
                let id = link.id.clone();
                let for_tree = link.clone();
                view! {
                    <li class="conn-item" on:mouseover=move |_| list.over.set(None)>
                        <div class="conn open">
                            <div class="conn-main">
                                <span class="dot" title=t("已開啟")></span>
                                <span class="sr-only">{t("已開啟：")}</span>
                                <span class="conn-text">
                                    <span class="conn-name">{link.name.clone()} " " <span class="tag plain">{t("臨時")}</span></span>
                                    <span class="conn-sub mono">
                                        {format!("{}@{}:{}/{}", link.username, link.host, link.port, link.database)}
                                    </span>
                                </span>
                            </div>
                            <div class="conn-actions">
                                <button
                                    class="icon-btn"
                                    title=t("關閉連線")
                                    aria-label=t("關閉連線")
                                    on:click=move |_| close_link(ws, id.clone())
                                >
                                    <Icon name="power" />
                                </button>
                            </div>
                        </div>
                        <LinkTree link=for_tree />
                    </li>
                }
            }
        </For>
    }
}
