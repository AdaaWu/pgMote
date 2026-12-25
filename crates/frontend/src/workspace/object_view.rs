//! 物件分頁：資料、結構、相依關係、SQL 定義、操作與匯入匯出

use crate::i18n::{sql_comments, t};
use crate::icons::KindIcon;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, DdlApplied, Definition, Dependencies, DependencyItem};

use super::{
    ObjectRef, TabKind, Ws,
    data_view::DataView,
    flow::{Flow, FlowItem, FlowSide},
    ops_view::{OpsPanel, has_ops},
    structure_view::StructureView,
    transfer_view::TransferView,
};
use crate::{
    api,
    pages::debugger::DebugStart,
    ui::{ErrorBox, copy_text},
};

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "database" => t("資料庫"),
        "schema" => "Schema",
        "table" => t("資料表"),
        "view" => t("檢視"),
        "index" => t("索引"),
        "function" => t("函式"),
        "procedure" => t("程序"),
        "trigger_function" => t("觸發函式"),
        "role" => t("角色"),
        "sequence" => t("序列"),
        "type" => t("型別"),
        "domain" => "Domain",
        "extension" => t("擴充套件"),
        "matview" => t("具體化檢視"),
        "constraint" => t("約束"),
        "rule" => t("規則"),
        "tablespace" => t("表空間"),
        "collation" => t("定序"),
        "cast" => t("轉型"),
        "statistics" => t("擴充統計"),
        "trigger" => t("觸發器"),
        "event_trigger" => t("事件觸發器"),
        "language" => t("程序語言"),
        "policy" => t("原則"),
        "publication" => t("發布"),
        "subscription" => t("訂閱"),
        "fdw" => t("外部資料包裝器"),
        "foreign_server" => t("外部伺服器"),
        "foreign_table" => t("外部資料表"),
        "user_mapping" => t("使用者對應"),
        "ts_config" => t("全文檢索設定"),
        "ts_dictionary" => t("全文檢索字典"),
        "ts_parser" => t("全文檢索解析器"),
        "ts_template" => t("全文檢索樣板"),
        _ => t("物件"),
    }
}

fn dep_type_label(dep_type: &str) -> &'static str {
    match dep_type {
        "auto" => t("自動（隨它一起刪除）"),
        "internal" => t("內部（它的一部分）"),
        _ => t("一般（刪除它需要連帶刪除）"),
    }
}

/// 相依物件轉成流向圖上的項目
fn flow_items(origin: &ObjectRef, items: Vec<DependencyItem>) -> Vec<FlowItem> {
    let item = |d: DependencyItem| FlowItem {
        detail: dep_type_label(&d.dep_type).to_owned(),
        target: ObjectRef { kind: d.kind, oid: d.oid, name: d.qualified_name, ..origin.clone() },
    };
    items.into_iter().map(item).collect()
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
    let has_structure = matches!(object.kind.as_str(), "table" | "matview");
    // 0 資料、1 SQL 定義、2 相依關係、3 操作、4 匯入匯出、5 結構
    let sub = RwSignal::new(match (has_data, has_structure) {
        (true, _) => 0_u8,
        (false, true) => 5,
        _ => 1,
    });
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
                <div class="object-icon"><KindIcon kind=info.kind.clone() /></div>
                <div class="object-title">
                    <h1 class="mono">{move || definition.get().map(|d| d.qualified_name).unwrap_or_else(|| info.name.clone())}</h1>
                    <p class="muted">{kind_label(&info.kind)} " · " {info.link_name.clone()} " · " {info.db.clone()}</p>
                </div>
                {can_debug
                    .then(|| {
                        view! {
                            <button class="btn small" title=t("逐步執行這個函式，看變數與堆疊") data-tour="object-debug" on:click=move |_| debugging.set(true)>
                                {t("除錯")}
                            </button>
                        }
                    })}
                <button class="btn small" title=t("重新讀取") on:click=move |_| load()>
                    {t("重新整理")}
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
                                {t("資料")}
                            </button>
                        }
                    })}
                {has_structure
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-structure" class:active=move || sub.get() == 5 on:click=move |_| sub.set(5)>
                                {t("結構")}
                            </button>
                        }
                    })}
                <button class="nav-btn" class:active=move || sub.get() == 2 on:click=move |_| sub.set(2)>
                    {t("相依關係")}
                </button>
                <button class="nav-btn" class:active=move || sub.get() == 1 on:click=move |_| sub.set(1)>
                    {t("SQL 定義")}
                </button>
                {with_ops
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-ops" class:active=move || sub.get() == 3 on:click=move |_| sub.set(3)>
                                {t("操作")}
                            </button>
                        }
                    })}
                {with_transfer
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-transfer" class:active=move || sub.get() == 4 on:click=move |_| sub.set(4)>
                                {t("匯入匯出")}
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
            // 切到結構頁才讀，重新整理時也跟著重讀
            <Show when=move || sub.get() == 5>
                <div class="object-body">
                    {move || {
                        definition.track();
                        view! { <StructureView object=object.get_value() /> }
                    }}
                </div>
            </Show>
            <div class="object-body" class:hidden=move || sub.get() != 1>
                <div class="code-actions">
                    <span class="muted spacer">{t("可直接執行的建立語句")}</span>
                    <button
                        class="btn small"
                        on:click=move |_| {
                            if let Some(found) = definition.get_untracked() {
                                copy_text(&sql_comments(&found.sql));
                                copied.set(true);
                            }
                        }
                    >
                        {move || if copied.get() { t("已複製") } else { t("複製") }}
                    </button>
                    <button
                        class="btn small"
                        on:click=move |_| {
                            if let Some(found) = definition.get_untracked() {
                                let o = object.get_value();
                                ws.open_sql_with(&o.link_id, o.db, sql_comments(&found.sql));
                            }
                        }
                    >
                        {t("在 SQL 分頁開啟")}
                    </button>
                </div>
                <pre class="code">{move || definition.get().map(|d| sql_comments(&d.sql)).unwrap_or_else(|| t("載入中…").into())}</pre>
            </div>
            <div class="object-body" class:hidden=move || sub.get() != 2>
                {move || match dependencies.get() {
                    None => view! { <p class="muted">{t("載入中…")}</p> }.into_any(),
                    Some(found) => {
                        let origin = object.get_value();
                        let left = FlowSide {
                            title: t("它用到的物件"),
                            empty: t("沒有用到其他物件。"),
                            items: flow_items(&origin, found.depends_on),
                        };
                        let right = FlowSide {
                            title: t("用到它的物件"),
                            empty: t("沒有其他物件用到它，可以放心修改。"),
                            items: flow_items(&origin, found.dependents),
                        };
                        view! {
                            <Flow object=origin left=left right=right />
                            <p class="muted">{t("這裡列出可在物件樹開啟的物件種類。")}</p>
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
