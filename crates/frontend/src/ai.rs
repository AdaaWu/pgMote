//! AI 功能：設定、寫 SQL 的側欄、執行計畫建議與報告

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    AiExplainRequest, AiFinding, AiReport, AiReportKind, AiReportRequest, AiRunRequest, AiRunResult, AiSettings,
    AiSettingsUpdate, AiSeverity, AiSqlAnswer, AiSqlRequest, ApiError, DatabaseItem, Items, Permission, SchemaItem,
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    api,
    ctx::{can, navigate},
    grid::{CellStyle, Grid},
    i18n::{self, t, tf},
    icons::Icon,
    ui::{ErrorBox, Modal, copy_text},
    workspace::Ws,
};

const MODELS: [&str; 3] = ["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5"];
const MAX_SCHEMAS: usize = 20;
const CONFIG: &str = "[ai]\nenabled = true";

const SENDS: [(&str, &str); 4] = [
    ("寫 SQL", "問題、所選 schema 的資料表與檢視的名稱、欄位、型別、主鍵、外鍵、列舉的值、伺服器版本"),
    ("執行計畫建議", "查詢文字、執行計畫、計畫裡的表的欄位、索引定義、大小與估計列數"),
    ("安全報告", "角色的名稱、屬性與群組、資料庫與 schema 的權限、開放給所有人的物件、列層級安全的狀態、以擁有者身分執行的函式名稱、存取規則、加密與登入紀錄的參數"),
    ("效能報告", "資料表的大小與使用統計、索引的定義與使用次數、總覽列出的問題、記憶體與自動清理的參數"),
];

/// 全站共用的 AI 狀態
#[derive(Clone, Copy)]
pub struct Ai {
    settings: RwSignal<Option<AiSettings>>,
    error: RwSignal<Option<ApiError>>,
    pub dialog: RwSignal<bool>,
}

impl Ai {
    pub fn new() -> Self {
        let ai = Self { settings: RwSignal::new(None), error: RwSignal::new(None), dialog: RwSignal::new(false) };
        if can(Permission::Ai) {
            spawn_local(async move {
                match api::get::<AiSettings>("/api/ai/settings").await {
                    Ok(found) => ai.settings.set(Some(found)),
                    Err(e) => ai.error.set(Some(e)),
                }
            });
        }
        ai
    }

    fn ready(self) -> bool {
        self.settings.with(|s| s.as_ref().is_some_and(|s| s.enabled && s.configured))
    }
}

/// 一個可以中止的請求；畫面關掉時一併中止
#[derive(Clone, Copy)]
struct Asking {
    busy: RwSignal<bool>,
    error: RwSignal<Option<ApiError>>,
    round: StoredValue<u32>,
    abort: StoredValue<Option<web_sys::AbortController>, LocalStorage>,
}

impl Asking {
    fn new() -> Self {
        let asking = Self {
            busy: RwSignal::new(false),
            error: RwSignal::new(None),
            round: StoredValue::new(0),
            abort: StoredValue::new_local(None),
        };
        on_cleanup(move || asking.stop());
        asking
    }

    fn stop(self) {
        let _ = self.round.try_update_value(|round| *round += 1);
        if let Some(Some(controller)) = self.abort.try_update_value(Option::take) {
            controller.abort();
        }
        self.busy.try_set(false);
    }

    fn send<B: Serialize + 'static, T: DeserializeOwned + 'static>(self, url: String, body: B, done: impl FnOnce(T) + 'static) {
        self.stop();
        self.error.set(None);
        self.busy.set(true);
        let controller = web_sys::AbortController::new().ok();
        let signal = controller.as_ref().map(web_sys::AbortController::signal);
        self.abort.set_value(controller);
        let round = self.round.get_value();
        spawn_local(async move {
            let outcome = api::post_until(&url, &body, signal.as_ref()).await;
            // 已經中止或換了新的請求
            if self.round.try_get_value() != Some(round) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Ok(found) => done(found),
                Err(e) => self.error.set(Some(e)),
            }
        });
    }
}

