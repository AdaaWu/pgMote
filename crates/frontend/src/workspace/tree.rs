//! 物件樹：逐層載入資料庫、schema、資料表、檢視、索引、函式、角色

use crate::i18n::{status_text, t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, IndexItem, Items, KindCount, LinkInfo, ObjectItem, Permission, RoleItem, SchemaItem,
    SearchResult,
};

use super::{
    ObjectRef, TabKind, Ws,
    shown::{Scope, ShownDialog, ShownPicker},
};
use crate::{
    api::{self, ApiResult},
    ctx::can,
    icons::{Icon, KindIcon},
};

#[derive(Clone, PartialEq)]
enum NodeKind {
    /// 連線的資料庫、角色與表空間
    Server,
    Database,
    Schema {
        db: String,
        oid: u32,
    },
    Group {
        db: String,
        schema_oid: u32,
        kind: &'static str,
    },
    Table {
        db: String,
        oid: u32,
    },
    /// 資料表下的索引、約束、規則、分割區
    TableGroup {
        db: String,
        table_oid: u32,
        kind: &'static str,
    },
    /// 資料庫下的擴充套件、轉型與連線下的表空間
    DbGroup {
        db: String,
        kind: &'static str,
    },
    /// 外部伺服器下的使用者對應
    ForeignServer {
        db: String,
        oid: u32,
    },
    Roles,
    /// 內容已經備好的節點，例如其他種類
    Fixed(Vec<NodeData>),
    /// 沒顯示的資料庫或 schema 有幾個，點了改設定
    Hidden(Scope),
    Leaf,
}

#[derive(Clone, PartialEq)]
struct NodeData {
    label: String,
    note: Option<String>,
    /// 圖示名稱，通常是物件種類
    icon: String,
    dim: bool,
    kind: NodeKind,
    count: Option<i64>,
    /// 這個節點上方的分類小標
    heading: Option<&'static str>,
    /// 一出現就展開
    open: bool,
    /// 點選後開啟的物件
    target: Option<ObjectRef>,
}

fn rows_note(rows: Option<i64>) -> Option<String> {
    rows.map(|n| match n {
        n if n >= 1_000_000 => tf("約 {0}M 列", &[&format!("{:.1}", n as f64 / 1e6)]),
        n if n >= 1_000 => tf("約 {0}k 列", &[&format!("{:.1}", n as f64 / 1e3)]),
        n => tf("約 {0} 列", &[&n]),
    })
}

impl NodeData {
    fn new(label: impl Into<String>, icon: impl Into<String>, kind: NodeKind) -> Self {
        Self {
            label: label.into(),
            note: None,
            icon: icon.into(),
            dim: false,
            kind,
            count: None,
            heading: None,
            open: false,
            target: None,
        }
    }

    fn hidden(count: usize, scope: Scope) -> Option<Self> {
        let label = match &scope {
            Some(_) => tf("另外 {0} 個 schema 沒有顯示", &[&count]),
            None => tf("另外 {0} 個資料庫沒有顯示", &[&count]),
        };
        let mut node = Self::new(label, "filter", NodeKind::Hidden(scope));
        node.dim = true;
        (count > 0).then_some(node)
    }

    /// 同一層裡認得出是同一個節點的鍵
    fn key(&self) -> String {
        format!("{}:{}:{}", self.icon, self.target.as_ref().map_or(0, |t| t.oid), self.label)
    }
}

type Section = (&'static str, &'static [(&'static str, &'static str)]);

/// schema 底下的分類與種類
const SCHEMA_SECTIONS: &[Section] = &[
    ("資料", &[("table", "資料表"), ("view", "檢視"), ("matview", "具體化檢視"), ("foreign_table", "外部資料表")]),
    ("程式", &[("function", "函式"), ("procedure", "程序"), ("trigger_function", "觸發函式"), ("aggregate", "彙總函式"), ("operator", "運算子")]),
    (
        "型別與序列",
        &[("sequence", "序列"), ("type", "型別"), ("domain", "Domain"), ("collation", "定序"), ("statistics", "擴充統計")],
    ),
    (
        "全文檢索",
        &[
            ("ts_config", "全文檢索設定"),
            ("ts_dictionary", "全文檢索字典"),
            ("ts_parser", "全文檢索解析器"),
            ("ts_template", "全文檢索樣板"),
        ],
    ),
];

