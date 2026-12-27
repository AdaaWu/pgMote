//! 總覽：資料庫地圖、統計與需要留意的項目；沒有連線時引導開啟連線

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, DatabaseItem, DbOverview, Finding, Items, LinkInfo, Permission, TableStat};

use super::{ObjectRef, SideRequest, Ws, object_view::kind_label};
use crate::{
    api,
    ctx::{can, navigate},
    guide::{PageGuide, WORKSPACE},
    icons::{Icon, KindIcon},
    pages::monitor::LoadStrip,
    ui::{ErrorBox, bytes, local_time, measured, number},
};

/// 地圖上的一塊區域，單位是像素
#[derive(Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// 把由大到小的數值鋪滿矩形，每塊盡量接近正方形
fn squarify(values: &[f64], area: Rect) -> Vec<Rect> {
    let total = values.iter().sum::<f64>();
    if total <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
        return vec![Rect { w: 0.0, h: 0.0, ..area }; values.len()];
    }
    let scale = area.w * area.h / total;
    let sizes = values.iter().map(|v| v * scale).collect::<Vec<_>>();
    let mut out = Vec::with_capacity(values.len());
    let (mut rest, mut start) = (area, 0);
    while start < sizes.len() {
        let side = rest.w.min(rest.h).max(1.0);
        let worst = |row: &[f64]| {
            let sum = row.iter().sum::<f64>();
            let (max, min) = row.iter().fold((0.0_f64, f64::MAX), |(a, b), v| (a.max(*v), b.min(*v)));
            (side * side * max / (sum * sum)).max(sum * sum / (side * side * min.max(1e-9)))
        };
        let mut end = start + 1;
        while end < sizes.len() && worst(&sizes[start..=end]) <= worst(&sizes[start..end]) {
            end += 1;
        }
        let sum = sizes[start..end].iter().sum::<f64>();
        let thick = sum / side;
        let mut offset = 0.0;
        for size in &sizes[start..end] {
            let long = size / thick.max(1e-9);
            out.push(if rest.w >= rest.h {
                Rect { x: rest.x, y: rest.y + offset, w: thick, h: long }
            } else {
                Rect { x: rest.x + offset, y: rest.y, w: long, h: thick }
            });
            offset += long;
        }
        if rest.w >= rest.h {
            rest = Rect { x: rest.x + thick, w: rest.w - thick, ..rest };
        } else {
            rest = Rect { y: rest.y + thick, h: rest.h - thick, ..rest };
        }
        start = end;
    }
    out
}

fn reads(table: &TableStat) -> i64 {
    table.seq_scans + table.index_scans
}

