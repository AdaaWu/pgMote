//! 結構比對頁：比較兩個 schema，列出差異並產生同步腳本（只產生，不執行）

use crate::i18n::{t, sql_comments};
use std::collections::HashMap;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CompareDiagram, CompareItem, CompareRequest, CompareResult, CompareSide, DatabaseItem, Items, LinkInfo,
    SchemaItem,
};
use wasm_bindgen::JsCast;

use crate::{
    api,
    diagram::{self, Card, Line, Mark, Point},
    guide::{PageGuide, COMPARE},
    ctx::navigate,
    icons::{Icon, KindIcon},
    ui::{ErrorBox, NeedLink, copy_text, download},
    workspace::{Ws, kind_label},
};

/// 圖上的顏色：只有來源有用強調色、只有目標有用危險色、不同用琥珀色、相同用灰色
fn status_color(status: &str) -> &'static str {
    match status {
        "only_source" => "var(--accent)",
        "only_target" => "var(--danger)",
        "different" => "var(--warn)",
        _ => "var(--muted)",
    }
}

fn visible(diagram: &CompareDiagram, show_same: bool) -> Vec<&pgmote_shared::CompareTable> {
    diagram.tables.iter().filter(|t| show_same || t.status != "same").collect()
}

fn grid_layout(diagram: &CompareDiagram, show_same: bool) -> HashMap<String, Point> {
    let tables = visible(diagram, show_same);
    let place = |name: &str| tables.iter().position(|table| table.name == name);
    let sizes = tables.iter().map(|table| table.columns.len()).collect::<Vec<_>>();
    let edges = diagram.relations.iter().filter_map(|r| Some((place(&r.from)?, place(&r.to)?))).collect::<Vec<_>>();
    tables.iter().map(|table| table.name.clone()).zip(diagram::layout(&sizes, &edges)).collect()
}

fn render(
    diagram: &CompareDiagram,
    positions: &HashMap<String, Point>,
    show_same: bool,
    selected: Option<&str>,
) -> String {
    let mut body = String::new();
    let tables = visible(diagram, show_same);
    for relation in &diagram.relations {
        let find = |name: &str| tables.iter().find(|table| table.name == name).and_then(|table| positions.get(&table.name));
        if let (Some(from), Some(to)) = (find(&relation.from), find(&relation.to)) {
            body.push_str(&diagram::link(&relation.name, status_color(&relation.status), *from, 0, *to, 0));
        }
    }
    for table in &tables {
        let Some(at) = positions.get(&table.name) else { continue };
        let lines = table.columns.iter().map(|column| Line {
            mark: if column.pk { Mark::Key } else { Mark::None },
            name: &column.name,
            type_name: &column.type_name,
            color: if column.status == "same" { "var(--text)" } else { status_color(&column.status) },
        });
        let card = Card {
            id: table.name.clone(),
            title: table.name.clone(),
            color: status_color(&table.status),
            stroke_width: if selected == Some(table.name.as_str()) { 4 } else { 2 },
            dashed: false,
            lines: lines.collect(),
        };
        body.push_str(&diagram::card(&card, *at));
    }
    let size = diagram::extent(tables.iter().filter_map(|table| Some((*positions.get(&table.name)?, table.columns.len()))));
    diagram::svg(size, 1.0, &body)
}

