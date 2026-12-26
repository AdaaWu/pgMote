//! 物件統計分頁：容量、讀寫、快取、維護，以及每個欄位的內容分布

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ColumnStat, ObjectStats, StatValue};

use super::ObjectRef;
use crate::{
    api,
    ui::{ErrorBox, bytes, local_time, number},
};

pub fn has_stats(kind: &str) -> bool {
    matches!(kind, "table" | "matview" | "index" | "function" | "sequence" | "database" | "tablespace")
}

/// 一組統計：標題與組內的鍵、名稱
type Group = (&'static str, &'static [(&'static str, &'static str)]);

const GROUPS: &[Group] = &[
    (
        "容量",
        &[
            ("total_bytes", "總大小"),
            ("table_bytes", "資料大小"),
            ("indexes_bytes", "索引大小"),
            ("pages", "資料頁數（估計）"),
            ("relations", "放在這裡的資料表與索引（目前資料庫）"),
            ("databases", "使用它的資料庫"),
            ("last_value", "目前的值"),
        ],
    ),
    (
        "讀取",
        &[
            ("seq_scan", "整表掃描次數"),
            ("last_seq_scan", "上次整表掃描"),
            ("seq_tup_read", "整表掃描讀到的列"),
            ("idx_scan", "索引掃描次數"),
            ("last_idx_scan", "上次索引掃描"),
            ("idx_tup_fetch", "經索引讀到的列"),
            ("idx_tup_read", "索引讀到的項目"),
            ("tup_returned", "掃描過的列"),
            ("tup_fetched", "經索引取得的列"),
        ],
    ),
    (
        "寫入",
        &[
            ("n_tup_ins", "新增的列"),
            ("n_tup_upd", "修改的列"),
            ("n_tup_hot_upd", "修改時不必動索引的列（HOT）"),
            ("n_tup_newpage_upd", "修改時搬到新頁的列"),
            ("n_tup_del", "刪除的列"),
            ("tup_inserted", "新增的列"),
            ("tup_updated", "修改的列"),
            ("tup_deleted", "刪除的列"),
        ],
    ),
    (
        "維護",
        &[
            ("n_live_tup", "有效的列（估計）"),
            ("n_dead_tup", "待清理的列（估計）"),
            ("n_mod_since_analyze", "更新統計後又變動的列"),
            ("n_ins_since_vacuum", "清理後又新增的列"),
            ("last_vacuum", "上次手動清理"),
            ("last_autovacuum", "上次自動清理"),
            ("vacuum_count", "手動清理次數"),
            ("autovacuum_count", "自動清理次數"),
            ("total_vacuum_time", "手動清理總耗時"),
            ("total_autovacuum_time", "自動清理總耗時"),
            ("last_analyze", "上次手動更新統計"),
            ("last_autoanalyze", "上次自動更新統計"),
            ("analyze_count", "手動更新統計次數"),
            ("autoanalyze_count", "自動更新統計次數"),
            ("total_analyze_time", "手動更新統計總耗時"),
            ("total_autoanalyze_time", "自動更新統計總耗時"),
            ("frozen_xid_age", "最舊交易編號的年齡"),
        ],
    ),
    (
        "快取與磁碟",
        &[
            ("heap_blks_hit", "資料：快取命中的區塊"),
            ("heap_blks_read", "資料：從磁碟讀的區塊"),
            ("idx_blks_hit", "索引：快取命中的區塊"),
            ("idx_blks_read", "索引：從磁碟讀的區塊"),
            ("toast_blks_hit", "大型欄位：快取命中的區塊"),
            ("toast_blks_read", "大型欄位：從磁碟讀的區塊"),
            ("tidx_blks_hit", "大型欄位索引：快取命中的區塊"),
            ("tidx_blks_read", "大型欄位索引：從磁碟讀的區塊"),
            ("blks_hit", "快取命中的區塊"),
            ("blks_read", "從磁碟讀的區塊"),
            ("temp_files", "暫存檔數"),
            ("temp_bytes", "暫存檔大小"),
            ("blk_read_time", "讀磁碟耗時"),
            ("blk_write_time", "寫磁碟耗時"),
        ],
    ),
    (
        "交易與衝突",
        &[
            ("numbackends", "目前連線數"),
            ("xact_commit", "提交的交易"),
            ("xact_rollback", "復原的交易"),
            ("deadlocks", "死結次數"),
            ("conflicts", "備援節點上被取消的查詢"),
            ("checksum_failures", "檢查碼不符次數"),
            ("checksum_last_failure", "上次檢查碼不符"),
            ("parallel_workers_to_launch", "預計啟動的平行程序"),
            ("parallel_workers_launched", "實際啟動的平行程序"),
        ],
    ),
    (
        "連線階段",
        &[
            ("sessions", "連線總次數"),
            ("sessions_abandoned", "失去聯繫的連線"),
            ("sessions_fatal", "因嚴重錯誤結束的連線"),
            ("sessions_killed", "被管理者中斷的連線"),
            ("session_time", "連線總時間"),
            ("active_time", "執行語句的時間"),
            ("idle_in_transaction_time", "交易中閒置的時間"),
            ("stats_reset", "統計重設時間"),
        ],
    ),
    (
        "執行",
        &[
            ("calls", "呼叫次數"),
            ("total_time", "總耗時（含呼叫別的函式）"),
            ("self_time", "自己的耗時"),
            ("average_time", "平均耗時"),
        ],
    ),
];

