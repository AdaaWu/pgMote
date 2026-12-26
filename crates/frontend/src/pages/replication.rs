//! 伺服器頁的「複寫」分頁：備援節點、複寫槽、訂閱與這台自己的接收狀態

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ReceiverInfo, ReplicaItem, ReplicationStatus, SlotItem};

use crate::{
    api,
    icons::Icon,
    ui::{ErrorBox, bytes, local_time},
};

/// 落後超過一個 WAL 檔（16 MB）就標示
const LAG_WARN: i64 = 16 * 1024 * 1024;
/// 停用的複寫槽保留超過 1 GB 就提醒
const RETAINED_WARN: i64 = 1024 * 1024 * 1024;

fn seconds(value: f64) -> String {
    match value {
        v if v < 1.0 => tf("{0} 毫秒", &[&format!("{:.0}", v * 1000.0)]),
        v if v < 120.0 => tf("{0} 秒", &[&format!("{v:.1}")]),
        v if v < 7200.0 => tf("{0} 分鐘", &[&format!("{:.0}", v / 60.0)]),
        v => tf("{0} 小時", &[&format!("{:.1}", v / 3600.0)]),
    }
}

fn state_text(state: &str) -> &'static str {
    match state {
        "startup" => t("啟動中"),
        "catchup" => t("追趕中"),
        "streaming" => t("持續接收"),
        "backup" => t("製作備份中"),
        "stopping" => t("停止中"),
        "starting" => t("啟動中"),
        "waiting" => t("等待中"),
        "restarting" => t("重新啟動中"),
        _ => t("狀態不明"),
    }
}

fn sync_text(state: &str) -> &'static str {
    match state {
        "sync" => t("同步：主機等它寫入才算提交"),
        "quorum" => t("同步（多台中達到數量即可）"),
        "potential" => t("候補同步"),
        _ => t("非同步"),
    }
}

/// WAL 走到哪一段：越前面的段落越大，代表卡在越前面
fn lag_bar(replica: &ReplicaItem) -> impl IntoView + use<> {
    let parts = [
        ("sent", t("還沒送出"), replica.sent_lag),
        ("written", t("還沒寫入"), replica.write_lag),
        ("flushed", t("還沒寫到磁碟"), replica.flush_lag),
        ("replayed", t("還沒重播"), replica.replay_lag),
    ];
    let total = parts.iter().filter_map(|part| part.2).sum::<i64>();
    view! {
        <div class="split-bar lag" class:done=total == 0 aria-hidden="true">
            {parts
                .iter()
                .filter_map(|part| part.2.filter(|size| *size > 0).map(|size| (part.0, size)))
                .map(|(class, size)| view! { <span class=class style:flex-grow=(size as f64 / total as f64).to_string()></span> })
                .collect_view()}
        </div>
        <ul class="split-legend">
            {parts
                .into_iter()
                .map(|(class, label, size)| {
                    let size = size.map_or_else(|| "—".to_owned(), bytes);
                    view! { <li><span class=format!("swatch {class}")></span>{label} <strong>{size}</strong></li> }
                })
                .collect_view()}
        </ul>
    }
}

