//! 伺服器頁的監控分頁：統計圖、session、鎖定、預備交易、日誌

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, MonitorActivity, MonitorStats, ServerLog, SessionActionResult};

use crate::{
    api,
    ui::{ErrorBox, local_time},
};

/// 圖上保留的點數（每 2 秒一點，約 2 分鐘）
const POINTS: usize = 60;

fn push(series: RwSignal<Vec<f64>>, value: f64) {
    series.update(|list| {
        list.push(value);
        if list.len() > POINTS {
            list.remove(0);
        }
    });
}

fn bytes_text(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= (1u64 << 30) as f64 {
        format!("{:.1} GiB", b / (1u64 << 30) as f64)
    } else if b >= (1u64 << 20) as f64 {
        format!("{:.1} MiB", b / (1u64 << 20) as f64)
    } else {
        format!("{:.0} KiB", b / 1024.0)
    }
}

fn uptime_text(secs: i64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 { format!("{d} 天 {h} 小時") } else { format!("{h} 小時 {m} 分") }
}

/// 小折線圖
fn spark(title: &'static str, series: RwSignal<Vec<f64>>, unit: &'static str) -> impl IntoView {
    let path = move || {
        let list = series.get();
        let max = list.iter().cloned().fold(0.0_f64, f64::max).max(1e-9);
        list.iter()
            .enumerate()
            .map(|(i, v)| {
                let x = i as f64 * 200.0 / (POINTS - 1) as f64;
                let y = 48.0 - v / max * 44.0;
                format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { " L" })
            })
            .collect::<String>()
    };
    let last = move || series.with(|l| l.last().map(|v| format!("{v:.1}{unit}")).unwrap_or_else(|| "…".into()));
    view! {
        <div class="stat-card">
            <div class="stat-head">
                <span class="muted small">{title}</span>
                <strong class="mono">{last}</strong>
            </div>
            <svg viewBox="0 0 200 50" preserveAspectRatio="none" class="spark">
                <path d=path fill="none" stroke="currentColor" stroke-width="1.5" />
            </svg>
        </div>
    }
}

