//! 批次頁：對多條連線一次測試，或執行同一個唯讀查詢

use crate::i18n::{server_text, t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, BatchAction, BatchLine, BatchRequest, ConnectionInfo};

use crate::{
    api,
    guide::{BATCH, PageGuide},
    ui::{ErrorBox, number},
    workspace::{Ws, mark, place},
};

/// 一條連線的進度；還沒回報就沒有結果
#[derive(Clone, PartialEq)]
struct Progress {
    id: i64,
    name: String,
    line: Option<BatchLine>,
}

/// 沒有存密碼的連線要當場輸入，不能放進批次
fn ready(connection: &ConnectionInfo) -> bool {
    connection.password_mode != "prompt"
}

fn result_table(line: &BatchLine) -> impl IntoView + use<> {
    let (columns, rows) = (line.columns.clone(), line.rows.clone());
    let cell = |value: Option<String>| match value {
        Some(text) => view! { <td class="mono wrap">{text}</td> }.into_any(),
        None => view! { <td><span class="muted">"NULL"</span></td> }.into_any(),
    };
    view! {
        <div class="table-wrap tall">
            <table class="data">
                <thead>
                    <tr>{columns.into_iter().map(|name| view! { <th>{name}</th> }).collect_view()}</tr>
                </thead>
                <tbody>
                    {rows
                        .into_iter()
                        .map(|row| view! { <tr>{row.into_iter().map(cell).collect_view()}</tr> })
                        .collect_view()}
                </tbody>
            </table>
        </div>
    }
}

fn result_card(item: Progress, running: bool) -> impl IntoView {
    let Some(line) = item.line else {
        let text = if running { t("執行中…") } else { t("已停止") };
        return view! {
            <article class="panel batch-card">
                <header><strong>{item.name}</strong> <span class="muted">{text}</span></header>
            </article>
        }
            .into_any();
    };
    let (class, text) = if line.ok { ("tag ok", t("成功")) } else { ("tag fail", t("失敗")) };
    let version = line.server_version.clone().map(|version| format!("PostgreSQL {version}"));
    let count = (!line.columns.is_empty()).then(|| {
        let rows = number(line.rows.len() as i64);
        if line.truncated { tf("只列前 {0} 列", &[&rows]) } else { tf("{0} 列", &[&rows]) }
    });
    view! {
        <article class="panel batch-card">
            <header>
                <strong>{item.name}</strong>
                <span class=class>{text}</span>
                {version.map(|text| view! { <span class="muted">{text}</span> })}
                {count.map(|text| view! { <span class="muted">{text}</span> })}
                <span class="muted">{format!("{} ms", number(line.elapsed_ms as i64))}</span>
            </header>
            {line.error.as_deref().map(|error| view! { <p class="batch-error">{server_text(error)}</p> })}
            {(!line.columns.is_empty()).then(|| result_table(&line))}
        </article>
    }
        .into_any()
}

