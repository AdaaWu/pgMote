//! SQL 分頁：編輯器、工具列、結果與訊息

use crate::i18n::{t, tf, server_text};
use crate::icons::Icon;
use std::sync::Arc;

use leptos::{html, prelude::*, task::spawn_local};
use pgmote_shared::{
    AutocommitRequest, AutocommitResult, CancelResult, Completion, DataRow, Editable, EditableRequest, Empty,
    ExecEvent, ExecuteRequest, ExplainRequest, ExplainResult, Snippet, TxRequest, TxResult,
};
use wasm_bindgen_futures::JsFuture;

use super::{
    SqlRef, Ws,
    chart_view::ChartView,
    data_view::{DataEditor, EdColumn},
    library::{Library, load_snippets},
    plan_view::PlanView,
};

/// 結果區顯示執行計畫時的序號
const PLAN: usize = usize::MAX;
use crate::{
    api,
    editor::Editor,
    grid::{CellStyle, Grid},
    ui::download,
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

fn confirm(message: &str) -> bool {
    web_sys::window().and_then(|w| w.confirm_with_message(message).ok()).unwrap_or(false)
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
    let file_name = RwSignal::new("query.sql".to_owned());
    let ran_sql = StoredValue::new(String::new());
    let side = RwSignal::new(None::<&'static str>);
    let plan = RwSignal::new(None::<ExplainResult>);
    let snippets = RwSignal::new(Vec::<Snippet>::new());
    load_snippets(snippets);
    let edit = RwSignal::new(None::<Editable>);
    let charting = RwSignal::new(false);
    let sql = StoredValue::new(sql);
    let editor = StoredValue::new_local(None::<Editor>);
    let abort = StoredValue::new_local(None::<web_sys::AbortController>);
    let host = NodeRef::<html::Div>::new();
    let file_input = NodeRef::<html::Input>::new();

    let base = move || format!("/api/tabs/{}", api::enc(&sql.with_value(|s| s.tab_id.clone())));

    let note = move |item: Note| notes.update(|list| list.push(item));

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
                &ExecuteRequest { sql: text, rollback_on_error: false },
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
                                let set = ResultSet {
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
                        ExecEvent::RolledBack => {}
                        ExecEvent::End { elapsed_ms, tx: state } => {
                            elapsed.set(Some(elapsed_ms));
                            if state == "idle" && ran_sql.try_with_value(|sql| changes_objects(sql)) == Some(true) {
                                ws.touch(&sql.with_value(|s| s.link_id.clone()));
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
                let _ = editor.try_with_value(|e| {
                    if let Some(e) = e {
                        e.set_text(&text);
                        e.focus();
                    }
                });
                file_name.set(name);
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
            let body = ExplainRequest { sql: text, analyze, options: Default::default() };
            match api::post::<_, ExplainResult>(&format!("{}/explain", base()), &body).await {
                Ok(found) => {
                    tx.set(found.tx.clone());
                    plan.set(Some(found));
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
        let created = Editor::new(&el, &sql.with_value(|s| s.initial_sql.clone()), run, cancel, shortcut);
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

    let info = sql.get_value();
    let start_edit = {
        let target = StoredValue::new((info.link_id.clone(), info.database.clone()));
        move || {
            let (link_id, database) = target.get_value();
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
        }
    };
    let can_finish = move || tx.get() != "idle" && !running.get();

    view! {
        <section class="sql-tab">
            <div class="sql-toolbar" role="toolbar" aria-label=t("SQL 工具列")>
                <button
                    class="btn primary small"
                    data-tour="sql-run"
                    title=t("執行游標所在語句或選取範圍（Ctrl+Enter）")
                    disabled=move || running.get()
                    on:click=move |_| run("statement".into())
                >
                    <Icon name="play" />
                    {t("執行")}
                </button>
                <button
                    class="btn small"
                    title=t("執行整個分頁（Ctrl+Shift+Enter）")
                    disabled=move || running.get()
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
                        disabled=move || running.get() || tx.get() != "idle"
                        on:change=move |ev| set_autocommit(event_target_checked(&ev))
                    />
                    {t("自動提交")}
                </label>
                <button class="btn small" disabled=move || !can_finish() on:click=move |_| finish_tx("commit")>
                    {t("提交")}
                </button>
                <button class="btn small" disabled=move || !can_finish() on:click=move |_| finish_tx("rollback")>
                    {t("復原")}
                </button>
                <span class=move || tx_label(&tx.get()).1>{move || tx_label(&tx.get()).0}</span>
                <span class="toolbar-sep"></span>
                <button
                    class="btn small ghost"
                    data-tour="sql-plan"
                    title=t("看游標所在語句的執行計畫，不實際執行")
                    disabled=move || running.get()
                    on:click=move |_| explain(false)
                >
                    {t("計畫")}
                </button>
                <button
                    class="btn small ghost"
                    title=t("實際執行游標所在語句並取得計畫，結束後復原變更；交易進行中不能使用")
                    disabled=move || running.get() || tx.get() != "idle"
                    on:click=move |_| explain(true)
                >
                    {t("實際計畫")}
                </button>
                <button class="btn small ghost" title=t("整理縮排與換行，關鍵字改大寫") on:click=move |_| format_sql()>
                    {t("格式化")}
                </button>
                <button
                    class="btn small ghost"
                    data-tour="sql-history"
                    class:active=move || side.get() == Some("history")
                    title=t("查詢歷史")
                    on:click=move |_| side.update(|s| *s = if *s == Some("history") { None } else { Some("history") })
                >
                    {t("歷史")}
                </button>
                <button
                    class="btn small ghost"
                    class:active=move || side.get() == Some("snippets")
                    title=t("常用語句與快捷鍵")
                    on:click=move |_| side.update(|s| *s = if *s == Some("snippets") { None } else { Some("snippets") })
                >
                    {t("常用")}
                </button>
                <span class="spacer"></span>
                <span class="muted small mono" title=t("正在編輯的檔案名稱")>{move || file_name.get()}</span>
                <button class="btn small ghost" title=t("開啟 SQL 檔（Ctrl+O）") on:click=move |_| open_file()>
                    {t("開啟")}
                </button>
                <button class="btn small ghost" title=t("儲存 SQL 檔（Ctrl+S）") on:click=move |_| save_file()>
                    {t("儲存")}
                </button>
                <input class="hidden" type="file" accept=".sql,.txt,text/plain" node_ref=file_input on:change=on_file />
            </div>
            <div class="sql-editor-row">
                <div class="sql-editor" data-tour="sql-editor" node_ref=host></div>
                <Show when=move || side.get().is_some()>
                    <Library panel=side snippets on_pick=insert current=current_text />
                </Show>
            </div>
            <div class="sql-results" data-tour="sql-results">
                <div class="result-tabs">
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
                    <Show when=move || shown.get().is_some_and(|i| i != PLAN)>
                        <button
                            class="btn small ghost"
                            class:active=move || charting.get()
                            title=t("把結果畫成長條圖或折線圖")
                            on:click=move |_| charting.update(|c| *c = !*c)
                        >
                            {move || if charting.get() { t("表格") } else { t("圖表") }}
                        </button>
                        <button class="btn small ghost" on:click=move |_| export(false)>
                            {t("匯出 CSV")}
                        </button>
                        <button class="btn small ghost" on:click=move |_| export(true)>
                            {t("匯出 JSON")}
                        </button>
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
                    <span class="muted small">{format!("{} · {}", info.link_name, info.database)}</span>
                </div>
                <div class="result-body">
                    {move || match (shown.get(), edit.get()) {
                        (Some(PLAN), _) => {
                            match plan.get() {
                                Some(found) => view! { <PlanView json=found.plan analyze=found.analyze /> }.into_any(),
                                None => ().into_any(),
                            }
                        }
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
                            let url = format!(
                                "/api/links/{}/db/{}/tables/{}/edits",
                                api::enc(&info.link_id),
                                api::enc(&info.database),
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
                        Some(set) if charting.get() => {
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
        </section>
    }
}
