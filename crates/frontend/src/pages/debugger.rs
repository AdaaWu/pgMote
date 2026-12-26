//! 除錯器頁：逐步執行 PL/pgSQL 函式，看變數、堆疊與結果

use crate::i18n::{t, tf, server_text};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DebugAction, DebugCommand, DebugInfo, DebugMode, DebugOpen, DebugArg, DebugPhase, DebugState, DebuggerStatus, Empty, Items,
};
use wasm_bindgen::JsCast;

use crate::{
    api,
    ctx::navigate,
    guide::{DEBUGGER, PageGuide},
    ui::Modal,
};

/// 錯誤的真正原因：422 的原因在 fields，頂層訊息是通用的
fn reason(error: &ApiError) -> String {
    error.fields.first().map(|f| f.message.clone()).unwrap_or_else(|| error.message.clone())
}

fn command(action: DebugAction) -> DebugCommand {
    DebugCommand { action, oid: None, line: None, name: None, value: None, frame: None }
}

fn phase_label(phase: DebugPhase) -> &'static str {
    match phase {
        DebugPhase::Waiting => t("等待其他連線呼叫這個函式…"),
        DebugPhase::Paused => t("已停住"),
        DebugPhase::Running => t("執行中…"),
        DebugPhase::Finished => t("已執行完畢"),
        DebugPhase::Failed => t("已停止或出錯"),
    }
}

fn class_label(class: &str) -> &'static str {
    match class {
        "A" => t("參數"),
        "L" => t("區域"),
        "P" => t("套件"),
        _ => t("其他"),
    }
}

/// 進行中的除錯階段，放在登入後的外框；工作區開始除錯後切到除錯器頁
#[derive(Clone, Copy)]
pub struct Debugs {
    sessions: RwSignal<Vec<DebugInfo>>,
    active: RwSignal<Option<String>>,
}

impl Debugs {
    pub fn new() -> Self {
        Self { sessions: RwSignal::new(Vec::new()), active: RwSignal::new(None) }
    }

    fn add(&self, info: DebugInfo) {
        self.active.set(Some(info.id.clone()));
        self.sessions.update(|all| all.push(info));
    }
}

