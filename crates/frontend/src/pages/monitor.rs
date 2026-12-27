//! 伺服器頁的監控分頁：統計圖、session、鎖定、預備交易、日誌

use crate::i18n::{t, tf, server_text};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, MonitorActivity, MonitorStats, Permission, ServerLog, SessionActionResult};

use crate::{
    api,
    ctx::can,
    icons::Icon,
    ui::{ErrorBox, bytes, local_time, number},
};

/// 圖上保留的點數（每 2 秒一點，約 2 分鐘）
const POINTS: usize = 60;
const EVERY: std::time::Duration = std::time::Duration::from_secs(2);
/// 大小要掃檔案，每幾次才算一次
const SIZES_EVERY: usize = 15;
/// 兩次取樣隔超過這麼久（毫秒）就不連成同一條線
const GAP: f64 = 10_000.0;

fn push(series: RwSignal<Vec<f64>>, value: f64) {
    series.update(|list| {
        list.push(value);
        if list.len() > POINTS {
            list.remove(0);
        }
    });
}

/// 連線狀態：執行中與卡在交易中的要一眼看到
fn state_tag(state: Option<&str>, backend: Option<&str>) -> impl IntoView + use<> {
    let (class, text) = match state {
        Some("active") => ("tag ok", t("執行中").to_owned()),
        Some("idle") => ("tag plain", t("閒置").to_owned()),
        Some("idle in transaction") => ("tag warn", t("交易中閒置").to_owned()),
        Some("idle in transaction (aborted)") => ("tag fail", t("交易已失敗，等待結束").to_owned()),
        Some(other) => ("tag plain", other.to_owned()),
        None => ("tag plain", backend.unwrap_or_default().to_owned()),
    };
    view! { <span class=class>{text}</span> }
}

fn uptime_text(secs: i64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 { tf("{0} 天 {1} 小時", &[&d, &h]) } else { tf("{0} 小時 {1} 分", &[&h, &m]) }
}

