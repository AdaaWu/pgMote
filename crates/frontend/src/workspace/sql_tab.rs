//! SQL 分頁：編輯器、工具列、結果與訊息

use crate::i18n::{t, tf, server_text};
use crate::icons::Icon;
use std::sync::Arc;

use leptos::{html, prelude::*, task::spawn_local};
use pgmote_shared::{
    AutocommitRequest, AutocommitResult, CancelResult, Completion, DataRow, DatabaseItem, Editable, EditableRequest,
    Empty, ExecEvent, ExecuteRequest, ExplainOptions, ExplainRequest, ExplainResult, Items, Notification, Notifications,
    OpenTabRequest, Permission, QueryExportRequest, QueryExportTicket, Snippet, TabInfo, TxRequest, TxResult,
};
use wasm_bindgen_futures::JsFuture;

use super::{
    SqlRef, Ws,
    chart_view::ChartView,
    data_view::{DataEditor, EdColumn},
    geometry_view::GeometryView,
    layout,
    library::{Library, load_snippets},
    plan_view::PlanView,
};

/// 結果區顯示執行計畫時的序號
const PLAN: usize = usize::MAX;
/// 結果區顯示通知時的序號
const INBOX: usize = usize::MAX - 1;
/// 通知頁保留的則數，和伺服器一致
const INBOX_LIMIT: usize = 500;
const OPTIONS_KEY: &str = "pgmote.explain";
/// 能開進編輯器的檔案大小
const OPEN_LIMIT: u64 = 10 * 1024 * 1024;
const ROLLBACK_KEY: &str = "pgmote.auto-rollback";
use crate::{
    ai::{AiPanel, Chat, PlanSource, Report},
    api,
    ctx::can,
    editor::Editor,
    files::{self, FilePicker, Pick, Picked},
    geometry::geometry_columns,
    grid::{CellStyle, Grid},
    prefs::{load_flag, load_json, save_flag, save_json},
    ui::{Menu, Popover, download, download_url, local_time},
};

struct Row {
    values: Vec<Option<String>>,
    cut: Vec<usize>,
}

/// 一個結果集
#[derive(Clone)]
struct ResultSet {
    columns: Arc<Vec<String>>,
    rows: Arc<Vec<Row>>,
    discarded: u64,
    /// 幾何欄位的序號
    shapes: Arc<Vec<usize>>,
}

/// 結果的呈現方式
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Table,
    Chart,
    Map,
}

#[derive(Clone)]
enum Note {
    Info(String),
    Notice { severity: String, message: String },
    Error { sqlstate: Option<String>, message: String, detail: Option<String>, hint: Option<String> },
}

/// 匯出時的欄位名稱：重複的名稱加上序號
fn unique_names(columns: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashMap::<&str, usize>::new();
    columns
        .iter()
        .map(|name| {
            let count = seen.entry(name).or_insert(0);
            *count += 1;
            if *count == 1 { name.clone() } else { format!("{name}_{count}") }
        })
        .collect()
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() }
}

fn to_csv(set: &ResultSet) -> String {
    let mut out = set.columns.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(",");
    out.push_str("\r\n");
    for row in set.rows.iter() {
        let line = row.values.iter().map(|v| v.as_deref().map(csv_field).unwrap_or_default()).collect::<Vec<_>>();
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    }
    out
}

fn to_json(set: &ResultSet) -> String {
    let names = unique_names(&set.columns);
    let rows = set
        .rows
        .iter()
        .map(|row| {
            names
                .iter()
                .zip(&row.values)
                .map(|(name, value)| {
                    (name.clone(), value.clone().map_or(serde_json::Value::Null, serde_json::Value::String))
                })
                .collect::<serde_json::Map<_, _>>()
        })
        .collect::<Vec<_>>();
    serde_json::to_string_pretty(&rows).unwrap_or_default()
}

fn tx_label(tx: &str) -> (&'static str, &'static str) {
    match tx {
        "in_tx" => (t("交易進行中"), "tag warn"),
        "failed" => (t("交易失敗，請復原"), "tag fail"),
        _ => (t("無交易"), "tag plain"),
    }
}

/// 語句可能新增、修改或刪除物件，執行後物件樹要更新
fn changes_objects(sql: &str) -> bool {
    let upper = sql.to_uppercase();
    upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| matches!(word, "CREATE" | "ALTER" | "DROP" | "RENAME" | "COMMENT"))
}

/// 語句裡有 LISTEN 或 UNLISTEN，執行後要更新接聽狀態
fn listens(sql: &str) -> bool {
    sql.to_uppercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|word| matches!(word, "LISTEN" | "UNLISTEN"))
}

fn confirm(message: &str) -> bool {
    web_sys::window().and_then(|w| w.confirm_with_message(message).ok()).unwrap_or(false)
}

/// 執行計畫的一個選項
struct PlanOption {
    name: &'static str,
    about: &'static str,
    read: fn(&ExplainOptions) -> bool,
    write: fn(&mut ExplainOptions, bool),
}

const PLAN_OPTIONS: &[PlanOption] = &[
    PlanOption { name: "成本", about: "估計成本與列數", read: |o| o.costs, write: |o, v| o.costs = v },
    PlanOption { name: "緩衝區", about: "快取命中與讀磁碟的區塊數", read: |o| o.buffers, write: |o, v| o.buffers = v },
    PlanOption { name: "節點時間", about: "每一步花多久；只用於實際計畫", read: |o| o.timing, write: |o, v| o.timing = v },
    PlanOption { name: "WAL 用量", about: "寫入產生的 WAL；只用於實際計畫", read: |o| o.wal, write: |o, v| o.wal = v },
    PlanOption { name: "詳細", about: "輸出欄位與完整名稱", read: |o| o.verbose, write: |o, v| o.verbose = v },
    PlanOption { name: "設定", about: "影響規劃、且改過的參數", read: |o| o.settings, write: |o, v| o.settings = v },
];