#[component]
fn Waiting(asking: Asking) -> impl IntoView {
    view! {
        <Show when=move || asking.busy.get()>
            <p class="ai-wait" role="status">
                <span class="spinner"></span>
                {t("等待 AI 回答，最長 180 秒")}
                <button class="btn small" on:click=move |_| asking.stop()>{t("取消")}</button>
            </p>
        </Show>
        <ErrorBox error=asking.error />
    }
}

/// 可以用時顯示內容，否則說明還缺什麼
#[component]
fn Ready(children: ChildrenFn) -> impl IntoView {
    let ai = expect_context::<Ai>();
    let children = StoredValue::new(children);
    view! {
        <ErrorBox error=ai.error />
        <Show when=move || ai.settings.with(|s| s.as_ref().is_some_and(|s| !s.enabled))>
            <HowToEnable />
        </Show>
        <Show when=move || ai.settings.with(|s| s.as_ref().is_some_and(|s| s.enabled && !s.configured))>
            <div class="notice info">
                <p>{t("還沒有設定 AI 服務的金鑰。")}</p>
                {if can(Permission::UsersManage) {
                    view! { <button class="btn small primary" on:click=move |_| ai.dialog.set(true)>{t("設定金鑰")}</button> }.into_any()
                } else {
                    view! { <p>{t("請管理員到右上角帳號選單的「AI 設定」填寫。")}</p> }.into_any()
                }}
            </div>
        </Show>
        <Show when=move || ai.ready()>{move || children.with_value(|children| children())}</Show>
    }
}

#[component]
fn HowToEnable() -> impl IntoView {
    view! {
        <div class="notice info">
            <p>{t("AI 功能預設關閉。要使用時，在 pgMote 的設定檔加上下面兩行，再重新啟動：")}</p>
            <pre class="code">{CONFIG}</pre>
        </div>
    }
}