/// 只有 EPAS 有的種類
const EDB_SECTION: Section = ("EDB 專屬（實驗性）", &[("package", "Package"), ("synonym", "Synonym")]);

/// 資料庫底下、不屬於任何 schema 的分類與種類
const DATABASE_SECTIONS: &[Section] = &[
    ("擴充與語言", &[("extension", "擴充套件"), ("language", "程序語言"), ("cast", "轉型")]),
    ("事件與複寫", &[("event_trigger", "事件觸發器"), ("publication", "發布"), ("subscription", "訂閱")]),
    ("外部資料", &[("fdw", "外部資料包裝器"), ("foreign_server", "外部伺服器")]),
];

/// 依分類排好種類並標數量；沒有物件的收進「其他種類」
fn sections(list: &[Section], counts: &[KindCount], node: impl Fn(&'static str) -> NodeKind) -> Vec<NodeData> {
    let (mut shown, mut empty) = (Vec::new(), Vec::new());
    for (heading, kinds) in list {
        let mut heading = Some(t(heading));
        for (kind, label) in *kinds {
            let count = counts.iter().find(|c| c.kind == *kind).map_or(0, |c| c.count);
            let mut item = NodeData::new(t(label), *kind, node(kind));
            item.count = Some(count);
            // 資料表是主角，沒有也留著，有的話直接展開
            if count > 0 || *kind == "table" {
                item.heading = heading.take();
                item.open = *kind == "table" && count > 0;
                shown.push(item);
            } else {
                item.dim = true;
                empty.push(item);
            }
        }
    }
    if !empty.is_empty() {
        let mut rest = NodeData::new(t("其他種類"), "other", NodeKind::Fixed(empty));
        rest.note = Some(t("目前沒有物件").to_owned());
        rest.dim = true;
        shown.push(rest);
    }
    shown
}

/// 舊版端點列出的種類，其餘走結構類清單端點
fn listed_by_objects(kind: &str) -> bool {
    matches!(kind, "table" | "view")
}

async fn load(link: &LinkInfo, kind: &NodeKind, name: &str) -> ApiResult<Vec<NodeData>> {
    let base = format!("/api/links/{}", api::enc(&link.id));
    let target = |db: &str, kind: &str, oid: u32, name: String| {
        Some(ObjectRef {
            link_id: link.id.clone(),
            link_name: link.name.clone(),
            db: db.to_owned(),
            kind: kind.to_owned(),
            oid,
            name,
        })
    };
    match kind {
        NodeKind::Server => {
            let list = api::get::<Items<DatabaseItem>>(&format!("{base}/databases")).await?;
            let hidden = list.items.iter().filter(|db| db.hidden).count();
            let mut nodes: Vec<NodeData> = list
                .items
                .into_iter()
                .filter(|db| !db.hidden)
                .map(|db| {
                    let children = if db.can_connect { NodeKind::Database } else { NodeKind::Leaf };
                    let mut node = NodeData::new(&db.name, "database", children);
                    node.note = if db.is_template {
                        Some(t("樣板").to_owned())
                    } else if !db.can_connect {
                        Some(t("無法連入").to_owned())
                    } else {
                        None
                    };
                    node.dim = db.is_template || !db.can_connect;
                    node.open = db.name == link.database;
                    node.target = target(&link.database, "database", db.oid, db.name);
                    node
                })
                .collect();
            nodes.extend(NodeData::hidden(hidden, None));
            let mut roles = NodeData::new(t("角色"), "role", NodeKind::Roles);
            roles.heading = Some(t("整台伺服器"));
            nodes.push(roles);
            let kind = NodeKind::DbGroup { db: link.database.clone(), kind: "tablespace" };
            nodes.push(NodeData::new(t("表空間"), "tablespace", kind));
            if link.epas {
                let kind = NodeKind::DbGroup { db: link.database.clone(), kind: "resource_group" };
                nodes.push(NodeData::new(t("資源群組"), "resource_group", kind));
            }
            Ok(nodes)
        }
        NodeKind::Database => {
            let db = name;
            let path = format!("{base}/db/{}", api::enc(db));
            let schemas = api::get::<Items<SchemaItem>>(&format!("{path}/schemas")).await?;
            let counts = api::get::<Items<KindCount>>(&format!("{path}/counts")).await?;
            let (mut own, mut system) = (Vec::new(), Vec::new());
            let hidden = schemas.items.iter().filter(|s| s.hidden).count();
            for s in schemas.items.into_iter().filter(|s| !s.hidden) {
                let mut node = NodeData::new(&s.name, "schema", NodeKind::Schema { db: db.to_owned(), oid: s.oid });
                node.target = target(db, "schema", s.oid, s.name);
                if s.is_system { &mut system } else { &mut own }.push(node);
            }
            // 只有一個 schema 時直接展開
            if let [only] = own.as_mut_slice() {
                only.open = true;
            }
            own.extend(NodeData::hidden(hidden, Some(db.to_owned())));
            if let Some(first) = own.first_mut() {
                first.heading = Some("Schema");
            }
            let mut rest = NodeData::new(t("系統 schema"), "schema", NodeKind::Fixed(system));
            rest.dim = true;
            own.push(rest);
            own.extend(sections(DATABASE_SECTIONS, &counts.items, |kind| NodeKind::DbGroup { db: db.to_owned(), kind }));
            Ok(own)
        }
        NodeKind::Schema { db, oid } => {
            let counts = api::get::<Items<KindCount>>(&format!("{base}/db/{}/counts?schema={oid}", api::enc(db))).await?;
            let mut list = SCHEMA_SECTIONS.to_vec();
            list.extend(link.epas.then_some(EDB_SECTION));
            Ok(sections(&list, &counts.items, |kind| NodeKind::Group { db: db.clone(), schema_oid: *oid, kind }))
        }
        NodeKind::Fixed(children) => Ok(children.clone()),
        NodeKind::Group { db, schema_oid, kind } => {
            let url = if listed_by_objects(kind) {
                format!("{base}/db/{}/schemas/{schema_oid}/objects?kind={kind}", api::enc(db))
            } else {
                format!("{base}/db/{}/list?kind={kind}&parent={schema_oid}", api::enc(db))
            };
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|o| {
                    let label = match &o.signature {
                        Some(signature) => format!("{}({signature})", o.name),
                        None => o.name.clone(),
                    };
                    let display = match &o.note {
                        Some(args) if o.kind == "function" && args.starts_with('(') => format!("{label}{args}"),
                        _ => label.clone(),
                    };
                    let children =
                        if *kind == "table" { NodeKind::Table { db: db.clone(), oid: o.oid } } else { NodeKind::Leaf };
                    let mut node = NodeData::new(label, &o.kind, children);
                    node.note = o.note.as_deref().map(status_text).or_else(|| rows_note(o.estimated_rows));
                    node.target = target(db, &o.kind, o.oid, display);
                    node
                })
                .collect())
        }
        NodeKind::Table { db, oid } => {
            Ok([("index", t("索引")), ("constraint", t("約束")), ("trigger", t("觸發器")), ("policy", t("原則")), ("rule", t("規則")), ("partition", t("分割區"))]
                .into_iter()
                .chain(link.epas.then_some(("compound_trigger", "Compound Trigger")))
                .map(|(kind, label)| NodeData::new(label, kind, NodeKind::TableGroup { db: db.clone(), table_oid: *oid, kind }))
                .collect())
        }
        NodeKind::TableGroup { db, table_oid, kind } if *kind != "index" => {
            let url = format!("{base}/db/{}/list?kind={kind}&parent={table_oid}", api::enc(db));
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            let partition = *kind == "partition";
            Ok(list
                .items
                .into_iter()
                .map(|o| {
                    let open_kind = if partition { "table" } else { kind };
                    let children =
                        if partition { NodeKind::Table { db: db.clone(), oid: o.oid } } else { NodeKind::Leaf };
                    let mut node = NodeData::new(&o.name, open_kind, children);
                    node.note = o.note.as_deref().map(status_text);
                    node.target = target(db, open_kind, o.oid, o.name);
                    node
                })
                .collect())
        }
        NodeKind::DbGroup { db, kind } => {
            let url = format!("{base}/db/{}/list?kind={kind}", api::enc(db));
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|o| {
                    let children = if *kind == "foreign_server" {
                        NodeKind::ForeignServer { db: db.clone(), oid: o.oid }
                    } else {
                        NodeKind::Leaf
                    };
                    let mut node = NodeData::new(&o.name, *kind, children);
                    node.note = o.note.as_deref().map(status_text);
                    node.target = target(db, kind, o.oid, o.name);
                    node
                })
                .collect())
        }
        NodeKind::ForeignServer { db, oid } => {
            let url = format!("{base}/db/{}/list?kind=user_mapping&parent={oid}", api::enc(db));
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|o| {
                    let mut node = NodeData::new(tf("使用者對應：{0}", &[&o.name]), "user_mapping", NodeKind::Leaf);
                    node.target = target(db, "user_mapping", o.oid, o.name);
                    node
                })
                .collect())
        }
        NodeKind::TableGroup { db, table_oid: oid, .. } => {
            let url = format!("{base}/db/{}/tables/{oid}/indexes", api::enc(db));
            let list = api::get::<Items<IndexItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|i| {
                    let flag = if i.is_primary {
                        t("主鍵 · ")
                    } else if i.is_unique {
                        t("唯一 · ")
                    } else {
                        ""
                    };
                    let invalid = if i.is_valid { "" } else { t(" · 無效") };
                    let mut node = NodeData::new(&i.name, "index", NodeKind::Leaf);
                    node.note = Some(format!("{flag}{} ({}){invalid}", i.method, i.columns));
                    node.dim = !i.is_valid;
                    node.target = target(db, "index", i.oid, i.name);
                    node
                })
                .collect())
        }
        NodeKind::Roles => {
            let list = api::get::<Items<RoleItem>>(&format!("{base}/roles")).await?;
            Ok(list
                .items
                .into_iter()
                .map(|r| {
                    let note = match (r.is_superuser, r.can_login) {
                        (true, _) => Some("superuser".to_owned()),
                        (false, false) => Some(t("不可登入").to_owned()),
                        _ => None,
                    };
                    let mut node = NodeData::new(&r.name, "role", NodeKind::Leaf);
                    node.note = note;
                    node.dim = !r.can_login;
                    node.target = target(&link.database, "role", r.oid, r.name);
                    node
                })
                .collect())
        }
        NodeKind::Hidden(_) | NodeKind::Leaf => Ok(Vec::new()),
    }
}