/// 收到的 NOTIFY 通知，新的在上面
fn inbox_view(letters: RwSignal<Vec<Notification>>, channels: RwSignal<Vec<String>>) -> impl IntoView {
    view! {
        <div class="inbox">
            <div class="inbox-head">
                {move || {
                    let names = channels.get();
                    if names.is_empty() {
                        view! { <span class="muted">{t("目前沒有接聽任何頻道")}</span> }.into_any()
                    } else {
                        view! {
                            <span class="muted">{t("正在接聽")}</span>
                            {names.into_iter().map(|name| view! { <span class="tag info">{name}</span> }).collect_view()}
                        }
                            .into_any()
                    }
                }}
                <span class="spacer"></span>
                <button class="btn small ghost" disabled=move || letters.with(Vec::is_empty) on:click=move |_| letters.set(Vec::new())>
                    {t("清除")}
                </button>
            </div>
            <Show
                when=move || !letters.with(Vec::is_empty)
                fallback=|| view! { <p class="muted">{t("還沒有收到通知。其他連線執行 NOTIFY 之後會自己出現在這裡。")}</p> }
            >
                <table class="data">
                    <thead>
                        <tr>
                            <th>{t("時間")}</th>
                            <th>{t("頻道")}</th>
                            <th>{t("內容")}</th>
                            <th>"pid"</th>
                        </tr>
                    </thead>
                    <tbody>
                        <For each=move || letters.get().into_iter().rev() key=|item| item.seq let:item>
                            <tr>
                                <td class="mono">{local_time(&item.at)}</td>
                                <td class="mono">{item.channel.clone()}</td>
                                <td class="mono inbox-text">{item.payload.clone()}</td>
                                <td class="mono">{item.pid}</td>
                            </tr>
                        </For>
                    </tbody>
                </table>
            </Show>
        </div>
    }
}

