//! 物件樹：逐層載入資料庫、schema、資料表、檢視、索引、函式、角色

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, IndexItem, Items, LinkInfo, ObjectItem, RoleItem, SchemaItem, SearchResult,
};

use super::{ObjectRef, TabKind, Ws};
use crate::api::{self, ApiResult};

#[derive(Clone)]
enum NodeKind {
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
    Server {
        db: String,
        oid: u32,
    },
    Roles,
    Leaf,
}

#[derive(Clone)]
struct NodeData {
    label: String,
    note: Option<String>,
    icon: &'static str,
    dim: bool,
    kind: NodeKind,
    /// 點選後開啟的物件
    target: Option<ObjectRef>,
}

pub fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "database" => "DB",
        "schema" => "S",
        "table" => "T",
        "view" => "V",
        "index" => "I",
        "function" => "ƒ",
        "role" => "R",
        "sequence" => "#",
        "type" => "Ty",
        "domain" => "D",
        "extension" => "E",
        "matview" => "M",
        "constraint" => "C",
        "rule" => "Ru",
        "tablespace" => "TS",
        "collation" => "Co",
        "cast" => "→",
        "statistics" => "St",
        "trigger" => "Tg",
        "event_trigger" => "Ev",
        "language" => "L",
        "policy" => "Po",
        "publication" => "Pb",
        "subscription" => "Sb",
        "fdw" => "W",
        "foreign_server" => "Sv",
        "foreign_table" => "FT",
        "user_mapping" => "U",
        "ts_config" => "Fc",
        "ts_dictionary" => "Fd",
        "ts_parser" => "Fp",
        "ts_template" => "Ft",
        _ => "·",
    }
}

fn rows_note(rows: Option<i64>) -> Option<String> {
    rows.map(|n| match n {
        n if n >= 1_000_000 => format!("約 {:.1}M 列", n as f64 / 1e6),
        n if n >= 1_000 => format!("約 {:.1}k 列", n as f64 / 1e3),
        n => format!("約 {n} 列"),
    })
}

