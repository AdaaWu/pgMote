//! 終端機頁：在瀏覽器裡操作真正的 psql

use std::collections::HashMap;

use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, Items, LinkInfo, TerminalInfo, TerminalInput, TerminalList, TerminalOpen, TerminalOutput};
use wasm_bindgen::JsCast;

use crate::{
    api,
    guide::{PageGuide, TERMINAL},
};

/// 輸出區保留的字元數
const KEEP_CHARS: usize = 400_000;
/// 每個分頁保留的輸入紀錄筆數
const KEEP_HISTORY: usize = 200;

/// 說明手冊裡可點的常用指令：填進輸入框的文字與說明
const COMMANDS: &[(&str, &str)] = &[
    ("\\l", "列出資料庫"),
    ("\\dt", "列出資料表"),
    ("\\d ", "看一個資料表的欄位與索引，後面接資料表名稱"),
    ("\\x", "切換直式顯示"),
    ("\\timing", "顯示執行時間"),
    ("\\?", "所有反斜線指令的說明"),
    ("\\q", "結束 psql"),
];

/// 錯誤的真正原因：422 的原因在 fields，頂層訊息是通用的
fn reason(error: &ApiError) -> String {
    error.fields.first().map(|f| f.message.clone()).unwrap_or_else(|| error.message.clone())
}

fn trim_output(text: &mut String) {
    if text.len() <= KEEP_CHARS {
        return;
    }
    let count = text.chars().count();
    if count > KEEP_CHARS
        && let Some((cut, _)) = text.char_indices().nth(count - KEEP_CHARS)
    {
        text.drain(..cut);
    }
}

