//! 結構比對頁：比較兩個 schema，列出差異並產生同步腳本（只產生，不執行）

use std::collections::HashMap;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CompareDiagram, CompareItem, CompareRequest, CompareResult, CompareSide, DatabaseItem, Items, LinkInfo,
    SchemaItem,
};
use wasm_bindgen::JsCast;

use crate::{
    api,
    guide::{PageGuide, COMPARE},
    ctx::navigate,
    ui::{ErrorBox, copy_text, download},
    workspace::Ws,
};

const WIDTH: f64 = 260.0;
const HEAD: f64 = 26.0;
const ROW: f64 = 18.0;

fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn height(columns: usize) -> f64 {
    HEAD + ROW * columns.max(1) as f64 + 6.0
}

/// 圖上的顏色：只有來源有用強調色、只有目標有用危險色、不同用琥珀色、相同用灰色
fn status_color(status: &str) -> &'static str {
    match status {
        "only_source" => "#b6a4f5",
        "only_target" => "#f87171",
        "different" => "#e0b341",
        _ => "#888888",
    }
}

fn visible(diagram: &CompareDiagram, show_same: bool) -> Vec<&pgmote_shared::CompareTable> {
    diagram.tables.iter().filter(|t| show_same || t.status != "same").collect()
}

/// 初始位置：排成方格
fn grid_layout(diagram: &CompareDiagram, show_same: bool) -> HashMap<String, (f64, f64)> {
    let tables = visible(diagram, show_same);
    let per_row = (tables.len() as f64).sqrt().ceil().max(1.0) as usize;
    let mut positions = HashMap::new();
    let mut y = 20.0;
    for chunk in tables.chunks(per_row) {
        let tallest = chunk.iter().map(|t| height(t.columns.len())).fold(0.0, f64::max);
        for (i, table) in chunk.iter().enumerate() {
            positions.insert(table.name.clone(), (20.0 + i as f64 * (WIDTH + 80.0), y));
        }
        y += tallest + 60.0;
    }
    positions
}