fn group(label: &str, kind: NodeKind) -> NodeData {
    NodeData { label: label.to_owned(), note: None, icon: "", dim: false, kind, target: None }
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
        NodeKind::Database => {
            let db = name;
            let list = api::get::<Items<SchemaItem>>(&format!("{base}/db/{}/schemas", api::enc(db))).await?;
            Ok(list
                .items
                .into_iter()
                .map(|s| NodeData {
                    label: s.name.clone(),
                    note: None,
                    icon: kind_icon("schema"),
                    dim: s.is_system,
                    kind: NodeKind::Schema { db: db.to_owned(), oid: s.oid },
                    target: target(db, "schema", s.oid, s.name),
                })
                .chain([
                    group("擴充套件", NodeKind::DbGroup { db: db.to_owned(), kind: "extension" }),
                    group("轉型", NodeKind::DbGroup { db: db.to_owned(), kind: "cast" }),
                    group("事件觸發器", NodeKind::DbGroup { db: db.to_owned(), kind: "event_trigger" }),
                    group("程序語言", NodeKind::DbGroup { db: db.to_owned(), kind: "language" }),
                    group("發布", NodeKind::DbGroup { db: db.to_owned(), kind: "publication" }),
                    group("訂閱", NodeKind::DbGroup { db: db.to_owned(), kind: "subscription" }),
                    group("外部資料包裝器", NodeKind::DbGroup { db: db.to_owned(), kind: "fdw" }),
                    group("外部伺服器", NodeKind::DbGroup { db: db.to_owned(), kind: "foreign_server" }),
                ])
                .collect())
        }
        NodeKind::Schema { db, oid } => Ok([
            ("table", "資料表"),
            ("view", "檢視"),
            ("matview", "具體化檢視"),
            ("foreign_table", "外部資料表"),
            ("function", "函式"),
            ("procedure", "程序"),
            ("trigger_function", "觸發函式"),
            ("sequence", "序列"),
            ("type", "型別"),
            ("domain", "Domain"),
            ("collation", "定序"),
            ("statistics", "擴充統計"),
            ("ts_config", "全文檢索設定"),
            ("ts_dictionary", "全文檢索字典"),
            ("ts_parser", "全文檢索解析器"),
            ("ts_template", "全文檢索樣板"),
        ]
        .into_iter()
        .map(|(kind, label)| group(label, NodeKind::Group { db: db.clone(), schema_oid: *oid, kind }))
        .collect()),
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
                    NodeData {
                        label: label.clone(),
                        note: o.note.clone().or_else(|| rows_note(o.estimated_rows)),
                        icon: kind_icon(&o.kind),
                        dim: false,
                        kind: if *kind == "table" {
                            NodeKind::Table { db: db.clone(), oid: o.oid }
                        } else {
                            NodeKind::Leaf
                        },
                        target: target(db, &o.kind, o.oid, display),
                    }
                })
                .collect())
        }
        NodeKind::Table { db, oid } => {
            Ok([("index", "索引"), ("constraint", "約束"), ("trigger", "觸發器"), ("policy", "原則"), ("rule", "規則"), ("partition", "分割區")]
                .into_iter()
                .map(|(kind, label)| group(label, NodeKind::TableGroup { db: db.clone(), table_oid: *oid, kind }))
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
                    NodeData {
                        label: o.name.clone(),
                        note: o.note.clone(),
                        icon: kind_icon(open_kind),
                        dim: false,
                        kind: if partition { NodeKind::Table { db: db.clone(), oid: o.oid } } else { NodeKind::Leaf },
                        target: target(db, open_kind, o.oid, o.name),
                    }
                })
                .collect())
        }
        NodeKind::DbGroup { db, kind } => {
            let url = format!("{base}/db/{}/list?kind={kind}", api::enc(db));
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|o| NodeData {
                    label: o.name.clone(),
                    note: o.note.clone(),
                    icon: kind_icon(kind),
                    dim: false,
                    kind: if *kind == "foreign_server" {
                        NodeKind::Server { db: db.clone(), oid: o.oid }
                    } else {
                        NodeKind::Leaf
                    },
                    target: target(db, kind, o.oid, o.name),
                })
                .collect())
        }
        NodeKind::Server { db, oid } => {
            let url = format!("{base}/db/{}/list?kind=user_mapping&parent={oid}", api::enc(db));
            let list = api::get::<Items<ObjectItem>>(&url).await?;
            Ok(list
                .items
                .into_iter()
                .map(|o| NodeData {
                    label: format!("使用者對應：{}", o.name),
                    note: None,
                    icon: kind_icon("user_mapping"),
                    dim: false,
                    kind: NodeKind::Leaf,
                    target: target(db, "user_mapping", o.oid, o.name),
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
                        "主鍵 · "
                    } else if i.is_unique {
                        "唯一 · "
                    } else {
                        ""
                    };
                    let invalid = if i.is_valid { "" } else { " · 無效" };
                    NodeData {
                        label: i.name.clone(),
                        note: Some(format!("{flag}{} ({}){invalid}", i.method, i.columns)),
                        icon: kind_icon("index"),
                        dim: !i.is_valid,
                        kind: NodeKind::Leaf,
                        target: target(db, "index", i.oid, i.name),
                    }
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
                        (false, false) => Some("不可登入".to_owned()),
                        _ => None,
                    };
                    NodeData {
                        label: r.name.clone(),
                        note,
                        icon: kind_icon("role"),
                        dim: !r.can_login,
                        kind: NodeKind::Leaf,
                        target: target(&link.database, "role", r.oid, r.name),
                    }
                })
                .collect())
        }
        NodeKind::Leaf => Ok(Vec::new()),
    }
}