#[component]
pub fn BatchView() -> impl IntoView {
    let ws = expect_context::<Ws>();
    ws.reload_connections();
    ws.reload_groups();
    let chosen = RwSignal::new(Vec::<i64>::new());
    let query = RwSignal::new(false);
    let sql = RwSignal::new(String::new());
    let database = RwSignal::new(String::new());
    let progress = RwSignal::new(Vec::<Progress>::new());
    let running = RwSignal::new(false);
    let error = RwSignal::new(None::<ApiError>);
    let abort = StoredValue::new_local(None::<web_sys::AbortController>);
    let stop = move || {
        let _ = abort.try_update_value(|controller| {
            if let Some(controller) = controller.take() {
                controller.abort();
            }
        });
    };
    on_cleanup(stop);

    // 快速挑選：全部、每個分組、每個標籤
    let shortcuts = move || {
        let connections = ws.connections.get();
        let ids = |keep: &dyn Fn(&ConnectionInfo) -> bool| {
            connections.iter().filter(|c| ready(c) && keep(c)).map(|c| c.id).collect::<Vec<_>>()
        };
        let mut picks = vec![(t("全部").to_owned(), ids(&|_| true))];
        for group in ws.groups.get() {
            picks.push((group.name, ids(&|c| c.meta.group_id == Some(group.id))));
        }
        let mut tags = connections.iter().flat_map(|c| c.meta.tags.clone()).collect::<Vec<_>>();
        tags.sort();
        tags.dedup();
        for tag in tags {
            let found = ids(&|c| c.meta.tags.contains(&tag));
            picks.push((format!("#{tag}"), found));
        }
        picks.retain(|(_, ids)| !ids.is_empty());
        picks
    };

    let run = move |_| {
        let ids = chosen.get_untracked();
        let names = ws.connections.with_untracked(|list| {
            list.iter().filter(|c| ids.contains(&c.id)).map(|c| (c.id, c.name.clone())).collect::<Vec<_>>()
        });
        progress.set(names.into_iter().map(|(id, name)| Progress { id, name, line: None }).collect());
        error.set(None);
        running.set(true);
        let is_query = query.get_untracked();
        let request = BatchRequest {
            connection_ids: ids,
            database: Some(database.get_untracked()).filter(|name| !name.trim().is_empty()),
            action: if is_query { BatchAction::Query } else { BatchAction::Test },
            sql: if is_query { sql.get_untracked() } else { String::new() },
        };
        let controller = web_sys::AbortController::new().ok();
        let signal = controller.as_ref().map(|controller| controller.signal());
        abort.set_value(controller);
        spawn_local(async move {
            let outcome = api::post_lines("/api/batch", &request, signal.as_ref(), |text| {
                let Ok(line) = serde_json::from_str::<BatchLine>(text) else { return };
                let _ = progress.try_update(|list| {
                    if let Some(item) = list.iter_mut().find(|item| item.id == line.connection_id) {
                        item.line = Some(line);
                    }
                });
            })
            .await;
            // 按了停止就不算錯誤
            let stopped = signal.is_some_and(|signal| signal.aborted());
            if let Err(e) = outcome
                && !stopped
            {
                let _ = error.try_set(Some(e));
                let _ = progress.try_update(|list| list.retain(|item| item.line.is_some()));
            }
            let _ = running.try_set(false);
        });
    };
    let blocked = move || {
        running.get() || chosen.with(Vec::is_empty) || query.get() && sql.with(|sql| sql.trim().is_empty())
    };
    let summary = move || {
        progress.with(|list| {
            let done = list.iter().filter_map(|item| item.line.as_ref()).collect::<Vec<_>>();
            let failed = done.iter().filter(|line| !line.ok).count();
            tf("完成 {0}／{1} 條，失敗 {2} 條", &[&done.len(), &list.len(), &failed])
        })
    };

    let choice = move |connection: ConnectionInfo| {
        let (id, usable) = (connection.id, ready(&connection));
        view! {
            <label class=format!("batch-choice{}", mark(connection.meta.color.as_deref())) class:dimmed=!usable>
                <input
                    type="checkbox"
                    disabled=!usable
                    prop:checked=move || chosen.with(|chosen| chosen.contains(&id))
                    on:change=move |_| {
                        chosen
                            .update(|chosen| match chosen.iter().position(|known| *known == id) {
                                Some(at) => {
                                    chosen.remove(at);
                                }
                                None => chosen.push(id),
                            })
                    }
                />
                <span class="conn-text">
                    <span class="conn-name">{connection.name.clone()}</span>
                    <span class="conn-sub mono">{place(&connection)}</span>
                    {(!usable).then(|| view! { <span class="muted">{t("沒有存密碼，不能放進批次")}</span> })}
                </span>
            </label>
        }
    };

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("批次")}</h1><PageGuide guide=&BATCH /></div>
            </header>
            <div class="batch">
                <section class="panel" data-tour="batch-pick">
                    <h2>
                        {t("選擇連線")}
                        " "
                        <span class="count">{move || chosen.with(Vec::len)}</span>
                    </h2>
                    <div class="tag-filter">
                        {move || {
                            shortcuts()
                                .into_iter()
                                .map(|(label, ids)| {
                                    view! {
                                        <button class="chip pick" on:click=move |_| chosen.set(ids.clone())>
                                            {label}
                                        </button>
                                    }
                                })
                                .collect_view()
                        }}
                        <Show when=move || chosen.with(|chosen| !chosen.is_empty())>
                            <button class="chip pick" on:click=move |_| chosen.set(Vec::new())>
                                {t("清除")}
                            </button>
                        </Show>
                    </div>
                    <Show when=move || ws.connections.with(Vec::is_empty)>
                        <p class="empty">{t("還沒有連線設定，先到工作區新增。")}</p>
                    </Show>
                    <div class="batch-list">{move || ws.connections.get().into_iter().map(choice).collect_view()}</div>
                </section>
                <div class="batch-work">
                    <section class="panel" data-tour="batch-action">
                        <h2>{t("要做的事")}</h2>
                        <div class="quick">
                            <label class="inline">
                                <input type="radio" name="batch-action" prop:checked=move || !query.get() on:change=move |_| query.set(false) />
                                {t("測試連線")}
                            </label>
                            <label class="inline">
                                <input type="radio" name="batch-action" prop:checked=move || query.get() on:change=move |_| query.set(true) />
                                {t("執行唯讀查詢")}
                            </label>
                        </div>
                        <Show when=move || query.get()>
                            <label>
                                "SQL"
                                <textarea
                                    class="mono"
                                    rows="5"
                                    spellcheck="false"
                                    placeholder="select count(*) from pg_stat_activity"
                                    bind:value=sql
                                ></textarea>
                                <small>{t("一次一個語句，在唯讀交易中執行；每條連線最多 30 秒、列出前 100 列。")}</small>
                            </label>
                            <label>
                                {t("資料庫（選填）")}
                                <input type="text" maxlength="63" spellcheck="false" placeholder=t("留空就用每條連線預設的資料庫") bind:value=database />
                            </label>
                        </Show>
                        <ErrorBox error=error />
                        <div class="quick">
                            <button class="btn primary" disabled=blocked on:click=run>
                                {move || tf("對 {0} 條連線執行", &[&chosen.with(Vec::len)])}
                            </button>
                            <Show when=move || running.get()>
                                <button class="btn" on:click=move |_| stop()>
                                    {t("停止")}
                                </button>
                            </Show>
                        </div>
                    </section>
                    <section data-tour="batch-results" aria-live="polite">
                        <Show when=move || progress.with(|list| !list.is_empty())>
                            <p class="muted">{summary}</p>
                        </Show>
                        <For each=move || progress.get() key=|item| (item.id, item.line.is_some()) let:item>
                            {
                                let item = StoredValue::new(item);
                                move || result_card(item.get_value(), running.get())
                            }
                        </For>
                    </section>
                </div>
            </div>
        </section>
    }
}