/// 刻度上限取 1、2、5 乘十的次方，圖不會隨小波動一直跳
fn ceiling(value: f64) -> f64 {
    let power = 10f64.powf(value.max(1.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * power).find(|top| *top >= value).unwrap_or(power * 10.0)
}

fn short(value: f64) -> String {
    if value.fract().abs() < 0.05 { number(value.round() as i64) } else { format!("{value:.1}") }
}

/// 即時折線圖：有刻度，滑過看當時的數值
#[component]
fn LiveChart(
    title: &'static str,
    series: RwSignal<Vec<f64>>,
    #[prop(default = "")] unit: &'static str,
    /// 固定的刻度上限，例如百分比
    #[prop(optional)]
    fixed: Option<f64>,
) -> impl IntoView {
    const W: f64 = 300.0;
    const H: f64 = 100.0;
    let hover = RwSignal::new(None::<usize>);
    let plot = NodeRef::<leptos::html::Div>::new();
    let top = Memo::new(move |_| fixed.unwrap_or_else(|| ceiling(series.with(|list| list.iter().copied().fold(0.0, f64::max)))));
    // 最新的點貼齊右邊，舊的往左推
    let x = move |index: usize, count: usize| W - (count - 1 - index) as f64 * W / (POINTS - 1) as f64;
    let line = move || {
        let top = top.get();
        series.with(|list| {
            let points = list.iter().enumerate().map(|(i, v)| format!("{:.1},{:.1}", x(i, list.len()), H - v / top * (H - 4.0)));
            points.collect::<Vec<_>>().join(" L")
        })
    };
    let stroke = move || Some(line()).filter(|line| !line.is_empty()).map(|line| format!("M{line}"));
    let area = move || {
        let line = line();
        let start = series.with(|list| if list.is_empty() { W } else { x(0, list.len()) });
        if line.is_empty() { String::new() } else { format!("M{start:.1},{H} L{line} L{W},{H} Z") }
    };
    let shown = move || {
        series.with(|list| {
            let last = list.len().checked_sub(1)?;
            let index = hover.get().map_or(last, |i| i.min(last));
            Some((index, list.len(), list[index]))
        })
    };
    let track = move |event: leptos::ev::MouseEvent| {
        let Some(plot) = plot.get_untracked() else { return };
        let rect = plot.get_bounding_client_rect();
        let back = ((rect.right() - event.client_x() as f64) / rect.width() * (POINTS - 1) as f64).round().max(0.0) as usize;
        hover.set(series.with_untracked(|list| list.len().checked_sub(1 + back)));
    };
    view! {
        <figure class="live">
            <figcaption>
                <span class="muted">{title}</span>
                <strong>{move || shown().map_or_else(|| "…".to_owned(), |(_, _, v)| format!("{}{unit}", short(v)))}</strong>
                <span class="muted live-when">
                    {move || hover.get().and_then(|_| shown()).map(|(i, n, _)| tf("{0} 秒前", &[&((n - 1 - i) * 2)]))}
                </span>
            </figcaption>
            <div class="live-plot" node_ref=plot on:mousemove=track on:mouseleave=move |_| hover.set(None)>
                <span class="live-top">{move || format!("{}{unit}", short(top.get()))}</span>
                <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" role="img" aria-label=title>
                    <path class="live-grid" d=format!("M0,4 H{W} M0,{} H{W} M0,{H} H{W}", H / 2.0 + 2.0) />
                    <path class="live-area" d=area />
                    <path class="live-line" d=stroke />
                    {move || hover.get().and_then(|_| shown()).map(|(i, n, _)| {
                        let at = x(i, n);
                        view! { <path class="live-cursor" d=format!("M{at:.1},0 V{H}") /> }
                    })}
                </svg>
            </div>
        </figure>
    }
}

/// 連線額度：各狀態占上限多少
fn slots(stats: &MonitorStats) -> impl IntoView + use<> {
    let c = &stats.connections;
    let rest = (c.total - c.active - c.idle - c.idle_in_transaction).max(0);
    let parts = [
        ("busy", t("執行中"), c.active),
        ("stuck", t("交易中閒置"), c.idle_in_transaction),
        ("idle", t("閒置"), c.idle),
        ("other", t("其他"), rest),
    ];
    let free = (stats.max_connections - c.total).max(0);
    view! {
        <div class="slots">
            <p class="slots-title">
                <strong>{t("連線額度")}</strong>
                <span class="muted">{tf("已用 {0}，上限 {1}", &[&c.total, &stats.max_connections])}</span>
            </p>
            <div class="split-bar" aria-hidden="true">
                {parts
                    .iter()
                    .filter(|part| part.2 > 0)
                    .map(|(class, _, n)| view! { <span class=*class style:flex-grow=n.to_string()></span> })
                    .collect_view()}
                <span class="free" style:flex-grow=free.to_string()></span>
            </div>
            <ul class="split-legend">
                {parts
                    .into_iter()
                    .filter(|part| part.2 > 0)
                    .map(|(class, label, n)| view! { <li><span class=format!("swatch {class}")></span>{label} <strong>{n}</strong></li> })
                    .collect_view()}
            </ul>
        </div>
    }
}

fn fact(value: String, label: &'static str) -> impl IntoView {
    view! {
        <div class="fact">
            <span class="fact-value">{value}</span>
            <span class="muted">{label}</span>
        </div>
    }
}

/// 每次取樣算出每秒的量
#[derive(Clone, Copy)]
struct Load {
    last: RwSignal<Option<(f64, MonitorStats)>>,
    connections: RwSignal<Vec<f64>>,
    active: RwSignal<Vec<f64>>,
    tps: RwSignal<Vec<f64>>,
    hit: RwSignal<Vec<f64>>,
    rows_read: RwSignal<Vec<f64>>,
    rows_written: RwSignal<Vec<f64>>,
    from_cache: RwSignal<Vec<f64>>,
    from_disk: RwSignal<Vec<f64>>,
}

impl Load {
    fn new() -> Self {
        let empty = || RwSignal::new(Vec::new());
        Self {
            last: RwSignal::new(None),
            connections: empty(),
            active: empty(),
            tps: empty(),
            hit: empty(),
            rows_read: empty(),
            rows_written: empty(),
            from_cache: empty(),
            from_disk: empty(),
        }
    }

    fn clear(self) {
        let all = [self.connections, self.active, self.tps, self.hit, self.rows_read, self.rows_written, self.from_cache, self.from_disk];
        all.into_iter().for_each(|series| series.set(Vec::new()));
    }

    /// 畫面已經離開時不寫入
    fn feed(self, mut now: MonitorStats) {
        let at = js_sys::Date::now();
        let Some(last) = self.last.try_get_untracked() else { return };
        // 停很久才取到下一筆時重新開始畫
        let last = last.filter(|(before, _)| at - before < GAP);
        if last.is_none() {
            self.clear();
        }
        if let Some((before, prev)) = last {
            let secs = ((at - before) / 1000.0).max(0.5);
            // 統計被重設時數字會倒退，當成 0
            let rate = |now: i64, prev: i64| (now - prev).max(0) as f64 / secs;
            let xacts = |s: &MonitorStats| s.xact_commit + s.xact_rollback;
            let written = |s: &MonitorStats| s.tup_inserted + s.tup_updated + s.tup_deleted;
            let reads = (now.blks_hit - prev.blks_hit) + (now.blks_read - prev.blks_read);
            let ratio = if reads > 0 { (now.blks_hit - prev.blks_hit) as f64 * 100.0 / reads as f64 } else { 100.0 };
            push(self.tps, rate(xacts(&now), xacts(&prev)));
            push(self.hit, ratio);
            push(self.rows_read, rate(now.tup_returned, prev.tup_returned));
            push(self.rows_written, rate(written(&now), written(&prev)));
            push(self.from_cache, rate(now.blks_hit, prev.blks_hit));
            push(self.from_disk, rate(now.blks_read, prev.blks_read));
            // 沒有重算大小的那幾次沿用上一次的
            now.database_bytes = now.database_bytes.or(prev.database_bytes);
            now.wal_bytes = now.wal_bytes.or(prev.wal_bytes);
        }
        push(self.connections, now.connections.total as f64);
        push(self.active, now.connections.active as f64);
        self.last.set(Some((at, now)));
    }
}

/// 總覽上的即時負載；看不到總覽時不取樣
#[component]
pub fn LoadStrip(link_id: String) -> impl IntoView {
    let url = StoredValue::new(format!("/api/links/{}/monitor/stats?sizes=false", api::enc(&link_id)));
    let load = Load::new();
    let strip = NodeRef::<leptos::html::Section>::new();
    let busy = StoredValue::new(false);
    let tick = move || {
        // 排定的下一格動畫可能在畫面離開後才執行
        let strip = strip.try_get_untracked().flatten();
        let shown = strip.is_some_and(|strip| strip.offset_width() > 0) && !document().hidden();
        if !shown || busy.get_value() {
            return;
        }
        busy.set_value(true);
        let url = url.get_value();
        spawn_local(async move {
            if let Ok(now) = api::poll::<MonitorStats>(&url).await {
                load.feed(now);
            }
            busy.try_set_value(false);
        });
    };
    Effect::new(move |_| {
        if strip.get().is_some() {
            request_animation_frame(tick);
        }
    });
    let timer = set_interval_with_handle(tick, EVERY).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });
    view! {
        <section class="load-strip" node_ref=strip aria-label=t("整台伺服器的即時負載")>
            <h2>{t("整台伺服器的即時負載")}</h2>
            <LiveChart title=t("連線數") series=load.connections />
            <LiveChart title=t("每秒交易") series=load.tps />
            <LiveChart title=t("每秒讀取的列") series=load.rows_read />
            <LiveChart title=t("每秒寫入的列") series=load.rows_written />
        </section>
    }
}

