//! SQL 分頁側欄：查詢歷史與常用語句

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, HistoryItem, Items, Snippet, SnippetInput};

use super::Ws;
use crate::{api, ui::{ErrorBox, copy_text}};

/// 讀回常用語句清單
pub fn load_snippets(target: RwSignal<Vec<Snippet>>) {
    spawn_local(async move {
        if let Ok(found) = api::get::<Items<Snippet>>("/api/snippets").await {
            target.set(found.items);
        }
    });
}

/// 摘要：空白壓成一格，最多 80 字
fn first_line(sql: &str) -> String {
    let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(80).collect::<String>())
    } else {
        line.to_owned()
    }
}

#[component]
fn HistoryList(#[prop(into)] on_pick: Callback<String>) -> impl IntoView {
    let items = RwSignal::new(Vec::<HistoryItem>::new());
    let query = RwSignal::new(String::new());
    let load = move || {
        let q = query.get_untracked();
        spawn_local(async move {
            let url = format!("/api/history?limit=200&q={}", api::enc(&q));
            if let Ok(found) = api::get::<Items<HistoryItem>>(&url).await {
                items.set(found.items);
            }
        });
    };
    load();
    let clear = move |_| {
        spawn_local(async move {
            if api::delete::<serde_json::Value>("/api/history").await.is_ok() {
                items.set(Vec::new());
            }
        });
    };

    view! {
        <div class="side-tools">
            <input
                placeholder=t("搜尋歷史")
                aria-label=t("搜尋歷史")
                prop:value=move || query.get()
                on:input=move |e| {
                    query.set(event_target_value(&e));
                    load();
                }
            />
            <button class="btn tiny ghost" title=t("清除全部歷史") on:click=clear>
                {t("清除")}
            </button>
        </div>
        <ul class="side-list">
            {move || {
                if items.with(Vec::is_empty) {
                    return view! { <li class="muted small">{t("沒有紀錄")}</li> }.into_any();
                }
                items
                    .get()
                    .into_iter()
                    .map(|item| {
                        let sql = item.sql.clone();
                        view! {
                            <li>
                                <button class="side-item" title=item.sql.clone() on:click=move |_| on_pick.run(sql.clone())>
                                    <span class="mono">{first_line(&item.sql)}</span>
                                    <span class="muted small">
                                        {if item.ok { "✓" } else { "✕" }}
                                        " "
                                        {tf("{0} · {1} · {2} 毫秒", &[&item.executed_at.replace('T', " ").trim_end_matches('Z'), &item.database, &item.elapsed_ms])}
                                    </span>
                                </button>
                            </li>
                        }
                    })
                    .collect_view()
                    .into_any()
            }}
        </ul>
    }
}

