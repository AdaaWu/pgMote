//! 物件定義分頁：SQL 定義與相依關係

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, DdlApplied, Definition, Dependencies, DependencyItem};

use super::{
    ObjectRef, TabKind, Ws,
    data_view::DataView,
    ops_view::{OpsPanel, has_ops},
    transfer_view::TransferView,
    tree::kind_icon,
};
use crate::{
    api,
    pages::debugger::DebugStart,
    ui::{ErrorBox, copy_text},
};

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "database" => "資料庫",
        "schema" => "Schema",
        "table" => "資料表",
        "view" => "檢視",
        "index" => "索引",
        "function" => "函式",
        "role" => "角色",
        "sequence" => "序列",
        "type" => "型別",
        "domain" => "Domain",
        "extension" => "擴充套件",
        "matview" => "具體化檢視",
        "constraint" => "約束",
        "rule" => "規則",
        "tablespace" => "表空間",
        "collation" => "定序",
        "cast" => "轉型",
        "statistics" => "擴充統計",
        "trigger" => "觸發器",
        "event_trigger" => "事件觸發器",
        "language" => "程序語言",
        "policy" => "原則",
        "publication" => "發布",
        "subscription" => "訂閱",
        "fdw" => "外部資料包裝器",
        "foreign_server" => "外部伺服器",
        "foreign_table" => "外部資料表",
        "user_mapping" => "使用者對應",
        "ts_config" => "全文檢索設定",
        "ts_dictionary" => "全文檢索字典",
        "ts_parser" => "全文檢索解析器",
        "ts_template" => "全文檢索樣板",
        _ => "物件",
    }
}

fn dep_type_label(dep_type: &str) -> &'static str {
    match dep_type {
        "auto" => "自動（隨它一起刪除）",
        "internal" => "內部（它的一部分）",
        _ => "一般（刪除它需要連帶刪除）",
    }
}

