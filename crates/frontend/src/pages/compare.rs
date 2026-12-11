//! 結構比對頁：比較兩個 schema，列出差異並產生同步腳本（只產生，不執行）

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CompareItem, CompareRequest, CompareResult, CompareSide, DatabaseItem, Items, LinkInfo, SchemaItem,
};

use crate::{
    api,
    ui::{ErrorBox, copy_text, download},
};

fn status_text(status: &str) -> &'static str {
    match status {
        "only_source" => "只有來源有",
        "only_target" => "只有目標有",
        "different" => "不同",
        _ => "相同",
    }
}

/// 一邊的選單：連線、資料庫、schema 名稱
#[component]
fn SidePicker(
    title: &'static str,
    links: RwSignal<Vec<LinkInfo>>,
    link: RwSignal<String>,
    db: RwSignal<String>,
    schema: RwSignal<String>,
) -> impl IntoView {
    let databases = RwSignal::new(Vec::<DatabaseItem>::new());
    let schemas = RwSignal::new(Vec::<SchemaItem>::new());
    Effect::new(move |_| {
        let id = link.get();
        databases.set(Vec::new());
        db.set(String::new());
        if id.is_empty() {
            return;
        }
        spawn_local(async move {
            if let Ok(list) = api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&id))).await {
                let list: Vec<_> = list.items.into_iter().filter(|d| d.can_connect && !d.is_template).collect();
                db.set(list.first().map(|d| d.name.clone()).unwrap_or_default());
                databases.set(list);
            }
        });
    });
    Effect::new(move |_| {
        let (id, name) = (link.get(), db.get());
        schemas.set(Vec::new());
        schema.set(String::new());
        if name.is_empty() {
            return;
        }
        spawn_local(async move {
            let url = format!("/api/links/{}/db/{}/schemas", api::enc(&id), api::enc(&name));
            if let Ok(list) = api::get::<Items<SchemaItem>>(&url).await {
                let list: Vec<_> = list.items.into_iter().filter(|s| !s.is_system).collect();
                schema.set(list.iter().find(|s| s.name == "public").or(list.first()).map(|s| s.name.clone()).unwrap_or_default());
                schemas.set(list);
            }
        });
    });
    view! {
        <fieldset class="compare-side">
            <legend>{title}</legend>
            <label class="field">
                <span>"連線"</span>
                <select prop:value=move || link.get() on:change=move |e| link.set(event_target_value(&e))>
                    {move || links.get().into_iter().map(|l| view! { <option value=l.id.clone()>{l.name.clone()}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>"資料庫"</span>
                <select prop:value=move || db.get() on:change=move |e| db.set(event_target_value(&e))>
                    {move || databases.get().into_iter().map(|d| view! { <option value=d.name.clone()>{d.name.clone()}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>"Schema"</span>
                <select prop:value=move || schema.get() on:change=move |e| schema.set(event_target_value(&e))>
                    {move || schemas.get().into_iter().map(|s| view! { <option value=s.name.clone()>{s.name.clone()}</option> }).collect_view()}
                </select>
            </label>
        </fieldset>
    }
}

fn sql_pane(title: &'static str, sql: Option<String>, missing: &'static str) -> impl IntoView {
    view! {
        <div class="compare-pane">
            <h4>{title}</h4>
            {match sql {
                Some(text) => view! { <pre class="code">{text}</pre> }.into_any(),
                None => view! { <p class="muted">{missing}</p> }.into_any(),
            }}
        </div>
    }
}

#[component]
pub fn CompareView() -> impl IntoView {
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let (src_link, src_db, src_schema) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let (dst_link, dst_db, dst_schema) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let include_drops = RwSignal::new(false);
    let running = RwSignal::new(false);
    let result = RwSignal::new(None::<CompareResult>);
    let filter = RwSignal::new(String::from("diff"));
    let selected = RwSignal::new(None::<usize>);
    let error = RwSignal::new(None::<ApiError>);
    let copied = RwSignal::new(false);

    spawn_local(async move {
        if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
            let first = list.items.first().map(|l| l.id.clone()).unwrap_or_default();
            src_link.set(first.clone());
            dst_link.set(first);
            links.set(list.items);
        }
    });

    let run = move |_| {
        if running.get_untracked() {
            return;
        }
        let body = CompareRequest {
            source: CompareSide {
                link_id: src_link.get_untracked(),
                database: src_db.get_untracked(),
                schema: src_schema.get_untracked(),
            },
            target: CompareSide {
                link_id: dst_link.get_untracked(),
                database: dst_db.get_untracked(),
                schema: dst_schema.get_untracked(),
            },
            include_drops: include_drops.get_untracked(),
        };
        running.set(true);
        error.set(None);
        selected.set(None);
        copied.set(false);
        spawn_local(async move {
            match api::post::<_, CompareResult>("/api/compare", &body).await {
                Ok(found) => result.set(Some(found)),
                Err(e) => {
                    result.set(None);
                    error.set(Some(e));
                }
            }
            running.set(false);
        });
    };

    let rows = move || {
        let wanted = filter.get();
        result.with(|r| {
            r.as_ref()
                .map(|r| {
                    r.items
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| match wanted.as_str() {
                            "all" => true,
                            "diff" => i.status != "same",
                            other => i.status == other,
                        })
                        .map(|(n, i)| (n, i.clone()))
                        .collect::<Vec<(usize, CompareItem)>>()
                })
                .unwrap_or_default()
        })
    };
    let script = move || result.with(|r| r.as_ref().map(|r| r.script.clone()).unwrap_or_default());

    view! {
        <div class="page wide compare-page">
            <h2>"結構比對"</h2>
            {move || links.with(|l| l.is_empty()).then(|| view! { <p class="muted">"請先在工作區開啟連線。"</p> })}
            <div class="compare-sides">
                <SidePicker title="來源" links=links link=src_link db=src_db schema=src_schema />
                <SidePicker title="目標" links=links link=dst_link db=dst_db schema=dst_schema />
            </div>
            <div class="actions left">
                <label class="compare-check">
                    <input
                        type="checkbox"
                        prop:checked=move || include_drops.get()
                        on:change=move |e| include_drops.set(event_target_checked(&e))
                    />
                    <span>"包含刪除語句"</span>
                </label>
                <button
                    class="btn primary"
                    prop:disabled=move || running.get() || src_schema.with(String::is_empty) || dst_schema.with(String::is_empty)
                    on:click=run
                >
                    {move || if running.get() { "比對中…" } else { "比對" }}
                </button>
            </div>
            <ErrorBox error=error />
            {move || {
                result.with(|r| {
                    r.as_ref().map(|r| {
                        let s = &r.summary;
                        view! {
                            <p class="compare-summary">
                                <span class="compare-count only_source">{format!("只有來源有 {}", s.only_source)}</span>
                                <span class="compare-count only_target">{format!("只有目標有 {}", s.only_target)}</span>
                                <span class="compare-count different">{format!("不同 {}", s.different)}</span>
                                <span class="compare-count same">{format!("相同 {}", s.same)}</span>
                            </p>
                        }
                    })
                })
            }}
            <Show when=move || result.with(Option::is_some)>
                <label class="field">
                    <span>"篩選"</span>
                    <select prop:value=move || filter.get() on:change=move |e| filter.set(event_target_value(&e))>
                        <option value="diff">"有差異的（隱藏相同）"</option>
                        <option value="all">"全部"</option>
                        <option value="only_source">"只有來源有"</option>
                        <option value="only_target">"只有目標有"</option>
                        <option value="different">"不同"</option>
                        <option value="same">"相同"</option>
                    </select>
                </label>
                <table class="compare-list">
                    <thead>
                        <tr>
                            <th>"種類"</th>
                            <th>"名稱"</th>
                            <th>"狀態"</th>
                            <th>"破壞性"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            let list = rows();
                            if list.is_empty() {
                                return view! { <tr><td colspan="4" class="muted">"沒有符合的物件"</td></tr> }.into_any();
                            }
                            list.into_iter()
                                .map(|(n, i)| {
                                    let status = i.status.clone();
                                    view! {
                                        <tr
                                            class="compare-row"
                                            class:selected=move || selected.get() == Some(n)
                                            on:click=move |_| selected.set(Some(n))
                                        >
                                            <td>{i.kind.clone()}</td>
                                            <td>{i.name.clone()}</td>
                                            <td><span class=format!("compare-count {status}")>{status_text(&i.status)}</span></td>
                                            <td>{if i.destructive { "是" } else { "" }}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </tbody>
                </table>
                {move || {
                    selected
                        .get()
                        .and_then(|n| result.with(|r| r.as_ref().and_then(|r| r.items.get(n).cloned())))
                        .map(|i| {
                            let statements = i.statements.join("\n");
                            view! {
                                <div class="compare-detail">
                                    <h3>{format!("{} {}", i.kind, i.name)}</h3>
                                    <div class="compare-panes">
                                        {sql_pane("來源", i.source_sql.clone(), "來源沒有這個物件")}
                                        {sql_pane("目標", i.target_sql.clone(), "目標沒有這個物件")}
                                    </div>
                                    <h4>"讓目標變成和來源一樣的語句"</h4>
                                    {if statements.is_empty() {
                                        view! { <p class="muted">"沒有需要執行的語句"</p> }.into_any()
                                    } else {
                                        view! { <pre class="code">{statements}</pre> }.into_any()
                                    }}
                                </div>
                            }
                        })
                }}
                <h3>"同步腳本"</h3>
                <div class="actions left">
                    <button
                        class="btn"
                        on:click=move |_| {
                            copy_text(&script());
                            copied.set(true);
                        }
                    >
                        {move || if copied.get() { "已複製" } else { "複製" }}
                    </button>
                    <button class="btn" on:click=move |_| download("schema-sync.sql", "text/plain", &script())>"下載"</button>
                    <span class="muted small">"腳本不會自動執行，請貼到 SQL 分頁檢查後再跑"</span>
                </div>
                <textarea class="code compare-script" rows="14" readonly prop:value=script></textarea>
            </Show>
        </div>
    }
}