#[component]
pub fn SqlTab(sql: SqlRef, ui_id: u32) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let autocommit = RwSignal::new(sql.autocommit);
    let tx = RwSignal::new(sql.tx.clone());
    let running = RwSignal::new(false);
    let elapsed = RwSignal::new(None::<u64>);
    let results = RwSignal::new(Vec::<ResultSet>::new());
    let notes = RwSignal::new(Vec::<Note>::new());
    let streamed = RwSignal::new(0usize);
    // 選中的結果；None 為訊息
    let shown = RwSignal::new(None::<usize>);
    let draft = layout::draft(&sql.tab_id).unwrap_or_else(|| layout::Draft { text: sql.initial_sql.clone(), file: "query.sql".into() });
    let file_name = RwSignal::new(draft.file.clone());
    let initial = StoredValue::new(draft.text);
    let ran_sql = StoredValue::new(String::new());
    // 畫面上的結果來自哪個分頁位置，切換連線後仍以它為準
    let ran_at = StoredValue::new((sql.link_id.clone(), sql.database.clone()));
    let auto_rollback = RwSignal::new(load_flag(ROLLBACK_KEY).unwrap_or(false));
    let options = RwSignal::new(load_json::<ExplainOptions>(OPTIONS_KEY).unwrap_or_default());
    let letters = RwSignal::new(Vec::<Notification>::new());
    let channels = RwSignal::new(Vec::<String>::new());
    let seen = StoredValue::new(0u64);
    let polling = StoredValue::new(false);
    let switching = RwSignal::new(false);
    let here = RwSignal::new(sql.clone());
    let side = RwSignal::new(None::<&'static str>);
    let plan = RwSignal::new(None::<(ExplainResult, PlanSource)>);
    let advice = Report::new();
    let chat = Chat::new();
    let snippets = RwSignal::new(Vec::<Snippet>::new());
    load_snippets(snippets);
    let edit = RwSignal::new(None::<Editable>);
    let look = RwSignal::new(Look::Table);
    let sql = StoredValue::new(sql);
    let editor = StoredValue::new_local(None::<Editor>);
    let abort = StoredValue::new_local(None::<web_sys::AbortController>);
    let host = NodeRef::<html::Div>::new();
    let file_input = NodeRef::<html::Input>::new();

    let base = move || format!("/api/tabs/{}", api::enc(&sql.with_value(|s| s.tab_id.clone())));

    let note = move |item: Note| notes.update(|list| list.push(item));

    // 通知：沒有在接聽時伺服器立刻回覆，迴圈就停；看不到這個分頁時也停
    let listen = move || {
        if polling.get_value() {
            return;
        }
        polling.set_value(true);
        spawn_local(async move {
            // 第一次不等待，頻道才會馬上出現
            let mut wait = false;
            while ws.active.try_get_untracked() == Some(Some(ui_id)) {
                let (Some(tab), Some(after)) = (sql.try_with_value(|s| s.tab_id.clone()), seen.try_get_value()) else { return };
                let url = format!("/api/tabs/{}/notifications?after={after}&wait={wait}", api::enc(&tab));
                let found = api::poll::<Notifications>(&url).await;
                // 等待期間換了連線，這次的內容屬於舊分頁
                match sql.try_with_value(|s| s.tab_id == tab) {
                    Some(true) => wait = true,
                    Some(false) => {
                        wait = false;
                        continue;
                    }
                    None => return,
                }
                let Ok(found) = found else { break };
                let quiet = found.channels.is_empty();
                if channels.with_untracked(|old| *old != found.channels) {
                    channels.set(found.channels);
                }
                if let Some(last) = found.items.last() {
                    seen.set_value(last.seq);
                    letters.update(|list| {
                        list.extend(found.items);
                        let extra = list.len().saturating_sub(INBOX_LIMIT);
                        list.drain(..extra);
                    });
                }
                if quiet {
                    break;
                }
            }
            let _ = polling.try_set_value(false);
        });
    };
    Effect::new(move |_| {
        if ws.active.get() == Some(ui_id) {
            listen();
        }
    });

    let cancel = move || {
        if !running.get_untracked() {
            return false;
        }
        spawn_local(async move {
            if let Err(e) = api::post::<_, CancelResult>(&format!("{}/cancel", base()), &Empty {}).await {
                note(Note::Info(tf("取消失敗：{0}", &[&e.message])));
            }
        });
        true
    };

    let run = move |mode: String| {
        if running.get_untracked() {
            return;
        }
        let picked = editor.with_value(|e| {
            e.as_ref().map(|e| {
                if mode == "all" {
                    (e.text(), 0)
                } else {
                    let statement = e.statement();
                    (statement.text, statement.from)
                }
            })
        });
        let Some((text, from)) = picked else { return };
        if text.trim().is_empty() {
            notes.set(vec![Note::Info(t("沒有可執行的 SQL").into())]);
            shown.set(None);
            return;
        }

        ran_sql.set_value(text.clone());
        ran_at.set_value(sql.with_value(|s| (s.link_id.clone(), s.database.clone())));
        edit.set(None);
        running.set(true);
        elapsed.set(None);
        results.set(Vec::new());
        notes.set(Vec::new());
        streamed.set(0);
        shown.set(None);
        let controller = web_sys::AbortController::new().ok();
        let signal = controller.as_ref().map(|c| c.signal());
        abort.set_value(controller);

        spawn_local(async move {
            let mut columns: Option<Vec<String>> = None;
            let mut rows = Vec::<Row>::new();
            let outcome = api::post_lines(
                &format!("{}/execute", base()),
                &ExecuteRequest { sql: text, rollback_on_error: !autocommit.get_untracked() && auto_rollback.get_untracked() },
                signal.as_ref(),
                |line| {
                    let Ok(event) = serde_json::from_str::<ExecEvent>(line) else { return };
                    match event {
                        ExecEvent::Columns { names } => {
                            columns = Some(names);
                            rows.clear();
                        }
                        ExecEvent::Row { v, cut } => {
                            rows.push(Row { values: v, cut });
                            if rows.len().is_multiple_of(500) {
                                streamed.set(rows.len());
                            }
                        }
                        ExecEvent::Done { affected, shown: count, discarded } => match columns.take() {
                            Some(names) => {
                                let cells = rows.iter().map(|row| (row.values.as_slice(), row.cut.as_slice()));
                                let set = ResultSet {
                                    shapes: Arc::new(geometry_columns(names.len(), cells)),
                                    columns: Arc::new(names),
                                    rows: Arc::new(std::mem::take(&mut rows)),
                                    discarded,
                                };
                                let Some(index) = results.try_with_untracked(Vec::len) else { return };
                                results.update(|list| list.push(set));
                                if index == 0 {
                                    shown.set(Some(0));
                                }
                                let extra = if discarded > 0 {
                                    tf("，另有 {0} 列超過上限未顯示", &[&discarded])
                                } else {
                                    String::new()
                                };
                                note(Note::Info(tf("結果 {0}：{1} 列{2}", &[&(index + 1), &count, &extra])));
                            }
                            None => note(Note::Info(tf("完成，影響 {0} 列", &[&affected]))),
                        },
                        ExecEvent::Error { sqlstate, message, detail, hint, position, .. } => {
                            if let Some(position) = position {
                                let _ = editor.try_with_value(|e| {
                                    if let Some(e) = e {
                                        e.mark_position(from, position);
                                    }
                                });
                            }
                            note(Note::Error { sqlstate, message, detail, hint });
                            shown.set(None);
                        }
                        ExecEvent::Notice { severity, message } => note(Note::Notice { severity, message }),
                        ExecEvent::RolledBack => note(Note::Info(t("語句失敗，已自動復原整個交易").into())),
                        ExecEvent::End { elapsed_ms, tx: state } => {
                            elapsed.set(Some(elapsed_ms));
                            if state == "idle" && ran_sql.try_with_value(|sql| changes_objects(sql)) == Some(true) {
                                ws.touch(&sql.with_value(|s| s.link_id.clone()));
                            }
                            if ran_sql.try_with_value(|sql| listens(sql)) == Some(true) {
                                listen();
                            }
                            tx.set(state);
                        }
                    }
                },
            )
            .await;
            if let Err(e) = outcome
                && e.code != "network"
            {
                note(Note::Error { sqlstate: None, message: e.message, detail: None, hint: None });
                shown.set(None);
            }
            let _ = abort.try_set_value(None);
            running.set(false);
        });
    };

    let finish_tx = move |action: &'static str| {
        spawn_local(async move {
            match api::post::<_, TxResult>(&format!("{}/tx", base()), &TxRequest { action: action.into() }).await {
                Ok(result) => {
                    tx.set(result.tx);
                    if action == "commit" {
                        ws.touch(&sql.with_value(|s| s.link_id.clone()));
                    }
                    listen();
                    note(Note::Info(if action == "commit" { t("已提交").into() } else { t("已復原").into() }));
                }
                Err(e) => note(Note::Error {
                    sqlstate: e.sqlstate,
                    message: e.server_message.unwrap_or(e.message),
                    detail: None,
                    hint: None,
                }),
            }
        });
    };

    let set_autocommit = move |enabled: bool| {
        spawn_local(async move {
            match api::put::<_, AutocommitResult>(&format!("{}/autocommit", base()), &AutocommitRequest { enabled })
                .await
            {
                Ok(result) => {
                    autocommit.set(result.autocommit);
                    tx.set(result.tx);
                }
                Err(e) => {
                    autocommit.set(!enabled);
                    note(Note::Info(e.message));
                    shown.set(None);
                }
            }
        });
    };

    let open_file = move || {
        if let Some(input) = file_input.get_untracked() {
            input.set_value("");
            input.click();
        }
    };
    let show_file = move |name: String, text: String| {
        let _ = editor.try_with_value(|e| {
            if let Some(e) = e {
                e.set_text(&text);
                e.focus();
            }
        });
        let _ = file_name.try_set(name.clone());
        if let Some(tab) = sql.try_with_value(|s| s.tab_id.clone()) {
            layout::save_draft(&tab, &layout::Draft { text, file: name });
        }
    };
    let on_file = move |_| {
        let Some(file) = file_input.get_untracked().and_then(|input| input.files()).and_then(|files| files.get(0))
        else {
            return;
        };
        let name = file.name();
        spawn_local(async move {
            if let Ok(text) = JsFuture::from(file.text()).await
                && let Some(text) = text.as_string()
            {
                show_file(name, text);
            }
        });
    };
    let picking = RwSignal::new(None::<&'static str>);
    let open_stored = move |picked: Picked| {
        picking.set(None);
        spawn_local(async move {
            let name = files::split(&picked.path).1.to_owned();
            match files::read_text(&picked.path).await {
                Ok(text) => show_file(name, text),
                Err(e) => {
                    note(Note::Error { sqlstate: None, message: e.message, detail: None, hint: e.hint });
                    shown.set(None);
                }
            }
        });
    };
    let save_stored = move |picked: Picked| {
        picking.set(None);
        let text = editor.with_value(|e| e.as_ref().map(Editor::text)).unwrap_or_default();
        spawn_local(async move {
            match files::send(&picked.path, text.as_str(), picked.overwrite).await {
                Ok(saved) => {
                    let _ = file_name.try_set(saved.name);
                    note(Note::Info(tf("已存到 {0}", &[&files::shown(&picked.path)])));
                    shown.set(None);
                }
                Err(e) => {
                    note(Note::Error { sqlstate: None, message: e.message, detail: None, hint: e.hint });
                    shown.set(None);
                }
            }
        });
    };
    let save_file = move || {
        let text = editor.with_value(|e| e.as_ref().map(Editor::text)).unwrap_or_default();
        download(&file_name.get_untracked(), "application/sql;charset=utf-8", &text);
    };

    let export = move |json: bool| {
        let Some(set) = shown.get_untracked().and_then(|i| results.with_untracked(|list| list.get(i).cloned())) else {
            return;
        };
        if set.discarded > 0
            && !confirm(&tf("結果不完整：另有 {0} 列超過列數上限沒有顯示，匯出只含畫面上的列。要繼續嗎？", &[&set.discarded]))
        {
            return;
        }
        if json {
            download("result.json", "application/json;charset=utf-8", &to_json(&set));
        } else {
            download("result.csv", "text/csv;charset=utf-8", &format!("\u{feff}{}", to_csv(&set)));
        }
    };

    // 整份結果由伺服器重新執行查詢後直接下載，不經過瀏覽器記憶體
    let export_all = move |format: &'static str| {
        let (link_id, database) = ran_at.get_value();
        let request = QueryExportRequest {
            sql: ran_sql.get_value(),
            format: format.into(),
            header: format == "csv",
            delimiter: None,
            null: None,
            encoding: None,
        };
        spawn_local(async move {
            let url = format!("/api/links/{}/db/{}/query-exports", api::enc(&link_id), api::enc(&database));
            match api::post::<_, QueryExportTicket>(&url, &request).await {
                Ok(ticket) => download_url(&format!("/api/query-exports/{}", api::enc(&ticket.id))),
                Err(e) => {
                    note(Note::Error {
                        sqlstate: e.sqlstate,
                        message: e.server_message.unwrap_or(e.message),
                        detail: e.fields.into_iter().next().map(|field| field.message),
                        hint: e.hint,
                    });
                    shown.set(None);
                }
            }
        });
    };

    // 補全清單：schema 對應資料表，資料表對應欄位
    let load_completion = move || {
        let url =
            sql.with_value(|s| format!("/api/links/{}/db/{}/completion", api::enc(&s.link_id), api::enc(&s.database)));
        spawn_local(async move {
            let Ok(found) = api::get::<Completion>(&url).await else { return };
            let mut namespace = serde_json::Map::new();
            for table in found.tables {
                let schema = namespace.entry(table.schema).or_insert_with(|| serde_json::json!({}));
                schema[table.name] = serde_json::json!(table.columns);
            }
            let Ok(value) = js_sys::JSON::parse(&serde_json::Value::Object(namespace).to_string()) else { return };
            let _ = editor.try_with_value(|e| {
                if let Some(e) = e {
                    e.set_schema(&value);
                }
            });
        });
    };
    let format_sql = move || {
        editor.with_value(|e| {
            if let Some(e) = e {
                e.set_text(&pgmote_shared::sqlformat::format(&e.text()));
                e.focus();
            }
        });
    };
    let explain = move |analyze: bool| {
        if running.get_untracked() {
            return;
        }
        let Some(text) = editor.with_value(|e| e.as_ref().map(|e| e.statement().text)) else { return };
        if text.trim().is_empty() {
            return;
        }
        running.set(true);
        spawn_local(async move {
            let (link_id, database) = here.with_untracked(|s| (s.link_id.clone(), s.database.clone()));
            let source = PlanSource { link_id, database, sql: text.clone(), advice };
            let body = ExplainRequest { sql: text, analyze, options: options.get_untracked() };
            match api::post::<_, ExplainResult>(&format!("{}/explain", base()), &body).await {
                Ok(found) => {
                    tx.set(found.tx.clone());
                    advice.clear();
                    plan.set(Some((found, source)));
                    shown.set(Some(PLAN));
                }
                Err(e) => {
                    note(Note::Error {
                        sqlstate: e.sqlstate,
                        message: e.server_message.unwrap_or(e.message),
                        detail: None,
                        hint: e.hint,
                    });
                    shown.set(None);
                }
            }
            running.set(false);
        });
    };
    let insert = move |text: String| {
        editor.with_value(|e| {
            if let Some(e) = e {
                e.insert(&text);
            }
        });
    };
    let current_text = move |_: ()| editor.with_value(|e| e.as_ref().map(Editor::text)).unwrap_or_default();

    // 建立編輯器
    Effect::new(move |_| {
        let Some(el) = host.get() else { return };
        if editor.with_value(Option::is_some) {
            return;
        }
        // Alt+數字插入綁定的常用語句
        let shortcut = move |n: u32| {
            let key = format!("Alt+{n}");
            let Some(sql) = snippets.with_untracked(|list| {
                list.iter().find(|s| s.shortcut.as_deref() == Some(key.as_str())).map(|s| s.sql.clone())
            }) else {
                return false;
            };
            editor.with_value(|e| {
                if let Some(e) = e {
                    e.insert(&sql);
                }
            });
            true
        };
        // 文字有變就記在瀏覽器，重新整理後接著寫
        let keep = move |text: String| {
            let _ = sql.try_with_value(|s| layout::save_draft(&s.tab_id, &layout::Draft { text, file: file_name.get_untracked() }));
        };
        let text = initial.try_update_value(std::mem::take).unwrap_or_default();
        if !text.is_empty() {
            keep(text.clone());
        }
        let created = Editor::new(&el, &text, run, cancel, shortcut, keep);
        created.focus();
        editor.set_value(Some(created));
        load_completion();
    });
    on_cleanup(move || {
        if let Some(Some(controller)) = abort.try_update_value(Option::take) {
            controller.abort();
        }
        let _ = editor.try_update_value(Option::take);
    });

    // 工作區快捷鍵送來的指令
    Effect::new(move |_| {
        let Some((target, command)) = ws.command.get() else { return };
        if target != ui_id {
            return;
        }
        ws.command.set(None);
        match command {
            "open" => open_file(),
            "save" => save_file(),
            "focus" => editor.with_value(|e| {
                if let Some(e) = e {
                    e.focus();
                }
            }),
            _ => {}
        }
    });

    // 切換到另一條連線或資料庫：開新的伺服器端分頁，文字留著
    let link_select = NodeRef::<html::Select>::new();
    let db_select = NodeRef::<html::Select>::new();
    let databases = RwSignal::new(Vec::<String>::new());
    let current_link = Memo::new(move |_| here.with(|s| s.link_id.clone()));
    Effect::new(move |_| {
        let link_id = current_link.get();
        spawn_local(async move {
            let url = format!("/api/links/{}/databases", api::enc(&link_id));
            let Ok(found) = api::get::<Items<DatabaseItem>>(&url).await else { return };
            if current_link.try_get_untracked() == Some(link_id) {
                databases.set(found.items.into_iter().filter(|db| db.can_connect).map(|db| db.name).collect());
            }
        });
    });
    let reset_selects = move || {
        let Some((link_id, database)) = here.try_with_untracked(|s| (s.link_id.clone(), s.database.clone())) else { return };
        if let Some(select) = link_select.get_untracked() {
            select.set_value(&link_id);
        }
        if let Some(select) = db_select.get_untracked() {
            select.set_value(&database);
        }
    };
    let switch_to = move |link_id: String, database: Option<String>| {
        let Some(link) = ws.links.with_untracked(|links| links.iter().find(|link| link.id == link_id).cloned()) else { return };
        if tx.get_untracked() != "idle" && !confirm(t("這個分頁有未提交的交易，切換後會復原。要繼續嗎？")) {
            reset_selects();
            return;
        }
        let database = database.unwrap_or_else(|| link.database.clone());
        switching.set(true);
        spawn_local(async move {
            let url = format!("/api/links/{}/tabs", api::enc(&link.id));
            match api::post::<_, TabInfo>(&url, &OpenTabRequest { database }).await {
                Ok(mut info) => {
                    let tab_url = format!("/api/tabs/{}", api::enc(&info.id));
                    // 分頁在等待期間被關掉，新開的也要收掉
                    let (Some(old), Some(auto)) = (sql.try_get_value(), autocommit.try_get_untracked()) else {
                        let _ = api::delete::<serde_json::Value>(&tab_url).await;
                        return;
                    };
                    if auto != info.autocommit {
                        let request = AutocommitRequest { enabled: auto };
                        if let Ok(kept) = api::put::<_, AutocommitResult>(&format!("{tab_url}/autocommit"), &request).await {
                            (info.autocommit, info.tx) = (kept.autocommit, kept.tx);
                        }
                    }
                    let next = SqlRef {
                        tab_id: info.id,
                        link_id: info.link_id,
                        link_name: link.name,
                        database: info.database,
                        autocommit: info.autocommit,
                        tx: info.tx,
                        initial_sql: String::new(),
                    };
                    let place = format!("{} · {}", next.link_name, next.database);
                    layout::move_draft(&old.tab_id, &next.tab_id);
                    if sql.try_set_value(next.clone()).is_some() {
                        let _ = api::delete::<serde_json::Value>(&tab_url).await;
                        return;
                    }
                    autocommit.set(next.autocommit);
                    tx.set(next.tx.clone());
                    edit.set(None);
                    seen.set_value(0);
                    letters.set(Vec::new());
                    channels.set(Vec::new());
                    if shown.get_untracked() == Some(INBOX) {
                        shown.set(None);
                    }
                    ws.update_sql(ui_id, &next);
                    here.set(next);
                    load_completion();
                    note(Note::Info(tf("已切換到 {0}", &[&place])));
                    let _ = api::delete::<serde_json::Value>(&format!("/api/tabs/{}", api::enc(&old.tab_id))).await;
                }
                Err(e) => {
                    reset_selects();
                    note(Note::Error { sqlstate: e.sqlstate, message: e.server_message.unwrap_or(e.message), detail: None, hint: e.hint });
                    shown.set(None);
                }
            }
            let _ = switching.try_set(false);
        });
    };
    let locked = move || running.get() || switching.get();

    let edit_menu = Callback::new(move |action: &'static str| match action {
        "format" => format_sql(),
        _ => {
            let done = editor.with_value(|e| {
                let Some(e) = e else { return true };
                match action {
                    "find" => e.open_search(),
                    "comment" => e.toggle_comment(),
                    "upper" => return e.change_case(true),
                    "lower" => return e.change_case(false),
                    _ => {}
                }
                true
            });
            if !done {
                note(Note::Info(t("先選取要轉換大小寫的文字").into()));
                shown.set(None);
            }
        }
    });
    let export_menu = Callback::new(move |action: &'static str| match action {
        "csv" => export(false),
        "json" => export(true),
        "all-text" => export_all("text"),
        _ => export_all("csv"),
    });
    let picked_text = move |_: ()| editor.with_value(|e| e.as_ref().map(|e| e.statement().text)).unwrap_or_default();

    let start_edit = move || {
        let (link_id, database) = ran_at.get_value();
        let url = format!("/api/links/{}/db/{}/editable", api::enc(&link_id), api::enc(&database));
        spawn_local(async move {
            match api::post::<_, Editable>(&url, &EditableRequest { sql: ran_sql.get_value() }).await {
                Ok(found) if found.editable => edit.set(Some(found)),
                Ok(found) => {
                    note(Note::Info(tf("這個結果不能編輯：{0}", &[&server_text(&found.reason.unwrap_or_default())])));
                    shown.set(None);
                }
                Err(e) => {
                    note(Note::Info(tf("無法判斷能否編輯：{0}", &[&e.message])));
                    shown.set(None);
                }
            }
        });
    };
    let can_finish = move || tx.get() != "idle" && !running.get();

    view! {
        <section class="sql-tab" class:with-ai=move || side.get() == Some("ai")>
            <div class="sql-head">
                <div class="sql-place" data-tour="sql-place">
                    <Icon name="database" />
                    <select
                        node_ref=link_select
                        aria-label=t("這個分頁的連線")
                        title=t("切換到另一條已開啟的連線，文字會留著")
                        disabled=locked
                        on:change=move |ev| switch_to(event_target_value(&ev), None)
                    >
                        <For each=move || ws.links.get() key=|link| link.id.clone() let:link>
                            {
                                let id = link.id.clone();
                                view! { <option value=link.id.clone() prop:selected=move || here.with(|s| s.link_id == id)>{link.name.clone()}</option> }
                            }
                        </For>
                    </select>
                    <select
                        node_ref=db_select
                        aria-label=t("這個分頁的資料庫")
                        title=t("切換資料庫，文字會留著")
                        disabled=locked
                        on:change=move |ev| switch_to(here.with_untracked(|s| s.link_id.clone()), Some(event_target_value(&ev)))
                    >
                        {move || {
                            let current = here.with(|s| s.database.clone());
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
                    <span class="spacer"></span>
                    <span class="muted mono sql-file" title=t("正在編輯的檔案名稱")>{move || file_name.get()}</span>
                    <Menu
                        label=t("編輯")
                        icon="edit"
                        items=vec![
                            ("format", t("格式化：整理縮排，關鍵字改大寫")),
                            ("find", t("尋找與取代（Ctrl+F）")),
                            ("comment", t("切換註解（Ctrl+/）")),
                            ("upper", t("選取的文字轉大寫")),
                            ("lower", t("選取的文字轉小寫")),
                        ]
                        on_pick=edit_menu
                    />
                    <button class="btn small ghost" title=t("開啟 SQL 檔（Ctrl+O）") on:click=move |_| open_file()>
                        {t("開啟")}
                    </button>
                    <button class="btn small ghost" title=t("儲存 SQL 檔（Ctrl+S）") on:click=move |_| save_file()>
                        {t("儲存")}
                    </button>
                    {can(Permission::Files)
                        .then(|| {
                            view! {
                                <Menu
                                    label=t("檔案空間")
                                    icon="files"
                                    compact=true
                                    items=vec![("open", t("從檔案空間開啟…")), ("save", t("存到檔案空間…"))]
                                    on_pick=Callback::new(move |what| picking.set(Some(what)))
                                />
                            }
                        })}
                    <span class="toolbar-sep"></span>
                    {[("history", t("歷史"), t("查詢歷史")), ("snippets", t("常用"), t("常用語句與快捷鍵")), ("scratch", t("草稿"), t("所有 SQL 分頁共用的草稿區"))]
                        .into_iter()
                        .map(|(key, label, title)| {
                            view! {
                                <button
                                    class="btn small ghost"
                                    data-tour=format!("sql-{key}")
                                    class:active=move || side.get() == Some(key)
                                    title=title
                                    on:click=move |_| side.update(|s| *s = if *s == Some(key) { None } else { Some(key) })
                                >
                                    {label}
                                </button>
                            }
                        })
                        .collect_view()}
                    {can(Permission::Ai)
                        .then(|| {
                            view! {
                                <button
                                    class="btn small ghost"
                                    data-tour="sql-ai"
                                    class:active=move || side.get() == Some("ai")
                                    title=t("說出想查什麼，由 AI 產生 SQL")
                                    on:click=move |_| side.update(|s| *s = if *s == Some("ai") { None } else { Some("ai") })
                                >
                                    <Icon name="ai" />
                                    "AI"
                                </button>
                            }
                        })}
                    <input class="hidden" type="file" accept=".sql,.txt,text/plain" node_ref=file_input on:change=on_file />
                </div>
                <div class="sql-toolbar" role="toolbar" aria-label=t("SQL 工具列")>
                    <button
                        class="btn primary small"
                        data-tour="sql-run"
                        title=t("執行游標所在語句或選取範圍（Ctrl+Enter）")
                        disabled=locked
                        on:click=move |_| run("statement".into())
                    >
                        <Icon name="play" />
                        {t("執行")}
                    </button>
                    <button
                        class="btn small"
                        title=t("執行整個分頁（Ctrl+Shift+Enter）")
                        disabled=locked
                        on:click=move |_| run("all".into())
                    >
                        {t("執行全部")}
                    </button>
                    <button
                        class="btn small danger"
                        title=t("取消執行中的語句（Esc）")
                        disabled=move || !running.get()
                        on:click=move |_| {
                            cancel();
                        }
                    >
                        <Icon name="stop" />
                        {t("取消")}
                    </button>
                    <span class="toolbar-sep"></span>
                    <label class="inline small-label" data-tour="sql-tx" title=t("關閉後每次執行自動開始交易，需手動提交或復原")>
                        <input
                            type="checkbox"
                            prop:checked=move || autocommit.get()
                            disabled=move || locked() || tx.get() != "idle"
                            on:change=move |ev| set_autocommit(event_target_checked(&ev))
                        />
                        {t("自動提交")}
                    </label>
                    // 手動提交時才有意義的項目，自動提交時收起來
                    <Show when=move || !autocommit.get() || tx.get() != "idle">
                        <label class="inline small-label" title=t("語句失敗時自動復原整個交易，不必自己按「復原」")>
                            <input
                                type="checkbox"
                                prop:checked=move || auto_rollback.get()
                                on:change=move |ev| {
                                    auto_rollback.set(event_target_checked(&ev));
                                    save_flag(ROLLBACK_KEY, auto_rollback.get_untracked());
                                }
                            />
                            {t("失敗自動復原")}
                        </label>
                        <button class="btn small" disabled=move || !can_finish() on:click=move |_| finish_tx("commit")>
                            {t("提交")}
                        </button>
                        <button class="btn small" disabled=move || !can_finish() on:click=move |_| finish_tx("rollback")>
                            {t("復原")}
                        </button>
                    </Show>
                    <span class=move || tx_label(&tx.get()).1>{move || tx_label(&tx.get()).0}</span>
                    <span class="toolbar-sep"></span>
                    <button
                        class="btn small ghost"
                        data-tour="sql-plan"
                        title=t("看游標所在語句的執行計畫，不實際執行")
                        disabled=locked
                        on:click=move |_| explain(false)
                    >
                        {t("計畫")}
                    </button>
                    <button
                        class="btn small ghost"
                        title=t("實際執行游標所在語句並取得計畫，結束後復原變更；交易進行中不能使用")
                        disabled=move || locked() || tx.get() != "idle"
                        on:click=move |_| explain(true)
                    >
                        {t("實際計畫")}
                    </button>
                    <Popover icon="settings" title=t("計畫選項：要列出哪些內容，選擇會記住")>
                        {PLAN_OPTIONS
                            .iter()
                            .map(|option| {
                                let (read, write) = (option.read, option.write);
                                view! {
                                    <label class="menu-check">
                                        <input
                                            type="checkbox"
                                            prop:checked=move || options.with(read)
                                            on:change=move |ev| {
                                                options.update(|o| write(o, event_target_checked(&ev)));
                                                save_json(OPTIONS_KEY, &options.get_untracked());
                                            }
                                        />
                                        <span>
                                            {t(option.name)}
                                            <small>{t(option.about)}</small>
                                        </span>
                                    </label>
                                }
                            })
                            .collect_view()}
                    </Popover>
                </div>
            </div>
            <div class="sql-editor-row">
                <div class="sql-editor" data-tour="sql-editor" node_ref=host></div>
                <Show when=move || side.get().is_some_and(|s| s != "ai")>
                    <Library panel=side snippets on_pick=insert current=current_text picked=picked_text />
                </Show>
            </div>
            <Show when=move || side.get() == Some("ai")>
                <AiPanel
                    chat
                    place=Signal::derive(move || here.with(|s| (s.link_id.clone(), s.database.clone())))
                    on_pick=insert
                    on_close=move |_| side.set(None)
                />
            </Show>
            <div class="sql-results" data-tour="sql-results">
                <div class="result-tabs">
                  <div class="result-list">
                    <For
                        each={move || results.with(|list| (0..list.len()).collect::<Vec<usize>>())}
                        key=|index| *index
                        let:index
                    >
                        <button
                            class="nav-btn"
                            class:active=move || shown.get() == Some(index)
                            on:click=move |_| shown.set(Some(index))
                        >
                            {move || {
                                let count = results.with(|list| list.get(index).map_or(0, |set| set.rows.len()));
                                tf("結果 {0} · {1} 列", &[&(index + 1), &count])
                            }}
                        </button>
                    </For>
                    <Show when=move || plan.with(Option::is_some)>
                        <button class="nav-btn" class:active=move || shown.get() == Some(PLAN) on:click=move |_| shown.set(Some(PLAN))>
                            {t("執行計畫")}
                        </button>
                    </Show>
                    <button class="nav-btn" class:active=move || shown.get().is_none() on:click=move |_| shown.set(None)>
                        {t("訊息")}
                        {move || {
                            notes.with(|list| list.iter().any(|n| matches!(n, Note::Error { .. })))
                                .then(|| view! { <span class="tag fail">{t("錯誤")}</span> })
                        }}
                    </button>
                    <Show when=move || !channels.with(Vec::is_empty) || !letters.with(Vec::is_empty)>
                        <button class="nav-btn" class:active=move || shown.get() == Some(INBOX) on:click=move |_| shown.set(Some(INBOX))>
                            {t("通知")}
                            <span class="count">{move || letters.with(Vec::len)}</span>
                        </button>
                    </Show>
                  </div>
                    <span class="spacer"></span>
                    <Show when=move || {
                        shown.get() == Some(0) && results.with(Vec::len) == 1 && !running.get() && edit.get().is_none()
                    }>
                        <button
                            class="btn small"
                            disabled=move || tx.get() != "idle"
                            title=move || {
                                if tx.get() == "idle" {
                                    t("單表且含主鍵的查詢結果可直接修改")
                                } else {
                                    t("交易進行中不能編輯結果，請先提交或復原")
                                }
                            }
                            on:click=move |_| start_edit()
                        >
                            {t("編輯結果")}
                        </button>
                    </Show>
                    <Show when=move || shown.get().is_some_and(|i| i < INBOX)>
                        <button
                            class="btn small ghost"
                            class:active=move || look.get() == Look::Chart
                            title=t("把結果畫成長條圖或折線圖")
                            on:click=move |_| look.update(|l| *l = if *l == Look::Chart { Look::Table } else { Look::Chart })
                        >
                            {move || if look.get() == Look::Chart { t("表格") } else { t("圖表") }}
                        </button>
                        <Show when=move || {
                            shown.get().is_some_and(|i| results.with(|list| list.get(i).is_some_and(|set| !set.shapes.is_empty())))
                        }>
                            <button
                                class="btn small ghost"
                                class:active=move || look.get() == Look::Map
                                title=t("畫出幾何欄位的形狀")
                                on:click=move |_| look.update(|l| *l = if *l == Look::Map { Look::Table } else { Look::Map })
                            >
                                {move || if look.get() == Look::Map { t("表格") } else { t("幾何") }}
                            </button>
                        </Show>
                        <Menu
                            label=t("匯出")
                            icon="download"
                            items=vec![
                                ("csv", t("畫面上的列：CSV")),
                                ("json", t("畫面上的列：JSON")),
                                ("all-csv", t("全部的列：CSV（重新執行查詢）")),
                                ("all-text", t("全部的列：Tab 分隔文字（重新執行查詢）")),
                            ]
                            on_pick=export_menu
                        />
                    </Show>
                    <span class="result-status muted small">
                        {move || {
                            if running.get() {
                                let count = streamed.get();
                                if count > 0 { tf("執行中… 已讀 {0} 列", &[&count]) } else { t("執行中…").to_owned() }
                            } else {
                                elapsed.get().map(|ms| tf("{0} 毫秒", &[&ms])).unwrap_or_default()
                            }
                        }}
                    </span>
                </div>
                <div class="result-body">
                    {move || match (shown.get(), edit.get()) {
                        (Some(PLAN), _) => {
                            match plan.get() {
                                Some((found, source)) => view! { <PlanView json=found.plan analyze=found.analyze source /> }.into_any(),
                                None => ().into_any(),
                            }
                        }
                        (Some(INBOX), _) => inbox_view(letters, channels).into_any(),
                        (Some(0), Some(found)) => {
                            let rows = results.with_untracked(|list| {
                                list.first()
                                    .map(|set| {
                                        set.rows.iter().map(|r| DataRow { v: r.values.clone(), cut: r.cut.clone() }).collect()
                                    })
                                    .unwrap_or_default()
                            });
                            let columns = found
                                .columns
                                .iter()
                                .zip(&found.types)
                                .map(|(name, type_name)| EdColumn {
                                    name: name.clone(),
                                    type_name: type_name.clone(),
                                    editable: true,
                                })
                                .collect();
                            let (link_id, database) = ran_at.get_value();
                            let url = format!(
                                "/api/links/{}/db/{}/tables/{}/edits",
                                api::enc(&link_id),
                                api::enc(&database),
                                found.table_oid.unwrap_or_default(),
                            );
                            view! {
                                <div class="result-edit">
                                    <p class="muted small">
                                        {t("正在編輯 ")} <span class="mono">{found.table.clone().unwrap_or_default()}</span>
                                        {t(" 的查詢結果，儲存後重新執行查詢可看到最新資料 · ")}
                                        <button class="link-btn" on:click=move |_| edit.set(None)>
                                            {t("離開編輯")}
                                        </button>
                                    </p>
                                    <DataEditor
                                        edits_url=url
                                        columns
                                        key=found.key.clone()
                                        rows
                                        readonly_reason=None
                                        on_saved=move |done: pgmote_shared::EditsDone| {
                                            edit.set(None);
                                            note(
                                                Note::Info(
                                                    tf("已儲存：新增 {0}、修改 {1}、刪除 {2} 列；重新執行查詢可看到最新資料", &[&done.inserted, &done.updated, &done.deleted]),
                                                ),
                                            );
                                            shown.set(None);
                                        }
                                    />
                                </div>
                            }
                                .into_any()
                        }
                        _ => match shown.get().and_then(|i| results.with(|list| list.get(i).cloned())) {
                        Some(set) if look.get() == Look::Map && !set.shapes.is_empty() => {
                            let rows = set.rows.iter().map(|r| DataRow { v: r.values.clone(), cut: r.cut.clone() }).collect();
                            view! {
                                <GeometryView columns=(*set.columns).clone() rows shapes=(*set.shapes).clone() />
                            }
                                .into_any()
                        }
                        Some(set) if look.get() == Look::Chart => {
                            let rows = set.rows.iter().map(|r| r.values.clone()).collect();
                            view! { <ChartView columns=(*set.columns).clone() rows /> }.into_any()
                        }
                        Some(set) => {
                            let rows = set.rows.clone();
                            let source = set.rows.clone();
                            let incomplete = set.discarded;
                            view! {
                                {(incomplete > 0)
                                    .then(|| {
                                        view! {
                                            <p class="notice warn result-warn">
                                                {tf("結果不完整：只顯示前 {0} 列，另有 {1} 列超過列數上限", &[&rows.len(), &incomplete])}
                                            </p>
                                        }
                                    })}
                                <div class="result-grid">
                                    <Grid
                                        rows=set.rows.len()
                                        columns=(*set.columns).clone()
                                        raw=move |(r, c): (usize, usize)| source[r].values.get(c).cloned().flatten().unwrap_or_default()
                                        cell=move |(r, c): (usize, usize)| {
                                            let row = &rows[r];
                                            match row.values.get(c).cloned().flatten() {
                                                None => ("NULL".to_owned(), CellStyle::Null),
                                                Some(text) if row.cut.contains(&c) => (format!("{text}…"), CellStyle::Cut),
                                                Some(text) => (text, CellStyle::Plain),
                                            }
                                        }
                                    />
                                </div>
                            }
                                .into_any()
                        }
                        None => {
                            view! {
                                <div class="notes">
                                    {move || {
                                        if notes.with(Vec::is_empty) && !running.get() {
                                            return view! {
                                                <p class="muted">{t("按 Ctrl+Enter 執行游標所在語句，Ctrl+Shift+Enter 執行全部。")}</p>
                                            }
                                                .into_any();
                                        }
                                        notes
                                            .get()
                                            .into_iter()
                                            .map(|item| match item {
                                                Note::Info(text) => view! { <p class="note">{text}</p> }.into_any(),
                                                Note::Notice { severity, message } => {
                                                    let warn = severity == "WARNING";
                                                    view! {
                                                        <p class="note notice-line">
                                                            <span class="tag" class:warn=warn>{severity}</span>
                                                            " "
                                                            {message}
                                                        </p>
                                                    }
                                                        .into_any()
                                                }
                                                Note::Error { sqlstate, message, detail, hint } => {
                                                    view! {
                                                        <div class="note error-box">
                                                            <p class="error-title">
                                                                "✕ "
                                                                {sqlstate.map(|code| format!("[{code}] "))}
                                                                {message}
                                                            </p>
                                                            {detail.map(|text| view! { <p>{t("詳細：")} {text}</p> })}
                                                            {hint.map(|text| view! { <p>{t("提示：")} {server_text(&text)}</p> })}
                                                        </div>
                                                    }
                                                        .into_any()
                                                }
                                            })
                                            .collect_view()
                                            .into_any()
                                    }}
                                </div>
                            }
                                .into_any()
                        }
                        },
                    }}
                </div>
            </div>
            {move || {
                let close = move |()| picking.set(None);
                Some(match picking.get()? {
                    "open" => {
                        view! {
                            <FilePicker
                                title=t("從檔案空間開啟")
                                action=t("開啟")
                                pick=Pick::File { limit: Some(OPEN_LIMIT) }
                                on_pick=open_stored
                                on_close=close
                            />
                        }
                            .into_any()
                    }
                    _ => {
                        view! {
                            <FilePicker
                                title=t("存到檔案空間")
                                action=t("儲存")
                                pick=Pick::Save { name: files::clean(&file_name.get_untracked()), replace: true }
                                on_pick=save_stored
                                on_close=close
                            />
                        }
                            .into_any()
                    }
                })
            }}
        </section>
    }
}