fn replica_card(replica: ReplicaItem) -> impl IntoView {
    let lags = [replica.sent_lag, replica.write_lag, replica.flush_lag, replica.replay_lag];
    let known = lags.iter().any(Option::is_some);
    let total = lags.iter().flatten().sum::<i64>();
    let streaming = replica.state.as_deref() == Some("streaming");
    let behind = !streaming || total > LAG_WARN;
    let status = match (&replica.state, known) {
        (Some(state), _) if state != "streaming" => state_text(state).to_owned(),
        (None, _) | (_, false) => t("沒有權限看細節").to_owned(),
        _ if total == 0 => t("已跟上").to_owned(),
        _ => tf("落後 {0}", &[&bytes(total)]),
    };
    let who = [replica.client.clone(), replica.user.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    view! {
        <li class="repl-row">
            <span class="repl-link" class:warn=behind aria-hidden="true"></span>
            <div class="repl-node">
                <div class="repl-head">
                    <strong class="mono">{replica.application.clone().unwrap_or_else(|| format!("pid {}", replica.pid))}</strong>
                    <span class=if behind { "tag warn" } else { "tag ok" }>{status}</span>
                    {replica.sync_state.as_deref().map(|state| view! { <span class="tag plain">{sync_text(state)}</span> })}
                    {replica.replay_seconds.map(|s| view! { <span class="muted">{tf("重播慢 {0}", &[&seconds(s)])}</span> })}
                </div>
                <p class="muted small mono">{who}</p>
                {lag_bar(&replica)}
            </div>
        </li>
    }
}

fn receiver_card(receiver: ReceiverInfo) -> impl IntoView {
    let source = match (&receiver.sender_host, receiver.sender_port) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.clone(),
        _ => t("來源不明").to_owned(),
    };
    let connected = receiver.status.is_some();
    let lag = receiver.replay_lag;
    let fact = |label: &'static str, value: String| view! { <div><dt>{label}</dt><dd class="mono">{value}</dd></div> };
    let blank = || "—".to_owned();
    view! {
        <ul class="repl-list from">
            <li class="repl-row">
                <div class="repl-node">
                    <div class="repl-head">
                        <Icon name="server" />
                        <span class="muted">{t("來源主機")}</span>
                        <strong class="mono">{source}</strong>
                    </div>
                    {receiver.slot.clone().map(|slot| view! { <p class="muted small">{t("複寫槽")} " " <span class="mono">{slot}</span></p> })}
                </div>
                <span class="repl-link" class:warn=!connected || receiver.paused aria-hidden="true"></span>
                <div class="repl-node here">
                    <div class="repl-head">
                        <Icon name="database" />
                        <strong>{t("這台（備援節點，只能讀）")}</strong>
                        {match receiver.status.as_deref() {
                            Some(state) => view! { <span class="tag ok">{state_text(state)}</span> }.into_any(),
                            None => view! { <span class="tag warn">{t("沒有連上來源")}</span> }.into_any(),
                        }}
                        {receiver.paused.then(|| view! { <span class="tag warn">{t("重播已暫停")}</span> })}
                    </div>
                    <dl class="repl-facts">
                        {fact(t("收到的位置"), receiver.received_lsn.clone().unwrap_or_else(blank))}
                        {fact(t("重播到的位置"), receiver.replayed_lsn.clone().unwrap_or_else(blank))}
                        {fact(t("收到但還沒重播"), lag.map_or_else(blank, bytes))}
                        {fact(t("最後一筆重播的交易"), receiver.replay_seconds.map_or_else(blank, |s| tf("{0}前", &[&seconds(s)])))}
                    </dl>
                </div>
            </li>
        </ul>
        {receiver
            .paused
            .then(|| {
                view! {
                    <p class="notice warn">
                        {t("暫停期間仍會繼續接收，但查到的資料停在暫停那一刻。到上方「操作」分頁按「恢復重播」。")}
                    </p>
                }
            })}
    }
}

fn slot_row(slot: SlotItem) -> impl IntoView {
    let kind = if slot.slot_type == "logical" { t("邏輯") } else { t("實體") };
    let wal = match slot.wal_status.as_deref() {
        Some("lost") => view! { <span class="tag fail">{t("需要的 WAL 已刪除，不能再用")}</span> }.into_any(),
        Some("unreserved") => view! { <span class="tag warn">{t("需要的 WAL 即將刪除")}</span> }.into_any(),
        Some("extended") => view! { <span class="tag plain">{t("超過 max_wal_size，仍保留")}</span> }.into_any(),
        Some("reserved") => view! { <span class="tag plain">{t("正常保留")}</span> }.into_any(),
        _ => "—".into_any(),
    };
    view! {
        <tr class:selected=!slot.active>
            <td class="mono">
                {slot.name.clone()}
                {slot.temporary.then(|| view! { " " <span class="tag plain">{t("臨時")}</span> })}
            </td>
            <td>{kind} {slot.plugin.clone().map(|plugin| format!(" · {plugin}"))}</td>
            <td class="mono">{slot.database.clone().unwrap_or_default()}</td>
            <td>
                {if slot.active {
                    view! { <span class="tag ok">{t("使用中")}</span> }
                } else {
                    view! { <span class="tag warn">{t("沒有人使用")}</span> }
                }}
            </td>
            <td class="num">{slot.retained.map_or_else(|| "—".to_owned(), bytes)}</td>
            <td>{wal}</td>
        </tr>
    }
}