/// 帳號選單裡的 AI 設定；管理員能改，其他人唯讀
#[component]
pub fn AiSettingsDialog() -> impl IntoView {
    let ai = expect_context::<Ai>();
    let close = move || ai.dialog.set(false);
    let editable = can(Permission::UsersManage);
    let model = RwSignal::new(ai.settings.with_untracked(|s| s.as_ref().map(|s| s.model.clone()).unwrap_or_default()));
    let key = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let saved = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let removing = RwSignal::new(false);
    let configured = move || ai.settings.with(|s| s.as_ref().is_some_and(|s| s.configured));
    let enabled = move || ai.settings.with(|s| s.as_ref().is_some_and(|s| s.enabled));
    let save = move |api_key: Option<String>| {
        error.set(None);
        saved.set(false);
        busy.set(true);
        spawn_local(async move {
            let body = AiSettingsUpdate { api_key, model: model.get_untracked() };
            match api::put::<_, AiSettings>("/api/ai/settings", &body).await {
                Ok(found) => {
                    ai.settings.set(Some(found));
                    key.try_set(String::new());
                    saved.try_set(true);
                    removing.try_set(false);
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
            busy.try_set(false);
        });
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        save(Some(key.get_untracked()).filter(|key| !key.trim().is_empty()));
    };
    view! {
        <Modal title=t("AI 設定") on_close=move |_| close()>
            <ErrorBox error=ai.error />
            <Show when=move || !enabled()>
                <HowToEnable />
            </Show>
            <Show when=enabled>
                <form class="ai-settings" on:submit=submit>
                    <p>
                        <span class=move || if configured() { "tag ok" } else { "tag warn" }>
                            {move || if configured() { t("已有金鑰") } else { t("還沒有金鑰") }}
                        </span>
                        " "
                        <span class="muted">
                            {t("服務位址")} " "
                            <span class="mono">{move || ai.settings.with(|s| s.as_ref().map(|s| s.base_url.clone()))}</span>
                        </span>
                    </p>
                    <label class="field">
                        <span>{t("模型")}</span>
                        <input class="mono" list="ai-models" disabled=!editable prop:value=move || model.get() on:input=move |e| model.set(event_target_value(&e)) />
                    </label>
                    <datalist id="ai-models">{MODELS.map(|name| view! { <option value=name></option> })}</datalist>
                    {editable
                        .then(|| {
                            view! {
                                <label class="field">
                                    <span>{t("Anthropic API 金鑰")}</span>
                                    <input
                                        class="mono"
                                        type="password"
                                        autocomplete="off"
                                        placeholder=move || if configured() { t("已儲存，留空就不變") } else { "" }
                                        prop:value=move || key.get()
                                        on:input=move |e| key.set(event_target_value(&e))
                                    />
                                </label>
                                <p class="muted">{t("金鑰加密後存在這台伺服器，存好後畫面不會再顯示。有「使用 AI 功能」權限的人共用這把金鑰，費用算在金鑰的帳戶。")}</p>
                                <ErrorBox error=error />
                                <Show when=move || saved.get()>
                                    <p class="notice ok">{t("✓ 已儲存")}</p>
                                </Show>
                                <div class="actions">
                                    <Show when=configured>
                                        <button
                                            class="btn danger"
                                            type="button"
                                            disabled=move || busy.get()
                                            on:click=move |_| if removing.get_untracked() { save(Some(String::new())) } else { removing.set(true) }
                                        >
                                            {move || if removing.get() { t("再按一次刪除金鑰") } else { t("刪除金鑰") }}
                                        </button>
                                    </Show>
                                    <button class="btn primary" disabled=move || busy.get()>{t("儲存")}</button>
                                </div>
                            }
                        })}
                    {(!editable).then(|| view! { <p class="muted">{t("只有能管理帳號的人可以修改。")}</p> })}
                </form>
            </Show>
            <h3>{t("會送到 AI 服務的內容")}</h3>
            <dl class="ai-sends">
                {SENDS.map(|(name, what)| view! { <dt>{t(name)}</dt><dd>{t(what)}</dd> })}
            </dl>
            <p>{t("資料列、註解、函式本體與密碼都不會送出。查詢文字與執行計畫裡寫到的值會送出，因為它們是查詢的一部分。")}</p>
            <p class="muted">{t("claude-opus-5-6 要求服務端保留請求 30 天。較新的模型因安全分類拒答時，會由服務端自動換一個模型回答。")}</p>
        </Modal>
    }
}

/// SQL 分頁的 AI 側欄狀態；收起側欄後還在
#[derive(Clone, Copy)]
pub struct Chat {
    place: RwSignal<Option<(String, String)>>,
    schemas: RwSignal<Vec<String>>,
    picked: RwSignal<Vec<String>>,
    question: RwSignal<String>,
    answer: RwSignal<Option<AiSqlAnswer>>,
    ran: RwSignal<Option<AiRunResult>>,
    loading: RwSignal<Option<ApiError>>,
    asking: Asking,
    running: Asking,
}

impl Chat {
    pub fn new() -> Self {
        Self {
            place: RwSignal::new(None),
            schemas: RwSignal::new(Vec::new()),
            picked: RwSignal::new(Vec::new()),
            question: RwSignal::new(String::new()),
            answer: RwSignal::new(None),
            ran: RwSignal::new(None),
            loading: RwSignal::new(None),
            asking: Asking::new(),
            running: Asking::new(),
        }
    }

    /// 換了連線或資料庫：重讀 schema，舊的回答不留
    fn open(self, place: (String, String)) {
        if self.place.with_untracked(|now| now.as_ref() == Some(&place)) {
            return;
        }
        self.asking.stop();
        self.running.stop();
        self.answer.set(None);
        self.ran.set(None);
        self.schemas.set(Vec::new());
        self.picked.set(Vec::new());
        self.loading.set(None);
        self.place.set(Some(place.clone()));
        spawn_local(async move {
            let found = api::get::<Items<SchemaItem>>(&format!("{}/schemas", base(&place))).await;
            if self.place.try_get_untracked().flatten().as_ref() != Some(&place) {
                return;
            }
            match found {
                Ok(list) => {
                    let names: Vec<String> = list.items.into_iter().filter(|s| !s.is_system).map(|s| s.name).collect();
                    let first = names.iter().find(|name| *name == "public").or(names.first()).cloned();
                    self.picked.set(first.into_iter().collect());
                    self.schemas.set(names);
                }
                Err(e) => self.loading.set(Some(e)),
            }
        });
    }
}

fn base((link, db): &(String, String)) -> String {
    format!("/api/links/{}/db/{}", api::enc(link), api::enc(db))
}

/// 用一句話產生 SQL；結果只能試跑或放進編輯器
#[component]
pub fn AiPanel(
    chat: Chat,
    #[prop(into)] place: Signal<(String, String)>,
    #[prop(into)] on_pick: Callback<String>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let ai = expect_context::<Ai>();
    Effect::new(move |_| {
        let place = place.get();
        if ai.ready() {
            chat.open(place);
        }
    });
    let blocked = move || chat.asking.busy.get() || chat.question.with(|q| q.trim().is_empty()) || chat.picked.with(Vec::is_empty);
    let ask = move || {
        if blocked() {
            return;
        }
        chat.answer.set(None);
        chat.ran.set(None);
        chat.running.stop();
        chat.running.error.set(None);
        let body = AiSqlRequest {
            question: chat.question.get_untracked(),
            schemas: chat.picked.get_untracked(),
            language: i18n::current().into(),
        };
        chat.asking.send(format!("{}/ai/sql", base(&place.get_untracked())), body, move |found| chat.answer.set(Some(found)));
    };
    let run = move |sql: String| {
        chat.ran.set(None);
        let url = format!("{}/ai/run", base(&place.get_untracked()));
        chat.running.send(url, AiRunRequest { sql }, move |found| chat.ran.set(Some(found)));
    };
    let toggle = move |name: String, on: bool| {
        chat.picked.update(|list| {
            list.retain(|item| *item != name);
            if on {
                list.push(name);
            }
        });
    };
    view! {
        <aside class="sql-side ai-side" aria-label=t("用 AI 寫 SQL") data-tour="ai-panel">
            <div class="side-head">
                <h2>{t("用 AI 寫 SQL")}</h2>
                <button class="icon-btn" title=t("AI 設定與送出的內容") on:click=move |_| ai.dialog.set(true)>
                    <Icon name="settings" />
                </button>
                <button class="icon-btn" title=t("關閉側欄") on:click=move |_| on_close.run(())>
                    <Icon name="close" />
                </button>
            </div>
            <Ready>
                <ErrorBox error=chat.loading />
                <fieldset class="ai-schemas" data-tour="ai-schemas">
                    <legend>{move || tf("參考哪些 schema（已選 {0} 個，最多 {1} 個）", &[&chat.picked.with(Vec::len), &MAX_SCHEMAS])}</legend>
                    <For each=move || chat.schemas.get() key=|name| name.clone() let:name>
                        {
                            let (checked, disabled, change) = (name.clone(), name.clone(), name.clone());
                            let picked = move |name: &String| chat.picked.with(|list| list.contains(name));
                            view! {
                                <label class="check">
                                    <input
                                        type="checkbox"
                                        prop:checked=move || picked(&checked)
                                        disabled={move || !picked(&disabled) && chat.picked.with(Vec::len) >= MAX_SCHEMAS}
                                        on:change=move |e| toggle(change.clone(), event_target_checked(&e))
                                    />
                                    {name}
                                </label>
                            }
                        }
                    </For>
                </fieldset>
                <textarea
                    class="ai-question"
                    rows="4"
                    maxlength="4000"
                    data-tour="ai-question"
                    aria-label=t("想查什麼")
                    placeholder=t("想查什麼？例如：每個客戶今年的訂單數，由多到少")
                    prop:value=move || chat.question.get()
                    on:input=move |e| chat.question.set(event_target_value(&e))
                    on:keydown=move |e| {
                        if e.key() == "Enter" && (e.ctrl_key() || e.meta_key()) {
                            e.prevent_default();
                            ask();
                        }
                    }
                ></textarea>
                <div class="side-tools">
                    <button class="btn primary small" title="Ctrl+Enter" disabled=blocked on:click=move |_| ask()>
                        {t("產生 SQL")}
                    </button>
                    <span class="muted">{t("只送出結構，不送資料列")}</span>
                </div>
                <Waiting asking=chat.asking />
                {move || {
                    chat.answer
                        .get()
                        .map(|answer| {
                            view! {
                                <div class="ai-answer">
                                    <p class="ai-text">{answer.explanation}</p>
                                    {(answer.tables_total == 0)
                                        .then(|| view! { <p class="notice warn">{t("所選的 schema 沒有資料表，請多選幾個")}</p> })}
                                    {(answer.tables_sent < answer.tables_total)
                                        .then(|| {
                                            let text = tf("結構太大，只送出 {1} 張表中的 {0} 張；少選幾個 schema 會更準", &[&answer.tables_sent, &answer.tables_total]);
                                            view! { <p class="notice warn">{text}</p> }
                                        })}
                                    {answer
                                        .sql
                                        .map(|sql| {
                                            let (test, insert, copy) = (sql.clone(), sql.clone(), sql.clone());
                                            view! {
                                                <pre class="code">{sql}</pre>
                                                <div class="side-tools">
                                                    <button class="btn small primary" on:click=move |_| on_pick.run(insert.clone())>{t("插入編輯器")}</button>
                                                    <button
                                                        class="btn small"
                                                        title=t("在唯讀交易中執行，最多 1000 列、30 秒")
                                                        disabled=move || chat.running.busy.get()
                                                        on:click=move |_| run(test.clone())
                                                    >
                                                        {t("唯讀試跑")}
                                                    </button>
                                                    <button class="btn small ghost" on:click=move |_| copy_text(&copy)>{t("複製")}</button>
                                                </div>
                                            }
                                        })}
                                </div>
                            }
                        })
                }}
                <Show when=move || chat.running.busy.get()>
                    <p class="ai-wait" role="status">
                        <span class="spinner"></span>
                        {t("試跑中…")}
                        <button class="btn small" on:click=move |_| chat.running.stop()>{t("取消")}</button>
                    </p>
                </Show>
                <ErrorBox error=chat.running.error />
                {move || chat.ran.get().map(|found| view! { <RunView found /> })}
            </Ready>
        </aside>
    }
}

#[component]
fn RunView(found: AiRunResult) -> impl IntoView {
    let count = found.rows.len();
    let status = if found.truncated {
        tf("只列出前 {0} 列 · {1} 毫秒", &[&count, &found.elapsed_ms])
    } else {
        tf("{0} 列 · {1} 毫秒", &[&count, &found.elapsed_ms])
    };
    let rows = StoredValue::new(found.rows);
    let value = move |(r, c): (usize, usize)| rows.with_value(|rows| rows[r].get(c).cloned().flatten());
    view! {
        <p class="muted">{status}</p>
        <div class="ai-grid">
            <Grid
                rows=count
                columns=found.columns
                raw=move |at: (usize, usize)| value(at).unwrap_or_default()
                cell=move |at: (usize, usize)| value(at).map_or_else(|| ("NULL".to_owned(), CellStyle::Null), |text| (text, CellStyle::Plain))
            />
        </div>
    }
}

/// 一份報告與它的請求
#[derive(Clone, Copy)]
pub struct Report {
    found: RwSignal<Option<AiReport>>,
    asking: Asking,
}

impl Report {
    pub fn new() -> Self {
        Self { found: RwSignal::new(None), asking: Asking::new() }
    }

    pub fn clear(self) {
        self.asking.stop();
        self.asking.error.set(None);
        self.found.set(None);
    }

    fn send(self, url: String, body: impl Serialize + 'static) {
        self.clear();
        self.asking.send(url, body, move |found| self.found.set(Some(found)));
    }
}

/// 摘要與逐項建議；語句只能開到新的 SQL 分頁
#[component]
fn ReportView(report: Report, place: StoredValue<(String, String)>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let finding = move |item: AiFinding| {
        let (class, label) = match item.severity {
            AiSeverity::High => ("tag fail", t("嚴重")),
            AiSeverity::Medium => ("tag warn", t("中等")),
            AiSeverity::Low => ("tag", t("輕微")),
        };
        view! {
            <li>
                <h3>
                    <span class=class>{label}</span>
                    " "
                    {item.title}
                </h3>
                <p class="ai-text">{item.detail}</p>
                {item
                    .sql
                    .map(|sql| {
                        let (open, copy) = (sql.clone(), sql.clone());
                        view! {
                            <pre class="code">{sql}</pre>
                            <div class="side-tools">
                                <button
                                    class="btn small"
                                    title=t("放進新的 SQL 分頁，不會執行")
                                    on:click=move |_| {
                                        let (link, db) = place.get_value();
                                        ws.open_sql_with(&link, db, open.clone());
                                        navigate("/");
                                    }
                                >
                                    {t("開到 SQL 分頁")}
                                </button>
                                <button class="btn small ghost" on:click=move |_| copy_text(&copy)>{t("複製")}</button>
                            </div>
                        }
                    })}
            </li>
        }
    };
    view! {
        <Waiting asking=report.asking />
        {move || {
            report
                .found
                .get()
                .map(|found| {
                    let none = found.findings.is_empty();
                    view! {
                        <div class="ai-report">
                            <p class="ai-text">{found.summary}</p>
                            {none.then(|| view! { <p class="notice ok">{t("沒有需要處理的項目")}</p> })}
                            <ol class="ai-findings">{found.findings.into_iter().map(finding).collect_view()}</ol>
                            <p class="muted">{t("內容由 AI 產生，執行前請先確認。")}</p>
                        </div>
                    }
                })
        }}
    }
}

/// 執行計畫的來源與它的建議
#[derive(Clone)]
pub struct PlanSource {
    pub link_id: String,
    pub database: String,
    pub sql: String,
    pub advice: Report,
}

#[component]
pub fn PlanAdvice(source: PlanSource, plan: String) -> impl IntoView {
    let report = source.advice;
    let place = StoredValue::new((source.link_id, source.database));
    let request = StoredValue::new(AiExplainRequest { sql: source.sql, plan, language: i18n::current().into() });
    let ask = move |_| report.send(format!("{}/ai/explain", base(&place.get_value())), request.get_value());
    view! {
        <div class="ai-page">
            <Ready>
                <div class="side-tools">
                    <button class="btn primary small" disabled=move || report.asking.busy.get() on:click=ask>{t("請 AI 看這份計畫")}</button>
                    <span class="muted">{t("會送出查詢文字、執行計畫，以及用到的表的欄位與索引")}</span>
                </div>
                <ReportView report place />
            </Ready>
        </div>
    }
}

/// 伺服器頁的 AI 報告
#[component]
pub fn ReportPanel(link_id: String) -> impl IntoView {
    let place = StoredValue::new((link_id.clone(), String::new()));
    let databases = RwSignal::new(Vec::<String>::new());
    let db = RwSignal::new(String::new());
    let kind = RwSignal::new(AiReportKind::Security);
    let error = RwSignal::new(None::<ApiError>);
    let report = Report::new();
    spawn_local(async move {
        match api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&link_id))).await {
            Ok(list) => {
                let names: Vec<String> = list.items.into_iter().filter(|db| db.can_connect).map(|db| db.name).collect();
                db.try_set(names.iter().find(|name| *name != "postgres").or(names.first()).cloned().unwrap_or_default());
                databases.try_set(names);
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        }
    });
    let ask = move |_| {
        place.update_value(|place| place.1 = db.get_untracked());
        let body = AiReportRequest { kind: kind.get_untracked(), language: i18n::current().into() };
        report.send(format!("{}/ai/report", base(&place.get_value())), body);
    };
    let choice = move |value: AiReportKind, label: &'static str| {
        view! {
            <label class="check">
                <input type="radio" name="ai-report" prop:checked=move || kind.get() == value on:change=move |_| kind.set(value) />
                {label}
            </label>
        }
    };
    view! {
        <div class="ai-page" data-tour="srv-ai">
            <Ready>
                <ErrorBox error=error />
                <div class="ai-pick">
                    <label class="field">
                        <span>{t("資料庫")}</span>
                        <select prop:value=move || db.get() on:change=move |e| db.set(event_target_value(&e))>
                            {move || databases.get().into_iter().map(|name| view! { <option value=name.clone() selected=db.get_untracked() == name>{name.clone()}</option> }).collect_view()}
                        </select>
                    </label>
                    {choice(AiReportKind::Security, t("安全"))}
                    {choice(AiReportKind::Performance, t("效能"))}
                    <button class="btn primary" disabled=move || report.asking.busy.get() || db.with(String::is_empty) on:click=ask>{t("產生報告")}</button>
                </div>
                <p class="muted">
                    {t("會送出：")}
                    {move || t(SENDS[if kind.get() == AiReportKind::Security { 2 } else { 3 }].1)}
                </p>
                <ReportView report place />
            </Ready>
        </div>
    }
}
