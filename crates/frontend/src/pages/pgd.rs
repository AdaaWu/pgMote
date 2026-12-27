//! PGD 叢集：群組與節點、送到各節點的延遲、Raft 領導者

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Items, PgdGroup, PgdNode, PgdRaft, PgdReplication, PgdSlot};

use crate::{
    api::{self, ApiResult},
    edb::Experimental,
    i18n::{t, tf},
    icons::Icon,
    ui::{ErrorBox, bytes},
};

/// 落後超過這個秒數就標示
const LAG_WARN: f64 = 30.0;

#[derive(Clone, PartialEq)]
struct Cluster {
    groups: Vec<PgdGroup>,
    nodes: Vec<PgdNode>,
    replication: PgdReplication,
}

async fn read(base: &str) -> ApiResult<Cluster> {
    Ok(Cluster {
        groups: api::poll::<Items<PgdGroup>>(&format!("{base}/groups")).await?.items,
        nodes: api::poll::<Items<PgdNode>>(&format!("{base}/nodes")).await?.items,
        replication: api::poll::<PgdReplication>(&format!("{base}/replication")).await?,
    })
}

fn seconds(value: f64) -> String {
    if value < 1.0 {
        tf("{0} 毫秒", &[&format!("{:.0}", value * 1000.0)])
    } else if value < 60.0 {
        tf("{0} 秒", &[&format!("{value:.1}")])
    } else {
        tf("{0} 分 {1} 秒", &[&((value / 60.0) as i64), &((value % 60.0) as i64)])
    }
}

fn node_row(node: PgdNode, leader: bool) -> impl IntoView {
    let state = node.state.clone().unwrap_or_else(|| "—".into());
    let settled = node.state.is_some() && node.state == node.target_state;
    view! {
        <li class="pgd-node" class:here=node.is_local>
            <div class="repl-head">
                <Icon name="database" />
                <strong class="mono">{node.name}</strong>
                {node.is_local.then(|| view! { <span class="tag info">{t("目前連到這台")}</span> })}
                {leader.then(|| view! { <span class="tag info">{t("Raft 領導者")}</span> })}
                <span class=if settled { "tag ok" } else { "tag warn" }>{state}</span>
            </div>
            <p class="muted">
                {node.kind.unwrap_or_default()}
                " · "
                {node.version.map_or_else(|| t("版本讀不到").to_owned(), |v| format!("PGD {v}"))}
                {(!settled).then(|| node.target_state.map(|target| tf(" · 目標狀態 {0}", &[&target])))}
            </p>
        </li>
    }
}

fn group_card(group: PgdGroup, nodes: Vec<PgdNode>, leaders: &[String]) -> impl IntoView + use<> {
    let detail: Vec<_> = [group.group_type, group.location, group.parent.map(|parent| tf("上層 {0}", &[&parent]))].into_iter().flatten().collect();
    let empty = nodes.is_empty();
    view! {
        <section class="repl-node pgd-group">
            <h3>{group.name} <span class="count">{nodes.len()}</span></h3>
            <p class="muted">{detail.join(" · ")}</p>
            {empty.then(|| view! { <p class="muted">{t("這個群組底下沒有直接的節點。")}</p> })}
            <ul class="pgd-nodes">
                {nodes.into_iter().map(|node| { let leader = leaders.contains(&node.name); node_row(node, leader) }).collect_view()}
            </ul>
        </section>
    }
}

fn slot_row(slot: PgdSlot) -> impl IntoView {
    let late = slot.lag_seconds.is_some_and(|lag| lag > LAG_WARN);
    view! {
        <tr class:selected=late || !slot.active>
            <td class="mono">{slot.origin}</td>
            <td class="mono">{slot.target}</td>
            <td>
                {if slot.active {
                    view! { <span class="tag ok">{slot.state.unwrap_or_else(|| t("使用中").into())}</span> }.into_any()
                } else {
                    view! { <span class="tag fail">{t("沒有連上")}</span> }.into_any()
                }}
            </td>
            <td class="num">
                {slot.lag_seconds.map_or_else(|| "—".to_owned(), seconds)}
                {late.then(|| view! { " " <span class="tag warn">{t("落後")}</span> })}
            </td>
            <td class="num">{slot.lag_bytes.map_or_else(|| "—".to_owned(), bytes)}</td>
        </tr>
    }
}