#[component]
fn SnippetList(
    snippets: RwSignal<Vec<Snippet>>,
    #[prop(into)] on_pick: Callback<String>,
    #[prop(into)] current: Callback<(), String>,
) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let shortcut = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let save = move |_| {
        let input = SnippetInput {
            name: name.get_untracked(),
            sql: current.run(()),
            shortcut: Some(shortcut.get_untracked()).filter(|s| !s.is_empty()),
        };
        error.set(None);
        spawn_local(async move {
            match api::post::<_, Snippet>("/api/snippets", &input).await {
                Ok(_) => {
                    name.set(String::new());
                    shortcut.set(String::new());
                    load_snippets(snippets);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let remove = move |id: i64| {
        spawn_local(async move {
            if api::delete::<serde_json::Value>(&format!("/api/snippets/{id}")).await.is_ok() {
                load_snippets(snippets);
            }
        });
    };

    view! {
        <div class="side-form">
            <input
                placeholder=t("名稱")
                aria-label=t("常用語句名稱")
                prop:value=move || name.get()
                on:input=move |e| name.set(event_target_value(&e))
            />
            <select aria-label=t("快捷鍵") prop:value=move || shortcut.get() on:change=move |e| shortcut.set(event_target_value(&e))>
                <option value="">{t("不綁快捷鍵")}</option>
                {(1..=9).map(|n| view! { <option value=format!("Alt+{n}")>{format!("Alt+{n}")}</option> }).collect_view()}
            </select>
            <button class="btn tiny" title=t("把編輯器目前的內容存成常用語句") on:click=save>
                {t("存目前內容")}
            </button>
        </div>
        <ErrorBox error=error />
        <ul class="side-list">
            {move || {
                if snippets.with(Vec::is_empty) {
                    return view! { <li class="muted small">{t("還沒有常用語句")}</li> }.into_any();
                }
                snippets
                    .get()
                    .into_iter()
                    .map(|snippet| {
                        let (sql, id) = (snippet.sql.clone(), snippet.id);
                        view! {
                            <li class="side-row">
                                <button class="side-item" title=snippet.sql.clone() on:click=move |_| on_pick.run(sql.clone())>
                                    <span>
                                        {snippet.name.clone()}
                                        {snippet.shortcut.clone().map(|s| view! { <span class="tag">{s}</span> })}
                                    </span>
                                    <span class="muted small mono">{first_line(&snippet.sql)}</span>
                                </button>
                                <button class="btn tiny ghost" title=t("刪除這個常用語句") on:click=move |_| remove(id)>
                                    {t("刪除")}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()
                    .into_any()
            }}
        </ul>
    }
}

/// 草稿區：所有 SQL 分頁共用一份文字，重新整理後還在，登出就清掉
#[component]
fn Scratch(#[prop(into)] on_pick: Callback<String>, #[prop(into)] picked: Callback<(), String>) -> impl IntoView {
    let text = expect_context::<Ws>().scratch;
    let add = move |_| {
        let picked = picked.run(());
        if picked.trim().is_empty() {
            return;
        }
        text.update(|text| {
            if !text.trim().is_empty() {
                let kept = text.trim_end().len();
                text.truncate(kept);
                text.push_str("\n\n");
            }
            text.push_str(picked.trim());
            text.push('\n');
        });
    };
    view! {
        <div class="side-tools">
            <button class="btn small" title=t("沒有選取時，加入游標所在語句") on:click=add>
                {t("加入選取的 SQL")}
            </button>
            <button
                class="btn small ghost"
                disabled=move || text.with(|text| text.trim().is_empty())
                on:click=move |_| on_pick.run(text.get_untracked())
            >
                {t("插入編輯器")}
            </button>
            <button
                class="btn small ghost"
                disabled=move || text.with(|text| text.trim().is_empty())
                on:click=move |_| copy_text(&text.get_untracked())
            >
                {t("複製")}
            </button>
        </div>
        <textarea
            class="mono scratch"
            spellcheck="false"
            aria-label=t("草稿區")
            placeholder=t("暫時放 SQL 或筆記。所有 SQL 分頁共用，登出後清掉。")
            prop:value=move || text.get()
            on:input=move |e| text.set(event_target_value(&e))
        ></textarea>
    }
}

/// 側欄：panel 為 history、snippets 或 scratch
#[component]
pub fn Library(
    panel: RwSignal<Option<&'static str>>,
    snippets: RwSignal<Vec<Snippet>>,
    #[prop(into)] on_pick: Callback<String>,
    #[prop(into)] current: Callback<(), String>,
    #[prop(into)] picked: Callback<(), String>,
) -> impl IntoView {
    view! {
        <aside class="sql-side" aria-label=t("查詢歷史、常用語句與草稿")>
            <div class="side-head">
                <button class="nav-btn" class:active=move || panel.get() == Some("history") on:click=move |_| panel.set(Some("history"))>
                    {t("歷史")}
                </button>
                <button class="nav-btn" class:active=move || panel.get() == Some("snippets") on:click=move |_| panel.set(Some("snippets"))>
                    {t("常用")}
                </button>
                <button class="nav-btn" class:active=move || panel.get() == Some("scratch") on:click=move |_| panel.set(Some("scratch"))>
                    {t("草稿")}
                </button>
                <span class="spacer"></span>
                <button class="icon-btn" title=t("關閉側欄") on:click=move |_| panel.set(None)>
                    <crate::icons::Icon name="close" />
                </button>
            </div>
            <Show when=move || panel.get() != Some("scratch")>
                <p class="muted small">{t("點一下插入到游標處")}</p>
            </Show>
            {move || match panel.get() {
                Some("scratch") => view! { <Scratch on_pick picked /> }.into_any(),
                Some("snippets") => view! { <SnippetList snippets on_pick current /> }.into_any(),
                _ => view! { <HistoryList on_pick /> }.into_any(),
            }}
        </aside>
    }
}