fn render(
    diagram: &CompareDiagram,
    positions: &HashMap<String, (f64, f64)>,
    show_same: bool,
    selected: Option<&str>,
) -> String {
    let mut w: f64 = 400.0;
    let mut h: f64 = 200.0;
    let mut body = String::new();
    let tables = visible(diagram, show_same);
    for relation in &diagram.relations {
        let find = |name: &str| tables.iter().find(|t| t.name == name).and_then(|t| positions.get(&t.name).map(|p| (t, *p)));
        let (Some((_, (fx, fy))), Some((_, (tx, ty)))) = (find(&relation.from), find(&relation.to)) else { continue };
        let (ay, by) = (fy + HEAD + ROW / 2.0, ty + HEAD + ROW / 2.0);
        let (x1, x2) = if fx + WIDTH < tx { (fx + WIDTH, tx) } else if tx + WIDTH < fx { (fx, tx + WIDTH) } else { (fx + WIDTH, tx + WIDTH) };
        let bend = if (x1 - x2).abs() < WIDTH { x1.max(x2) + 40.0 } else { (x1 + x2) / 2.0 };
        let color = status_color(&relation.status);
        body.push_str(&format!(
            r##"<path fill="none" stroke="{color}" stroke-width="1.5" d="M{x1:.0},{ay:.0} C{bend:.0},{ay:.0} {bend:.0},{by:.0} {x2:.0},{by:.0}"><title>{}</title></path><circle fill="{color}" cx="{x2:.0}" cy="{by:.0}" r="3"/>"##,
            esc(&relation.name)
        ));
    }
    for table in tables {
        let Some(&(x, y)) = positions.get(&table.name) else { continue };
        let th = height(table.columns.len());
        w = w.max(x + WIDTH + 20.0);
        h = h.max(y + th + 20.0);
        let color = status_color(&table.status);
        let stroke_w = if selected == Some(table.name.as_str()) { 3 } else { 1 };
        let weight = if table.status == "same" { "400" } else { "700" };
        body.push_str(&format!(
            r##"<g data-name="{}"><rect x="{x:.0}" y="{y:.0}" width="{WIDTH}" height="{th:.0}" rx="6" fill="#1e1e2a" stroke="{color}" stroke-width="{stroke_w}"/><rect x="{x:.0}" y="{y:.0}" width="{WIDTH}" height="{HEAD}" rx="6" fill="#2c2850"/><text fill="{color}" font-family="sans-serif" font-size="13" font-weight="{weight}" x="{:.0}" y="{:.0}">{}</text>"##,
            esc(&table.name),
            x + 8.0,
            y + 17.0,
            esc(&table.name)
        ));
        for (i, column) in table.columns.iter().enumerate() {
            let cy = y + HEAD + ROW * (i as f64 + 1.0);
            let fill = if column.status == "same" { "#bbbbbb" } else { status_color(&column.status) };
            let mark = if column.pk { "🔑 " } else { "" };
            // 型別放不下時截斷，避免和欄位名稱重疊；等寬字約 7 與 6.6 像素
            let name_w = (column.name.chars().count() + if column.pk { 3 } else { 0 }) as f64 * 7.3;
            let room = ((WIDTH - 28.0 - name_w) / 6.7).max(1.0) as usize;
            let type_text = if column.type_name.chars().count() > room {
                format!("{}…", column.type_name.chars().take(room.saturating_sub(1)).collect::<String>())
            } else {
                column.type_name.clone()
            };
            body.push_str(&format!(
                r##"<text fill="{fill}" font-family="monospace" font-size="12" x="{:.0}" y="{cy:.0}">{}{}</text><text fill="{fill}" font-family="monospace" font-size="11" x="{:.0}" y="{cy:.0}" text-anchor="end">{}</text>"##,
                x + 8.0,
                mark,
                esc(&column.name),
                x + WIDTH - 8.0,
                esc(&type_text)
            ));
        }
        body.push_str("</g>");
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}"><rect width="{w:.0}" height="{h:.0}" fill="#14141c"/>{body}</svg>"##
    )
}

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
    let ws = expect_context::<Ws>();
    let graph = RwSignal::new(false);
    let show_same = RwSignal::new(false);
    let positions = RwSignal::new(HashMap::<String, (f64, f64)>::new());
    // 名稱、起點滑鼠位置、起點方塊位置
    let dragging = RwSignal::new(None::<(String, i32, i32, f64, f64)>);
    let ran_target = RwSignal::new((String::new(), String::new()));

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
        let Ok(Some(group)) = target.closest("[data-name]") else { return };
        let Some(name) = group.get_attribute("data-name") else { return };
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
    let script = move || result.with(|r| r.as_ref().map(|r| r.script.clone()).unwrap_or_default());

    view! {
        <div class="page wide compare-page">
            <h2>"結構比對"</h2>
            <PageGuide guide=&COMPARE />
            {move || links.with(|l| l.is_empty()).then(|| view! { <p class="muted">"請先在工作區開啟連線。"</p> })}
            <div class="compare-sides" data-tour="compare-sides">
                <SidePicker title="來源" links=links link=src_link db=src_db schema=src_schema />
                <SidePicker title="目標" links=links link=dst_link db=dst_db schema=dst_schema />
            </div>
            <div class="actions left">
                <label class="inline" data-tour="compare-drops">
                    <input
                        type="checkbox"
                        prop:checked=move || include_drops.get()
                        on:change=move |e| include_drops.set(event_target_checked(&e))
                    />
                    <span>"包含刪除語句"</span>
                </label>
                <button
                    class="btn primary"
                    data-tour="compare-run"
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
                <div class="actions left">
                    <button class="btn" class:primary=move || !graph.get() on:click=move |_| graph.set(false)>"清單"</button>
                    <button class="btn" class:primary=move || graph.get() on:click=move |_| graph.set(true)>"圖"</button>
                    <Show when=move || graph.get()>
                        <label class="inline">
                            <input
                                type="checkbox"
                                prop:checked=move || show_same.get()
                                on:change=move |e| show_same.set(event_target_checked(&e))
                            />
                            <span>"顯示相同"</span>
                        </label>
                    </Show>
                </div>
                <Show when=move || graph.get()>
                    <p class="muted small">"拖曳方塊可移動，點方塊在下方看該物件的定義；紫色只有來源有、紅色只有目標有、琥珀色不同、灰色相同。"</p>
                    <div class="compare-canvas" on:mousedown=on_down on:mousemove=on_move on:mouseup=on_up on:mouseleave=on_up inner_html=svg></div>
                </Show>
                <label class="field" class:hidden=move || graph.get()>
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
                <table class="compare-list" class:hidden=move || graph.get()>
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
                    <button
                        class="btn"
                        on:click=move |_| {
                            let (link_id, database) = ran_target.get_untracked();
                            ws.open_sql_with(&link_id, database, script());
                            navigate("/");
                        }
                    >
                        "在 SQL 分頁開啟"
                    </button>
                    <span class="muted small">"腳本不會自動執行，請貼到 SQL 分頁檢查後再跑"</span>
                </div>
                <textarea class="code compare-script" rows="14" readonly prop:value=script></textarea>
            </Show>
        </div>
    }
}