#[component]
pub fn MonitorPanel(link_id: String) -> impl IntoView {
    let base = StoredValue::new(format!("/api/links/{}/monitor", api::enc(&link_id)));
    let last = RwSignal::new(None::<MonitorStats>);
    let connections = RwSignal::new(Vec::<f64>::new());
    let active = RwSignal::new(Vec::<f64>::new());
    let tps = RwSignal::new(Vec::<f64>::new());
    let hit = RwSignal::new(Vec::<f64>::new());
    let activity = RwSignal::new(None::<MonitorActivity>);
    let show_idle = RwSignal::new(false);
    let confirm = RwSignal::new(None::<i32>);
    let error = RwSignal::new(None::<ApiError>);
    let notice = RwSignal::new(None::<String>);
    let log = RwSignal::new(None::<ServerLog>);

    let tick = move || {
        spawn_local(async move {
            match api::get::<MonitorStats>(&format!("{}/stats", base.get_value())).await {
                Ok(now) => {
                    // 等回應期間可能已經離開這頁
                    let Some(prev) = last.try_get_untracked() else { return };
                    if let Some(prev) = prev {
                        let secs = 2.0;
                        let xacts = (now.xact_commit + now.xact_rollback - prev.xact_commit - prev.xact_rollback).max(0);
                        push(tps, xacts as f64 / secs);
                        let reads = (now.blks_hit - prev.blks_hit) + (now.blks_read - prev.blks_read);
                        let ratio = if reads > 0 { (now.blks_hit - prev.blks_hit) as f64 * 100.0 / reads as f64 } else { 100.0 };
                        push(hit, ratio);
                    }
                    push(connections, now.connections.total as f64);
                    push(active, now.connections.active as f64);
                    last.set(Some(now));
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            let Some(base) = base.try_get_value() else { return };
            if let Ok(found) = api::get::<MonitorActivity>(&format!("{base}/activity")).await {
                activity.set(Some(found));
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

    let signal = move |pid: i32, action: &'static str| {
        spawn_local(async move {
            let url = format!("{}/sessions/{pid}/{action}", base.get_value());
            match api::post::<_, SessionActionResult>(&url, &Empty {}).await {
                Ok(result) => {
                    let verb = if action == "cancel" { "取消語句" } else { "終止連線" };
                    notice.set(Some(if result.ok { format!("✓ 已對 pid {pid} {verb}") } else { format!("pid {pid} 不存在或沒有權限") }));
                }
                Err(e) => error.set(Some(e)),
            }
            confirm.set(None);
        });
    };
    let read_log = move |_| {
        spawn_local(async move {
            match api::get::<ServerLog>(&format!("{}/log", base.get_value())).await {
                Ok(found) => log.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
    };

    view! {
        <div class="monitor-panel">
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            <div class="stat-grid" data-tour="srv-mon-charts">
                {spark("連線數", connections, "")}
                {spark("執行中", active, "")}
                {spark("每秒交易", tps, "")}
                {spark("快取命中率", hit, "%")}
            </div>
            {move || {
                last.get().map(|s| {
                    view! {
                        <p class="muted small">
                            {format!(
                                "連線 {} / 上限 {} · 閒置 {} · 交易中閒置 {} · 等鎖 {} · 資料庫總大小 {} · WAL {} · 死結累計 {} · 已啟動 {}",
                                s.connections.total,
                                s.max_connections,
                                s.connections.idle,
                                s.connections.idle_in_transaction,
                                s.connections.waiting,
                                s.database_bytes.map(bytes_text).unwrap_or_else(|| "無權限".into()),
                                s.wal_bytes.map(bytes_text).unwrap_or_else(|| "無權限".into()),
                                s.deadlocks,
                                uptime_text(s.uptime_seconds),
                            )}
                        </p>
                    }
                })
            }}
            <p class="muted small">"作業系統的 CPU 與記憶體需要 system_stats 擴充套件，目前不顯示。"</p>

            <div class="actions left" data-tour="srv-mon-sessions">
                <h3>"Session"</h3>
                <label class="check">
                    <input type="checkbox" prop:checked=move || show_idle.get() on:change=move |e| show_idle.set(event_target_checked(&e)) />
                    "顯示閒置與背景程序"
                </label>
            </div>
            <div class="table-wrap">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"pid"</th>
                            <th>"使用者 / 資料庫"</th>
                            <th>"來源"</th>
                            <th>"狀態"</th>
                            <th>"等待 / 被擋"</th>
                            <th>"語句開始"</th>
                            <th>"語句"</th>
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            let all = show_idle.get();
                            activity
                                .get()
                                .map(|a| a.sessions)
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|s| all || (s.backend_type.as_deref() == Some("client backend") && s.state.as_deref() != Some("idle")))
                                .map(|s| {
                                    let pid = s.pid;
                                    let blocked = (!s.blocked_by.is_empty())
                                        .then(|| format!("被 {} 擋住", s.blocked_by.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")));
                                    let client_backend = s.backend_type.as_deref() == Some("client backend");
                                    view! {
                                        <tr class:selected=!s.blocked_by.is_empty()>
                                            <td class="mono">{pid}{s.is_self.then_some(" (監控)")}</td>
                                            <td>{format!("{} / {}", s.user.clone().unwrap_or_default(), s.database.clone().unwrap_or_default())}</td>
                                            <td class="small">{format!("{} {}", s.application.clone().unwrap_or_default(), s.client.clone().unwrap_or_default())}</td>
                                            <td>{s.state.clone().or(s.backend_type.clone()).unwrap_or_default()}</td>
                                            <td class="small">{blocked.or(s.wait.clone()).unwrap_or_default()}</td>
                                            <td class="mono small">{s.query_start.as_deref().map(local_time).unwrap_or_default()}</td>
                                            <td class="mono small query-cell" title=s.query.clone().unwrap_or_default()>{s.query.clone().unwrap_or_default()}</td>
                                            <td class="row-actions">
                                                {(client_backend && !s.is_self).then(|| {
                                                    view! {
                                                        <button class="btn small" on:click=move |_| signal(pid, "cancel")>"取消語句"</button>
                                                        {move || {
                                                            if confirm.get() == Some(pid) {
                                                                view! {
                                                                    <button class="btn small danger" on:click=move |_| signal(pid, "terminate")>"確定終止"</button>
                                                                    <button class="btn small" on:click=move |_| confirm.set(None)>"取消"</button>
                                                                }
                                                                    .into_any()
                                                            } else {
                                                                view! { <button class="btn small" on:click=move |_| confirm.set(Some(pid))>"終止連線"</button> }.into_any()
                                                            }
                                                        }}
                                                    }
                                                })}
                                            </td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
            </div>

            <h3 data-tour="srv-mon-locks">"鎖定"</h3>
            <div class="table-wrap">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"pid"</th>
                            <th>"種類"</th>
                            <th>"物件"</th>
                            <th>"模式"</th>
                            <th>"已取得"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            activity
                                .get()
                                .map(|a| a.locks)
                                .unwrap_or_default()
                                .into_iter()
                                .map(|l| {
                                    view! {
                                        <tr class:selected=!l.granted>
                                            <td class="mono">{l.pid.map(|p| p.to_string()).unwrap_or_default()}</td>
                                            <td>{l.locktype.clone()}</td>
                                            <td class="mono">{l.relation.clone().unwrap_or_default()}</td>
                                            <td>{l.mode.clone()}</td>
                                            <td>{if l.granted { "是" } else { "等待中" }}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
            </div>

            <h3 data-tour="srv-mon-prepared">"預備交易"</h3>
            {move || {
                let list = activity.get().map(|a| a.prepared).unwrap_or_default();
                if list.is_empty() {
                    view! { <p class="muted small">"沒有預備交易。"</p> }.into_any()
                } else {
                    view! {
                        <ul class="plain mono">
                            {list
                                .into_iter()
                                .map(|p| view! { <li>{format!("{} · {} · {} · {}", p.gid, p.owner, p.database, local_time(&p.prepared))}</li> })
                                .collect_view()}
                        </ul>
                    }
                        .into_any()
                }
            }}

            <div class="actions left" data-tour="srv-mon-log">
                <h3>"伺服器日誌"</h3>
                <button class="btn small" on:click=read_log>"讀取最後 64 KiB"</button>
            </div>
            {move || {
                log.get().map(|found| {
                    view! {
                        {found.file.clone().map(|f| view! { <p class="muted small mono">{f}</p> })}
                        {found.note.clone().map(|n| view! { <p class="notice fail">{n}</p> })}
                        {(!found.content.is_empty()).then(|| view! { <pre class="code job-output">{found.content.clone()}</pre> })}
                    }
                })
            }}
        </div>
    }
}