#[component]
fn TreeNode(link: LinkInfo, node: NodeData, depth: usize, current_db: RwSignal<String>) -> AnyView {
    let ws = expect_context::<Ws>();
    let expandable = !matches!(node.kind, NodeKind::Leaf);
    let expanded = RwSignal::new(false);
    let children = RwSignal::new(None::<Result<Vec<NodeData>, ApiError>>);
    let loading = RwSignal::new(false);
    let node = StoredValue::new(node);
    let link = StoredValue::new(link);

    let fetch = move || {
        loading.set(true);
        spawn_local(async move {
            let (link, node) = (link.get_value(), node.get_value());
            let result = load(&link, &node.kind, &node.label).await;
            children.set(Some(result));
            loading.set(false);
        });
    };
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
                fetch();
            }
        }
    };
    let activate = move || match node.with_value(|n| n.target.clone()) {
        Some(target) => ws.open_object(target),
        None => toggle(),
    };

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
        NodeKind::Roles => (Some("tree-roles"), "roles".to_owned()),
        _ => (data.target.as_ref().is_some_and(|t| t.kind == "role").then_some("tree-role"), "other".to_owned()),
    };
    let indent = format!("{}px", 8 + depth * 14);
    view! {
        <li class="tree-item">
            <div
                class="tree-row"
                data-tour=tour_target
                data-tour-node=tour_node
                class:dim=data.dim
                class:selected=selected
                aria-selected=move || selected().to_string()
                style:padding-left=indent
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
                    "▸"
                </span>
                {(!data.icon.is_empty()).then(|| view! { <span class="kind-icon">{data.icon}</span> })}
                <span class="tree-label">{data.label.clone()}</span>
                {data.note.clone().map(|note| view! { <span class="tree-note">{note}</span> })}
                <Show when=move || expandable && expanded.get()>
                    <button
                        class="icon-btn tree-refresh"
                        title="重新整理"
                        on:click=move |ev| {
                            ev.stop_propagation();
                            fetch();
                        }
                    >
                        "↻"
                    </button>
                </Show>
            </div>
            <Show when=move || expanded.get()>
                {move || match children.get() {
                    None => view! { <p class="tree-msg" style:padding-left=format!("{}px", 30 + depth * 14)>"載入中…"</p> }
                        .into_any(),
                    Some(Err(e)) => {
                        let detail = e.server_message.clone().or(e.diagnosis.as_ref().map(|d| d.message.clone()));
                        view! {
                            <p class="tree-msg error" style:padding-left=format!("{}px", 30 + depth * 14)>
                                {e.message.clone()}
                                {detail.map(|text| format!("：{text}"))}
                            </p>
                        }
                            .into_any()
                    }
                    Some(Ok(list)) if list.is_empty() => {
                        view! { <p class="tree-msg" style:padding-left=format!("{}px", 30 + depth * 14)>"（沒有項目）"</p> }
                            .into_any()
                    }
                    Some(Ok(list)) => {
                        view! {
                            <ul class="tree" class:loading=move || loading.get()>
                                {list
                                    .into_iter()
                                    .map(|child| {
                                        view! {
                                            <TreeNode link=link.get_value() node=child depth=depth + 1 current_db=current_db />
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        }
                            .into_any()
                    }
                }}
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
                placeholder=move || format!("搜尋 {} 的物件", current_db.get())
                bind:value=text
            />
            {move || {
                result
                    .get()
                    .map(|found| match found {
                        Err(e) => view! { <p class="tree-msg error">{e.message}</p> }.into_any(),
                        Ok(found) if found.items.is_empty() => view! { <p class="tree-msg">"找不到符合的物件"</p> }.into_any(),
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
                                                        <span class="kind-icon">{kind_icon(&item.kind)}</span>
                                                        <span class="tree-label">{name}</span>
                                                    </button>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                                {found.truncated.then(|| view! { <p class="tree-msg">"結果太多，只顯示前 30 筆"</p> })}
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
    let databases = RwSignal::new(None::<Result<Vec<DatabaseItem>, ApiError>>);
    let stored = StoredValue::new(link.clone());

    let fetch = move || {
        spawn_local(async move {
            let url = format!("/api/links/{}/databases", api::enc(&stored.with_value(|l| l.id.clone())));
            databases.set(Some(api::get::<Items<DatabaseItem>>(&url).await.map(|list| list.items)));
        });
    };
    fetch();

    let roles = group("角色", NodeKind::Roles);
    let tablespaces = group("表空間", NodeKind::DbGroup { db: link.database.clone(), kind: "tablespace" });
    let version = format!("PG {}", link.server_version);

    view! {
        <div class="link-tree" data-tour="link-tree">
            <p class="link-meta">
                <span>{version}</span>
                {if link.tls {
                    view! { <span class="tag ok">"已加密"</span> }.into_any()
                } else {
                    view! { <span class="tag plain">"未加密"</span> }.into_any()
                }}
                {link.ssl_downgraded.then(|| view! { <span class="tag warn" title="沒有完整驗證伺服器憑證">"TLS 降級"</span> })}
                <button
                    class="btn small"
                    data-tour-node="link-sql"
                    title="在目前展開的資料庫開 SQL 分頁（Ctrl+Alt+T）"
                    on:click=move |_| ws.open_sql(stored.get_value(), current_db.get_untracked())
                >
                    "SQL"
                </button>
                <button
                    class="btn small ghost"
                    data-tour-node="link-hba"
                    title="檢視伺服器的存取規則（pg_hba.conf）"
                    on:click=move |_| ws.open_hba(&stored.get_value())
                >
                    "規則"
                </button>
                <button
                    class="btn small ghost"
                    data-tour-node="link-wizard"
                    title="建立使用者、授權資料庫並產生存取規則"
                    on:click=move |_| ws.open_wizard(&stored.get_value())
                >
                    "精靈"
                </button>
                <button
                    class="btn small ghost"
                    data-tour-node="link-create"
                    title="在目前展開的資料庫建立資料表、索引或 schema"
                    on:click=move |_| ws.open_create(&stored.get_value(), current_db.get_untracked())
                >
                    "建立"
                </button>
                <button class="icon-btn" title="重新整理資料庫清單" on:click=move |_| fetch()>
                    "↻"
                </button>
            </p>
            <ObjectSearch link=link.clone() current_db=current_db />
            {move || match databases.get() {
                None => view! { <p class="tree-msg">"載入中…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="tree-msg error">{e.message}</p> }.into_any(),
                Some(Ok(list)) => {
                    view! {
                        <ul class="tree">
                            {list
                                .into_iter()
                                .map(|db| {
                                    let note = if db.is_template {
                                        Some("樣板".to_owned())
                                    } else if !db.can_connect {
                                        Some("無法連入".to_owned())
                                    } else {
                                        None
                                    };
                                    let link = stored.get_value();
                                    let node = NodeData {
                                        label: db.name.clone(),
                                        note,
                                        icon: kind_icon("database"),
                                        dim: db.is_template || !db.can_connect,
                                        kind: if db.can_connect { NodeKind::Database } else { NodeKind::Leaf },
                                        target: Some(ObjectRef {
                                            link_id: link.id.clone(),
                                            link_name: link.name.clone(),
                                            db: link.database.clone(),
                                            kind: "database".into(),
                                            oid: db.oid,
                                            name: db.name,
                                        }),
                                    };
                                    view! { <TreeNode link=link node=node depth=0 current_db=current_db /> }
                                })
                                .collect_view()}
                            <TreeNode link=stored.get_value() node=roles.clone() depth=0 current_db=current_db />
                            <TreeNode link=stored.get_value() node=tablespaces.clone() depth=0 current_db=current_db />
                        </ul>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
