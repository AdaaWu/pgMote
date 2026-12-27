//! ERD 頁：畫出 schema 的表與關聯，可拖曳、匯出 SVG，並設計新表

use crate::i18n::{t, tf};
use std::collections::HashMap;

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, ErdDesign, ErdDesignColumn, ErdDesignRelation, ErdDesignTable, ErdModel, ErdStatements, Items,
    LinkInfo, SchemaItem,
};
use wasm_bindgen::JsCast;

use crate::{
    api,
    diagram::{self, Card, Line, Mark, Point},
    guide::{PageGuide, ERD},
    icons::Icon,
    ui::{ErrorBox, NeedLink, download},
    workspace::Ws,
};

fn grid_layout(model: &ErdModel) -> HashMap<u32, Point> {
    let place = |oid: u32| model.tables.iter().position(|table| table.oid == oid);
    let sizes = model.tables.iter().map(|table| table.columns.len()).collect::<Vec<_>>();
    let edges = model.relations.iter().filter_map(|r| Some((place(r.from)?, place(r.to)?))).collect::<Vec<_>>();
    model.tables.iter().map(|table| table.oid).zip(diagram::layout(&sizes, &edges)).collect()
}

/// 圖的原始大小
fn extent(model: &ErdModel, positions: &HashMap<u32, Point>) -> (f64, f64) {
    diagram::extent(model.tables.iter().filter_map(|table| Some((*positions.get(&table.oid)?, table.columns.len()))))
}

/// 產生整張圖的 SVG 文字；畫面與匯出共用
fn render(model: &ErdModel, positions: &HashMap<u32, Point>, zoom: f64) -> String {
    let mut body = String::new();
    let end = |oid: u32, columns: &[String]| -> Option<(Point, usize)> {
        let table = model.tables.iter().find(|table| table.oid == oid)?;
        let line = table.columns.iter().position(|column| Some(&column.name) == columns.first()).unwrap_or(0);
        Some((*positions.get(&oid)?, line))
    };
    for relation in &model.relations {
        if let (Some((from, from_line)), Some((to, to_line))) =
            (end(relation.from, &relation.from_columns), end(relation.to, &relation.to_columns))
        {
            body.push_str(&diagram::link(&relation.name, "var(--data)", from, from_line, to, to_line));
        }
    }
    for table in &model.tables {
        let Some(at) = positions.get(&table.oid) else { continue };
        let lines = table.columns.iter().map(|column| Line {
            mark: match (column.pk, column.fk) {
                (true, _) => Mark::Key,
                (false, true) => Mark::Link,
                _ => Mark::None,
            },
            name: &column.name,
            type_name: &column.type_name,
            color: "var(--text)",
        });
        let card = Card {
            id: table.oid.to_string(),
            title: if table.external { format!("{}.{}", table.schema, table.name) } else { table.name.clone() },
            color: "var(--line-strong)",
            stroke_width: 1,
            dashed: table.external,
            lines: lines.collect(),
        };
        body.push_str(&diagram::card(&card, *at));
    }
    diagram::svg(extent(model, positions), zoom, &body)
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
            let (from, to) = rest.split_once("->").ok_or(tf("第 {0} 行：關聯要寫成 表.欄 -> 表.欄", &[&(n + 1)]))?;
            let side = |s: &str| -> Result<(String, Vec<String>), String> {
                let (t, c) = s.trim().split_once('.').ok_or(tf("第 {0} 行：缺少「表.欄」", &[&(n + 1)]))?;
                Ok((t.trim().to_owned(), c.split(',').map(|x| x.trim().to_owned()).collect()))
            };
            let ((from_table, from_columns), (to_table, to_columns)) = (side(from)?, side(to)?);
            design.relations.push(ErdDesignRelation { from_table, from_columns, to_table, to_columns });
        } else {
            let table = design.tables.last_mut().ok_or(tf("第 {0} 行：欄位前要先寫 table 名稱", &[&(n + 1)]))?;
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
                return Err(tf("第 {0} 行：欄位要寫成 名稱 型別 [null] [pk]", &[&(n + 1)]));
            }
            table.columns.push(ErdDesignColumn { name: words[0].to_owned(), type_name: words[1..].join(" "), nullable, pk });
        }
    }
    Ok(design)
}