/// 同一層的一個節點；重新讀取時沿用同一格，展開狀態才不會消失
type Slot = (String, ArcRwSignal<NodeData>);
type Children = Option<Result<Vec<Slot>, ApiError>>;

fn merge(old: &Children, list: Vec<NodeData>) -> Vec<Slot> {
    let kept = match old {
        Some(Ok(slots)) => slots.as_slice(),
        _ => &[],
    };
    list.into_iter()
        .map(|data| {
            let key = data.key();
            match kept.iter().find(|(known, _)| *known == key) {
                Some((_, slot)) => {
                    if slot.with_untracked(|now| *now != data) {
                        slot.set(data);
                    }
                    (key, slot.clone())
                }
                None => (key, ArcRwSignal::new(data)),
            }
        })
        .collect()
}

/// 超過這個數量就出現篩選框
const FILTER_FROM: usize = 15;

/// 一個節點底下的清單
#[component]
fn Branch(link: StoredValue<LinkInfo>, children: RwSignal<Children>, loading: RwSignal<bool>, depth: usize, current_db: RwSignal<String>) -> AnyView {
    let filter = RwSignal::new(String::new());
    let indent = move || format!("{}px", 30 + depth * 16);
    let guide = move || (depth > 0).then(|| format!("{}px", depth * 16 - 1));
    let count = Memo::new(move |_| children.with(|list| list.as_ref().and_then(|r| r.as_ref().ok()).map_or(0, Vec::len)));
    let many = Memo::new(move |_| count.get() > FILTER_FROM);
    let nested = depth > 0;
    let shown = move || {
        let wanted = filter.get().trim().to_lowercase();
        children.with(|list| match list {
            Some(Ok(slots)) if wanted.is_empty() || slots.len() <= FILTER_FROM => slots.clone(),
            Some(Ok(slots)) => {
                slots.iter().filter(|(_, slot)| slot.with_untracked(|n| n.label.to_lowercase().contains(&wanted))).cloned().collect()
            }
            _ => Vec::new(),
        })
    };
    view! {
        {move || children.with(|list| match list {
            None => Some(view! { <p class="tree-msg" style:padding-left=indent()>{t("載入中…")}</p> }.into_any()),
            Some(Err(e)) => {
                let detail = e.server_message.clone().or(e.diagnosis.as_ref().map(|d| d.message.clone()));
                Some(
                    view! {
                        <p class="tree-msg error" style:padding-left=indent()>
                            {e.message.clone()}
                            {detail.map(|text| tf("：{0}", &[&text]))}
                        </p>
                    }
                        .into_any(),
                )
            }
            Some(Ok(slots)) if slots.is_empty() => {
                Some(view! { <p class="tree-msg" style:padding-left=indent()>{t("（沒有項目）")}</p> }.into_any())
            }
            _ => None,
        })}
        <Show when=move || many.get()>
            <div class="tree-filter" style:padding-left=indent()>
                <input
                    type="search"
                    spellcheck="false"
                    maxlength="100"
                    placeholder=move || tf("篩選這 {0} 項", &[&count.get()])
                    aria-label=t("篩選名稱")
                    bind:value=filter
                />
            </div>
        </Show>
        <ul class="tree" class:nested=nested class:loading=move || loading.get() style=("--guide", guide())>
            <For each=shown key=|(key, _)| key.clone() let:entry>
                <TreeNode link=link entry=entry.1 depth=depth current_db=current_db />
            </For>
        </ul>
        <Show when=move || many.get() && shown().is_empty()>
            <p class="tree-msg" style:padding-left=indent()>{t("沒有符合的名稱")}</p>
        </Show>
    }
    .into_any()
}

