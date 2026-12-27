//! 物件分頁：資料、結構、相依關係、SQL 定義、操作與匯入匯出

use crate::i18n::{t, tf, sql_comments};
use crate::icons::KindIcon;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DdlApplied, Definition, Dependencies, DependencyItem, Empty, Items, ObjectScript, PackageMember, Permission,
    RowCount, RowsRequest, TableProfile, TableRows,
};

use super::{
    ObjectRef, TabKind, Ws,
    data_view::DataView,
    flow::{Flow, FlowItem, FlowSide},
    ops_view::{Jump, OpsPanel, has_ops},
    stats_view::{StatsView, has_stats},
    structure_view::StructureView,
    transfer_view::TransferView,
};
use crate::{
    api,
    ctx::can,
    edb::{Experimental, is_edb},
    pages::debugger::DebugStart,
    ui::{ErrorBox, Menu, copy_text, number},
};

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "database" => t("資料庫"),
        "schema" => "Schema",
        "table" => t("資料表"),
        "view" => t("檢視"),
        "index" => t("索引"),
        "function" => t("函式"),
        "aggregate" => t("彙總函式"),
        "operator" => t("運算子"),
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
        "package" => "Package",
        "synonym" => "Synonym",
        "compound_trigger" => "Compound Trigger",
        "resource_group" => t("資源群組"),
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