/// 毫秒換成好讀的單位
fn duration(ms: f64) -> String {
    match ms {
        ms if ms < 1000.0 => tf("{0} 毫秒", &[&format!("{ms:.1}")]),
        ms if ms < 60_000.0 => tf("{0} 秒", &[&format!("{:.1}", ms / 1000.0)]),
        ms if ms < 3_600_000.0 => tf("{0} 分鐘", &[&format!("{:.1}", ms / 60_000.0)]),
        ms => tf("{0} 小時", &[&format!("{:.1}", ms / 3_600_000.0)]),
    }
}

fn shown(value: &StatValue) -> String {
    match (value.number, &value.text) {
        (Some(n), _) if value.key.ends_with("_bytes") => bytes(n as i64),
        (Some(n), _) if value.key.ends_with("_time") => duration(n),
        (Some(n), _) => number(n as i64),
        (None, Some(text)) => local_time(text),
        (None, None) => "—".into(),
    }
}

/// 比例條：讀取來源、列的狀態這類兩邊相加為全部的數字
fn ratio(title: &'static str, note: String, share: f64, good: bool) -> impl IntoView {
    view! {
        <div class="fact">
            <span class="fact-value">{format!("{:.1}%", share * 100.0)}</span>
            <span class="muted">{title}</span>
            <span class="meter" class:warn=!good aria-hidden="true">
                <span style:width=format!("{:.1}%", (share * 100.0).clamp(0.0, 100.0))></span>
            </span>
            <span class="muted">{note}</span>
        </div>
    }
}

fn ratios(stats: &ObjectStats) -> Vec<AnyView> {
    let get = |key: &str| stats.values.iter().find(|v| v.key == key).and_then(|v| v.number);
    let sum = |keys: &[&str]| keys.iter().filter_map(|key| get(key)).sum::<f64>();
    let mut out = Vec::new();
    let hit = sum(&["heap_blks_hit", "idx_blks_hit", "toast_blks_hit", "tidx_blks_hit", "blks_hit"]);
    let read = sum(&["heap_blks_read", "idx_blks_read", "toast_blks_read", "tidx_blks_read", "blks_read"]);
    if hit + read > 0.0 {
        let share = hit / (hit + read);
        out.push(ratio(t("快取命中率"), t("越高越少讀磁碟").into(), share, share >= 0.9).into_any());
    }
    if let (Some(seq), Some(index)) = (get("seq_scan"), get("idx_scan"))
        && seq + index > 0.0
    {
        let share = index / (seq + index);
        out.push(ratio(t("走索引的比例"), t("小表整表掃描是正常的").into(), share, true).into_any());
    }
    if let (Some(live), Some(dead)) = (get("n_live_tup"), get("n_dead_tup"))
        && live + dead > 0.0
    {
        let share = dead / (live + dead);
        out.push(ratio(t("待清理的列"), t("超過兩成建議清理").into(), share, share < 0.2).into_any());
    }
    if let (Some(done), Some(undone)) = (get("xact_commit"), get("xact_rollback"))
        && done + undone > 0.0
    {
        let share = done / (done + undone);
        out.push(ratio(t("交易提交的比例"), t("偏低代表程式常出錯").into(), share, share >= 0.9).into_any());
    }
    out
}