/// 開始除錯的對話框：檢查能不能用、填參數、選模式
#[component]
pub fn DebugStart(link_id: String, db: String, oid: u32, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let debugs = expect_context::<Debugs>();
    let status = RwSignal::new(None::<DebuggerStatus>);
    let error = RwSignal::new(None::<String>);
    let mode = RwSignal::new(DebugMode::Direct);
    let busy = RwSignal::new(false);
    // 每個參數：值、傳 NULL、用預設值
    let values = RwSignal::new(Vec::<(RwSignal<String>, RwSignal<bool>, RwSignal<bool>)>::new());
    let base = format!("/api/links/{}/db/{}", api::enc(&link_id), api::enc(&db));

    let status_url = format!("{base}/debugger/status?oid={oid}");
    spawn_local(async move {
        match api::get::<DebuggerStatus>(&status_url).await {
            Ok(found) => {
                let count = found.function.as_ref().map_or(0, |f| f.params.len());
                values.set((0..count).map(|_| (RwSignal::new(String::new()), RwSignal::new(false), RwSignal::new(false))).collect());
                status.set(Some(found));
            }
            Err(e) => error.set(Some(reason(&e))),
        }
    });

    // 不能除錯的原因；空的就能開始
    let problems = move || {
        status.with(|s| {
            let Some(s) = s else { return Vec::new() };
            let mut list = Vec::new();
            if !s.installed {
                list.push(t("這個資料庫還沒建立除錯擴充套件：請用超級使用者執行 CREATE EXTENSION pldbgapi;").to_owned());
            }
            if !s.preloaded {
                list.push(t("伺服器沒有預載 plugin_debugger：要在 shared_preload_libraries 加上它並重啟資料庫").to_owned());
            }
            if !s.superuser {
                list.push(t("除錯需要超級使用者：請改用超級使用者的連線").to_owned());
            }
            if s.function.as_ref().is_some_and(|f| f.language != "plpgsql") {
                list.push(t("只能除錯 PL/pgSQL 寫的函式或程序").to_owned());
            }
            list
        })
    };

    let start = move |_| {
        if busy.get_untracked() {
            return;
        }
        let picked = mode.get_untracked();
        let mut args = Vec::new();
        if picked == DebugMode::Direct {
            for (value, null, default) in values.get_untracked() {
                // 用預設值的參數與它之後的都省略
                if default.get_untracked() {
                    break;
                }
                args.push(DebugArg { value: (!null.get_untracked()).then(|| value.get_untracked()) });
            }
        }
        busy.set(true);
        error.set(None);
        let url = format!("{base}/debug");
        spawn_local(async move {
            match api::post::<_, DebugInfo>(&url, &DebugOpen { oid, mode: picked, args }).await {
                Ok(info) => {
                    debugs.add(info);
                    let _ = on_close.try_run(());
                    navigate("/debugger");
                }
                Err(e) => error.set(Some(reason(&e))),
            }
            busy.set(false);
        });
    };

    view! {
        <Modal title=t("除錯函式") on_close=move |_| on_close.run(())>
            {move || {
                status
                    .get()
                    .and_then(|s| s.function)
                    .map(|f| view! { <p class="mono">{f.signature}</p> })
            }}
            {move || error.get().map(|text| view! { <p class="notice fail">{text}</p> })}
            {move || {
                let list = problems();
                (!list.is_empty())
                    .then(|| {
                        view! {
                            <div class="notice warn">
                                <p>{t("目前還不能除錯：")}</p>
                                <ul>{list.into_iter().map(|text| view! { <li>{text}</li> }).collect_view()}</ul>
                            </div>
                        }
                    })
            }}
            <div class="actions left debug-modes">
                <label class="check">
                    <input
                        type="radio"
                        name="debug-mode"
                        prop:checked=move || mode.get() == DebugMode::Direct
                        on:change=move |_| mode.set(DebugMode::Direct)
                    />
                    {t("直接模式：由 pgMote 帶參數呼叫")}
                </label>
                <label class="check">
                    <input
                        type="radio"
                        name="debug-mode"
                        prop:checked=move || mode.get() == DebugMode::Indirect
                        on:change=move |_| mode.set(DebugMode::Indirect)
                    />
                    {t("間接模式：等其他連線呼叫")}
                </label>
            </div>
            <Show when=move || mode.get() == DebugMode::Direct>
                {move || {
                    let params = status.with(|s| s.as_ref().and_then(|s| s.function.as_ref()).map(|f| f.params.clone())).unwrap_or_default();
                    if params.is_empty() {
                        return view! { <p class="muted">{t("這個函式沒有參數。")}</p> }.into_any();
                    }
                    let cells = values.get();
                    params
                        .into_iter()
                        .zip(cells)
                        .enumerate()
                        .map(|(index, (param, (value, null, default)))| {
                            let label = if param.name.is_empty() { tf("參數 {0}", &[&(index + 1)]) } else { param.name.clone() };
                            view! {
                                <div class="debug-param">
                                    <label class="field">
                                        <span>{label} " " <span class="muted mono">{param.type_name.clone()}</span></span>
                                        <input
                                            class="mono"
                                            prop:disabled=move || null.get() || default.get()
                                            prop:value=move || value.get()
                                            on:input=move |e| value.set(event_target_value(&e))
                                        />
                                    </label>
                                    <label class="check">
                                        <input type="checkbox" prop:checked=move || null.get() on:change=move |e| null.set(event_target_checked(&e)) />
                                        "NULL"
                                    </label>
                                    {param
                                        .optional
                                        .then(|| {
                                            view! {
                                                <label class="check" title=t("這個參數與後面的參數都用預設值")>
                                                    <input type="checkbox" prop:checked=move || default.get() on:change=move |e| default.set(event_target_checked(&e)) />
                                                    {t("用預設值")}
                                                </label>
                                            }
                                        })}
                                </div>
                            }
                        })
                        .collect_view()
                        .into_any()
                }}
            </Show>
            <Show when=move || mode.get() == DebugMode::Indirect>
                <p class="muted">{t("開始後，任何連線（例如應用程式或 SQL 分頁）呼叫這個函式時就會停住，一次只接一次呼叫。")}</p>
            </Show>
            <div class="actions">
                <button class="btn" on:click=move |_| on_close.run(())>
                    {t("取消")}
                </button>
                <button
                    class="btn primary"
                    prop:disabled=move || busy.get() || status.with(Option::is_none) || !problems().is_empty()
                    on:click=start
                >
                    {t("開始除錯")}
                </button>
            </div>
        </Modal>
    }
}