/// 讀取一個節點的子項目；資料庫物件有變動時，已展開的重讀、沒展開的下次再讀
fn loader(link: StoredValue<LinkInfo>, node: impl Fn() -> Option<NodeData> + Copy + Send + Sync + 'static, expanded: Signal<bool>) -> (RwSignal<Children>, RwSignal<bool>, Callback<()>) {
    let ws = expect_context::<Ws>();
    let children = RwSignal::new(None::<Result<Vec<Slot>, ApiError>>);
    let loading = RwSignal::new(false);
    let fetch = Callback::new(move |_: ()| {
        loading.set(true);
        spawn_local(async move {
            let (Some(link), Some(node)) = (link.try_get_value(), node()) else { return };
            let result = load(&link, &node.kind, &node.label).await;
            if let Some(merged) = children.try_with_untracked(|old| result.map(|list| merge(old, list))) {
                children.set(Some(merged));
                loading.set(false);
            }
        });
    });
    Effect::new(move |ran: Option<()>| {
        let changed = ws.changed.with(|(id, _)| link.with_value(|link| link.id == *id));
        if ran.is_none() || !changed || children.with_untracked(Option::is_none) {
            return;
        }
        if expanded.get_untracked() {
            fetch.run(());
        } else {
            children.set(None);
        }
    });
    (children, loading, fetch)
}