fn raft_row(raft: PgdRaft) -> impl IntoView {
    view! {
        <tr>
            <td class="mono">{raft.group}</td>
            <td class="mono">{raft.leader.unwrap_or_else(|| "—".into())}</td>
            <td class="num">{raft.voting_nodes.map_or_else(|| "—".to_owned(), |n| n.to_string())}</td>
            <td class="mono wrap">{raft.states}</td>
        </tr>
    }
}

fn body(cluster: Cluster) -> impl IntoView {
    let Cluster { groups, nodes, replication } = cluster;
    let leaders: Vec<_> = replication.raft.iter().filter_map(|raft| raft.leader.clone()).collect();
    let (slots, raft) = (replication.slots, replication.raft);
    let empty = slots.is_empty();
    view! {
        <h2>{t("叢集節點")} <span class="count">{nodes.len()}</span></h2>
        <div class="card-grid">
            {groups
                .into_iter()
                .map(|group| {
                    let own = nodes.iter().filter(|node| node.group.as_ref() == Some(&group.name)).cloned().collect();
                    group_card(group, own, &leaders)
                })
                .collect_view()}
        </div>
        <h2>{t("送到其他節點的延遲")} <span class="count">{slots.len()}</span></h2>
        {if empty {
            view! { <p class="muted">{t("這個節點沒有送資料給其他節點。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead><tr><th>{t("來源")}</th><th>{t("目的")}</th><th>{t("狀態")}</th><th class="num">{t("落後時間")}</th><th class="num">{t("落後資料量")}</th></tr></thead>
                        <tbody>{slots.into_iter().map(slot_row).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        }}
        <h2>"Raft"</h2>
        {replication.raft_partial.then(|| view! {
            <p class="notice warn">{t("其他節點 3 秒內沒有回應，下面是這個節點自己看到的狀態，節點版本也讀不到。")}</p>
        })}
        <div class="table-wrap">
            <table class="data">
                <thead><tr><th>{t("群組")}</th><th>{t("領導者")}</th><th class="num">{t("投票節點")}</th><th>{t("各節點狀態")}</th></tr></thead>
                <tbody>{raft.into_iter().map(raft_row).collect_view()}</tbody>
            </table>
        </div>
    }
}

#[component]
pub fn PgdPanel(link_id: String) -> impl IntoView {
    let base = StoredValue::new(format!("/api/links/{}/pgd", api::enc(&link_id)));
    let cluster = RwSignal::new(None::<Cluster>);
    let error = RwSignal::new(None::<ApiError>);
    let waiting = StoredValue::new(false);
    let tick = move || {
        // 上一次還沒回來就先不送
        if waiting.try_get_value().unwrap_or(true) {
            return;
        }
        waiting.set_value(true);
        spawn_local(async move {
            let Some(url) = base.try_get_value() else { return };
            let result = read(&url).await;
            if waiting.try_set_value(false).is_some() {
                return;
            }
            match result {
                Ok(found) => {
                    if cluster.with_untracked(|old| old.as_ref() != Some(&found)) {
                        cluster.set(Some(found));
                    }
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    tick();
    let timer = set_interval_with_handle(tick, std::time::Duration::from_secs(5)).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });
    view! {
        <div class="edb-panel">
            <Experimental />
            <p class="muted">{t("每 5 秒更新一次。")}</p>
            <ErrorBox error=error />
            {move || cluster.get().map(body)}
        </div>
    }
}