#[component]
pub fn TerminalView() -> impl IntoView {
    let info = RwSignal::new(None::<TerminalList>);
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let tabs = RwSignal::new(Vec::<TerminalInfo>::new());
    let active = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let link = RwSignal::new(String::new());
    let database = RwSignal::new(String::new());
    let opening = RwSignal::new(false);
    // 各分頁的輸入紀錄；切換分頁時分頁元件會重建，紀錄放在這裡
    let history = StoredValue::new(HashMap::<String, Vec<String>>::new());
    // 說明手冊點選的指令，交給目前分頁填進輸入框
    let draft = RwSignal::new(None::<String>);

    spawn_local(async move {
        match api::get::<TerminalList>("/api/terminals").await {
            Ok(list) => {
                active.set(list.items.first().map(|t| t.id.clone()));
                tabs.set(list.items.clone());
                info.set(Some(list));
            }
            Err(e) => error.set(Some(reason(&e))),
        }
        if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
            if let Some(first) = list.items.first() {
                link.set(first.id.clone());
                database.set(first.database.clone());
            }
            links.set(list.items);
        }
    });

    let pick_link = move |id: String| {
        if let Some(found) = links.with_untracked(|all| all.iter().find(|l| l.id == id).cloned()) {
            database.set(found.database);
        }
        link.set(id);
    };

    let open = move |_| {
        let id = link.get_untracked();
        if id.is_empty() || opening.get_untracked() {
            return;
        }
        opening.set(true);
        error.set(None);
        let request = TerminalOpen { database: Some(database.get_untracked()).filter(|d| !d.is_empty()) };
        spawn_local(async move {
            match api::post::<_, TerminalInfo>(&format!("/api/links/{}/terminals", api::enc(&id)), &request).await {
                Ok(created) => {
                    active.set(Some(created.id.clone()));
                    tabs.update(|all| all.push(created));
                }
                Err(e) => error.set(Some(reason(&e))),
            }
            opening.set(false);
        });
    };

    let close = move |id: String| {
        spawn_local(async move {
            match api::delete::<Empty>(&format!("/api/terminals/{}", api::enc(&id))).await {
                Ok(_) => {}
                // 已經不存在也當成關閉完成
                Err(e) if e.code == "not_found" => {}
                Err(e) => {
                    error.set(Some(reason(&e)));
                    return;
                }
            }
            history.update_value(|map| {
                map.remove(&id);
            });
            tabs.update(|all| all.retain(|t| t.id != id));
            if active.try_get_untracked().flatten().as_deref() == Some(id.as_str()) {
                active.set(tabs.try_with_untracked(|all| all.first().map(|t| t.id.clone())).flatten());
            }
        });
    };

    let usable = move || info.with(|i| i.as_ref().is_some_and(|i| i.enabled && i.supported && i.psql.is_some()));

    view! {
        <section class="page">
            <header class="page-head">
                <h1>"終端機"</h1>
            </header>
            <p class="muted">"用真正的 psql 操作資料庫；為了安全，會寫檔、執行主機指令、切換連線的指令會被擋下。"</p>
            {move || error.get().map(|text| view! { <p class="notice fail">{text}</p> })}
            {move || {
                // 載入完成後才決定展開：還沒開過終端機時展開
                info.with(Option::is_some)
                    .then(|| {
                        view! {
                            <div data-tour="terminal-guide">
                            <PageGuide guide=&TERMINAL open=tabs.with_untracked(Vec::is_empty)>
                                <h3>"常用指令（點一下填進輸入框）"</h3>
                                <div class="guide-commands">
                                    {COMMANDS
                                        .iter()
                                        .map(|(command, label)| {
                                            view! {
                                                <button
                                                    class="chip pick mono"
                                                    title=*label
                                                    disabled=move || active.with(Option::is_none)
                                                    on:click=move |_| draft.set(Some((*command).to_owned()))
                                                >
                                                    {command.trim_end()}
                                                </button>
                                                <span class="muted">{*label}</span>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <Show when=move || active.with(Option::is_none)>
                                    <p class="muted">"先開啟一個終端機，指令才能填進輸入框。"</p>
                                </Show>
                            </PageGuide>
                            </div>
                        }
                    })
            }}
            {move || {
                info
                    .get()
                    .map(|i| {
                        if !i.enabled {
                            view! {
                                <p class="empty">"終端機預設關閉。在設定檔加入下面兩行，存檔後重啟 pgMote："</p>
                                <pre class="code">"[terminal]\nenabled = true"</pre>
                            }
                                .into_any()
                        } else if !i.supported {
                            view! { <p class="empty">"這個平台不支援終端機。"</p> }.into_any()
                        } else if i.psql.is_none() {
                            view! {
                                <p class="empty">
                                    "找不到 psql：請安裝 PostgreSQL 用戶端工具，或在設定檔 [tools] 設定 bin_dir 指定目錄，改完重啟 pgMote。"
                                </p>
                            }
                                .into_any()
                        } else {
                            ().into_any()
                        }
                    })
            }}
            <Show when=usable>
                <Show when=move || links.with(Vec::is_empty)>
                    <p class="empty">"先在工作區開啟一個連線，才能開終端機。"</p>
                </Show>
                <div class="create-form">
                    <label class="field">
                        <span>"連線"</span>
                        <select prop:value=move || link.get() on:change=move |e| pick_link(event_target_value(&e))>
                            {move || {
                                links
                                    .get()
                                    .into_iter()
                                    .map(|l| view! { <option value=l.id.clone()>{l.name.clone()}</option> })
                                    .collect_view()
                            }}
                        </select>
                    </label>
                    <label class="field">
                        <span>"資料庫"</span>
                        <input
                            class="mono"
                            prop:value=move || database.get()
                            on:input=move |e| database.set(event_target_value(&e))
                        />
                    </label>
                    <div class="actions left">
                        <button
                            class="btn primary"
                            data-tour="terminal-open"
                            disabled=move || opening.get() || link.with(String::is_empty)
                            on:click=open
                        >
                            "開啟"
                        </button>
                    </div>
                </div>
                <div class="result-tabs">
                    <For each=move || tabs.get() key=|t| t.id.clone() let:tab>
                        {
                            let id = tab.id.clone();
                            let pick = tab.id.clone();
                            view! {
                                <button
                                    class="nav-btn"
                                    class:active=move || active.get().as_deref() == Some(id.as_str())
                                    on:click=move |_| active.set(Some(pick.clone()))
                                >
                                    {format!("{} / {}", tab.link_name, tab.database)}
                                </button>
                            }
                        }
                    </For>
                </div>
                {move || {
                    let id = active.get()?;
                    let name = tabs.with(|all| all.iter().find(|t| t.id == id).map(|t| format!("{} / {}", t.link_name, t.database)))?;
                    Some(view! { <TerminalPane id=id name=name history=history draft=draft on_close=close /> })
                }}
            </Show>
        </section>
    }
}

/// 一個終端機分頁；元件存在期間持續長輪詢輸出，離開時停止
#[component]
fn TerminalPane(
    id: String,
    name: String,
    history: StoredValue<HashMap<String, Vec<String>>>,
    draft: RwSignal<Option<String>>,
    #[prop(into)] on_close: Callback<String>,
) -> impl IntoView {
    let output = RwSignal::new(String::new());
    let running = RwSignal::new(true);
    let secret = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let alive = RwSignal::new(true);
    // 上下鍵翻到第幾筆紀錄；None 表示在最新的空白輸入
    let cursor = RwSignal::new(None::<usize>);
    let out_ref = NodeRef::<leptos::html::Pre>::new();
    let input_ref = NodeRef::<leptos::html::Input>::new();
    // 說明手冊點選的指令填進輸入框，不直接送出
    Effect::new(move |_| {
        if let Some(command) = draft.get() {
            draft.set(None);
            if running.get_untracked() && !secret.get_untracked() {
                cursor.set(None);
                text.set(command);
                if let Some(el) = input_ref.get_untracked() {
                    let _ = el.focus();
                }
            }
        }
    });
    on_cleanup(move || alive.set(false));

    let scroll = move || {
        request_animation_frame(move || {
            if let Some(el) = out_ref.try_get_untracked().flatten() {
                el.set_scroll_top(el.scroll_height());
            }
        });
    };

    let poll_id = id.clone();
    spawn_local(async move {
        let mut after = 0u64;
        let mut ended_reads = 0;
        while alive.try_get_untracked() == Some(true) {
            let url = format!("/api/terminals/{}/output?after={after}", api::enc(&poll_id));
            let result = api::get::<TerminalOutput>(&url).await;
            if alive.try_get_untracked() != Some(true) {
                return;
            }
            match result {
                Ok(out) => {
                    after = out.next;
                    if !out.data.is_empty() {
                        output.update(|all| {
                            all.push_str(&out.data);
                            trim_output(all);
                        });
                        scroll();
                    }
                    secret.set(out.secret);
                    running.set(out.running);
                    // psql 結束後多讀一次，補上結束前最後一段輸出
                    if !out.running {
                        ended_reads += 1;
                        if ended_reads >= 2 {
                            return;
                        }
                    }
                }
                Err(e) => {
                    error.set(Some(reason(&e)));
                    running.set(false);
                    return;
                }
            }
        }
    });

    let send_id = id.clone();
    let send = move |body: TerminalInput| {
        let url = format!("/api/terminals/{}/input", api::enc(&send_id));
        spawn_local(async move {
            match api::post::<_, Empty>(&url, &body).await {
                Ok(_) => {
                    let _ = error.try_set(None);
                }
                Err(e) if e.code == "validation_failed" => {
                    // 被擋下的輸入：在輸出區顯示一行原因
                    let _ = output.try_update(|all| {
                        if !all.is_empty() && !all.ends_with('\n') {
                            all.push('\n');
                        }
                        all.push_str(&reason(&e));
                        all.push('\n');
                    });
                    scroll();
                }
                Err(e) => {
                    let _ = error.try_set(Some(reason(&e)));
                }
            }
        });
    };

    let key_id = id.clone();
    let on_keydown = {
        let send = send.clone();
        move |e: ev::KeyboardEvent| match e.key().as_str() {
            "Enter" => {
                e.prevent_default();
                if !running.get_untracked() {
                    return;
                }
                let line = text.get_untracked();
                text.set(String::new());
                cursor.set(None);
                if !secret.get_untracked() && !line.trim().is_empty() {
                    history.update_value(|map| {
                        let list = map.entry(key_id.clone()).or_default();
                        if list.last() != Some(&line) {
                            list.push(line.clone());
                        }
                        if list.len() > KEEP_HISTORY {
                            list.remove(0);
                        }
                    });
                }
                send(TerminalInput { line: Some(line), interrupt: false });
            }
            "ArrowUp" | "ArrowDown" if !secret.get_untracked() => {
                e.prevent_default();
                let list = history.with_value(|map| map.get(&key_id).cloned().unwrap_or_default());
                if list.is_empty() {
                    return;
                }
                let up = e.key() == "ArrowUp";
                let next = match (cursor.get_untracked(), up) {
                    (None, true) => Some(list.len() - 1),
                    (Some(i), true) => Some(i.saturating_sub(1)),
                    (Some(i), false) if i + 1 < list.len() => Some(i + 1),
                    (_, false) => None,
                };
                text.set(next.map(|i| list[i].clone()).unwrap_or_default());
                cursor.set(next);
            }
            "c" if e.ctrl_key() => {
                // 輸入框有選取文字時照常複製
                let selected = e
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                    .is_some_and(|input| input.selection_start().ok().flatten() != input.selection_end().ok().flatten());
                if !selected && running.get_untracked() {
                    e.prevent_default();
                    send(TerminalInput { line: None, interrupt: true });
                }
            }
            _ => {}
        }
    };

    let close_id = id.clone();
    view! {
        <div class="terminal-pane">
            <div class="actions left">
                <span class="muted mono">{name}</span>
                <button class="btn small" on:click=move |_| on_close.run(close_id.clone())>
                    "關閉"
                </button>
            </div>
            {move || error.get().map(|text| view! { <p class="notice fail">{text}</p> })}
            <pre class="code terminal-out" node_ref=out_ref>
                {move || output.get()}
            </pre>
            <Show when=move || !running.get()>
                <p class="notice warn">"psql 已結束，輸出保留到你關閉這個終端機。"</p>
            </Show>
            <input
                node_ref=input_ref
                class="mono terminal-input"
                autocomplete="off"
                spellcheck="false"
                placeholder=move || if running.get() { "輸入後按 Enter；Ctrl+C 中斷查詢" } else { "psql 已結束" }
                type=move || if secret.get() { "password" } else { "text" }
                disabled=move || !running.get()
                prop:value=move || text.get()
                on:input=move |e| {
                    cursor.set(None);
                    text.set(event_target_value(&e));
                }
                on:keydown=on_keydown
            />
        </div>
    }
}