#[component]
fn TreeNode(link: StoredValue<LinkInfo>, entry: ArcRwSignal<NodeData>, depth: usize, current_db: RwSignal<String>) -> AnyView {
    let ws = expect_context::<Ws>();
    let live = RwSignal::from(entry);
    let node = StoredValue::new(live.get_untracked());
    let expandable = !matches!(node.with_value(|n| n.kind.clone()), NodeKind::Leaf | NodeKind::Hidden(_));
    let ShownPicker(picker) = expect_context::<ShownPicker>();
    let expanded = RwSignal::new(false);
    let (children, loading, fetch) = loader(link, move || live.try_get_untracked(), expanded.into());

    let toggle = move || {
        if !expandable {
            return;
        }
        let open = !expanded.get_untracked();
        expanded.set(open);
        if open {
            if matches!(node.with_value(|n| n.kind.clone()), NodeKind::Database) {
                current_db.set(node.with_value(|n| n.label.clone()));
                ws.tree_db.set(Some((link.with_value(|l| l.id.clone()), node.with_value(|n| n.label.clone()))));
            }
            if children.with_untracked(Option::is_none) {
                fetch.run(());
            }
        }
    };
    if node.with_value(|n| n.open) {
        toggle();
    }
    // 內容由上一層備好的節點，上一層更新時跟著換
    Effect::new(move |ran: Option<()>| {
        let fixed = live.with(|n| matches!(n.kind, NodeKind::Fixed(_)));
        if ran.is_some() && fixed && expanded.get_untracked() {
            fetch.run(());
        }
    });
    let activate = move || match node.with_value(|n| n.target.clone()) {
        Some(target) => {
            // 資料庫與 schema 是容器，開啟時順便展開
            if matches!(target.kind.as_str(), "database" | "schema") && !expanded.get_untracked() {
                toggle();
            }
            ws.open_object(target)
        }
        None => match node.with_value(|n| n.kind.clone()) {
            NodeKind::Hidden(scope) => picker.set(Some(scope)),
            _ => toggle(),
        },
    };
    let saved = link.with_value(|l| l.connection_id.is_some());
    let choosable = saved && node.with_value(|n| matches!(n.kind, NodeKind::Database));

    // 目前分頁開的物件就是這個節點時標示為選中
    let selected = move || {
        let target = node.with_value(|n| n.target.clone());
        let active = ws.active.get();
        ws.tabs.with(|tabs| {
            tabs.iter().any(|tab| {
                Some(tab.id) == active && matches!((&tab.kind, &target), (TabKind::Object(open), Some(t)) if open == t)
            })
        })
    };

    let data = node.get_value();
    // 教學用的穩定標記：data-tour 是亮框目標，data-tour-node 是自動點選用的選擇器
    let (tour_target, tour_node) = match &data.kind {
        NodeKind::Database => (Some("tree-db"), format!("database:{}", data.label)),
        NodeKind::Schema { .. } => ((data.label == "public").then_some("tree-schema-public"), format!("schema:{}", data.label)),
        NodeKind::Group { kind, .. } => ((*kind == "table").then_some("tree-group-table"), format!("group:{kind}")),
        NodeKind::Table { .. } => (Some("tree-table"), format!("table:{}", data.label)),
        NodeKind::Fixed(_) => (None, "other".to_owned()),
        NodeKind::Roles => (Some("tree-roles"), "roles".to_owned()),
        _ => (data.target.as_ref().is_some_and(|t| t.kind == "role").then_some("tree-role"), "other".to_owned()),
    };
    let indent = StoredValue::new(format!("{}px", 6 + depth * 16));
    let count = move || live.with(|n| n.count.filter(|n| *n > 0));
    view! {
        <li class="tree-item">
            {move || {
                live.with(|n| n.heading)
                    .map(|text| view! { <p class="tree-heading" style:padding-left=indent.get_value()>{text}</p> })
            }}
            <div
                class="tree-row"
                data-tour=tour_target
                data-tour-node=tour_node
                class:dim=move || live.with(|n| n.dim)
                class:selected=selected
                aria-selected=move || selected().to_string()
                style:padding-left=indent.get_value()
                tabindex="0"
                on:click=move |_| activate()
                on:keydown=move |ev| match ev.key().as_str() {
                    "Enter" => activate(),
                    "ArrowRight" if !expanded.get_untracked() => toggle(),
                    "ArrowLeft" if expanded.get_untracked() => toggle(),
                    _ => {}
                }
            >
                <span
                    class="caret"
                    class:open=move || expanded.get()
                    class:none=!expandable
                    on:click=move |ev| {
                        ev.stop_propagation();
                        toggle();
                    }
                >
                    <Icon name="chevron" />
                </span>
                <KindIcon kind=data.icon />
                <span class="tree-label">{data.label.clone()}</span>
                {move || count().map(|n| view! { <span class="tree-count">{n}</span> })}
                {move || live.with(|n| n.note.clone()).map(|note| view! { <span class="tree-note">{note}</span> })}
                <Show when=move || choosable && expanded.get()>
                    <button
                        class="icon-btn tree-refresh"
                        title=t("選擇要顯示的 schema")
                        aria-label=t("選擇要顯示的 schema")
                        on:click=move |ev| {
                            ev.stop_propagation();
                            picker.set(Some(Some(node.with_value(|n| n.label.clone()))));
                        }
                    >
                        <Icon name="filter" />
                    </button>
                </Show>
                <Show when=move || expandable && expanded.get()>
                    <button
                        class="icon-btn tree-refresh"
                        title=t("重新整理")
                        aria-label=t("重新整理")
                        on:click=move |ev| {
                            ev.stop_propagation();
                            fetch.run(());
                        }
                    >
                        <Icon name="refresh" />
                    </button>
                </Show>
            </div>
            <Show when=move || expanded.get()>
                <Branch link=link children=children loading=loading depth=depth + 1 current_db=current_db />
            </Show>
        </li>
    }
    .into_any()
}

