//! 查詢結果圖表：選類別欄與數值欄畫長條圖或折線圖

use crate::i18n::{t, tf};
use leptos::prelude::*;

use crate::ui::measured;

/// 最多畫的點數
const MAX_POINTS: usize = 200;
const HEIGHT: f64 = 380.0;
const LEFT: f64 = 76.0;
const BOTTOM: f64 = 96.0;
const TOP: f64 = 14.0;

/// 刻度：取 1、2、5 乘十的次方
fn ticks(low: f64, high: f64) -> Vec<f64> {
    let span = (high - low).max(f64::EPSILON);
    let raw = span / 5.0;
    let power = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * power).find(|s| *s >= raw).unwrap_or(power * 10.0);
    let mut value = (low / step).floor() * step;
    let mut out = Vec::new();
    // 最後一個刻度不低於最大值
    loop {
        out.push(value);
        if value >= high - step * 0.001 {
            break;
        }
        value += step;
    }
    out
}

fn label(value: f64) -> String {
    let abs = value.abs();
    if abs >= 1e9 {
        format!("{:.1}B", value / 1e9)
    } else if abs >= 1e6 {
        format!("{:.1}M", value / 1e6)
    } else if abs >= 1e4 {
        format!("{:.1}K", value / 1e3)
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn shorten(text: &str) -> String {
    if text.chars().count() > 14 {
        format!("{}…", text.chars().take(13).collect::<String>())
    } else {
        text.to_owned()
    }
}

#[component]
pub fn ChartView(columns: Vec<String>, rows: Vec<Vec<Option<String>>>) -> impl IntoView {
    // 非空值全部能轉成數字的欄位才算數值欄
    let numeric: Vec<usize> = (0..columns.len())
        .filter(|&c| {
            let mut any = false;
            rows.iter().all(|row| match row.get(c).cloned().flatten() {
                Some(text) => {
                    any = true;
                    text.trim().parse::<f64>().is_ok()
                }
                None => true,
            }) && any
        })
        .collect();
    if numeric.is_empty() {
        return view! { <p class="notice">{t("這個結果沒有數值欄，無法畫圖")}</p> }.into_any();
    }
    let category = RwSignal::new((0..columns.len()).find(|c| !numeric.contains(c)).unwrap_or(0));
    let value = RwSignal::new(numeric.iter().copied().find(|c| *c != category.get_untracked()).unwrap_or(numeric[0]));
    let kind = RwSignal::new("bar");
    let names = StoredValue::new(columns);
    let data = StoredValue::new(rows);

    let canvas = NodeRef::<leptos::html::Div>::new();
    let size = measured(canvas);
    let picked = RwSignal::new(None::<(String, f64)>);

    let chart = move || {
        let width = size.get().0.max(320.0);
        let (cat, val) = (category.get(), value.get());
        let points: Vec<(String, f64)> = data.with_value(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let number = row.get(val).cloned().flatten()?.trim().parse::<f64>().ok()?;
                    let name = row.get(cat).cloned().flatten().unwrap_or_else(|| "NULL".into());
                    Some((name, number))
                })
                .take(MAX_POINTS)
                .collect()
        });
        if points.is_empty() {
            return view! { <p class="muted">{t("選的數值欄沒有資料")}</p> }.into_any();
        }
        let low = points.iter().map(|p| p.1).fold(0.0, f64::min);
        let high = points.iter().map(|p| p.1).fold(0.0, f64::max);
        let marks = ticks(low, if high == low { low + 1.0 } else { high });
        let (bottom_value, top_value) = (marks[0], *marks.last().expect("至少一個刻度"));
        let plot_height = HEIGHT - TOP - BOTTOM;
        let y = move |v: f64| TOP + (top_value - v) / (top_value - bottom_value) * plot_height;
        let slot = (width - LEFT - 8.0) / points.len() as f64;
        let x = move |i: usize| LEFT + slot * (i as f64 + 0.5);
        // 斜放的字至少隔 26 像素才不會疊在一起
        let every = ((points.len() as f64 * 26.0 / (width - LEFT)).ceil() as usize).max(1);

        let grid = marks
            .iter()
            .map(|m| {
                view! {
                    <line class="chart-grid" x1=LEFT x2=width - 8.0 y1=y(*m) y2=y(*m) />
                    <text class="chart-axis" x=LEFT - 6.0 y=y(*m) + 5.0 text-anchor="end">
                        {label(*m)}
                    </text>
                }
            })
            .collect_view();
        let labels = points
            .iter()
            .enumerate()
            .filter(|(i, _)| i % every == 0)
            .map(|(i, (name, _))| {
                let (lx, ly) = (x(i), HEIGHT - BOTTOM + 18.0);
                view! {
                    <text class="chart-axis" x=lx y=ly text-anchor="end" transform=format!("rotate(-35 {lx} {ly})")>
                        {shorten(name)}
                    </text>
                }
            })
            .collect_view();
        let marks_view = if kind.get() == "line" {
            let path = points
                .iter()
                .enumerate()
                .map(|(i, p)| format!("{}{:.1},{:.1}", if i == 0 { "M" } else { "L" }, x(i), y(p.1)))
                .collect::<String>();
            let dots = points
                .iter()
                .enumerate()
                .map(|(i, (_, v))| {
                    view! {
                        <circle class="chart-dot" cx=x(i) cy=y(*v) r="4" />
                    }
                })
                .collect_view();
            view! {
                <path class="chart-line" d=path />
                {dots}
            }
            .into_any()
        } else {
            let zero = y(0.0f64.clamp(bottom_value, top_value));
            points
                .iter()
                .enumerate()
                .map(|(i, (_, v))| {
                    let top = y(*v).min(zero);
                    let height = (y(*v) - zero).abs().max(1.0);
                    let bar = (slot * 0.7).clamp(1.0, 64.0);
                    view! {
                        <rect class="chart-bar" x=x(i) - bar / 2.0 y=top width=bar height=height rx="3" />
                    }
                })
                .collect_view()
                .into_any()
        };
        // 整個直條範圍都能滑過，不用對準細長條
        let hits = points
            .iter()
            .enumerate()
            .map(|(i, point)| {
                let point = point.clone();
                view! {
                    <rect
                        class="chart-hit"
                        x=x(i) - slot / 2.0
                        y=TOP
                        width=slot
                        height=plot_height
                        on:mouseenter=move |_| picked.set(Some(point.clone()))
                    />
                }
            })
            .collect_view();
        let total = data.with_value(Vec::len);
        view! {
            <svg
                class="chart"
                width=width
                height=HEIGHT
                viewBox=format!("0 0 {width} {HEIGHT}")
                on:mouseleave=move |_| picked.set(None)
                role="img"
                aria-label=names.with_value(|n| tf("{0} 依 {1} 的圖表", &[&(n[val]), &(n[cat])]))
            >
                {grid}
                <line class="chart-base" x1=LEFT x2=width - 8.0 y1=y(0.0f64.clamp(bottom_value, top_value)) y2=y(0.0f64.clamp(bottom_value, top_value)) />
                {marks_view}
                {labels}
                {hits}
            </svg>
            {(total > MAX_POINTS).then(|| view! { <p class="muted small">{tf("只畫前 {0} 列，共 {1} 列", &[&MAX_POINTS, &total])}</p> })}
        }
            .into_any()
    };

    let options = move |only_numeric: bool| {
        names.with_value(|n| {
            n.iter()
                .enumerate()
                .filter(|(i, _)| !only_numeric || numeric.contains(i))
                .map(|(i, name)| view! { <option value=i.to_string()>{name.clone()}</option> })
                .collect_view()
        })
    };
    let numeric_options = options(true);
    let all_options = options(false);

    view! {
        <div class="chart-view">
            <div class="chart-tools">
                <label class="inline small-label">
                    {t("類別")}
                    <select
                        prop:value=move || category.get().to_string()
                        on:change=move |e| category.set(event_target_value(&e).parse().unwrap_or(0))
                    >
                        {all_options}
                    </select>
                </label>
                <label class="inline small-label">
                    {t("數值")}
                    <select
                        prop:value=move || value.get().to_string()
                        on:change=move |e| value.set(event_target_value(&e).parse().unwrap_or(0))
                    >
                        {numeric_options}
                    </select>
                </label>
                <div class="segmented">
                    <button class:active=move || kind.get() == "bar" on:click=move |_| kind.set("bar")>{t("長條圖")}</button>
                    <button class:active=move || kind.get() == "line" on:click=move |_| kind.set("line")>{t("折線圖")}</button>
                </div>
                <span class="chart-picked">{move || picked.get().map(|(name, v)| tf("{0}：{1}", &[&name, &v]))}</span>
            </div>
            <div class="chart-canvas" node_ref=canvas>{chart}</div>
        </div>
    }
    .into_any()
}