fn body(status: ReplicationStatus) -> impl IntoView {
    let wasted = status
        .slots
        .iter()
        .filter(|slot| !slot.active && slot.retained.is_some_and(|size| size > RETAINED_WARN))
        .map(|slot| slot.name.clone())
        .collect::<Vec<_>>();
    let (standby, replicas, slots, subscriptions) = (status.in_recovery, status.replicas, status.slots, status.subscriptions);
    let empty = replicas.is_empty();
    let level = status.wal_level.clone();
    view! {
        {status.receiver.map(receiver_card)}
        // 備援節點也能再接下一層，沒有下一層時就不顯示這區
        {(!standby || !empty).then(|| view! {
            <h2>{t("接收這台資料的節點")} <span class="count">{replicas.len()}</span></h2>
            <div class="repl-map">
                <div class="repl-node here">
                    <div class="repl-head">
                        <Icon name="database" />
                        <strong>{if standby { t("這台（備援節點，只能讀）") } else { t("這台（主機，可讀寫）") }}</strong>
                    </div>
                    <dl class="repl-facts">
                        <div><dt>{t("目前 WAL 位置")}</dt><dd class="mono">{status.lsn.clone().unwrap_or_else(|| "—".into())}</dd></div>
                        <div><dt>"wal_level"</dt><dd class="mono">{level.clone()}</dd></div>
                    </dl>
                </div>
                {if empty {
                    let hint = if level == "minimal" {
                        t("還沒有備援節點。wal_level 是 minimal，要先到「參數」分頁改成 replica 並重新啟動伺服器，備援節點才連得上。")
                    } else {
                        t("還沒有備援節點連上。備援節點啟動並連上這台之後，會自己出現在這裡。")
                    };
                    view! { <p class="empty">{hint}</p> }.into_any()
                } else {
                    view! { <ul class="repl-list">{replicas.into_iter().map(replica_card).collect_view()}</ul> }.into_any()
                }}
            </div>
        })}

        <h2>{t("複寫槽")} <span class="count">{slots.len()}</span></h2>
        {(!wasted.is_empty()).then(|| view! {
            <p class="notice warn">
                {tf("沒有人使用的複寫槽仍會保留 WAL，磁碟會越來越滿：{0}。確定不再需要時，用 pg_drop_replication_slot 刪除。", &[&wasted.join(t("、"))])}
            </p>
        })}
        {if slots.is_empty() {
            view! { <p class="muted">{t("沒有複寫槽。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>{t("名稱")}</th>
                                <th>{t("種類")}</th>
                                <th>{t("資料庫")}</th>
                                <th>{t("狀態")}</th>
                                <th class="num">{t("保留的 WAL")}</th>
                                <th>{t("保留情形")}</th>
                            </tr>
                        </thead>
                        <tbody>{slots.into_iter().map(slot_row).collect_view()}</tbody>
                    </table>
                </div>
            }
                .into_any()
        }}

        {(!subscriptions.is_empty()).then(|| view! {
            <h2>{t("訂閱")} <span class="count">{subscriptions.len()}</span></h2>
            <div class="table-wrap">
                <table class="data">
                    <thead>
                        <tr>
                            <th>{t("名稱")}</th>
                            <th>{t("狀態")}</th>
                            <th>{t("收到的位置")}</th>
                            <th>{t("最後一次收到訊息")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        {subscriptions
                            .into_iter()
                            .map(|s| view! {
                                <tr class:selected=s.pid.is_none()>
                                    <td class="mono">{s.name.clone()}</td>
                                    <td>
                                        {match s.pid {
                                            Some(pid) => view! { <span class="tag ok">{t("執行中")}</span> " " <span class="muted mono">{format!("pid {pid}")}</span> }.into_any(),
                                            None => view! { <span class="tag warn">{t("沒有在執行")}</span> }.into_any(),
                                        }}
                                    </td>
                                    <td class="mono">{s.received_lsn.clone().unwrap_or_else(|| "—".into())}</td>
                                    <td class="mono">{s.last_message.as_deref().map_or_else(|| "—".to_owned(), local_time)}</td>
                                </tr>
                            })
                            .collect_view()}
                    </tbody>
                </table>
            </div>
        })}
    }
}

#[component]
pub fn ReplicationPanel(link_id: String) -> impl IntoView {
    let url = StoredValue::new(format!("/api/links/{}/monitor/replication", api::enc(&link_id)));
    let status = RwSignal::new(None::<ReplicationStatus>);
    let error = RwSignal::new(None::<ApiError>);
    let waiting = StoredValue::new(false);

    let tick = move || {
        // 上一次還沒回來就先不送，慢的伺服器才不會越積越多
        if waiting.try_get_value().unwrap_or(true) {
            return;
        }
        waiting.set_value(true);
        spawn_local(async move {
            let Some(path) = url.try_get_value() else { return };
            let result = api::poll::<ReplicationStatus>(&path).await;
            if waiting.try_set_value(false).is_some() {
                return;
            }
            match result {
                Ok(found) => {
                    if status.with_untracked(|old| old.as_ref() != Some(&found)) {
                        status.set(Some(found));
                    }
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    tick();
    let timer = set_interval_with_handle(tick, std::time::Duration::from_secs(2)).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });

    view! {
        <div class="monitor-panel replication" data-tour="srv-repl">
            <ErrorBox error=error />
            {move || match status.get() {
                Some(found) => body(found).into_any(),
                None => view! { <p class="muted">{t("讀取中…")}</p> }.into_any(),
            }}
        </div>
    }
}
