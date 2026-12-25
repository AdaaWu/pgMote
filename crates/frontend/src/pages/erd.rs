//! ERD 頁：畫出 schema 的表與關聯，可拖曳、匯出 SVG，並設計新表

use std::collections::HashMap;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, ErdDesign, ErdDesignColumn, ErdDesignRelation, ErdDesignTable, ErdModel, ErdStatements, Items,
    LinkInfo, SchemaItem,
};
use wasm_bindgen::JsCast;

use crate::{
    api,
    guide::{PageGuide, ERD},
    ui::{ErrorBox, download},
};

const WIDTH: f64 = 220.0;
const HEAD: f64 = 26.0;
const ROW: f64 = 18.0;

fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn height(columns: usize) -> f64 {
    HEAD + ROW * columns.max(1) as f64 + 6.0
}

/// 初始位置：排成方格
fn grid_layout(model: &ErdModel) -> HashMap<u32, (f64, f64)> {
    let per_row = (model.tables.len() as f64).sqrt().ceil().max(1.0) as usize;
    let mut positions = HashMap::new();
    let mut y = 20.0;
    for chunk in model.tables.chunks(per_row) {
        let tallest = chunk.iter().map(|t| height(t.columns.len())).fold(0.0, f64::max);
        for (i, table) in chunk.iter().enumerate() {
            positions.insert(table.oid, (20.0 + i as f64 * (WIDTH + 80.0), y));
        }
        y += tallest + 60.0;
    }
    positions
}

/// 產生整張圖的 SVG 文字；畫面與匯出共用
fn render(model: &ErdModel, positions: &HashMap<u32, (f64, f64)>) -> String {
    let mut w: f64 = 400.0;
    let mut h: f64 = 200.0;
    let mut body = String::new();
    let row_y = |oid: u32, column: &str| -> Option<(f64, f64, f64)> {
        let table = model.tables.iter().find(|t| t.oid == oid)?;
        let (x, y) = *positions.get(&oid)?;
        let index = table.columns.iter().position(|c| c.name == column).unwrap_or(0);
        Some((x, y + HEAD + ROW * index as f64 + ROW / 2.0 + 3.0, x + WIDTH))
    };
    for relation in &model.relations {
        let from = relation.from_columns.first().and_then(|c| row_y(relation.from, c));
        let to = relation.to_columns.first().and_then(|c| row_y(relation.to, c));
        if let (Some((fx, fy, fr)), Some((tx, ty, tr))) = (from, to) {
            let (x1, x2) = if fr < tx { (fr, tx) } else if tr < fx { (fx, tr) } else { (fr, tr) };
            let bend = if (x1 - x2).abs() < 1.0 { x1 + 40.0 } else { (x1 + x2) / 2.0 };
            body.push_str(&format!(
                r##"<path fill="none" stroke="#c9a0ff" stroke-width="1.5" d="M{x1:.0},{fy:.0} C{bend:.0},{fy:.0} {bend:.0},{ty:.0} {x2:.0},{ty:.0}"><title>{}</title></path><circle fill="#c9a0ff" cx="{x2:.0}" cy="{ty:.0}" r="3"/>"##,
                esc(&relation.name)
            ));
        }
    }
    for table in &model.tables {
        let Some(&(x, y)) = positions.get(&table.oid) else { continue };
        let th = height(table.columns.len());
        w = w.max(x + WIDTH + 20.0);
        h = h.max(y + th + 20.0);
        let title = if table.external { format!("{}.{}", table.schema, table.name) } else { table.name.clone() };
        body.push_str(&format!(
            r##"<g data-oid="{}"><rect x="{x:.0}" y="{y:.0}" width="{WIDTH}" height="{th:.0}" rx="6" fill="#1e1e2a" {}/><rect x="{x:.0}" y="{y:.0}" width="{WIDTH}" height="{HEAD}" rx="6" fill="#2c2850"/><text fill="#ffffff" font-family="sans-serif" font-size="13" font-weight="600" x="{:.0}" y="{:.0}">{}</text>"##,
            table.oid,
            if table.external { r##"stroke="#888888" stroke-dasharray="4 3""## } else { r##"stroke="#8b78ff""## },
            x + 8.0,
            y + 17.0,
            esc(&title)
        ));
        for (i, column) in table.columns.iter().enumerate() {
            let cy = y + HEAD + ROW * (i as f64 + 1.0);
            let mark = match (column.pk, column.fk) {
                (true, true) => "🔑↗ ",
                (true, false) => "🔑 ",
                (false, true) => "↗ ",
                _ => "",
            };
            body.push_str(&format!(
                r##"<text fill="#dddddd" font-family="monospace" font-size="12" x="{:.0}" y="{cy:.0}">{}{}{}</text><text fill="#999999" font-family="monospace" font-size="11" x="{:.0}" y="{cy:.0}" text-anchor="end">{}</text>"##,
                x + 8.0,
                mark,
                esc(&column.name),
                if column.nullable { "" } else { " *" },
                x + WIDTH - 8.0,
                esc(&column.type_name)
            ));
        }
        body.push_str("</g>");
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}"><rect width="{w:.0}" height="{h:.0}" fill="#14141c"/>{body}</svg>"##
    )
}