/// 除錯器頁：每個除錯階段一個子分頁
#[component]
pub fn DebuggerView() -> impl IntoView {
    let debugs = expect_context::<Debugs>();
    let error = RwSignal::new(None::<String>);

    // 重新整理後接回伺服器上還在的階段
    spawn_local(async move {
        match api::get::<Items<DebugInfo>>("/api/debug").await {
            Ok(list) => {
                let Some(known) = debugs.sessions.try_with_untracked(|all| all.iter().map(|s| s.id.clone()).collect::<Vec<_>>()) else { return };
                let missing: Vec<DebugInfo> = list.items.into_iter().filter(|s| !known.contains(&s.id)).collect();
                if !missing.is_empty() {
                    if debugs.active.try_get_untracked().flatten().is_none() {
                        debugs.active.set(missing.first().map(|s| s.id.clone()));
                    }
                    debugs.sessions.update(|all| all.extend(missing));
                }
            }
            Err(e) => error.set(Some(reason(&e))),
        }
    });

    let close = move |id: String| {
        spawn_local(async move {
            match api::delete::<Empty>(&format!("/api/debug/{}", api::enc(&id))).await {
                Ok(_) => {}
                // 已經不存在也當成關閉完成
                Err(e) if e.code == "not_found" => {}
                Err(e) => {
                    error.set(Some(reason(&e)));
                    return;
                }
            }
            debugs.sessions.update(|all| all.retain(|s| s.id != id));
            if debugs.active.try_get_untracked().flatten().as_deref() == Some(id.as_str()) {
                debugs.active.set(debugs.sessions.try_with_untracked(|all| all.first().map(|s| s.id.clone())).flatten());
            }
        });
    };

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("除錯器")}</h1><PageGuide guide=&DEBUGGER /></div>
            </header>
            <p class="muted">{t("逐步執行 PL/pgSQL 函式與程序，看每一行的變數與呼叫堆疊。")}</p>
            {move || error.get().map(|text| view! { <p class="notice fail">{text}</p> })}
            <Show
                when=move || debugs.sessions.with(|all| !all.is_empty())
                fallback=|| {
                    view! {
                        <p class="muted" data-tour="debugger-empty">
                            {t("還沒有除錯階段：到工作區點一個函式或程序，在物件分頁上方按「除錯」。")}
                        </p>
                    }
                }
            >
                <nav class="subtabs" data-tour="debugger-tabs">
                    <For each=move || debugs.sessions.get() key=|s| s.id.clone() let:session>
                        {
                            let id = session.id.clone();
                            let close_id = session.id.clone();
                            view! {
                                <span class="term-tab">
                                    <button
                                        class="nav-btn"
                                        class:active=move || debugs.active.get().as_deref() == Some(id.as_str())
                                        on:click={
                                            let id = session.id.clone();
                                            move |_| debugs.active.set(Some(id.clone()))
                                        }
                                    >
                                        <span class="mono">{session.function.clone()}</span>
                                    </button>
                                    <button class="btn ghost small" title=t("結束並關閉") on:click=move |_| close(close_id.clone())>
                                        {t("關閉")}
                                    </button>
                                </span>
                            }
                        }
                    </For>
                </nav>
                {move || debugs.active.get().map(|id| view! { <DebugPane id=id /> })}
            </Show>
        </section>
    }
}