#[component]
fn DependencyList(
    title: &'static str,
    empty: &'static str,
    items: Vec<DependencyItem>,
    origin: ObjectRef,
) -> impl IntoView {
    let ws = expect_context::<Ws>();
    view! {
        <h3>{title} " (" {items.len()} ")"</h3>
        {if items.is_empty() {
            view! { <p class="muted">{empty}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>"種類"</th>
                                <th>"物件"</th>
                                <th>"相依類型"</th>
                            </tr>
                        </thead>
                        <tbody>
                            {items
                                .into_iter()
                                .map(|item| {
                                    let target = ObjectRef {
                                        kind: item.kind.clone(),
                                        oid: item.oid,
                                        name: item.qualified_name.clone(),
                                        ..origin.clone()
                                    };
                                    view! {
                                        <tr>
                                            <td>
                                                <span class="kind-icon">{kind_icon(&item.kind)}</span>
                                                " "
                                                {kind_label(&item.kind)}
                                            </td>
                                            <td>
                                                <button class="link-btn mono" on:click=move |_| ws.open_object(target.clone())>
                                                    {item.qualified_name.clone()}
                                                </button>
                                            </td>
                                            <td>{dep_type_label(&item.dep_type)}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()}
                        </tbody>
                    </table>
                </div>
            }
                .into_any()
        }}
    }
}

#[component]
pub fn ObjectView(object: ObjectRef) -> impl IntoView {
    let definition = RwSignal::new(None::<Definition>);
    let dependencies = RwSignal::new(None::<Dependencies>);
    let error = RwSignal::new(None::<ApiError>);
    let has_data = matches!(object.kind.as_str(), "table" | "view");
    let ws = expect_context::<Ws>();
    let with_ops = has_ops(&object.kind);
    let with_transfer = matches!(object.kind.as_str(), "table" | "view" | "matview" | "foreign_table");
    // 0 資料、1 SQL 定義、2 相依關係、3 操作、4 匯入匯出
    let sub = RwSignal::new(if has_data { 0_u8 } else { 1 });
    let copied = RwSignal::new(false);
    let debugging = RwSignal::new(false);
    let can_debug = object.kind == "function";
    let object = StoredValue::new(object);

    let base = move || {
        object.with_value(|o| {
            format!(
                "/api/links/{}/db/{}/objects/{}/{}",
                api::enc(&o.link_id),
                api::enc(&o.db),
                api::enc(&o.kind),
                o.oid
            )
        })
    };
    let load = move || {
        error.set(None);
        spawn_local(async move {
            match api::get::<Definition>(&format!("{}/definition", base())).await {
                Ok(found) => definition.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
        spawn_local(async move {
            match api::get::<Dependencies>(&format!("{}/dependencies", base())).await {
                Ok(found) => dependencies.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    load();

    let on_done = Callback::new(move |applied: DdlApplied| {
        if applied.dropped {
            let kind = TabKind::Object(object.get_value());
            let id = ws.tabs.with_untracked(|tabs| tabs.iter().find(|tab| tab.kind == kind).map(|tab| tab.id));
            if let Some(id) = id {
                ws.close_tab(id);
            }
        } else {
            load();
        }
    });

    let info = object.get_value();
    view! {
        <section class="object-view">
            <header class="object-head" data-tour=format!("object-{}", info.kind)>
                <span class="kind-icon big">{kind_icon(&info.kind)}</span>
                <div class="object-title">
                    <h1 class="mono">{move || definition.get().map(|d| d.qualified_name).unwrap_or_else(|| info.name.clone())}</h1>
                    <p class="muted">{kind_label(&info.kind)} " · " {info.link_name.clone()} " · " {info.db.clone()}</p>
                </div>
                {can_debug
                    .then(|| {
                        view! {
                            <button class="btn small" title="逐步執行這個函式，看變數與堆疊" data-tour="object-debug" on:click=move |_| debugging.set(true)>
                                "除錯"
                            </button>
                        }
                    })}
                <button class="btn small" title="重新讀取" on:click=move |_| load()>
                    "重新整理"
                </button>
            </header>
            <Show when=move || debugging.get()>
                {move || {
                    let o = object.get_value();
                    view! { <DebugStart link_id=o.link_id db=o.db oid=o.oid on_close=move |_| debugging.set(false) /> }
                }}
            </Show>
            <nav class="subtabs" data-tour="object-subtabs">
                {has_data
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-data" class:active=move || sub.get() == 0 on:click=move |_| sub.set(0)>
                                "資料"
                            </button>
                        }
                    })}
                <button class="nav-btn" class:active=move || sub.get() == 1 on:click=move |_| sub.set(1)>
                    "SQL 定義"
                </button>
                <button class="nav-btn" class:active=move || sub.get() == 2 on:click=move |_| sub.set(2)>
                    "相依關係"
                </button>
                {with_ops
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-ops" class:active=move || sub.get() == 3 on:click=move |_| sub.set(3)>
                                "操作"
                            </button>
                        }
                    })}
                {with_transfer
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-transfer" class:active=move || sub.get() == 4 on:click=move |_| sub.set(4)>
                                "匯入匯出"
                            </button>
                        }
                    })}
            </nav>
            <ErrorBox error=error />
            {has_data
                .then(|| {
                    view! {
                        <div class="object-body" class:hidden=move || sub.get() != 0>
                            <DataView link_id=info.link_id.clone() db=info.db.clone() oid=info.oid />
                        </div>
                    }
                })}
            <div class="object-body" class:hidden=move || sub.get() != 1>
                <div class="code-actions">
                    <span class="muted">"可直接執行的建立語句"</span>
                    <button
                        class="btn small"
                        on:click=move |_| {
                            if let Some(found) = definition.get_untracked() {
                                copy_text(&found.sql);
                                copied.set(true);
                            }
                        }
                    >
                        {move || if copied.get() { "已複製" } else { "複製" }}
                    </button>
                    <button
                        class="btn small"
                        on:click=move |_| {
                            if let Some(found) = definition.get_untracked() {
                                let o = object.get_value();
                                ws.open_sql_with(&o.link_id, o.db, found.sql);
                            }
                        }
                    >
                        "在 SQL 分頁開啟"
                    </button>
                </div>
                <pre class="code">{move || definition.get().map(|d| d.sql).unwrap_or_else(|| "載入中…".into())}</pre>
            </div>
            <div class="object-body" class:hidden=move || sub.get() != 2>
                {move || match dependencies.get() {
                    None => view! { <p class="muted">"載入中…"</p> }.into_any(),
                    Some(found) => {
                        view! {
                            <DependencyList
                                title="它依賴的物件"
                                empty="沒有依賴其他物件。"
                                items=found.depends_on
                                origin=object.get_value()
                            />
                            <DependencyList
                                title="依賴它的物件"
                                empty="沒有其他物件依賴它。"
                                items=found.dependents
                                origin=object.get_value()
                            />
                            <p class="muted small">"列出可在物件樹開啟的物件種類。"</p>
                        }
                            .into_any()
                    }
                }}
            </div>
            {with_ops
                .then(|| {
                    view! {
                        <div class="object-body" class:hidden=move || sub.get() != 3>
                            <OpsPanel object=object.get_value() on_done=on_done />
                        </div>
                    }
                })}
            {with_transfer
                .then(|| {
                    view! {
                        <div class="object-body" class:hidden=move || sub.get() != 4>
                            <TransferView object=object.get_value() />
                        </div>
                    }
                })}
        </section>
    }
}