/// 解析設計文字
///
/// ```text
/// table invoice
///   id bigint pk
///   note text null
/// ref invoice.order_id -> orders.id
/// ```
fn parse(schema: &str, text: &str) -> Result<ErdDesign, String> {
    let mut design = ErdDesign { schema: schema.to_owned(), tables: Vec::new(), relations: Vec::new() };
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix("table ") {
            design.tables.push(ErdDesignTable { name: name.trim().to_owned(), columns: Vec::new() });
        } else if let Some(rest) = line.strip_prefix("ref ") {
            let (from, to) = rest.split_once("->").ok_or(format!("第 {} 行：關聯要寫成 表.欄 -> 表.欄", n + 1))?;
            let side = |s: &str| -> Result<(String, Vec<String>), String> {
                let (t, c) = s.trim().split_once('.').ok_or(format!("第 {} 行：缺少「表.欄」", n + 1))?;
                Ok((t.trim().to_owned(), c.split(',').map(|x| x.trim().to_owned()).collect()))
            };
            let ((from_table, from_columns), (to_table, to_columns)) = (side(from)?, side(to)?);
            design.relations.push(ErdDesignRelation { from_table, from_columns, to_table, to_columns });
        } else {
            let table = design.tables.last_mut().ok_or(format!("第 {} 行：欄位前要先寫 table 名稱", n + 1))?;
            let mut words: Vec<&str> = line.split_whitespace().collect();
            let pk = words.last() == Some(&"pk") && words.len() > 2;
            if pk {
                words.pop();
            }
            let nullable = words.last() == Some(&"null") && words.len() > 2;
            if nullable {
                words.pop();
            }
            if words.len() < 2 {
                return Err(format!("第 {} 行：欄位要寫成 名稱 型別 [null] [pk]", n + 1));
            }
            table.columns.push(ErdDesignColumn { name: words[0].to_owned(), type_name: words[1..].join(" "), nullable, pk });
        }
    }
    Ok(design)
}