/// 一個除錯階段：原始碼、按鈕、變數、堆疊、結果
#[component]
fn DebugPane(id: String) -> impl IntoView {
    let state = RwSignal::new(None::<DebugState>);
    let error = RwSignal::new(None::<String>);
    let alive = RwSignal::new(true);
    // 正在修改的變數名稱與輸入中的值
    let editing = RwSignal::new(None::<(String, String)>);
    let source_ref = NodeRef::<leptos::html::Div>::new();
    on_cleanup(move || alive.set(false));
    let id = StoredValue::new(id);

    // 長輪詢：有變化才回傳，結束後停止
    spawn_local(async move {
        let mut after = 0u64;
        while alive.try_get_untracked() == Some(true) {
            let url = format!("/api/debug/{}?after={after}", api::enc(&id.get_value()));
            let result = api::poll::<DebugState>(&url).await;
            if alive.try_get_untracked() != Some(true) {
                return;
            }
            match result {
                Ok(found) => {
                    after = found.version;
                    let ended = matches!(found.status, DebugPhase::Finished | DebugPhase::Failed);
                    state.set(Some(found));
                    if ended {
                        return;
                    }
                }
                Err(e) => {
                    error.set(Some(reason(&e)));
                    return;
                }
            }
        }
    });

    // 目前那一行捲進畫面
    Effect::new(move |_| {
        state.track();
        request_animation_frame(move || {
            if let Some(el) = source_ref.try_get_untracked().flatten().and_then(|root| root.query_selector(".debug-line.current").ok().flatten()) {
                el.scroll_into_view_with_bool(false);
            }
        });
    });

    let send = move |cmd: DebugCommand| {
        error.set(None);
        let url = format!("/api/debug/{}/command", api::enc(&id.get_value()));
        spawn_local(async move {
            if let Err(e) = api::post::<_, Empty>(&url, &cmd).await {
                error.set(Some(reason(&e)));
            }
        });
    };
    let paused = move || state.with(|s| s.as_ref().is_some_and(|s| s.status == DebugPhase::Paused));
    let ended = move || state.with(|s| s.as_ref().is_some_and(|s| matches!(s.status, DebugPhase::Finished | DebugPhase::Failed)));

    let keys = window_event_listener(ev::keydown, move |e: ev::KeyboardEvent| {
        let action = match e.key().as_str() {
            "F10" => DebugAction::StepOver,
            "F11" => DebugAction::StepInto,
            "F5" => DebugAction::Continue,
            _ => return,
        };
        // 瀏覽器的 F5 會重新整理，這頁一律攔下
        e.prevent_default();
        let typing = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()).is_some();
        if paused() && !typing {
            send(command(action));
        }
    });
    on_cleanup(move || keys.remove());

    let toggle = move |line: i32| {
        if let Some(oid) = state.with_untracked(|s| s.as_ref().and_then(|s| s.oid)) {
            send(DebugCommand { oid: Some(oid), line: Some(line), ..command(DebugAction::ToggleBreakpoint) });
        }
    };
    let deposit = move || {
        if let Some((name, value)) = editing.get_untracked() {
            editing.set(None);
            send(DebugCommand { name: Some(name), value: Some(value), ..command(DebugAction::Deposit) });
        }
    };

    view! {
        <div class="debug-pane">
            <div class="debug-toolbar" data-tour="debugger-toolbar">
                <button class="btn small" title="F11" prop:disabled=move || !paused() on:click=move |_| send(command(DebugAction::StepInto))>
                    {t("逐步進入")}
                </button>
                <button class="btn small" title="F10" prop:disabled=move || !paused() on:click=move |_| send(command(DebugAction::StepOver))>
                    {t("逐步跳過")}
                </button>
                <button class="btn small primary" title="F5" prop:disabled=move || !paused() on:click=move |_| send(command(DebugAction::Continue))>
                    {t("繼續")}
                </button>
                <button class="btn small danger" prop:disabled=ended on:click=move |_| send(command(DebugAction::Stop))>
                    {t("停止")}
                </button>
                <span class="muted">{move || state.with(|s| s.as_ref().map(|s| phase_label(s.status)).unwrap_or(t("載入中…")))}</span>
            </div>
            {move || error.get().map(|text| view! { <p class="notice fail">{text}</p> })}
            <div class="debug-main">
                <div class="debug-source mono" data-tour="debugger-source" node_ref=source_ref>
                    {move || {
                        state
                            .with(|s| {
                                let s = s.as_ref()?;
                                let source = s.source.clone()?;
                                let oid = s.oid;
                                let current = s.line;
                                let marks: Vec<i32> = s.breakpoints.iter().filter(|b| Some(b.oid) == oid).map(|b| b.line).collect();
                                Some(
                                    source
                                        .split('\n')
                                        .enumerate()
                                        .map(|(index, text)| {
                                            let line = index as i32 + 1;
                                            view! {
                                                <div class="debug-line" class:current=current == Some(line) class:bp=marks.contains(&line)>
                                                    <button class="debug-gutter" title=t("切換中斷點") on:click=move |_| toggle(line)>
                                                        {line}
                                                    </button>
                                                    <code>{text.to_owned()}</code>
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                        .into_any(),
                                )
                            })
                            .unwrap_or_else(|| view! { <p class="muted">{t("停住後顯示原始碼")}</p> }.into_any())
                    }}
                </div>
                <div class="debug-side">
                    <h3>{t("變數")}</h3>
                    <div class="table-wrap" data-tour="debugger-vars">
                        <table class="data">
                            <thead>
                                <tr>
                                    <th>{t("名稱")}</th>
                                    <th>{t("種類")}</th>
                                    <th>{t("型別")}</th>
                                    <th>{t("值（點兩下修改）")}</th>
                                </tr>
                            </thead>
                            <tbody>
                                {move || {
                                    state
                                        .get()
                                        .map(|s| s.variables)
                                        .unwrap_or_default()
                                        .into_iter()
                                        .map(|v| {
                                            let name = v.name.clone();
                                            let shown = v.value.clone().unwrap_or_else(|| "NULL".into());
                                            let start = v.value.clone().unwrap_or_default();
                                            let edit_name = name.clone();
                                            let is_editing = move || editing.with(|e| e.as_ref().is_some_and(|(n, _)| *n == edit_name));
                                            view! {
                                                <tr>
                                                    <td class="mono">{v.name.clone()}</td>
                                                    <td>{class_label(&v.class)}</td>
                                                    <td class="mono muted">{v.type_name.clone()}</td>
                                                    <td
                                                        class="mono"
                                                        on:dblclick={
                                                            let name = name.clone();
                                                            move |_| {
                                                                if paused() {
                                                                    editing.set(Some((name.clone(), start.clone())));
                                                                }
                                                            }
                                                        }
                                                    >
                                                        <Show when=is_editing.clone() fallback=move || shown.clone()>
                                                            <input
                                                                class="mono"
                                                                autofocus
                                                                prop:value=move || editing.with(|e| e.as_ref().map(|(_, v)| v.clone()).unwrap_or_default())
                                                                on:input=move |e| {
                                                                    let text = event_target_value(&e);
                                                                    editing.update(|current| {
                                                                        if let Some((_, value)) = current {
                                                                            *value = text;
                                                                        }
                                                                    });
                                                                }
                                                                on:keydown=move |e: ev::KeyboardEvent| match e.key().as_str() {
                                                                    "Enter" => deposit(),
                                                                    "Escape" => editing.set(None),
                                                                    _ => {}
                                                                }
                                                            />
                                                        </Show>
                                                    </td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </tbody>
                        </table>
                    </div>
                    <h3>{t("呼叫堆疊")}</h3>
                    <ol class="debug-stack" data-tour="debugger-stack">
                        {move || {
                            let Some(s) = state.get() else { return Vec::new() };
                            s.stack
                                .into_iter()
                                .map(|frame| {
                                    let selected = Some(frame.oid) == s.oid && Some(frame.line) == s.line;
                                    let level = frame.level;
                                    view! {
                                        <li>
                                            <button
                                                class="btn ghost small"
                                                class:active=selected
                                                title=t("切換到這一層，看它的變數與原始碼")
                                                on:click=move |_| send(DebugCommand { frame: Some(level), ..command(DebugAction::SelectFrame) })
                                            >
                                                <span class="mono">{frame.function.clone()}</span>
                                                {tf(" 第 {0} 行", &[&frame.line])}
                                            </button>
                                            <span class="muted small mono">{frame.args.clone()}</span>
                                        </li>
                                    }
                                })
                                .collect::<Vec<_>>()
                        }}
                    </ol>
                </div>
            </div>
            <div class="debug-bottom" data-tour="debugger-result">
                {move || {
                    state
                        .get()
                        .and_then(|s| s.error)
                        .map(|text| view! { <p class="notice warn">{server_text(&text)}</p> })
                }}
                {move || {
                    state
                        .get()
                        .and_then(|s| s.result)
                        .map(|result| {
                            view! {
                                <h3>{t("結果")}</h3>
                                <div class="table-wrap">
                                    <table class="data">
                                        <thead>
                                            <tr>{result.columns.iter().map(|c| view! { <th class="mono">{c.clone()}</th> }).collect_view()}</tr>
                                        </thead>
                                        <tbody>
                                            {result
                                                .rows
                                                .iter()
                                                .map(|row| {
                                                    view! {
                                                        <tr>
                                                            {row
                                                                .iter()
                                                                .map(|cell| view! { <td class="mono">{cell.clone().unwrap_or_else(|| "NULL".into())}</td> })
                                                                .collect_view()}
                                                        </tr>
                                                    }
                                                })
                                                .collect_view()}
                                        </tbody>
                                    </table>
                                </div>
                                {result.truncated.then(|| view! { <p class="muted">{t("只顯示前 1000 列")}</p> })}
                            }
                        })
                }}
                {move || {
                    let notices = state.get().map(|s| s.notices).unwrap_or_default();
                    (!notices.is_empty())
                        .then(|| {
                            view! {
                                <h3>{t("通知")}</h3>
                                <pre class="code">{notices.join("\n")}</pre>
                            }
                        })
                }}
            </div>
        </div>
    }
}