/// 讀取次數分成 0 到 4 級，用對數讓冷熱差距看得出來
fn heat(table: &TableStat, most: i64) -> usize {
    match reads(table) {
        0 => 0,
        n => (4.0 * (1.0 + n as f64).ln() / (1.0 + most.max(1) as f64).ln()).ceil().clamp(1.0, 4.0) as usize,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Measure {
    Bytes,
    Rows,
}

fn measure(table: &TableStat, by: Measure) -> f64 {
    match by {
        Measure::Bytes => table.total_bytes as f64,
        Measure::Rows => table.rows.unwrap_or(table.live_rows).max(0) as f64,
    }
}

fn rows_text(table: &TableStat) -> String {
    tf("{0} 列", &[&number(table.rows.unwrap_or(table.live_rows))])
}

/// 開啟總覽上的表或索引
fn object(link: &LinkInfo, db: &str, kind: &str, oid: u32, name: String) -> ObjectRef {
    ObjectRef { link_id: link.id.clone(), link_name: link.name.clone(), db: db.to_owned(), kind: kind.to_owned(), oid, name }
}

/// 資料庫地圖：一塊是一張表，面積是大小，顏色深淺是讀取次數
#[component]
fn DbMap(link: LinkInfo, db: String, tables: Vec<TableStat>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let by = RwSignal::new(Measure::Bytes);
    let as_list = RwSignal::new(false);
    let hovered = RwSignal::new(None::<(usize, Rect)>);
    let canvas = NodeRef::<leptos::html::Div>::new();
    let size = measured(canvas);
    let most = tables.iter().map(reads).max().unwrap_or(0);
    let tables = StoredValue::new(tables);
    let place = StoredValue::new((link, db));
    let open = move |index: usize| {
        let table = tables.with_value(|all| all[index].clone());
        let target = place.with_value(|(link, db)| object(link, db, &table.kind, table.oid, format!("{}.{}", table.schema, table.name)));
        ws.open_object(target);
    };

    let layout = Memo::new(move |_| {
        let (width, height) = size.get();
        let by = by.get();
        tables.with_value(|all| {
            let floor = all.iter().map(|table| measure(table, by)).sum::<f64>().max(1.0) * 0.0015;
            // schema 名稱、合計、各表的編號與數值
            let mut schemas = Vec::<(String, f64, Vec<_>)>::new();
            for (index, table) in all.iter().enumerate() {
                let value = measure(table, by).max(floor);
                match schemas.iter_mut().find(|(name, ..)| *name == table.schema) {
                    Some((_, sum, items)) => {
                        *sum += value;
                        items.push((index, value));
                    }
                    None => schemas.push((table.schema.clone(), value, vec![(index, value)])),
                }
            }
            schemas.sort_by(|a, b| b.1.total_cmp(&a.1));
            let sums = schemas.iter().map(|(_, sum, _)| *sum).collect::<Vec<_>>();
            let areas = squarify(&sums, Rect { x: 0.0, y: 0.0, w: width, h: height });
            schemas
                .into_iter()
                .zip(areas)
                .map(|((name, _, mut items), area)| {
                    items.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let head = if area.h > 90.0 && area.w > 90.0 { 28.0 } else { 0.0 };
                    let inner = Rect { x: area.x, y: area.y + head, w: (area.w - 6.0).max(0.0), h: (area.h - head - 6.0).max(0.0) };
                    let values = items.iter().map(|(_, value)| *value).collect::<Vec<_>>();
                    let tiles = items.into_iter().map(|(index, _)| index).zip(squarify(&values, inner)).collect::<Vec<_>>();
                    (name, area, head > 0.0, tiles)
                })
                .collect::<Vec<_>>()
        })
    });

    let tip = move || {
        hovered.get().map(|(index, rect)| {
            let table = tables.with_value(|all| all[index].clone());
            let (width, height) = size.get();
            let left = rect.x.min(width - 300.0).max(0.0);
            // 下方放不下就放上方，都放不下就蓋在方塊裡
            let below = rect.y + rect.h + 6.0;
            let top = if below + 150.0 < height { below } else if rect.y > 156.0 { rect.y - 156.0 } else { rect.y + 34.0 };
            view! {
                <div class="map-tip" style:left=format!("{left}px") style:top=format!("{top}px")>
                    <strong class="mono">{format!("{}.{}", table.schema, table.name)}</strong>
                    <dl>
                        <dt>{t("大小")}</dt>
                        <dd>{bytes(table.total_bytes)}</dd>
                        <dt>{t("列數")}</dt>
                        <dd>{number(table.rows.unwrap_or(table.live_rows))}</dd>
                        <dt>{t("讀取次數")}</dt>
                        <dd>{number(reads(&table))}</dd>
                    </dl>
                </div>
            }
        })
    };

    view! {
        <section class="panel map-panel" data-tour="overview-map">
            <header class="panel-head">
                <h2>{t("資料庫地圖")}</h2>
                <div class="segmented" role="group" aria-label=t("方塊大小代表")>
                    <button class:active=move || by.get() == Measure::Bytes on:click=move |_| by.set(Measure::Bytes)>
                        {t("容量")}
                    </button>
                    <button class:active=move || by.get() == Measure::Rows on:click=move |_| by.set(Measure::Rows)>
                        {t("列數")}
                    </button>
                </div>
                <span class="spacer"></span>
                <div class="segmented" role="group" aria-label=t("顯示方式")>
                    <button class:active=move || !as_list.get() on:click=move |_| as_list.set(false)>
                        <Icon name="overview" />
                        {t("地圖")}
                    </button>
                    <button class:active=move || as_list.get() on:click=move |_| as_list.set(true)>
                        <Icon name="index" />
                        {t("清單")}
                    </button>
                </div>
            </header>
            <div class="map" class:hidden=move || as_list.get() node_ref=canvas on:mouseleave=move |_| hovered.set(None)>
                {move || {
                    layout
                        .get()
                        .into_iter()
                        .map(|(schema, area, titled, tiles)| {
                            view! {
                                {titled
                                    .then(|| {
                                        view! {
                                            <p
                                                class="map-schema"
                                                style:left=format!("{}px", area.x)
                                                style:top=format!("{}px", area.y)
                                                style:width=format!("{}px", area.w - 6.0)
                                            >
                                                <Icon name="schema" />
                                                {schema}
                                            </p>
                                        }
                                    })}
                                {tiles
                                    .into_iter()
                                    .map(|(index, rect)| {
                                        let table = tables.with_value(|all| all[index].clone());
                                        let detail = if by.get_untracked() == Measure::Bytes { bytes(table.total_bytes) } else { rows_text(&table) };
                                        let label = format!("{}.{} {detail}", table.schema, table.name);
                                        view! {
                                            <button
                                                class=format!("tile heat-{}", heat(&table, most))
                                                style:left=format!("{:.1}px", rect.x)
                                                style:top=format!("{:.1}px", rect.y)
                                                style:width=format!("{:.1}px", (rect.w - 2.0).max(1.0))
                                                style:height=format!("{:.1}px", (rect.h - 2.0).max(1.0))
                                                aria-label=label
                                                on:mouseenter=move |_| hovered.set(Some((index, rect)))
                                                on:focus=move |_| hovered.set(Some((index, rect)))
                                                on:blur=move |_| hovered.set(None)
                                                on:click=move |_| open(index)
                                            >
                                                {(rect.w > 78.0 && rect.h > 34.0).then(|| view! { <span class="tile-name">{table.name.clone()}</span> })}
                                                {(rect.w > 78.0 && rect.h > 60.0).then(|| view! { <span class="tile-size">{detail}</span> })}
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            }
                        })
                        .collect_view()
                }}
                {tip}
            </div>
            <Show when=move || !as_list.get()>
                <p class="map-legend">
                    {t("一塊是一張表，點一下就開啟。")}
                    <span class="spacer"></span>
                    {t("讀取次數")}
                    <span class="muted">{t("少")}</span>
                    {(0..5).map(|level| view! { <span class=format!("swatch heat-{level}")></span> }).collect_view()}
                    <span class="muted">{t("多")}</span>
                </p>
            </Show>
            <Show when=move || as_list.get()>
                <div class="table-wrap">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>{t("資料表")}</th>
                                <th>{t("大小")}</th>
                                <th class="num">{t("列數")}</th>
                                <th class="num">{t("讀取次數")}</th>
                                <th>{t("上次更新統計")}</th>
                            </tr>
                        </thead>
                        <tbody>
                            {tables
                                .with_value(|all| {
                                    let largest = all.first().map_or(1, |table| table.total_bytes.max(1)) as f64;
                                    all.iter()
                                        .enumerate()
                                        .map(|(index, table)| {
                                            view! {
                                                <tr class="clickable" on:click=move |_| open(index)>
                                                    <td>
                                                        <span class="with-icon">
                                                            <KindIcon kind=table.kind.clone() />
                                                            <button class="link-btn mono">{format!("{}.{}", table.schema, table.name)}</button>
                                                        </span>
                                                    </td>
                                                    <td>
                                                        <span class="bar-cell">
                                                            <span class="bar" style:width=format!("{:.1}px", 90.0 * table.total_bytes as f64 / largest)></span>
                                                            {bytes(table.total_bytes)}
                                                        </span>
                                                    </td>
                                                    <td class="num">{number(table.rows.unwrap_or(table.live_rows))}</td>
                                                    <td class="num">{number(reads(table))}</td>
                                                    <td>{table.last_analyze.as_deref().map_or_else(|| t("還沒有").to_owned(), local_time)}</td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()
                                })}
                        </tbody>
                    </table>
                </div>
            </Show>
        </section>
    }
}

/// 每一種提醒的圖示、標題、原因與做法
fn advice(code: &str) -> (&'static str, &'static str, &'static str) {
    match code {
        "invalid_index" => ("bad", t("索引無效"), t("建立到一半失敗，查詢用不到卻仍占空間。刪除後重建。")),
        "needs_vacuum" => ("bad", t("待清理的列太多"), t("更新或刪除後留下的舊列讓表變慢。到「操作」執行 VACUUM。")),
        "no_primary_key" => ("mid", t("沒有主鍵"), t("無法在這裡編輯資料，也不利於複寫。加上主鍵。")),
        "fk_without_index" => ("mid", t("外鍵沒有索引"), t("刪除或更新被參照的列時要整張表掃過。替外鍵欄位建索引。")),
        _ => ("low", t("沒用過的索引"), t("從統計重設後一次都沒用到，寫入時仍要維護。確認後可刪除。")),
    }
}

fn finding_note(finding: &Finding) -> String {
    let value = finding.detail.parse::<i64>();
    match (finding.code.as_str(), value) {
        ("needs_vacuum", Ok(rows)) => tf("{0} 列待清理", &[&number(rows)]),
        ("unused_index", Ok(size)) => bytes(size),
        _ => finding.detail.clone(),
    }
}

#[component]
fn Findings(link: LinkInfo, db: String, items: Vec<Finding>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let mut groups: Vec<(String, Vec<Finding>)> = Vec::new();
    for item in items {
        match groups.iter_mut().find(|(code, _)| *code == item.code) {
            Some((_, list)) => list.push(item),
            None => groups.push((item.code.clone(), vec![item])),
        }
    }
    let healthy = groups.is_empty();
    view! {
        <section class="panel" data-tour="overview-findings">
            <header class="panel-head">
                <h2>{t("需要留意")}</h2>
            </header>
            {healthy
                .then(|| {
                    view! {
                        <p class="all-good">
                            <Icon name="check" />
                            {t("沒有發現問題：主鍵、索引與清理狀況都正常。")}
                        </p>
                    }
                })}
            {groups
                .into_iter()
                .map(|(code, list)| {
                    let (level, title, why) = advice(&code);
                    let count = list.len();
                    view! {
                        <details class=format!("finding {level}") open=true>
                            <summary>
                                <Icon name=if level == "low" { "info" } else { "warn" } />
                                <span>{title}</span>
                                <span class="tree-count">{count}</span>
                            </summary>
                            <p class="muted">{why}</p>
                            <ul>
                                {list
                                    .into_iter()
                                    .map(|item| {
                                        let target = object(&link, &db, &item.kind, item.oid, item.name.clone());
                                        view! {
                                            <li>
                                                <button class="link-btn mono" on:click=move |_| ws.open_object(target.clone())>
                                                    {item.name.clone()}
                                                </button>
                                                <span class="muted">{finding_note(&item)}</span>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        </details>
                    }
                })
                .collect_view()}
        </section>
    }
}

#[component]
fn Facts(found: DbOverview) -> impl IntoView {
    let hit = found.cache_hit;
    let kinds = found.counts.iter().filter(|c| c.count > 0 && c.kind != "language" && c.kind != "schema").cloned().collect::<Vec<_>>();
    view! {
        <section class="facts" data-tour="overview-facts">
            <div class="fact">
                <span class="fact-value">{found.size_bytes.map_or_else(|| t("無權限").to_owned(), bytes)}</span>
                <span class="muted">{t("資料庫大小")}</span>
            </div>
            <div class="fact">
                <span class="fact-value">{number(found.connections)}</span>
                <span class="muted">{t("目前連線")}</span>
            </div>
            <div class="fact" title=t("從記憶體讀到資料的比例，低於 90% 時考慮調高 shared_buffers")>
                <span class="fact-value">{hit.map_or_else(|| "—".to_owned(), |v| format!("{v:.1}%"))}</span>
                <span class="muted">{t("快取命中率")}</span>
                <span class="meter">
                    <span class:low=hit.is_some_and(|v| v < 90.0) style:width=format!("{:.1}%", hit.unwrap_or(0.0))></span>
                </span>
            </div>
            <ul class="fact-kinds" aria-label=t("各種物件的數量")>
                {kinds
                    .into_iter()
                    .map(|c| {
                        view! {
                            <li>
                                <KindIcon kind=c.kind.clone() />
                                {kind_label(&c.kind)}
                                <strong>{number(c.count)}</strong>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </section>
    }
}

/// 還沒有開啟的連線：列出已存的連線，或引導建立第一條
#[component]
fn Welcome() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let manage = || can(Permission::ConnectionsManage);
    let title = move || match (ws.connections.with(Vec::is_empty), manage()) {
        (true, true) => t("連上你的第一個資料庫"),
        (true, false) => t("還沒有可以用的連線"),
        _ => t("選一條連線開始"),
    };
    view! {
        <section class="page welcome">
            <div class="page-title">
                <h1>{title}</h1>
                <PageGuide guide=&WORKSPACE />
            </div>
            <Show when=move || ws.connections.with(Vec::is_empty)>
                <p class="muted">
                    {move || if manage() {
                        t("填主機、帳號與密碼就能連上；連不上時會告訴你卡在哪一步、怎麼修。")
                    } else {
                        t("你的角色不能新增連線，請管理員調整你的角色。")
                    }}
                </p>
            </Show>
            <div class="conn-cards">
                <For each=move || ws.connections.get() key=|c| (c.id, c.updated_at.clone(), c.meta.color.clone()) let:connection>
                    {
                        let id = connection.id;
                        view! {
                            <button class=format!("conn-card{}", super::mark(connection.meta.color.as_deref())) on:click=move |_| ws.request.set(Some(SideRequest::Open(id)))>
                                <KindIcon kind="database" />
                                <strong>{connection.name.clone()}</strong>
                                <span class="muted mono">{super::place(&connection)}</span>
                                {connection.owner.as_ref().map(|owner| view! { <span class="muted">{tf("由 {0} 共用", &[owner])}</span> })}
                            </button>
                        }
                    }
                </For>
                <Show when=manage>
                    <button class="conn-card add" on:click=move |_| ws.request.set(Some(SideRequest::New))>
                        <Icon name="add" />
                        <strong>{t("新增連線")}</strong>
                        <span class="muted">{t("存起來，下次一鍵連上")}</span>
                    </button>
                    <button class="conn-card add" on:click=move |_| ws.request.set(Some(SideRequest::Temp))>
                        <Icon name="clock" />
                        <strong>{t("臨時連線")}</strong>
                        <span class="muted">{t("只用這一次，不留下帳密")}</span>
                    </button>
                </Show>
            </div>
        </section>
    }
}

#[component]
pub fn Overview() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let found = RwSignal::new(None::<DbOverview>);
    let error = RwSignal::new(None::<ApiError>);
    let databases = RwSignal::new(Vec::<String>::new());
    let ticket = StoredValue::new(0u32);

    // 側欄最近展開的資料庫；它的連線關掉後換成第一條連線
    let scope = Memo::new(move |_| {
        let links = ws.links.get();
        let chosen = ws.tree_db.get().and_then(|(id, db)| links.iter().find(|link| link.id == id).map(|link| (link.clone(), db)));
        chosen.or_else(|| links.into_iter().next().map(|link| (link.clone(), link.database)))
    });
    let load = move || {
        let serial = ticket.get_value() + 1;
        ticket.set_value(serial);
        error.set(None);
        let Some((link, db)) = scope.get_untracked() else { return };
        spawn_local(async move {
            let result = api::get::<DbOverview>(&format!("/api/links/{}/db/{}/overview", api::enc(&link.id), api::enc(&db))).await;
            if ticket.try_get_value() != Some(serial) {
                return;
            }
            match result {
                Ok(next) => found.set(Some(next)),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    Effect::new(move |_| {
        scope.track();
        found.set(None);
        load();
    });
    let link_id = Memo::new(move |_| scope.with(|s| s.as_ref().map(|(link, _)| link.id.clone())));
    Effect::new(move |_| {
        let Some(id) = link_id.get() else { return };
        spawn_local(async move {
            if let Ok(list) = api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&id))).await {
                databases.set(list.items.into_iter().filter(|db| db.can_connect && !db.is_template).map(|db| db.name).collect());
            }
        });
    });

    view! {
        {move || match scope.get() {
            None => view! { <Welcome /> }.into_any(),
            Some((link, db)) => {
                let (for_sql, for_create, for_pick) = (link.clone(), link.clone(), link.clone());
                let (sql_db, create_db, current) = (db.clone(), db.clone(), db.clone());
                let (map_link, map_db) = (link.clone(), db.clone());
                view! {
                    <section class="page wide overview">
                        <header class="page-head">
                            <div class="page-title">
                                <div class="object-icon">
                                    <KindIcon kind="database" />
                                </div>
                                <select
                                    class="title-select"
                                    aria-label=t("選擇資料庫")
                                    on:change=move |event| ws.tree_db.set(Some((for_pick.id.clone(), event_target_value(&event))))
                                >
                                    {move || {
                                        let mut names = databases.get();
                                        if !names.contains(&current) {
                                            names.insert(0, current.clone());
                                        }
                                        names
                                            .into_iter()
                                            .map(|name| {
                                                let chosen = name == current;
                                                view! { <option value=name.clone() selected=chosen>{name.clone()}</option> }
                                            })
                                            .collect_view()
                                    }}
                                </select>
                                <span class="muted">{link.name.clone()}</span>
                                <PageGuide guide=&WORKSPACE />
                            </div>
                            <div class="quick" data-tour="overview-quick">
                                <button class="btn primary" on:click=move |_| ws.open_sql(for_sql.clone(), sql_db.clone())>
                                    <Icon name="sql" />
                                    {t("寫 SQL")}
                                </button>
                                <button class="btn" on:click=move |_| ws.open_create(&for_create, create_db.clone())>
                                    <Icon name="create" />
                                    {t("建立資料表")}
                                </button>
                                <button class="btn" on:click=move |_| navigate("/erd")>
                                    <Icon name="erd" />
                                    {t("看關聯圖")}
                                </button>
                                {can(Permission::Backup).then(|| view! {
                                    <button class="btn" on:click=move |_| navigate("/backups")>
                                        <Icon name="backup" />
                                        {t("備份")}
                                    </button>
                                })}
                                <button class="icon-btn" title=t("重新整理") aria-label=t("重新整理") on:click=move |_| load()>
                                    <Icon name="refresh" />
                                </button>
                            </div>
                        </header>
                        <ErrorBox error=error />
                        {move || match found.get() {
                            None => {
                                let waiting = error.with(Option::is_none);
                                view! { <p class="empty" class:hidden=!waiting>{t("讀取資料庫狀態…")}</p> }.into_any()
                            }
                            Some(found) => {
                                let (tables, findings) = (found.tables.clone(), found.findings.clone());
                                let (truncated, estimated, blank) = (found.truncated, found.estimated, tables.is_empty());
                                view! {
                                    <Facts found=found />
                                    <LoadStrip link_id=map_link.id.clone() />
                                    {estimated
                                        .then(|| view! { <p class="notice warn">{t("有資料表正被鎖住，先顯示估計大小；稍後重新整理就會是實際大小。")}</p> })}
                                    {truncated.then(|| view! { <p class="notice info">{t("資料表很多，地圖只畫最大的 400 張；其餘用搜尋找。")}</p> })}
                                    <div class="overview-main">
                                        {if blank {
                                            view! {
                                                <section class="panel">
                                                    <p class="empty">{t("這個資料庫還沒有資料表。按上方「建立資料表」開始，或到「備份」還原一份備份檔。")}</p>
                                                </section>
                                            }
                                                .into_any()
                                        } else {
                                            view! { <DbMap link=map_link.clone() db=map_db.clone() tables=tables /> }.into_any()
                                        }}
                                        <Findings link=map_link.clone() db=map_db.clone() items=findings />
                                    </div>
                                }
                                    .into_any()
                            }
                        }}
                    </section>
                }
                    .into_any()
            }
        }}
    }
}