/// 可以產生的語句樣板
fn scripts_for(kind: &str) -> Vec<(&'static str, &'static str)> {
    let select = ("select", t("查詢（SELECT）"));
    match kind {
        "table" | "view" | "foreign_table" => vec![
            select,
            ("insert", t("新增（INSERT）")),
            ("update", t("更新（UPDATE）")),
            ("delete", t("刪除（DELETE）")),
        ],
        "matview" => vec![select],
        "function" => vec![("call", t("執行"))],
        "package" => vec![
            ("replace_spec", t("修改規格")),
            ("replace_body", t("修改主體")),
            ("drop_body", t("只刪除主體")),
            ("drop", t("刪除")),
        ],
        "synonym" => vec![("replace", t("改指向")), ("owner", t("變更擁有者")), ("drop", t("刪除"))],
        "compound_trigger" => vec![
            ("replace", t("修改內容")),
            ("enable", t("啟用")),
            ("disable", t("停用")),
            ("rename", t("重新命名")),
            ("drop", t("刪除")),
        ],
        "resource_group" => vec![("limits", t("修改上限")), ("rename", t("重新命名")), ("drop", t("刪除"))],
        _ => vec![],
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
    let with_stats = has_stats(&object.kind);
    let scripts = scripts_for(&object.kind);
    let is_table = matches!(object.kind.as_str(), "table" | "view" | "matview" | "foreign_table");
    let edb = is_edb(&object.kind);
    let is_package = object.kind == "package";
    // 0 資料、1 SQL 定義、2 相依關係、3 操作、4 匯入匯出、5 結構、6 統計、7 成員
    let sub = RwSignal::new(match (has_data, has_structure) {
        (true, _) => 0_u8,
        (false, true) => 5,
        _ if is_package => 7,
        _ => 1,
    });
    let copied = RwSignal::new(false);
    let debugging = RwSignal::new(false);
    let counting = RwSignal::new(false);
    let counted = RwSignal::new(None::<RowCount>);
    let jump = RwSignal::new(None::<Jump>);
    let columns = RwSignal::new(None::<Vec<String>>);
    let can_debug = object.kind == "function" && can(Permission::Debugger);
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
        if edb {
            return;
        }
        spawn_local(async move {
            match api::get::<Dependencies>(&format!("{}/dependencies", base())).await {
                Ok(found) => dependencies.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    load();

    let table_url = move |step: &str| {
        object.with_value(|o| format!("/api/links/{}/db/{}/tables/{}/{step}", api::enc(&o.link_id), api::enc(&o.db), o.oid))
    };
    // 表單的欄位候選，第一次打開操作頁時才讀
    Effect::new(move |_| {
        if sub.get() != 3 || !is_table || columns.with_untracked(Option::is_some) {
            return;
        }
        columns.set(Some(Vec::new()));
        spawn_local(async move {
            let names = if has_structure {
                let found = api::get::<TableProfile>(&table_url("profile")).await;
                found.map(|p| p.columns.into_iter().map(|c| c.name).collect())
            } else {
                let request = RowsRequest { offset: 0, limit: 1, sort: Vec::new(), filters: Vec::new() };
                let found = api::post::<_, TableRows>(&table_url("rows"), &request).await;
                found.map(|r| r.columns.into_iter().map(|c| c.name).collect())
            };
            if let Ok(names) = names {
                columns.set(Some(names));
            }
        });
    });
    // 結構頁點了某個欄位的操作
    Effect::new(move |_| {
        if jump.with(Option::is_some) {
            sub.set(3);
        }
    });
    let count = move |_| {
        counting.set(true);
        counted.set(None);
        error.set(None);
        spawn_local(async move {
            match api::post::<_, RowCount>(&table_url("count"), &Empty {}).await {
                Ok(found) => counted.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
            counting.set(false);
        });
    };
    let script = Callback::new(move |action: &'static str| {
        spawn_local(async move {
            match api::get::<ObjectScript>(&format!("{}/script?action={action}", base())).await {
                Ok(found) => {
                    if let Some(o) = object.try_get_value() {
                        ws.open_sql_with(&o.link_id, o.db, sql_comments(&found.sql));
                    }
                }
                Err(e) => error.set(Some(e)),
            }
        });
    });

    let on_done = Callback::new(move |applied: DdlApplied| {
        if applied.dropped {
            let kind = TabKind::Object(object.get_value());
            let id = ws.tabs.with_untracked(|tabs| tabs.iter().find(|tab| tab.kind == kind).map(|tab| tab.id));
            if let Some(id) = id {
                ws.close_tab(id);
            }
        } else {
            columns.set(None);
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
                {move || {
                    counted
                        .get()
                        .map(|c| view! { <span class="tag info">{tf("實際 {0} 列 · {1} 毫秒", &[&number(c.rows), &c.elapsed_ms])}</span> })
                }}
                {is_table
                    .then(|| {
                        view! {
                            <button class="btn small" data-tour="object-count" title=t("逐列數出實際列數，最多等 60 秒") disabled=move || counting.get() on:click=count>
                                {move || if counting.get() { t("計算中…") } else { t("計算列數") }}
                            </button>
                        }
                    })}
                {(!scripts.is_empty()).then(|| view! { <Menu label=t("產生語句") icon="sql" items=scripts on_pick=script /> })}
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
                {with_stats
                    .then(|| {
                        view! {
                            <button class="nav-btn" data-tour="object-sub-stats" class:active=move || sub.get() == 6 on:click=move |_| sub.set(6)>
                                {t("統計")}
                            </button>
                        }
                    })}
                {is_package
                    .then(|| {
                        view! {
                            <button class="nav-btn" class:active=move || sub.get() == 7 on:click=move |_| sub.set(7)>
                                {t("成員")}
                            </button>
                        }
                    })}
                {(!edb)
                    .then(|| {
                        view! {
                            <button class="nav-btn" class:active=move || sub.get() == 2 on:click=move |_| sub.set(2)>
                                {t("相依關係")}
                            </button>
                        }
                    })}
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
            {edb.then(|| view! { <Experimental /> })}
            <ErrorBox error=error />
            {is_package
                .then(|| {
                    view! {
                        <div class="object-body" class:hidden=move || sub.get() != 7>
                            {move || {
                                definition.track();
                                view! { <PackageMembers object=object.get_value() /> }
                            }}
                        </div>
                    }
                })}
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
                        view! { <StructureView object=object.get_value() jump=jump /> }
                    }}
                </div>
            </Show>
            <Show when=move || sub.get() == 6>
                <div class="object-body">
                    {move || {
                        definition.track();
                        view! { <StatsView object=object.get_value() /> }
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
                            <OpsPanel
                                object=object.get_value()
                                jump=jump
                                columns=Signal::derive(move || columns.get().unwrap_or_default())
                                on_done=on_done
                            />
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

/// Package 裡的函式、程序與變數
#[component]
fn PackageMembers(object: ObjectRef) -> impl IntoView {
    let members = RwSignal::new(None::<Vec<PackageMember>>);
    let error = RwSignal::new(None::<ApiError>);
    spawn_local(async move {
        let url = format!("/api/links/{}/db/{}/packages/{}/members", api::enc(&object.link_id), api::enc(&object.db), object.oid);
        match api::get::<Items<PackageMember>>(&url).await {
            Ok(found) => {
                members.try_set(Some(found.items));
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        }
    });
    let kind = |kind: &str| match kind {
        "function" => t("函式"),
        "procedure" => t("程序"),
        _ => t("變數"),
    };
    view! {
        <ErrorBox error=error />
        {move || members.get().map(|list| {
            if list.is_empty() {
                return view! { <p class="empty">{t("規格裡沒有函式、程序或變數。")}</p> }.into_any();
            }
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead><tr><th>{t("種類")}</th><th>{t("名稱")}</th><th>{t("參數或型別")}</th><th>{t("回傳")}</th><th>{t("可見範圍")}</th></tr></thead>
                        <tbody>
                            {list
                                .into_iter()
                                .map(|m| view! {
                                    <tr>
                                        <td>{kind(&m.kind)}</td>
                                        <td class="mono">{m.name.clone()}</td>
                                        <td class="mono">{m.detail.clone()}</td>
                                        <td class="mono">{m.returns.clone().unwrap_or_else(|| "—".into())}</td>
                                        <td>
                                            {if m.public {
                                                view! { <span class="tag ok">{t("外部可用")}</span> }
                                            } else {
                                                view! { <span class="tag plain">{t("只在主體內")}</span> }
                                            }}
                                        </td>
                                    </tr>
                                })
                                .collect_view()}
                        </tbody>
                    </table>
                </div>
            }
                .into_any()
        })}
    }
}
