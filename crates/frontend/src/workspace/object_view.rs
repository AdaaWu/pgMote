//! 物件定義分頁：SQL 定義與相依關係

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Definition, Dependencies, DependencyItem};

use super::{ObjectRef, Ws, data_view::DataView, tree::kind_icon};
use crate::{
    api,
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
    // 0 資料、1 SQL 定義、2 相依關係
    let sub = RwSignal::new(if has_data { 0_u8 } else { 1 });
    let copied = RwSignal::new(false);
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

    let info = object.get_value();
    view! {
        <section class="object-view">
            <header class="object-head">
                <span class="kind-icon big">{kind_icon(&info.kind)}</span>
                <div class="object-title">
                    <h1 class="mono">{move || definition.get().map(|d| d.qualified_name).unwrap_or_else(|| info.name.clone())}</h1>
                    <p class="muted">{kind_label(&info.kind)} " · " {info.link_name.clone()} " · " {info.db.clone()}</p>
                </div>
                <button class="btn small" title="重新讀取" on:click=move |_| load()>
                    "重新整理"
                </button>
            </header>
            <nav class="subtabs">
                {has_data
                    .then(|| {
                        view! {
                            <button class="nav-btn" class:active=move || sub.get() == 0 on:click=move |_| sub.set(0)>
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
                            <p class="muted small">"只列出資料庫、schema、資料表、檢視、索引、函式、角色七種物件。"</p>
                        }
                            .into_any()
                    }
                }}
            </div>
        </section>
    }
}