fn column_table(columns: Vec<ColumnStat>) -> impl IntoView {
    view! {
        <h2>{t("欄位內容")}</h2>
        <p class="muted">{t("來自最近一次 ANALYZE 的抽樣，查詢規劃器用它估計列數。")}</p>
        <div class="table-wrap">
            <table class="data">
                <thead>
                    <tr>
                        <th>{t("欄位")}</th>
                        <th>{t("空值比例")}</th>
                        <th class="num">{t("不同值（估計）")}</th>
                        <th class="num">{t("平均長度")}</th>
                        <th class="num" title=t("接近 1 或 -1 時，依這個欄位取範圍比較快")>{t("和存放順序的相關程度")}</th>
                    </tr>
                </thead>
                <tbody>
                    {columns
                        .into_iter()
                        .map(|c| {
                            let empty = c.null_fraction * 100.0;
                            view! {
                                <tr>
                                    <td class="mono">{c.name}</td>
                                    <td>
                                        <span class="bar-cell">
                                            <span class="bar" style:width=format!("{:.1}px", 0.9 * empty)></span>
                                            {format!("{empty:.1}%")}
                                        </span>
                                    </td>
                                    <td class="num">{c.distinct.map_or_else(|| "—".into(), |n| number(n as i64))}</td>
                                    <td class="num">{bytes(c.width.into())}</td>
                                    <td class="num">{c.correlation.map_or_else(|| "—".into(), |n| format!("{n:.2}"))}</td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </div>
    }
}

#[component]
pub fn StatsView(object: ObjectRef) -> impl IntoView {
    let found = RwSignal::new(None::<ObjectStats>);
    let error = RwSignal::new(None::<ApiError>);
    let url = format!(
        "/api/links/{}/db/{}/objects/{}/{}/stats",
        api::enc(&object.link_id),
        api::enc(&object.db),
        api::enc(&object.kind),
        object.oid
    );
    spawn_local(async move {
        match api::get::<ObjectStats>(&url).await {
            Ok(stats) => found.set(Some(stats)),
            Err(e) => error.set(Some(e)),
        }
    });
    let is_function = object.kind == "function";
    let is_table = matches!(object.kind.as_str(), "table" | "matview");
    view! {
        <div class="structure" data-tour="object-stats">
            <ErrorBox error=error />
            {move || match found.get() {
                None => {
                    let waiting = error.with(Option::is_none);
                    view! { <p class="empty" class:hidden=!waiting>{t("讀取統計…")}</p> }.into_any()
                }
                Some(stats) => {
                    let tracking = stats.values.iter().find(|v| v.key == "track_functions").and_then(|v| v.text.clone());
                    let off = is_function && tracking.as_deref() == Some("none");
                    let ratios = ratios(&stats);
                    let has_ratios = !ratios.is_empty();
                    let values = stats.values.clone();
                    let known = |key: &str| GROUPS.iter().any(|(_, items)| items.iter().any(|(k, _)| *k == key));
                    // 新版本多出來的統計，用原始名稱列在最後
                    let rest: Vec<StatValue> =
                        values.iter().filter(|v| !known(&v.key) && v.key != "track_functions").cloned().collect();
                    let card = |title: &'static str, rows: Vec<(String, String)>| {
                        (!rows.is_empty()).then(|| {
                            view! {
                                <section class="stat-card">
                                    <h3>{title}</h3>
                                    <dl>
                                        {rows.into_iter().map(|(label, value)| view! { <div><dt>{label}</dt><dd>{value}</dd></div> }).collect_view()}
                                    </dl>
                                </section>
                            }
                        })
                    };
                    let columns = stats.columns.clone();
                    let no_columns = is_table && columns.is_empty();
                    view! {
                        {off.then(|| view! {
                            <p class="notice info">{t("伺服器沒有開啟函式統計。把參數 track_functions 設成 pl 或 all，之後的呼叫才會計數。")}</p>
                        })}
                        {has_ratios.then(|| view! { <div class="facts">{ratios}</div> })}
                        <div class="stat-cards">
                            {GROUPS
                                .iter()
                                .map(|(title, items)| {
                                    let rows = items
                                        .iter()
                                        .filter_map(|(key, label)| {
                                            values.iter().find(|v| v.key == *key).map(|v| (t(label).to_owned(), shown(v)))
                                        })
                                        .collect();
                                    card(t(title), rows)
                                })
                                .collect_view()}
                            {card(t("其他"), rest.iter().map(|v| (v.key.clone(), shown(v))).collect())}
                        </div>
                        {(!columns.is_empty()).then(|| column_table(columns))}
                        {no_columns.then(|| view! {
                            <p class="muted">{t("還沒有欄位統計。到「操作」執行一次「ANALYZE 更新統計」就會有。")}</p>
                        })}
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