#[component]
pub fn MonitorPanel(link_id: String) -> impl IntoView {
    let base = StoredValue::new(format!("/api/links/{}/monitor", api::enc(&link_id)));
    let load = Load::new();
    let ticks = StoredValue::new(0usize);
    let activity = RwSignal::new(None::<MonitorActivity>);
    let show_idle = RwSignal::new(false);
    let confirm = RwSignal::new(None::<i32>);
    let error = RwSignal::new(None::<ApiError>);
    let notice = RwSignal::new(None::<String>);
    let log = RwSignal::new(None::<ServerLog>);

    let tick = move || {
        let sizes = ticks.get_value().is_multiple_of(SIZES_EVERY);
        ticks.update_value(|n| *n += 1);
        let base = base.get_value();
        spawn_local(async move {
            match api::poll::<MonitorStats>(&format!("{base}/stats?sizes={sizes}")).await {
                Ok(now) => {
                    load.feed(now);
                    error.try_set(None);
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
            if activity.is_disposed() {
                return;
            }
            if let Ok(found) = api::poll::<MonitorActivity>(&format!("{base}/activity")).await {
                activity.try_set(Some(found));
            }
        });
    };
    tick();
    let timer = set_interval_with_handle(tick, EVERY).ok();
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
                    let verb = if action == "cancel" { t("取消語句") } else { t("終止連線") };
                    notice.set(Some(if result.ok { tf("✓ 已對 pid {0} {1}", &[&pid, &verb]) } else { tf("pid {0} 不存在或沒有權限", &[&pid]) }));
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
                <LiveChart title=t("連線數") series=load.connections />
                <LiveChart title=t("執行中") series=load.active />
                <LiveChart title=t("每秒交易") series=load.tps />
                <LiveChart title=t("快取命中率") series=load.hit unit="%" fixed=100.0 />
                <LiveChart title=t("每秒讀取的列") series=load.rows_read />
                <LiveChart title=t("每秒寫入的列") series=load.rows_written />
                <LiveChart title=t("每秒讀快取的區塊") series=load.from_cache />
                <LiveChart title=t("每秒讀磁碟的區塊") series=load.from_disk />
            </div>
            {move || {
                load.last.get().map(|(_, s)| {
                    view! {
                        <div class="facts">
                            {slots(&s)}
                            {fact(s.database_bytes.map_or_else(|| t("無權限").to_owned(), bytes), t("全部資料庫大小"))}
                            {fact(s.wal_bytes.map_or_else(|| t("無權限").to_owned(), bytes), t("WAL 大小"))}
                            {fact(number(s.connections.waiting), t("等鎖的連線"))}
                            {fact(number(s.deadlocks), t("死結累計"))}
                            {fact(uptime_text(s.uptime_seconds), t("已運行時間"))}
                        </div>
                    }
                })
            }}
            // 誰擋住誰：先處理擋住別人的那一個
            {move || {
                let found = activity.get()?;
                let waits = found.sessions.iter().flat_map(|s| s.blocked_by.iter().map(move |by| (*by, s.pid))).collect::<Vec<_>>();
                (!waits.is_empty()).then(|| {
                    view! {
                        <div class="notice warn blocked">
                            <p class="with-icon"><Icon name="warn" /><strong>{t("有連線被鎖擋住")}</strong></p>
                            <ul>
                                {waits
                                    .into_iter()
                                    .map(|(by, pid)| view! { <li>{tf("pid {0} 擋住 pid {1}", &[&by, &pid])}</li> })
                                    .collect_view()}
                            </ul>
                            <p>{t("在下面找到擋住別人的 pid，先按「取消語句」；沒有用再按「終止連線」。")}</p>
                        </div>
                    }
                })
            }}

            <div class="actions left" data-tour="srv-mon-sessions">
                <h2>"Sessions"</h2>
                <label class="check">
                    <input type="checkbox" prop:checked=move || show_idle.get() on:change=move |e| show_idle.set(event_target_checked(&e)) />
                    {t("顯示閒置與背景程序")}
                </label>
            </div>
            <div class="table-wrap">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"pid"</th>
                            <th>{t("使用者 / 資料庫")}</th>
                            <th>{t("來源")}</th>
                            <th>{t("狀態")}</th>
                            <th>{t("等待 / 被擋")}</th>
                            <th>{t("語句開始")}</th>
                            <th>{t("語句")}</th>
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
                                        .then(|| tf("被 {0} 擋住", &[&s.blocked_by.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")]));
                                    let client_backend = s.backend_type.as_deref() == Some("client backend");
                                    view! {
                                        <tr class:selected=!s.blocked_by.is_empty()>
                                            <td class="mono">{pid}{s.is_self.then_some(t(" (監控)"))}</td>
                                            <td>{format!("{} / {}", s.user.clone().unwrap_or_default(), s.database.clone().unwrap_or_default())}</td>
                                            <td class="small">{format!("{} {}", s.application.clone().unwrap_or_default(), s.client.clone().unwrap_or_default())}</td>
                                            <td>{state_tag(s.state.as_deref(), s.backend_type.as_deref())}</td>
                                            <td class="small">{blocked.or(s.wait.clone()).unwrap_or_default()}</td>
                                            <td class="mono small">{s.query_start.as_deref().map(local_time).unwrap_or_default()}</td>
                                            <td class="mono small query-cell" title=s.query.clone().unwrap_or_default()>{s.query.clone().unwrap_or_default()}</td>
                                            <td class="row-actions">
                                                {(client_backend && !s.is_self && can(Permission::ServerOps)).then(|| {
                                                    view! {
                                                        <button class="btn small" on:click=move |_| signal(pid, "cancel")>{t("取消語句")}</button>
                                                        {move || {
                                                            if confirm.get() == Some(pid) {
                                                                view! {
                                                                    <button class="btn small danger" on:click=move |_| signal(pid, "terminate")>{t("確定終止")}</button>
                                                                    <button class="btn small" on:click=move |_| confirm.set(None)>{t("取消")}</button>
                                                                }
                                                                    .into_any()
                                                            } else {
                                                                view! { <button class="btn small" on:click=move |_| confirm.set(Some(pid))>{t("終止連線")}</button> }.into_any()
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

            <h2 data-tour="srv-mon-locks">{t("鎖定")}</h2>
            <div class="table-wrap tall">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"pid"</th>
                            <th>{t("種類")}</th>
                            <th>{t("物件")}</th>
                            <th>{t("模式")}</th>
                            <th>{t("狀態")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        <Show when=move || activity.with(|a| a.as_ref().is_some_and(|a| a.locks.is_empty()))>
                            <tr>
                                <td class="empty" colspan="5">{t("目前沒有鎖定。")}</td>
                            </tr>
                        </Show>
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
                                            <td>{if l.granted { view! { <span class="tag plain">{t("已取得")}</span> } } else { view! { <span class="tag warn">{t("等待中")}</span> } }}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
            </div>

            <h2 data-tour="srv-mon-prepared">{t("預備交易")}</h2>
            {move || {
                let list = activity.get().map(|a| a.prepared).unwrap_or_default();
                if list.is_empty() {
                    view! { <p class="muted small">{t("沒有預備交易。")}</p> }.into_any()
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
                <h2>{t("伺服器日誌")}</h2>
                <button class="btn small" on:click=read_log>{t("讀取最後 64 KiB")}</button>
            </div>
            {move || {
                log.get().map(|found| {
                    view! {
                        {found.file.clone().map(|f| view! { <p class="muted small mono">{f}</p> })}
                        {found.note.as_deref().map(|n| view! { <p class="notice fail">{server_text(n)}</p> })}
                        {(!found.content.is_empty()).then(|| view! { <pre class="code job-output">{found.content.clone()}</pre> })}
                    }
                })
            }}
        </div>
    }
}