fn status_text(status: &str) -> &'static str {
    match status {
        "only_source" => t("只有來源有"),
        "only_target" => t("只有目標有"),
        "different" => t("不同"),
        _ => t("相同"),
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
    let ws = expect_context::<Ws>();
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
                let wanted = ws.preferred_db(&id).filter(|name| list.iter().any(|d| d.name == *name));
                db.set(wanted.or_else(|| list.first().map(|d| d.name.clone())).unwrap_or_default());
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
                <span>{t("連線")}</span>
                <select prop:value=move || link.get() on:change=move |e| link.set(event_target_value(&e))>
                    {move || links.get().into_iter().map(|l| view! { <option value=l.id.clone() selected=link.get_untracked() == l.id>{l.name.clone()}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>{t("資料庫")}</span>
                <select prop:value=move || db.get() on:change=move |e| db.set(event_target_value(&e))>
                    {move || databases.get().into_iter().map(|d| view! { <option value=d.name.clone() selected=db.get_untracked() == d.name>{d.name.clone()}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>"Schema"</span>
                <select prop:value=move || schema.get() on:change=move |e| schema.set(event_target_value(&e))>
                    {move || schemas.get().into_iter().map(|s| view! { <option value=s.name.clone() selected=schema.get_untracked() == s.name>{s.name.clone()}</option> }).collect_view()}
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
    let loaded = RwSignal::new(false);
    let (src_link, src_db, src_schema) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let (dst_link, dst_db, dst_schema) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let include_drops = RwSignal::new(false);
    let running = RwSignal::new(false);
    let result = RwSignal::new(None::<CompareResult>);
    let filter = RwSignal::new(String::from("diff"));
    let selected = RwSignal::new(None::<usize>);
    let error = RwSignal::new(None::<ApiError>);
    let copied = RwSignal::new(false);
    let ws = expect_context::<Ws>();
    let graph = RwSignal::new(false);
    let show_same = RwSignal::new(false);
    let positions = RwSignal::new(HashMap::<String, (f64, f64)>::new());
    // 名稱、起點滑鼠位置、起點方塊位置
    let dragging = RwSignal::new(None::<(String, i32, i32, f64, f64)>);
    let ran_target = RwSignal::new((String::new(), String::new()));

    spawn_local(async move {
        if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
            let first = ws.preferred_link(&list.items);
            // 開了兩條以上連線時，目標預設成另一條
            let other = list.items.iter().map(|l| l.id.clone()).find(|id| *id != first);
            dst_link.set(other.unwrap_or_else(|| first.clone()));
            src_link.set(first);
            links.set(list.items);
        }
        loaded.set(true);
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
        ran_target.set((body.target.link_id.clone(), body.target.database.clone()));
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
    Effect::new(move |_| {
        let same = show_same.get();
        result.with(|r| positions.set(r.as_ref().map(|r| grid_layout(&r.diagram, same)).unwrap_or_default()));
    });
    let svg = move || {
        let same = show_same.get();
        let chosen = selected.get().and_then(|n| {
            result.with(|r| r.as_ref().and_then(|r| r.items.get(n)).filter(|i| i.kind == "table").map(|i| i.name.clone()))
        });
        result.with(|r| {
            r.as_ref().map(|r| positions.with(|p| render(&r.diagram, p, same, chosen.as_deref()))).unwrap_or_default()
        })
    };
    let on_down = move |e: leptos::ev::MouseEvent| {
        let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        let Ok(Some(group)) = target.closest("[data-card]") else { return };
        let Some(name) = group.get_attribute("data-card") else { return };
        if let Some((x, y)) = positions.with_untracked(|p| p.get(&name).copied()) {
            e.prevent_default();
            dragging.set(Some((name, e.client_x(), e.client_y(), x, y)));
        }
    };
    let on_move = move |e: leptos::ev::MouseEvent| {
        if let Some((name, sx, sy, x, y)) = dragging.get_untracked() {
            let nx = (x + (e.client_x() - sx) as f64).max(0.0);
            let ny = (y + (e.client_y() - sy) as f64).max(0.0);
            positions.update(|p| {
                p.insert(name, (nx, ny));
            });
        }
    };
    let on_up = move |e: leptos::ev::MouseEvent| {
        if let Some((name, sx, sy, _, _)) = dragging.get_untracked() {
            // 幾乎沒移動就當作點擊，等同點清單那一列
            if (e.client_x() - sx).abs() < 4 && (e.client_y() - sy).abs() < 4 {
                let found = result.with_untracked(|r| {
                    r.as_ref().and_then(|r| r.items.iter().position(|i| i.kind == "table" && i.name == name))
                });
                if found.is_some() {
                    selected.set(found);
                }
            }
        }
        dragging.set(None);
    };
    let script = move || result.with(|r| r.as_ref().map(|r| sql_comments(&r.script)).unwrap_or_default());

    view! {
        <div class="page wide compare-page">
            <div class="page-title"><h1>{t("結構比對")}</h1><PageGuide guide=&COMPARE /></div>
            <Show when=move || loaded.get() && links.with(Vec::is_empty)>
                <NeedLink />
            </Show>
            <div class="compare-sides" data-tour="compare-sides">
                <SidePicker title=t("來源") links=links link=src_link db=src_db schema=src_schema />
                <span class="compare-arrow" title=t("比對結果是讓目標變成和來源一樣")><Icon name="next" /></span>
                <SidePicker title=t("目標") links=links link=dst_link db=dst_db schema=dst_schema />
            </div>
            <div class="actions left">
                <label class="inline" data-tour="compare-drops">
                    <input
                        type="checkbox"
                        prop:checked=move || include_drops.get()
                        on:change=move |e| include_drops.set(event_target_checked(&e))
                    />
                    <span>{t("包含刪除語句")}</span>
                </label>
                <button
                    class="btn primary"
                    data-tour="compare-run"
                    prop:disabled=move || running.get() || src_schema.with(String::is_empty) || dst_schema.with(String::is_empty)
                    on:click=run
                >
                    {move || if running.get() { t("比對中…") } else { t("比對") }}
                </button>
            </div>
            <ErrorBox error=error />
            {move || {
                result.with(|r| {
                    r.as_ref().map(|r| {
                        let s = &r.summary;
                        view! {
                            <div class="compare-summary">
                                {[("only_source", t("只有來源有"), s.only_source), ("only_target", t("只有目標有"), s.only_target), ("different", t("不同"), s.different), ("same", t("相同"), s.same)]
                                    .into_iter()
                                    .map(|(status, label, count)| {
                                        view! {
                                            <div class=format!("compare-stat {status}")>
                                                <span class="fact-value">{count}</span>
                                                <span>{label}</span>
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                            {(s.only_source + s.only_target + s.different == 0).then(|| view! {
                                <p class="notice ok with-icon"><Icon name="check" />{t("兩邊結構相同，不需要同步。")}</p>
                            })}
                        }
                    })
                })
            }}
            <Show when=move || result.with(Option::is_some)>
                <div class="actions left">
                    <div class="segmented" role="group" aria-label=t("顯示方式")>
                        <button class:active=move || !graph.get() on:click=move |_| graph.set(false)>
                            <Icon name="index" />
                            {t("清單")}
                        </button>
                        <button class:active=move || graph.get() on:click=move |_| graph.set(true)>
                            <Icon name="erd" />
                            {t("圖")}
                        </button>
                    </div>
                    <Show when=move || graph.get()>
                        <label class="inline">
                            <input
                                type="checkbox"
                                prop:checked=move || show_same.get()
                                on:change=move |e| show_same.set(event_target_checked(&e))
                            />
                            <span>{t("顯示相同")}</span>
                        </label>
                    </Show>
                </div>
                <Show when=move || graph.get()>
                    <p class="muted small">{t("拖曳方塊可移動，點方塊在下方看該物件的定義；紫色只有來源有、紅色只有目標有、琥珀色不同、灰色相同。")}</p>
                    <div class="compare-canvas" on:mousedown=on_down on:mousemove=on_move on:mouseup=on_up on:mouseleave=on_up inner_html=svg></div>
                </Show>
                <label class="field compare-filter" class:hidden=move || graph.get()>
                    <span>{t("篩選")}</span>
                    <select prop:value=move || filter.get() on:change=move |e| filter.set(event_target_value(&e))>
                        <option value="diff">{t("有差異的（隱藏相同）")}</option>
                        <option value="all">{t("全部")}</option>
                        <option value="only_source">{t("只有來源有")}</option>
                        <option value="only_target">{t("只有目標有")}</option>
                        <option value="different">{t("不同")}</option>
                        <option value="same">{t("相同")}</option>
                    </select>
                </label>
                <div class="table-wrap">
                <table class="data" class:hidden=move || graph.get()>
                    <thead>
                        <tr>
                            <th>{t("種類")}</th>
                            <th>{t("名稱")}</th>
                            <th>{t("狀態")}</th>
                            <th>{t("破壞性")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            let list = rows();
                            if list.is_empty() {
                                return view! { <tr><td colspan="4" class="muted">{t("沒有符合的物件")}</td></tr> }.into_any();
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
                                            <td>
                                                <span class="with-icon">
                                                    <KindIcon kind=i.kind.clone() />
                                                    {kind_label(&i.kind)}
                                                </span>
                                            </td>
                                            <td>{i.name.clone()}</td>
                                            <td><span class=format!("compare-count {status}")>{status_text(&i.status)}</span></td>
                                            <td>{if i.destructive { t("是") } else { "" }}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </tbody>
                </table>
                </div>
                {move || {
                    selected
                        .get()
                        .and_then(|n| result.with(|r| r.as_ref().and_then(|r| r.items.get(n).cloned())))
                        .map(|i| {
                            let statements = i.statements.join("\n");
                            view! {
                                <div class="compare-detail">
                                    <h3 class="with-icon"><KindIcon kind=i.kind.clone() />{format!("{} {}", kind_label(&i.kind), i.name)}</h3>
                                    <div class="compare-panes">
                                        {sql_pane(t("來源"), i.source_sql.clone(), t("來源沒有這個物件"))}
                                        {sql_pane(t("目標"), i.target_sql.clone(), t("目標沒有這個物件"))}
                                    </div>
                                    <h4>{t("讓目標變成和來源一樣的語句")}</h4>
                                    {if statements.is_empty() {
                                        view! { <p class="muted">{t("沒有需要執行的語句")}</p> }.into_any()
                                    } else {
                                        view! { <pre class="code">{statements}</pre> }.into_any()
                                    }}
                                </div>
                            }
                        })
                }}
                <h3>{t("同步腳本")}</h3>
                <div class="actions left">
                    <button
                        class="btn"
                        on:click=move |_| {
                            copy_text(&script());
                            copied.set(true);
                        }
                    >
                        {move || if copied.get() { t("已複製") } else { t("複製") }}
                    </button>
                    <button class="btn" on:click=move |_| download("schema-sync.sql", "text/plain", &script())>{t("下載")}</button>
                    <button
                        class="btn"
                        on:click=move |_| {
                            let (link_id, database) = ran_target.get_untracked();
                            ws.open_sql_with(&link_id, database, script());
                            navigate("/");
                        }
                    >
                        {t("在 SQL 分頁開啟")}
                    </button>
                    <span class="muted small">{t("腳本不會自動執行，請貼到 SQL 分頁檢查後再跑")}</span>
                </div>
                <textarea class="code compare-script" rows="14" readonly prop:value=script></textarea>
            </Show>
        </div>
    }
}
