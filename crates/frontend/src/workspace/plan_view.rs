//! 執行計畫：圖形、表格、統計三種檢視

use crate::i18n::{t, tf};
use std::collections::BTreeMap;

use leptos::prelude::*;
use pgmote_shared::Permission;
use serde_json::Value;

use crate::{
    ai::{PlanAdvice, PlanSource},
    ctx::can,
};

/// 計畫中的一個節點
#[derive(Clone)]
struct Node {
    depth: usize,
    title: String,
    detail: String,
    node_type: String,
    relation: Option<String>,
    total_cost: f64,
    /// 扣掉子節點後自己的估計成本
    self_cost: f64,
    plan_rows: f64,
    actual_rows: Option<f64>,
    loops: f64,
    total_time: Option<f64>,
    /// 扣掉子節點後自己花的時間
    self_time: Option<f64>,
    shared_hit: f64,
    shared_read: f64,
}

/// 整份計畫
struct Plan {
    nodes: Vec<Node>,
    planning_ms: Option<f64>,
    execution_ms: Option<f64>,
}

fn num(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn walk(value: &Value, depth: usize, out: &mut Vec<Node>) {
    let node_type = text(value, "Node Type").unwrap_or_else(|| "?".into());
    let relation = text(value, "Relation Name").map(|name| match text(value, "Schema") {
        Some(schema) => format!("{schema}.{name}"),
        None => name,
    });
    let mut title = node_type.clone();
    if let Some(join) = text(value, "Join Type") {
        title = format!("{join} {title}");
    }
    if let Some(relation) = &relation {
        title.push_str(&format!(" on {relation}"));
    }
    if let Some(alias) = text(value, "Alias").filter(|a| relation.as_ref().is_none_or(|r| !r.ends_with(a.as_str()))) {
        title.push_str(&format!(" {alias}"));
    }
    if let Some(index) = text(value, "Index Name") {
        title.push_str(&format!(" using {index}"));
    }
    let detail = ["Filter", "Index Cond", "Hash Cond", "Join Filter", "Merge Cond", "Sort Key", "Group Key"]
        .iter()
        .filter_map(|key| {
            value.get(*key).map(|v| match v {
                Value::Array(items) => {
                    format!("{key}: {}", items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                }
                other => format!("{key}: {}", other.as_str().unwrap_or_default()),
            })
        })
        .collect::<Vec<_>>()
        .join(t("；"));
    let loops = num(value, "Actual Loops").unwrap_or(1.0);
    let total_time = num(value, "Actual Total Time").map(|t| t * loops);
    let children: Vec<&Value> =
        value.get("Plans").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let children_cost: f64 = children.iter().filter_map(|c| num(c, "Total Cost")).sum();
    let children_time: f64 = children
        .iter()
        .filter_map(|c| num(c, "Actual Total Time").map(|t| t * num(c, "Actual Loops").unwrap_or(1.0)))
        .sum();
    out.push(Node {
        depth,
        title,
        detail,
        node_type,
        relation,
        total_cost: num(value, "Total Cost").unwrap_or(0.0),
        self_cost: (num(value, "Total Cost").unwrap_or(0.0) - children_cost).max(0.0),
        plan_rows: num(value, "Plan Rows").unwrap_or(0.0),
        actual_rows: num(value, "Actual Rows"),
        loops,
        total_time,
        self_time: total_time.map(|t| (t - children_time).max(0.0)),
        shared_hit: num(value, "Shared Hit Blocks").unwrap_or(0.0),
        shared_read: num(value, "Shared Read Blocks").unwrap_or(0.0),
    });
    for child in children {
        walk(child, depth + 1, out);
    }
}

fn parse(json: &str) -> Option<Plan> {
    let root: Value = serde_json::from_str(json).ok()?;
    let top = root.as_array()?.first()?;
    let mut nodes = Vec::new();
    walk(top.get("Plan")?, 0, &mut nodes);
    Some(Plan { nodes, planning_ms: num(top, "Planning Time"), execution_ms: num(top, "Execution Time") })
}

fn ms(value: f64) -> String {
    tf("{0} 毫秒", &[&format!("{:.3}", value)])
}

/// 每個節點的份量：有實際時間用自己花的時間，否則用估計成本
fn weight(node: &Node) -> f64 {
    node.self_time.unwrap_or(node.self_cost)
}

#[component]
pub fn PlanView(json: String, analyze: bool, source: PlanSource) -> impl IntoView {
    let original = StoredValue::new((source, json.clone()));
    let Some(plan) = parse(&json) else {
        return view! { <p class="notice error">{t("✕ 無法解讀執行計畫")}</p> }.into_any();
    };
    let mode = RwSignal::new("graph");
    let total: f64 = plan.nodes.iter().map(weight).sum::<f64>().max(f64::EPSILON);
    let nodes = StoredValue::new(plan.nodes);

    let graph = move || {
        nodes
            .get_value()
            .into_iter()
            .map(|node| {
                let share = weight(&node) / total * 100.0;
                let misestimate = node.actual_rows.is_some_and(|actual| {
                    let estimate = node.plan_rows.max(1.0);
                    let actual = actual.max(1.0);
                    estimate / actual > 10.0 || actual / estimate > 10.0
                });
                view! {
                    <div class="plan-node" style:margin-left=format!("{}px", node.depth * 22)>
                        <div class="plan-bar" style:width=format!("{share:.1}%")></div>
                        <div class="plan-line">
                            <span class="plan-title mono">{node.title.clone()}</span>
                            <span class="muted small">
                                {match node.self_time {
                                    Some(t) => tf("自身 {0} · {1}%", &[&ms(t), &format!("{:.0}", share)]),
                                    None => tf("自身成本 {0} · {1}%", &[&format!("{:.1}", node.self_cost), &format!("{:.0}", share)]),
                                }}
                            </span>
                            {misestimate.then(|| view! { <span class="tag warn" title=t("估計列數與實際差十倍以上")>{t("估計偏差")}</span> })}
                        </div>
                        {(!node.detail.is_empty()).then(|| view! { <div class="plan-detail mono small">{node.detail.clone()}</div> })}
                    </div>
                }
            })
            .collect_view()
    };

    let table = move || {
        view! {
            <div class="table-wrap">
                <table class="data plan-table">
                    <thead>
                        <tr>
                            <th>{t("節點")}</th>
                            <th>{t("估計列數")}</th>
                            <th>{t("實際列數")}</th>
                            <th>{t("次數")}</th>
                            <th>{t("成本")}</th>
                            <th>{t("總時間")}</th>
                            <th>{t("自身時間")}</th>
                            <th>{t("佔比")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        {nodes
                            .get_value()
                            .into_iter()
                            .map(|node| {
                                let share = weight(&node) / total * 100.0;
                                view! {
                                    <tr>
                                        <td class="mono" style:padding-left=format!("{}px", 10 + node.depth * 18)>
                                            {node.title.clone()}
                                        </td>
                                        <td>{format!("{:.0}", node.plan_rows)}</td>
                                        <td>{node.actual_rows.map(|r| format!("{r:.0}")).unwrap_or_else(|| "—".into())}</td>
                                        <td>{format!("{:.0}", node.loops)}</td>
                                        <td>{format!("{:.2}", node.total_cost)}</td>
                                        <td>{node.total_time.map(ms).unwrap_or_else(|| "—".into())}</td>
                                        <td>{node.self_time.map(ms).unwrap_or_else(|| "—".into())}</td>
                                        <td>{format!("{share:.1}%")}</td>
                                    </tr>
                                }
                            })
                            .collect_view()}
                    </tbody>
                </table>
            </div>
        }
    };

    let (planning, execution) = (plan.planning_ms, plan.execution_ms);
    let stats = move || {
        let list = nodes.get_value();
        let mut by_type: BTreeMap<String, (usize, f64)> = BTreeMap::new();
        let mut by_table: BTreeMap<String, (usize, f64)> = BTreeMap::new();
        for node in &list {
            let entry = by_type.entry(node.node_type.clone()).or_default();
            entry.0 += 1;
            entry.1 += weight(node);
            if let Some(relation) = &node.relation {
                let entry = by_table.entry(relation.clone()).or_default();
                entry.0 += 1;
                entry.1 += weight(node);
            }
        }
        // 根節點的緩衝數已含全部子節點
        let (hit, read) = list.first().map_or((0.0, 0.0), |n| (n.shared_hit, n.shared_read));
        let unit = if analyze { t("時間") } else { t("成本") };
        let rows = |map: BTreeMap<String, (usize, f64)>| {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
            entries
                .into_iter()
                .map(|(name, (count, value))| {
                    view! {
                        <tr>
                            <td class="mono">{name}</td>
                            <td>{count}</td>
                            <td>{format!("{:.1}%", value / total * 100.0)}</td>
                        </tr>
                    }
                })
                .collect_view()
        };
        view! {
            <div class="plan-stats">
                <p>
                    {planning.map(|t| tf("規劃 {0} · ", &[&ms(t)]))}
                    {execution.map(|t| tf("執行 {0} · ", &[&ms(t)]))}
                    {tf("{0} 個節點", &[&list.len()])}
                    {analyze.then(|| tf(" · 共用緩衝命中 {0} 頁、從磁碟讀取 {1} 頁", &[&format!("{:.0}", hit), &format!("{:.0}", read)]))}
                </p>
                <h3>{t("依節點類型")}</h3>
                <div class="table-wrap">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>{t("類型")}</th>
                                <th>{t("數量")}</th>
                                <th>{tf("{0}佔比", &[&unit])}</th>
                            </tr>
                        </thead>
                        <tbody>{rows(by_type)}</tbody>
                    </table>
                </div>
                <h3>{t("依資料表")}</h3>
                <div class="table-wrap">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>{t("資料表")}</th>
                                <th>{t("掃描次數")}</th>
                                <th>{tf("{0}佔比", &[&unit])}</th>
                            </tr>
                        </thead>
                        <tbody>{rows(by_table)}</tbody>
                    </table>
                </div>
            </div>
        }
    };

    view! {
        <div class="plan-view">
            <nav class="subtabs">
                <button class="nav-btn" class:active=move || mode.get() == "graph" on:click=move |_| mode.set("graph")>
                    {t("圖形")}
                </button>
                <button class="nav-btn" class:active=move || mode.get() == "table" on:click=move |_| mode.set("table")>
                    {t("表格")}
                </button>
                <button class="nav-btn" class:active=move || mode.get() == "stats" on:click=move |_| mode.set("stats")>
                    {t("統計")}
                </button>
                {can(Permission::Ai)
                    .then(|| {
                        view! {
                            <button class="nav-btn" class:active=move || mode.get() == "ai" on:click=move |_| mode.set("ai")>
                                {t("AI 建議")}
                            </button>
                        }
                    })}
                <span class="spacer"></span>
                <span class="muted small">
                    {if analyze { t("實際執行後已復原；長條是各節點自身花的時間") } else { t("未實際執行；長條是估計成本") }}
                </span>
            </nav>
            {move || match mode.get() {
                "table" => table().into_any(),
                "stats" => stats().into_any(),
                "ai" => {
                    let (source, plan) = original.get_value();
                    view! { <PlanAdvice source plan /> }.into_any()
                }
                _ => view! { <div class="plan-graph">{graph()}</div> }.into_any(),
            }}
        </div>
    }
    .into_any()
}