/// 物件搜尋：在目前的資料庫找 schema、資料表、檢視、索引、函式
#[component]
fn ObjectSearch(link: LinkInfo, current_db: RwSignal<String>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let text = RwSignal::new(String::new());
    let result = RwSignal::new(None::<Result<SearchResult, ApiError>>);
    let link = StoredValue::new(link);
    // 每次輸入遞增，回應回來時序號不符就丟棄
    let ticket = StoredValue::new(0u32);

    Effect::new(move |_| {
        let query = text.get();
        let db = current_db.get();
        let serial = ticket.get_value() + 1;
        ticket.set_value(serial);
        if query.trim().is_empty() {
            result.set(None);
            return;
        }
        let url = format!(
            "/api/links/{}/db/{}/search?q={}&limit=30",
            api::enc(&link.with_value(|l| l.id.clone())),
            api::enc(&db),
            api::enc(query.trim())
        );
        spawn_local(async move {
            let found = api::get::<SearchResult>(&url).await;
            if ticket.try_get_value() == Some(serial) {
                result.set(Some(found));
            }
        });
    });

    view! {
        <div class="tree-search" data-tour="tree-search">
            <input
                type="search"
                spellcheck="false"
                maxlength="100"
                placeholder=move || tf("搜尋 {0} 的物件", &[&current_db.get()])
                bind:value=text
            />
            {move || {
                result
                    .get()
                    .map(|found| match found {
                        Err(e) => view! { <p class="tree-msg error">{e.message}</p> }.into_any(),
                        Ok(found) if found.items.is_empty() => view! { <p class="tree-msg">{t("找不到符合的物件")}</p> }.into_any(),
                        Ok(found) => {
                            let db = current_db.get_untracked();
                            view! {
                                <ul class="search-results">
                                    {found
                                        .items
                                        .into_iter()
                                        .map(|item| {
                                            let name = if item.kind == "schema" {
                                                item.name.clone()
                                            } else {
                                                format!("{}.{}", item.schema, item.name)
                                            };
                                            let target = ObjectRef {
                                                link_id: link.with_value(|l| l.id.clone()),
                                                link_name: link.with_value(|l| l.name.clone()),
                                                db: db.clone(),
                                                kind: item.kind.clone(),
                                                oid: item.oid,
                                                name: name.clone(),
                                            };
                                            view! {
                                                <li>
                                                    <button class="search-hit" on:click=move |_| ws.open_object(target.clone())>
                                                        <KindIcon kind=item.kind.clone() />
                                                        <span class="tree-label">{name}</span>
                                                    </button>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                                {found.truncated.then(|| view! { <p class="tree-msg">{t("結果太多，只顯示前 30 筆")}</p> })}
                            }
                                .into_any()
                        }
                    })
            }}
        </div>
    }
}

/// 一條已開啟連線的物件樹
#[component]
pub fn LinkTree(link: LinkInfo) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let current_db = RwSignal::new(link.database.clone());
    let stored = StoredValue::new(link.clone());
    let picker = RwSignal::new(None::<Scope>);
    provide_context(ShownPicker(picker));
    let root = || Some(NodeData::new("", "server", NodeKind::Server));
    let (children, loading, fetch) = loader(stored, root, Signal::stored(true));
    fetch.run(());
    let version = format!("PostgreSQL {}", link.server_version);

    view! {
        <div class="link-tree" data-tour="link-tree">
            <p class="link-meta">
                <span>{version}</span>
                {link.ssh_tunnel.then(|| view! { <span class="tag ok" title=t("到 SSH 主機這一段由 SSH 加密")>{t("SSH 通道")}</span> })}
                {if link.tls {
                    view! { <span class="tag ok">{t("已加密")}</span> }.into_any()
                } else if link.ssh_tunnel {
                    view! { <span class="tag plain" title=t("SSH 主機到資料庫這一段沒有加密")>{t("後段未加密")}</span> }.into_any()
                } else {
                    view! { <span class="tag plain">{t("未加密")}</span> }.into_any()
                }}
                {link.ssl_downgraded.then(|| view! { <span class="tag warn" title=t("沒有完整驗證伺服器憑證")>{t("TLS 降級")}</span> })}
                {link.connection_id.is_some().then(|| view! {
                    <button class="icon-btn" title=t("選擇要顯示的資料庫") aria-label=t("選擇要顯示的資料庫") on:click=move |_| picker.set(Some(None))>
                        <Icon name="filter" />
                    </button>
                })}
                <button class="icon-btn" title=t("重新整理資料庫清單") aria-label=t("重新整理資料庫清單") on:click=move |_| fetch.run(())>
                    <Icon name="refresh" />
                </button>
            </p>
            <div class="link-actions">
                <button
                    data-tour-node="link-sql"
                    title=t("在目前展開的資料庫開 SQL 分頁（Ctrl+Alt+T）")
                    on:click=move |_| ws.open_sql(stored.get_value(), current_db.get_untracked())
                >
                    <Icon name="sql" />
                    "SQL"
                </button>
                <button
                    data-tour-node="link-create"
                    title=t("在目前展開的資料庫建立資料表、檢視、索引、函式、schema 或資料庫")
                    on:click=move |_| ws.open_create(&stored.get_value(), current_db.get_untracked())
                >
                    <Icon name="create" />
                    {t("建立")}
                </button>
                {can(Permission::HbaApply).then(|| view! {
                    <button
                        data-tour-node="link-wizard"
                        title=t("建立使用者、授權資料庫並產生存取規則")
                        on:click=move |_| ws.open_wizard(&stored.get_value())
                    >
                        <Icon name="user_add" />
                        {t("使用者")}
                    </button>
                })}
                <button
                    data-tour-node="link-hba"
                    title=t("檢視伺服器的存取規則（pg_hba.conf）")
                    on:click=move |_| ws.open_hba(&stored.get_value())
                >
                    <Icon name="rules" />
                    {t("規則")}
                </button>
            </div>
            <ObjectSearch link=link.clone() current_db=current_db />
            <Branch link=stored children=children loading=loading depth=0 current_db=current_db />
            {move || picker.get().map(|scope| view! { <ShownDialog link=stored scope=scope /> })}
        </div>
    }
}
