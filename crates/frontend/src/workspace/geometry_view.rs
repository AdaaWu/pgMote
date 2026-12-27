//! 幾何檢視：把 PostGIS 的形狀畫成 SVG

use std::{collections::HashMap, fmt::Write};

use leptos::{ev, html, prelude::*};
use pgmote_shared::DataRow;
use wasm_bindgen::JsCast;

use crate::{
    geometry::{Point, Problem, Shape, parse},
    i18n::{t, tf},
};

const MAX_ROWS: usize = 10_000;
const MAX_VERTICES: usize = 200_000;
/// 座標先換算到這個邊長，避免大數值在 SVG 裡失去精度
const SIDE: f64 = 1000.0;
const MARGIN: f64 = 40.0;
const MAX_ZOOM: f64 = 2000.0;
const VALUE_CHARS: usize = 200;

/// 畫面看得到的範圍
#[derive(Clone, Copy, PartialEq)]
struct Frame {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

struct Drawing {
    srid: u32,
    shapes: Vec<(usize, Shape)>,
    center: Point,
    scale: f64,
    whole: Frame,
    skipped: Vec<(&'static str, usize)>,
}

impl Drawing {
    fn new(rows: &[DataRow], column: usize) -> Self {
        let mut skipped = Vec::<(&'static str, usize)>::new();
        let mut skip = |reason, count| match skipped.iter_mut().find(|(known, _)| *known == reason) {
            Some((_, total)) => *total += count,
            None => skipped.push((reason, count)),
        };
        let mut shapes = Vec::new();
        let mut vertices = 0;
        for (index, row) in rows.iter().enumerate() {
            if shapes.len() >= MAX_ROWS || vertices >= MAX_VERTICES {
                skip(t("超過一次能畫的數量"), rows.len() - index);
                break;
            }
            let Some(text) = row.v.get(column).and_then(Option::as_ref) else {
                skip(t("值是 NULL"), 1);
                continue;
            };
            if row.cut.contains(&column) {
                skip(t("內容太長"), 1);
                continue;
            }
            match parse(text) {
                Ok(shape) => {
                    vertices += shape.vertices().count();
                    shapes.push((index, shape));
                }
                Err(Problem::Empty) => skip(t("空的幾何"), 1),
                Err(Problem::Unsupported) => skip(t("不支援的幾何型別"), 1),
                Err(Problem::NotGeometry) => skip(t("內容不是幾何"), 1),
            }
        }

        let mut counts = HashMap::<u32, usize>::new();
        for (_, shape) in &shapes {
            *counts.entry(shape.srid).or_default() += 1;
        }
        let srid = counts.iter().max_by_key(|(srid, count)| (**count, u32::MAX - **srid)).map_or(0, |(srid, _)| *srid);
        let others = shapes.iter().filter(|(_, shape)| shape.srid != srid).count();
        if others > 0 {
            skip(t("SRID 不同"), others);
            shapes.retain(|(_, shape)| shape.srid == srid);
        }

        let (mut low, mut high) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for (x, y) in shapes.iter().flat_map(|(_, shape)| shape.vertices()) {
            low = (low.0.min(*x), low.1.min(*y));
            high = (high.0.max(*x), high.1.max(*y));
        }
        let (dx, dy) = (high.0 - low.0, high.1 - low.1);
        let longest = dx.max(dy);
        let scale = if longest > 0.0 { SIDE / longest } else { 1.0 };
        let (w, h) = ((dx * scale).max(SIDE / 5.0) + MARGIN * 2.0, (dy * scale).max(SIDE / 5.0) + MARGIN * 2.0);
        Self {
            srid,
            shapes,
            center: (low.0 + dx / 2.0, low.1 + dy / 2.0),
            scale,
            whole: Frame { x: -w / 2.0, y: -h / 2.0, w, h },
            skipped,
        }
    }

    fn step(&self, out: &mut String, command: char, (x, y): Point) {
        let _ = write!(out, "{command}{:.4} {:.4}", (x - self.center.0) * self.scale, (self.center.1 - y) * self.scale);
    }

    fn path(&self, out: &mut String, points: &[Point]) {
        for (index, point) in points.iter().enumerate() {
            self.step(out, if index == 0 { 'M' } else { 'L' }, *point);
        }
    }

    /// 依序是面、線、點，後面的疊在上面
    fn paths(&self, shape: &Shape) -> [String; 3] {
        let [mut areas, mut lines, mut dots] = [const { String::new() }; 3];
        for ring in shape.areas.iter().flatten() {
            self.path(&mut areas, ring);
            areas.push('Z');
        }
        for line in &shape.lines {
            self.path(&mut lines, line);
        }
        // 長度為零的線加上圓形端點，縮放時點的大小不變
        for point in &shape.points {
            self.step(&mut dots, 'M', *point);
            dots.push_str("h0");
        }
        [areas, lines, dots]
    }

    /// 內容只有數字與固定的類別名稱
    fn body(&self) -> String {
        let mut layers = [const { String::new() }; 3];
        for (index, shape) in &self.shapes {
            for (layer, (path, class)) in self.paths(shape).iter().zip(LAYERS).enumerate() {
                if !path.is_empty() {
                    let _ = write!(layers[layer], r#"<path class="{class}" data-row="{index}" d="{path}"/>"#);
                }
            }
        }
        layers.concat()
    }

    fn highlight(&self, row: usize) -> String {
        let Some((_, shape)) = self.shapes.iter().find(|(index, _)| *index == row) else { return String::new() };
        self.paths(shape).iter().zip(LAYERS).fold(String::new(), |mut out, (path, class)| {
            if !path.is_empty() {
                let _ = write!(out, r#"<path class="{class}" d="{path}"/>"#);
            }
            out
        })
    }
}

const LAYERS: [&str; 3] = ["geo-area", "geo-line", "geo-dot"];

fn shorten(text: &str) -> String {
    match text.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[component]
pub fn GeometryView(columns: Vec<String>, rows: Vec<DataRow>, shapes: Vec<usize>) -> impl IntoView {
    let column = RwSignal::new(shapes.first().copied().unwrap_or_default());
    let names = StoredValue::new(columns);
    let rows = StoredValue::new(rows);
    let shapes = StoredValue::new(shapes);
    let several = shapes.with_value(|list| list.len() > 1);
    let choices = move || {
        shapes.with_value(|list| {
            list.iter()
                .map(|index| view! { <option value=index.to_string()>{names.with_value(|n| n[*index].clone())}</option> })
                .collect_view()
        })
    };
    view! {
        <div class="geo-view">
            <p class="muted">
                <span class="tag warn">{t("實驗性")}</span>
                " "
                {t("照 PostGIS 官方格式撰寫，還沒在真的 PostGIS 上測過。")}
            </p>
            {several
                .then(|| {
                    view! {
                        <label class="inline small-label">
                            {t("幾何欄位")}
                            <select
                                prop:value=move || column.get().to_string()
                                on:change=move |e| column.set(event_target_value(&e).parse().unwrap_or(0))
                            >
                                {choices()}
                            </select>
                        </label>
                    }
                })}
            {move || map(Drawing::new(&rows.read_value(), column.get()), names, rows, shapes)}
        </div>
    }
}

fn map(
    drawing: Drawing,
    names: StoredValue<Vec<String>>,
    rows: StoredValue<Vec<DataRow>>,
    shapes: StoredValue<Vec<usize>>,
) -> AnyView {
    let skipped = drawing
        .skipped
        .iter()
        .map(|(reason, count)| view! { <span class="tag plain">{tf("略過 {0} 列：{1}", &[count, reason])}</span> })
        .collect_view();
    if drawing.shapes.is_empty() {
        return view! {
            <p class="notice">{t("沒有可以畫的形狀")}</p>
            <p class="geo-skipped">{skipped}</p>
        }
        .into_any();
    }

    let whole = drawing.whole;
    let frame = RwSignal::new(whole);
    let picked = RwSignal::new(None::<usize>);
    let cursor = RwSignal::new(None::<Point>);
    let dragging = StoredValue::new(None::<(Point, Frame)>);
    let moved = StoredValue::new(false);
    let canvas = NodeRef::<html::Div>::new();

    let (srid, count) = (drawing.srid, drawing.shapes.len());
    let (center, scale) = (drawing.center, drawing.scale);
    let body = drawing.body();
    let drawing = StoredValue::new(drawing);

    // 圖置中縮放，一個像素等於多少單位由較緊的那一邊決定
    let ratio = move |frame: Frame| {
        let (w, h) = canvas.get_untracked().map_or((1.0, 1.0), |c| (c.client_width() as f64, c.client_height() as f64));
        (frame.w / w.max(1.0)).max(frame.h / h.max(1.0))
    };
    let locate = move |e: &web_sys::MouseEvent| -> Option<Point> {
        let area = canvas.get_untracked()?.get_bounding_client_rect();
        let now = frame.get_untracked();
        let k = ratio(now);
        Some((
            now.x + now.w / 2.0 + (e.client_x() as f64 - area.left() - area.width() / 2.0) * k,
            now.y + now.h / 2.0 + (e.client_y() as f64 - area.top() - area.height() / 2.0) * k,
        ))
    };
    let zoom = move |by: f64, at: Option<Point>| {
        frame.update(|f| {
            let at = at.unwrap_or((f.x + f.w / 2.0, f.y + f.h / 2.0));
            let by = (f.w * by).clamp(whole.w / MAX_ZOOM, whole.w * 4.0) / f.w;
            *f = Frame { x: at.0 - (at.0 - f.x) * by, y: at.1 - (at.1 - f.y) * by, w: f.w * by, h: f.h * by };
        });
    };

    let on_down = move |e: ev::PointerEvent| {
        moved.set_value(false);
        if e.button() == 0 {
            dragging.set_value(Some(((e.client_x() as f64, e.client_y() as f64), frame.get_untracked())));
        }
    };
    let on_move = move |e: ev::PointerEvent| {
        cursor.set(locate(&e).map(|(x, y)| (center.0 + x / scale, center.1 - y / scale)));
        let Some(((x, y), from)) = dragging.get_value() else { return };
        let (dx, dy) = (e.client_x() as f64 - x, e.client_y() as f64 - y);
        if !moved.get_value() {
            if dx.hypot(dy) < 4.0 {
                return;
            }
            moved.set_value(true);
            if let Some(canvas) = canvas.get_untracked() {
                let _ = canvas.set_pointer_capture(e.pointer_id());
            }
        }
        let k = ratio(from);
        frame.set(Frame { x: from.x - dx * k, y: from.y - dy * k, ..from });
    };
    let on_click = move |e: ev::MouseEvent| {
        if moved.get_value() {
            return;
        }
        let row = e
            .target()
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
            .and_then(|element| element.get_attribute("data-row"))
            .and_then(|row| row.parse().ok());
        picked.set(row);
    };
    let on_wheel = move |e: ev::WheelEvent| {
        e.prevent_default();
        zoom((e.delta_y() * 0.0015).exp().clamp(0.5, 2.0), locate(&e));
    };
    let mut wheel = ev::Custom::<ev::WheelEvent>::new("wheel");
    wheel.options_mut().set_passive(false);

    let paper = view! {
        <div
            class="geo-canvas"
            node_ref=canvas
            on:pointerdown=on_down
            on:pointermove=on_move
            on:pointerup=move |_| dragging.set_value(None)
            on:pointercancel=move |_| dragging.set_value(None)
            on:pointerleave=move |_| cursor.set(None)
            on:click=on_click
        >
            <svg
                viewBox=move || {
                    let f = frame.get();
                    format!("{} {} {} {}", f.x, f.y, f.w, f.h)
                }
                role="img"
                aria-label=tf("{0} 個形狀的圖", &[&count])
            >
                <g inner_html=body></g>
                <g
                    class="geo-picked"
                    inner_html=move || picked.get().map(|row| drawing.with_value(|d| d.highlight(row))).unwrap_or_default()
                ></g>
            </svg>
        </div>
    }
    .into_inner()
    .on(wheel, on_wheel);

    let details = move || {
        let Some(row) = picked.get() else {
            return view! { <p class="muted small">{t("點一個形狀，看那一列的其他欄位")}</p> }.into_any();
        };
        let cells = rows.with_value(|rows| {
            names.with_value(|names| {
                names
                    .iter()
                    .zip(&rows[row].v)
                    .enumerate()
                    .filter(|(index, _)| !shapes.with_value(|list| list.contains(index)))
                    .map(|(_, (name, value))| {
                        view! {
                            <div>
                                <dt>{name.clone()}</dt>
                                <dd class:muted=value.is_none()>{value.as_deref().map_or_else(|| "NULL".to_owned(), shorten)}</dd>
                            </div>
                        }
                    })
                    .collect_view()
            })
        });
        view! {
            <p class="geo-row">{tf("第 {0} 列", &[&(row + 1)])}</p>
            <dl class="geo-values">{cells}</dl>
        }
        .into_any()
    };

    view! {
        <div class="chart-tools">
            <span class="tag plain">{format!("SRID {srid}")}</span>
            <span class="muted small">{tf("畫了 {0} 列", &[&count])}</span>
            {skipped}
            <span class="spacer"></span>
            <span class="geo-cursor mono small">{move || cursor.get().map(|(x, y)| format!("{x:.5}, {y:.5}"))}</span>
            <div class="segmented" role="group" aria-label=t("縮放")>
                <button aria-label=t("縮小") on:click=move |_| zoom(1.5, None)>"−"</button>
                <button aria-label=t("放大") on:click=move |_| zoom(1.0 / 1.5, None)>"+"</button>
                <button on:click=move |_| frame.set(whole)>{t("看整張圖")}</button>
            </div>
        </div>
        <div class="geo-body">
            {paper}
            <div class="geo-details">{details}</div>
        </div>
    }
    .into_any()
}