#[component]
pub fn ErdView() -> impl IntoView {
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let link = RwSignal::new(String::new());
    let databases = RwSignal::new(Vec::<DatabaseItem>::new());
    let db = RwSignal::new(String::new());
    let schemas = RwSignal::new(Vec::<SchemaItem>::new());
    let schema = RwSignal::new(0u32);
    let model = RwSignal::new(None::<ErdModel>);
    let positions = RwSignal::new(HashMap::<u32, (f64, f64)>::new());
    let dragging = RwSignal::new(None::<(u32, i32, i32, f64, f64)>);
    let error = RwSignal::new(None::<ApiError>);
    let design = RwSignal::new(String::from("table invoice\n  id bigint pk\n  note text null\n"));
    let statements = RwSignal::new(Vec::<String>::new());
    let notice = RwSignal::new(None::<String>);

    spawn_local(async move {
        if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
            link.set(list.items.first().map(|l| l.id.clone()).unwrap_or_default());
            links.set(list.items);
        }
    });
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
        schema.set(0);
        if name.is_empty() {
            return;
        }
        spawn_local(async move {
            let url = format!("/api/links/{}/db/{}/schemas", api::enc(&id), api::enc(&name));
            if let Ok(list) = api::get::<Items<SchemaItem>>(&url).await {
                let list: Vec<_> = list.items.into_iter().filter(|s| !s.is_system).collect();
                schema.set(list.iter().find(|s| s.name == "public").or(list.first()).map(|s| s.oid).unwrap_or(0));
                schemas.set(list);
            }
        });
    });
    let load = move || {
        let (Some(id), Some(name), Some(oid)) = (link.try_get_untracked(), db.try_get_untracked(), schema.try_get_untracked()) else { return };
        model.set(None);
        if oid == 0 {
            return;
        }
        spawn_local(async move {
            let url = format!("/api/links/{}/db/{}/erd?schema={oid}", api::enc(&id), api::enc(&name));
            match api::get::<ErdModel>(&url).await {
                Ok(found) => {
                    positions.set(grid_layout(&found));
                    model.set(Some(found));
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    Effect::new(move |_| {
        schema.track();
        load();
    });

    let svg = move || model.with(|m| m.as_ref().map(|m| positions.with(|p| render(m, p))).unwrap_or_default());
    let schema_name = move || schemas.with(|l| l.iter().find(|s| s.oid == schema.get()).map(|s| s.name.clone()).unwrap_or_default());

    let on_down = move |e: leptos::ev::MouseEvent| {
        let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        let Ok(Some(group)) = target.closest("[data-oid]") else { return };
        let Some(oid) = group.get_attribute("data-oid").and_then(|v| v.parse::<u32>().ok()) else { return };
        if let Some(&(x, y)) = positions.with_untracked(|p| p.get(&oid).copied()).as_ref() {
            e.prevent_default();
            dragging.set(Some((oid, e.client_x(), e.client_y(), x, y)));
        }
    };
    let on_move = move |e: leptos::ev::MouseEvent| {
        if let Some((oid, sx, sy, x, y)) = dragging.get_untracked() {
            let nx = (x + (e.client_x() - sx) as f64).max(0.0);
            let ny = (y + (e.client_y() - sy) as f64).max(0.0);
            positions.update(|p| {
                p.insert(oid, (nx, ny));
            });
        }
    };
    let on_up = move |_| dragging.set(None);

    let send = move |apply: bool| {
        notice.set(None);
        error.set(None);
        let parsed = match parse(&schema_name(), &design.get_untracked()) {
            Ok(d) => d,
            Err(message) => {
                return error.set(Some(ApiError { code: "parse".into(), message, ..ApiError::default() }));
            }
        };
        let url = format!(
            "/api/links/{}/db/{}/erd/{}",
            api::enc(&link.get_untracked()),
            api::enc(&db.get_untracked()),
            if apply { "apply" } else { "sql" }
        );
        spawn_local(async move {
            match api::post::<_, ErdStatements>(&url, &parsed).await {
                Ok(found) => {
                    statements.set(found.statements);
                    if apply {
                        notice.set(Some("✓ 已建立，圖已重新讀取".into()));
                        load();
                    }
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    view! {
        <div class="page wide erd-page">
            <h2>"ERD 關聯圖"</h2>
            <PageGuide guide=&ERD />
            <div class="actions left" data-tour="erd-pick">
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
                    <select
                        prop:value=move || schema.get().to_string()
                        on:change=move |e| schema.set(event_target_value(&e).parse().unwrap_or(0))
                    >
                        {move || schemas.get().into_iter().map(|s| view! { <option value=s.oid.to_string()>{s.name.clone()}</option> }).collect_view()}
                    </select>
                </label>
                <button class="btn" data-tour="erd-reload" on:click=move |_| load()>"重新讀取"</button>
                <button class="btn" on:click=move |_| model.with_untracked(|m| if let Some(m) = m { positions.set(grid_layout(m)) })>"重新排列"</button>
                <button
                    class="btn primary"
                    data-tour="erd-export"
                    on:click=move |_| download(&format!("{}.svg", schema_name()), "image/svg+xml", &svg())
                >
                    "匯出 SVG"
                </button>
            </div>
            {move || links.with(|l| l.is_empty()).then(|| view! { <p class="muted">"請先在工作區開啟連線。"</p> })}
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            {move || {
                model.with(|m| m.as_ref().map(|m| format!("{} 張表、{} 條關聯；拖曳表頭可移動，虛線框是其他 schema 被參照的表。", m.tables.len(), m.relations.len())))
                    .map(|text| view! { <p class="muted small">{text}</p> })
            }}
            <div class="erd-canvas" on:mousedown=on_down on:mousemove=on_move on:mouseup=on_up on:mouseleave=on_up inner_html=svg></div>

            <h3>"設計新表"</h3>
            <p class="muted small">
                "每張表以「table 名稱」開頭，下面每行一個欄位「名稱 型別 [null] [pk]」；關聯寫成「ref 表.欄 -> 表.欄」，可指向這個 schema 已有的表。"
            </p>
            <textarea class="code erd-design" data-tour="erd-design" rows="10" prop:value=move || design.get() on:input=move |e| design.set(event_target_value(&e))></textarea>
            <div class="actions left">
                <button class="btn" on:click=move |_| send(false)>"預覽語句"</button>
                <button class="btn primary" on:click=move |_| send(true)>"建立"</button>
            </div>
            {move || {
                let list = statements.get();
                (!list.is_empty()).then(|| view! { <pre class="code">{list.join("\n\n")}</pre> })
            }}
        </div>
    }
}