#[component]
pub fn ErdView() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let loaded = RwSignal::new(false);
    let link = RwSignal::new(String::new());
    let zoom = RwSignal::new(1.0_f64);
    let canvas = NodeRef::<leptos::html::Div>::new();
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
            link.set(ws.preferred_link(&list.items));
            links.set(list.items);
        }
        loaded.set(true);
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
                let wanted = ws.preferred_db(&id).filter(|name| list.iter().any(|d| d.name == *name));
                db.set(wanted.or_else(|| list.first().map(|d| d.name.clone())).unwrap_or_default());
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

    let svg = move || model.with(|m| m.as_ref().map(|m| positions.with(|p| render(m, p, zoom.get()))).unwrap_or_default());
    let schema_name = move || schemas.with(|l| l.iter().find(|s| s.oid == schema.get()).map(|s| s.name.clone()).unwrap_or_default());

    let on_down = move |e: leptos::ev::MouseEvent| {
        let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        let Ok(Some(group)) = target.closest("[data-card]") else { return };
        let Some(oid) = group.get_attribute("data-card").and_then(|v| v.parse::<u32>().ok()) else { return };
        if let Some(&(x, y)) = positions.with_untracked(|p| p.get(&oid).copied()).as_ref() {
            e.prevent_default();
            dragging.set(Some((oid, e.client_x(), e.client_y(), x, y)));
        }
    };
    let on_move = move |e: leptos::ev::MouseEvent| {
        if let Some((oid, sx, sy, x, y)) = dragging.get_untracked() {
            let nx = (x + (e.client_x() - sx) as f64 / zoom.get_untracked()).max(0.0);
            let ny = (y + (e.client_y() - sy) as f64 / zoom.get_untracked()).max(0.0);
            positions.update(|p| {
                p.insert(oid, (nx, ny));
            });
        }
    };
    let on_up = move |_| dragging.set(None);

    let scale = move |by: f64| zoom.update(|value| *value = (*value * by).clamp(0.3, 2.0));
    let fit = move |_| {
        let Some(canvas) = canvas.get_untracked() else { return };
        let (w, h) = model.with_untracked(|m| m.as_ref().map_or((1.0, 1.0), |m| positions.with_untracked(|p| extent(m, p))));
        zoom.set((canvas.client_width() as f64 / w).min(canvas.client_height() as f64 / h).clamp(0.3, 1.0));
    };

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
                        notice.set(Some(t("✓ 已建立，圖已重新讀取").into()));
                        load();
                    }
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    view! {
        <div class="page wide erd-page">
            <div class="page-title"><h1>{t("ERD 關聯圖")}</h1><PageGuide guide=&ERD /></div>
            <div class="actions left" data-tour="erd-pick">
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
                    <select
                        prop:value=move || schema.get().to_string()
                        on:change=move |e| schema.set(event_target_value(&e).parse().unwrap_or(0))
                    >
                        {move || schemas.get().into_iter().map(|s| view! { <option value=s.oid.to_string() selected=schema.get_untracked() == s.oid>{s.name.clone()}</option> }).collect_view()}
                    </select>
                </label>
                <button class="btn" data-tour="erd-reload" on:click=move |_| load()>
                    <Icon name="refresh" />
                    {t("重新讀取")}
                </button>
                <button class="btn" on:click=move |_| model.with_untracked(|m| if let Some(m) = m { positions.set(grid_layout(m)) })>
                    <Icon name="erd" />
                    {t("重新排列")}
                </button>
                <button
                    class="btn"
                    data-tour="erd-export"
                    on:click=move |_| download(&format!("{}.svg", schema_name()), "image/svg+xml", &diagram::standalone(&svg()))
                >
                    <Icon name="download" />
                    {t("匯出 SVG")}
                </button>
                <span class="spacer"></span>
                <div class="segmented" role="group" aria-label=t("縮放")>
                    <button aria-label=t("縮小") on:click=move |_| scale(0.8)>"−"</button>
                    <button title=t("還原成 100%") on:click=move |_| zoom.set(1.0)>{move || format!("{:.0}%", zoom.get() * 100.0)}</button>
                    <button aria-label=t("放大") on:click=move |_| scale(1.25)>"+"</button>
                    <button on:click=fit>{t("看整張圖")}</button>
                </div>
            </div>
            <Show when=move || loaded.get() && links.with(Vec::is_empty)>
                <NeedLink />
            </Show>
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            {move || {
                model.with(|m| m.as_ref().map(|m| tf("{0} 張表、{1} 條關聯。左邊是被參照的表，右邊是參照它的表；拖曳卡片可移動，虛線框來自其他 schema。", &[&m.tables.len(), &m.relations.len()])))
                    .map(|text| view! { <p class="muted small">{text}</p> })
            }}
            <div class="erd-canvas" node_ref=canvas class:hidden=move || model.with(Option::is_none) on:mousedown=on_down on:mousemove=on_move on:mouseup=on_up on:mouseleave=on_up inner_html=svg></div>

            <section class="panel">
                <h2 class="with-icon"><Icon name="create" />{t("設計新表")}</h2>
                <p class="muted small">
                    {t("每張表以「table 名稱」開頭，下面每行一個欄位「名稱 型別 [null] [pk]」；關聯寫成「ref 表.欄 -> 表.欄」，可指向這個 schema 已有的表。")}
                </p>
                <textarea class="code erd-design" data-tour="erd-design" rows="10" prop:value=move || design.get() on:input=move |e| design.set(event_target_value(&e))></textarea>
                <div class="actions left">
                    <button class="btn" on:click=move |_| send(false)>{t("預覽語句")}</button>
                    <button class="btn primary" on:click=move |_| send(true)>{t("建立")}</button>
                </div>
                {move || {
                    let list = statements.get();
                    (!list.is_empty()).then(|| view! { <pre class="code">{list.join("\n\n")}</pre> })
                }}
            </section>
        </div>
    }
}
