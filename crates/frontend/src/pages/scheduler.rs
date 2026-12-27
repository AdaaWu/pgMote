//! 排程工作：pgAgent 與 pg_timetable 的清單、編輯與執行紀錄

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    AgentException, AgentJob, AgentJobItem, AgentOnError, AgentRun, AgentSchedule, AgentStep, AgentStepKind, AgentTimes,
    ApiError, DatabaseItem, Empty, Items, Permission, PgAgentInfo, SchedulerStatus, TimetableChain, TimetableCreate,
    TimetableInfo, TimetableKind, TimetableRun,
};

use crate::{
    api,
    ctx::can,
    edb::{check_input, filled, text_area, text_input},
    i18n::{t, tf},
    pages::dbms_scheduler::status_tag,
    ui::{ErrorBox, Modal, local_time},
    workspace::Ws,
};

const WEEKDAYS: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];
/// 用來代表當月最後一天的數字
const LAST_DAY: u8 = 32;

/// 正在看的連線與資料庫
#[derive(Clone, Copy)]
struct Place {
    link_id: StoredValue<String>,
    db: RwSignal<String>,
    databases: RwSignal<Vec<String>>,
    error: RwSignal<Option<ApiError>>,
    notice: RwSignal<Option<String>>,
    /// 變動時重新讀清單
    version: RwSignal<u32>,
}

impl Place {
    fn url(&self, path: &str) -> String {
        format!("/api/links/{}/db/{}/{path}", api::enc(&self.link_id.get_value()), api::enc(&self.db.get_untracked()))
    }

    fn done(&self, message: String) {
        self.error.set(None);
        self.notice.set(Some(message));
        self.version.update(|v| *v += 1);
    }

    /// 送出後重新讀清單，結果寫在頁面上方
    fn run(self, request: impl Future<Output = Result<Empty, ApiError>> + 'static, message: String) {
        spawn_local(async move {
            match request.await {
                Ok(_) => self.done(message),
                Err(e) => {
                    self.notice.set(None);
                    self.error.set(Some(e));
                }
            }
        });
    }
}

fn when(value: Option<&str>) -> String {
    value.map_or_else(|| "—".to_owned(), local_time)
}

fn took(ms: Option<i64>) -> String {
    ms.map_or_else(|| "—".to_owned(), |ms| tf("{0} 秒", &[&format!("{:.1}", ms as f64 / 1000.0)]))
}

fn joined(values: &[u8], show: impl Fn(u8) -> String) -> String {
    values.iter().map(|n| show(*n)).collect::<Vec<_>>().join(t("、"))
}

/// 固定間隔時回傳間隔，例如 0、15、30、45 是 15
fn every(values: &[u8], size: u8) -> Option<u8> {
    let step = values.get(1)? - values.first()?;
    let even = values.first() == Some(&0) && values.windows(2).all(|pair| pair[1] - pair[0] == step);
    (even && size.is_multiple_of(step) && values.len() == usize::from(size / step)).then_some(step)
}

/// 把勾選的時間寫成一句話
fn describe(times: &AgentTimes) -> String {
    let AgentTimes { minutes, hours, weekdays, monthdays, months } = times;
    let two = |n: u8| format!("{n:02}");
    let clock = if minutes.is_empty() {
        t("每分鐘").to_owned()
    } else if let Some(step) = every(minutes, 60) {
        tf("每 {0} 分鐘", &[&step])
    } else {
        tf("第 {0} 分", &[&joined(minutes, two)])
    };
    let time = if hours.is_empty() {
        if minutes.is_empty() || every(minutes, 60).is_some() { clock } else { tf("每小時{0}", &[&clock]) }
    } else if !minutes.is_empty() && hours.len() * minutes.len() <= 6 {
        let all = hours.iter().flat_map(|h| minutes.iter().map(move |m| format!("{h:02}:{m:02}"))).collect::<Vec<_>>();
        all.join(t("、"))
    } else {
        tf("在 {0} 點{1}", &[&joined(hours, two), &clock])
    };
    let mut days = Vec::new();
    if !months.is_empty() {
        days.push(tf("只在 {0} 月", &[&joined(months, |n| n.to_string())]));
    }
    let (last, dates): (Vec<u8>, Vec<u8>) = monthdays.iter().partition(|n| **n == LAST_DAY);
    if !dates.is_empty() {
        days.push(tf("每月 {0} 日", &[&joined(&dates, |n| n.to_string())]));
    }
    if !last.is_empty() {
        days.push(t("每月最後一天").to_owned());
    }
    if !weekdays.is_empty() {
        days.push(joined(weekdays, |n| t(WEEKDAYS[usize::from(n.min(6))]).to_owned()));
    }
    let text = if !days.is_empty() {
        format!("{} {time}", days.join(t("，")))
    } else if hours.is_empty() {
        time
    } else {
        tf("每天 {0}", &[&time])
    };
    // 英文句子的第一個字母大寫
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[component]
pub fn SchedulerPanel(link_id: String) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let place = Place {
        link_id: StoredValue::new(link_id.clone()),
        db: RwSignal::new(String::new()),
        databases: RwSignal::new(Vec::new()),
        error: RwSignal::new(None),
        notice: RwSignal::new(None),
        version: RwSignal::new(0),
    };
    let status = RwSignal::new(None::<SchedulerStatus>);
    let timetable = RwSignal::new(false);

    let load = move || {
        spawn_local(async move {
            let db = place.db.get_untracked();
            let found = api::get::<SchedulerStatus>(&place.url("scheduler")).await;
            if place.db.try_get_untracked() != Some(db) {
                return;
            }
            match found {
                Ok(found) => {
                    timetable.set(found.pgagent.is_none() && found.timetable.is_some());
                    status.set(Some(found));
                }
                Err(e) => place.error.set(Some(e)),
            }
        });
    };
    let choose = move |name: String| {
        place.error.set(None);
        place.notice.set(None);
        status.set(None);
        place.db.set(name);
        load();
    };
    spawn_local(async move {
        let found = api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&link_id))).await;
        let names = match found {
            Ok(found) => {
                let usable = found.items.into_iter().filter(|d| d.can_connect && !d.is_template);
                usable.map(|d| d.name).collect::<Vec<_>>()
            }
            Err(e) => {
                place.error.try_set(Some(e));
                return;
            }
        };
        // 排程器通常裝在 postgres；目前的資料庫沒有就改看那邊
        let mut wanted = ws.preferred_db(&link_id).into_iter().chain(["postgres".to_owned()]).filter(|n| names.contains(n));
        let first = wanted.next().or_else(|| names.first().cloned()).unwrap_or_default();
        let second = wanted.next().filter(|name| *name != first);
        if place.databases.try_set(names).is_some() || first.is_empty() {
            return;
        }
        if let Some(second) = second {
            let url = |db: &str| format!("/api/links/{}/db/{}/scheduler", api::enc(&link_id), api::enc(db));
            let has = |s: Result<SchedulerStatus, ApiError>| s.is_ok_and(|s| s.pgagent.is_some() || s.timetable.is_some());
            if !has(api::get(&url(&first)).await) && has(api::get(&url(&second)).await) {
                choose(second);
                return;
            }
        }
        choose(first);
    });

    view! {
        <div class="scheduler">
            <div class="actions left">
                <label class="field">
                    <span>{t("資料庫")}</span>
                    <select prop:value=move || place.db.get() on:change=move |e| choose(event_target_value(&e))>
                        {move || place.databases.get().into_iter().map(|name| {
                            let selected = name == place.db.get_untracked();
                            view! { <option value=name.clone() selected=selected>{name.clone()}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <button class="btn" on:click=move |_| { load(); place.version.update(|v| *v += 1) }>{t("重新整理")}</button>
            </div>
            <ErrorBox error=place.error />
            {move || place.notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            {move || status.get().map(|found| {
                let both = found.pgagent.is_some() && found.timetable.is_some();
                if found.pgagent.is_none() && found.timetable.is_none() {
                    return view! { <NotInstalled /> }.into_any();
                }
                let SchedulerStatus { pgagent, timetable: chains, time_zone } = found;
                view! {
                    {both.then(|| view! {
                        <div class="segmented">
                            <button type="button" class:active=move || !timetable.get() on:click=move |_| timetable.set(false)>"pgAgent"</button>
                            <button type="button" class:active=move || timetable.get() on:click=move |_| timetable.set(true)>"pg_timetable"</button>
                        </div>
                    })}
                    {move || if timetable.get() {
                        chains.clone().map(|info| view! { <Chains place=place info=info /> }.into_any())
                    } else {
                        let zone = time_zone.clone();
                        pgagent.clone().map(|info| view! { <Jobs place=place info=info time_zone=zone /> }.into_any())
                    }}
                }
                    .into_any()
            })}
        </div>
    }
}

#[component]
fn NotInstalled() -> impl IntoView {
    view! {
        <p class="notice info">{t("這個資料庫沒有排程器。裝好其中一種，就能在這裡管理定時執行的工作。")}</p>
        <ul class="check-list">
            <li>
                <strong>"pgAgent"</strong>
                <div>
                    <p>{t("和 pgAdmin 相同的排程器。在資料庫主機安裝 pgagent 套件，用超級使用者執行下面的語句，再啟動 pgagent 程式。")}</p>
                    <p><code>"CREATE EXTENSION pgagent;"</code></p>
                </div>
            </li>
            <li>
                <strong>"pg_timetable"</strong>
                <div>
                    <p>{t("用 cron 格式排程。啟動 pg_timetable 程式並連到這個資料庫，第一次連線會自動建立需要的資料表。")}</p>
                </div>
            </li>
        </ul>
    }
}

#[derive(Clone)]
enum JobDialog {
    Edit(Option<i32>),
    Runs(i32, String),
    Delete(i32, String),
}

fn manage() -> bool {
    can(Permission::JobsSchedule)
}

#[component]
fn Jobs(place: Place, info: PgAgentInfo, time_zone: String) -> impl IntoView {
    let jobs = RwSignal::new(None::<Vec<AgentJobItem>>);
    let dialog = RwSignal::new(None::<JobDialog>);
    Effect::new(move |_| {
        place.version.track();
        spawn_local(async move {
            match api::get::<Items<AgentJobItem>>(&place.url("agent/jobs")).await {
                Ok(found) => {
                    jobs.try_set(Some(found.items));
                }
                Err(e) => {
                    place.error.try_set(Some(e));
                }
            }
        });
    });
    let agents = info.agents.join(t("、"));
    let classes = StoredValue::new(info.classes);
    let zone = StoredValue::new(time_zone.clone());

    view! {
        {if agents.is_empty() {
            view! { <p class="notice warn">{t("沒有執行中的 pgAgent 程式，工作到了時間也不會執行。請在主機上啟動 pgagent。")}</p> }.into_any()
        } else {
            view! { <p class="notice ok">{tf("pgAgent 執行中：{0}", &[&agents])}</p> }.into_any()
        }}
        <div class="section-head">
            <h2>{t("工作")} <span class="count">{move || jobs.with(|j| j.as_ref().map(Vec::len))}</span></h2>
            <Show when=manage>
                <button class="btn small primary" on:click=move |_| dialog.set(Some(JobDialog::Edit(None)))>{t("建立工作")}</button>
            </Show>
        </div>
        <p class="muted">{tf("排程照伺服器的時區 {0} 執行；下面的執行時間顯示成你電腦的時區。", &[&time_zone])}</p>
        {move || jobs.get().map(|items| if items.is_empty() {
            view! { <p class="empty">{t("還沒有工作。工作由「步驟」和「排程」組成：做什麼，以及什麼時候做。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data" data-table="agent-jobs">
                        <thead><tr>
                            <th>{t("名稱")}</th><th>{t("什麼時候")}</th><th>{t("上次執行")}</th><th>{t("下次執行")}</th><th></th>
                        </tr></thead>
                        <tbody>{items.into_iter().map(|job| job_row(place, dialog, job)).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        })}
        {move || dialog.get().map(|open| {
            let close = Callback::new(move |()| dialog.set(None));
            match open {
                JobDialog::Edit(id) => {
                    view! { <EditJob place=place id=id classes=classes.get_value() time_zone=zone.get_value() on_close=close /> }.into_any()
                }
                JobDialog::Runs(id, name) => view! { <JobRuns place=place id=id name=name on_close=close /> }.into_any(),
                JobDialog::Delete(id, name) => {
                    let url = place.url(&format!("agent/jobs/{id}"));
                    view! { <DeleteDialog place=place url=url name=name on_close=close /> }.into_any()
                }
            }
        })}
    }
}

fn job_row(place: Place, dialog: RwSignal<Option<JobDialog>>, job: AgentJobItem) -> impl IntoView {
    let AgentJobItem { id, name, class, enabled, running, last_run, next_run, last_status, times } = job;
    let names = StoredValue::new(name.clone());
    let toggle = move |_| {
        let url = place.url(&format!("agent/jobs/{id}"));
        let message = if enabled { t("已停用「{0}」。") } else { t("已啟用「{0}」。") };
        place.run(
            async move {
                let mut job = api::get::<AgentJob>(&url).await?;
                job.enabled = !enabled;
                api::put(&url, &job).await
            },
            message.replace("{0}", &names.get_value()),
        );
    };
    let run = move |_| {
        let url = place.url(&format!("agent/jobs/{id}/run"));
        place.run(async move { api::post(&url, &Empty {}).await }, tf("已排進下一輪執行：{0}。結果請看紀錄。", &[&names.get_value()]));
    };
    view! {
        <tr>
            <td class="job-name">
                <strong>{name}</strong>
                <div class="tags">
                    {if enabled { view! { <span class="tag ok">{t("已啟用")}</span> } } else { view! { <span class="tag plain">{t("已停用")}</span> } }}
                    {running.then(|| view! { <span class="tag info">{t("執行中")}</span> })}
                    <span class="muted">{class}</span>
                </div>
            </td>
            <td class="wrap">
                {if times.is_empty() {
                    view! { <span class="muted">{t("沒有啟用中的排程")}</span> }.into_any()
                } else {
                    times.iter().map(|times| view! { <div>{describe(times)}</div> }).collect_view().into_any()
                }}
            </td>
            <td>
                {match last_status {
                    Some(status) => view! { {status_tag(&status)} <div>{when(last_run.as_deref())}</div> }.into_any(),
                    None => t("還沒執行過").into_any(),
                }}
            </td>
            <td>{when(next_run.as_deref())}</td>
            <td class="row-actions">
                <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(JobDialog::Runs(id, names.get_value())))>{t("紀錄")}</button>
                <Show when=manage>
                    <button class="btn tiny ghost" disabled=!enabled title=if enabled { "" } else { t("停用中的工作不會執行，請先啟用") } on:click=run>{t("立即執行")}</button>
                    <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(JobDialog::Edit(Some(id))))>{t("編輯")}</button>
                    <button class="btn tiny ghost" on:click=toggle>{if enabled { t("停用") } else { t("啟用") }}</button>
                    <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(JobDialog::Delete(id, names.get_value())))>{t("刪除")}</button>
                </Show>
            </td>
        </tr>
    }
}

#[component]
fn DeleteDialog(place: Place, url: String, name: String, on_close: Callback<()>) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let names = StoredValue::new((url, name.clone()));
    let submit = move |_| {
        busy.set(true);
        spawn_local(async move {
            let (url, name) = names.get_value();
            match api::delete::<Empty>(&url).await {
                Ok(_) => {
                    place.done(tf("已刪除「{0}」。", &[&name]));
                    on_close.run(());
                }
                Err(e) => {
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    view! {
        <Modal title=tf("刪除工作「{0}」", &[&name]) on_close=on_close>
            <p>{t("步驟、排程與執行紀錄會一起刪除，無法復原。只是暫時不要執行的話，停用就好。")}</p>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" autofocus on:click=move |_| on_close.run(())>{t("取消")}</button>
                <button class="btn danger" disabled=move || busy.get() on:click=submit>{t("刪除工作")}</button>
            </div>
        </Modal>
    }
}

#[component]
fn JobRuns(place: Place, id: i32, name: String, on_close: Callback<()>) -> impl IntoView {
    let runs = RwSignal::new(None::<Vec<AgentRun>>);
    let error = RwSignal::new(None::<ApiError>);
    let load = move || {
        let url = place.url(&format!("agent/jobs/{id}/runs"));
        spawn_local(async move {
            match api::get::<Items<AgentRun>>(&url).await {
                Ok(found) => {
                    runs.try_set(Some(found.items));
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
        });
    };
    load();
    view! {
        <Modal title=tf("執行紀錄：{0}", &[&name]) on_close=on_close>
            <ErrorBox error=error />
            {move || runs.get().map(|list| if list.is_empty() {
                view! { <p class="empty">{t("還沒執行過。")}</p> }.into_any()
            } else {
                view! {
                    <ul class="run-list">{list.into_iter().enumerate().map(|(i, run)| view! {
                        <li>
                            <details open=i == 0>
                                <summary>{status_tag(&run.status)} " " {local_time(&run.start)} " " <span class="muted">{took(run.duration_ms)}</span></summary>
                                {run.steps.is_empty().then(|| view! { <p class="muted">{t("這次沒有步驟的紀錄。")}</p> })}
                                {run.steps.into_iter().map(|step| view! {
                                    <div class="run-step">
                                        <p>
                                            {status_tag(&step.status)} " " <strong>{step.name}</strong> " "
                                            <span class="muted">{took(step.duration_ms)} {step.result.map(|n| tf("，結果代碼 {0}", &[&n]))}</span>
                                        </p>
                                        {step.output.filter(|text| !text.is_empty()).map(|text| view! { <pre class="error-raw">{text}</pre> })}
                                    </div>
                                }).collect_view()}
                            </details>
                        </li>
                    }).collect_view()}</ul>
                }.into_any()
            })}
            <div class="actions">
                <button class="btn" on:click=move |_| load()>{t("重新整理")}</button>
            </div>
        </Modal>
    }
}

/// 一個步驟的表單
#[derive(Clone, Copy)]
struct StepForm {
    key: u32,
    id: Option<i32>,
    name: RwSignal<String>,
    description: RwSignal<String>,
    enabled: RwSignal<bool>,
    batch: RwSignal<bool>,
    code: RwSignal<String>,
    remote: RwSignal<bool>,
    database: RwSignal<String>,
    connection: RwSignal<String>,
    on_error: RwSignal<String>,
}

impl StepForm {
    fn new(key: u32, step: AgentStep) -> Self {
        let on_error = match step.on_error {
            AgentOnError::Fail => "fail",
            AgentOnError::Success => "success",
            AgentOnError::Ignore => "ignore",
        };
        Self {
            key,
            id: step.id,
            name: RwSignal::new(step.name),
            description: RwSignal::new(step.description),
            enabled: RwSignal::new(step.enabled),
            batch: RwSignal::new(step.kind == AgentStepKind::Batch),
            code: RwSignal::new(step.code),
            remote: RwSignal::new(!step.connection.is_empty()),
            database: RwSignal::new(step.database),
            connection: RwSignal::new(step.connection),
            on_error: RwSignal::new(on_error.to_owned()),
        }
    }

    fn read(&self) -> AgentStep {
        let batch = self.batch.get_untracked();
        let remote = self.remote.get_untracked();
        let only = |wanted: bool, value: RwSignal<String>| if wanted { value.get_untracked() } else { String::new() };
        AgentStep {
            id: self.id,
            name: self.name.get_untracked(),
            description: self.description.get_untracked(),
            enabled: self.enabled.get_untracked(),
            kind: if batch { AgentStepKind::Batch } else { AgentStepKind::Sql },
            code: self.code.get_untracked(),
            database: only(!batch && !remote, self.database),
            connection: only(!batch && remote, self.connection),
            on_error: match self.on_error.get_untracked().as_str() {
                "success" => AgentOnError::Success,
                "ignore" => AgentOnError::Ignore,
                _ => AgentOnError::Fail,
            },
        }
    }
}

/// 一個排程的表單
#[derive(Clone, Copy)]
struct ScheduleForm {
    key: u32,
    id: Option<i32>,
    name: RwSignal<String>,
    description: RwSignal<String>,
    enabled: RwSignal<bool>,
    start: RwSignal<String>,
    end: RwSignal<String>,
    times: RwSignal<AgentTimes>,
    exceptions: RwSignal<Vec<(RwSignal<String>, RwSignal<String>)>>,
}

/// 伺服器的 UTC 時間換成輸入欄要的本地時間
fn to_input(utc: &str) -> String {
    local_time(utc).get(..16).map(|text| text.replacen(' ', "T", 1)).unwrap_or_default()
}

fn from_input(local: &str) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(local));
    let iso = date.to_iso_string_checked();
    iso.map(|text| format!("{}Z", text.split('.').next().unwrap_or_default())).unwrap_or_default()
}

trait CheckedIso {
    fn to_iso_string_checked(&self) -> Option<String>;
}

impl CheckedIso for js_sys::Date {
    /// 沒填或格式不對時直接轉換會丟出例外
    fn to_iso_string_checked(&self) -> Option<String> {
        (!self.get_time().is_nan()).then(|| String::from(self.to_iso_string()))
    }
}

impl ScheduleForm {
    fn new(key: u32, schedule: AgentSchedule) -> Self {
        let exceptions = schedule.exceptions.into_iter().map(|e| {
            (RwSignal::new(e.date.unwrap_or_default()), RwSignal::new(e.time.unwrap_or_default()))
        });
        Self {
            key,
            id: schedule.id,
            name: RwSignal::new(schedule.name),
            description: RwSignal::new(schedule.description),
            enabled: RwSignal::new(schedule.enabled),
            start: RwSignal::new(to_input(&schedule.start)),
            end: RwSignal::new(schedule.end.as_deref().map(to_input).unwrap_or_default()),
            times: RwSignal::new(schedule.times),
            exceptions: RwSignal::new(exceptions.collect()),
        }
    }

    fn read(&self) -> AgentSchedule {
        AgentSchedule {
            id: self.id,
            name: self.name.get_untracked(),
            description: self.description.get_untracked(),
            enabled: self.enabled.get_untracked(),
            start: from_input(&self.start.get_untracked()),
            end: filled(self.end).map(|text| from_input(&text)),
            times: self.times.get_untracked(),
            exceptions: self
                .exceptions
                .get_untracked()
                .into_iter()
                .map(|(date, time)| AgentException { date: filled(date), time: filled(time) })
                .collect(),
        }
    }
}

fn now_utc() -> String {
    js_sys::Date::new_0().to_iso_string_checked().map(|text| format!("{}Z", text.split('.').next().unwrap_or_default())).unwrap_or_default()
}

fn new_step(count: usize, database: String) -> AgentStep {
    AgentStep {
        id: None,
        name: format!("{:02}", count + 1),
        description: String::new(),
        enabled: true,
        kind: AgentStepKind::Sql,
        code: String::new(),
        database,
        connection: String::new(),
        on_error: AgentOnError::Fail,
    }
}

fn new_schedule(count: usize) -> AgentSchedule {
    AgentSchedule {
        id: None,
        name: tf("排程 {0}", &[&(count + 1)]),
        description: String::new(),
        enabled: true,
        start: now_utc(),
        end: None,
        times: AgentTimes { minutes: vec![0], hours: vec![2], ..AgentTimes::default() },
        exceptions: Vec::new(),
    }
}

#[component]
fn EditJob(place: Place, id: Option<i32>, classes: Vec<String>, time_zone: String, on_close: Callback<()>) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let loaded = RwSignal::new(None::<AgentJob>);
    match id {
        Some(id) => {
            let url = place.url(&format!("agent/jobs/{id}"));
            spawn_local(async move {
                match api::get::<AgentJob>(&url).await {
                    Ok(job) => {
                        loaded.try_set(Some(job));
                    }
                    Err(e) => {
                        error.try_set(Some(e));
                    }
                }
            });
        }
        None => loaded.set(Some(AgentJob {
            name: String::new(),
            class: classes.first().cloned().unwrap_or_default(),
            description: String::new(),
            host: String::new(),
            enabled: true,
            steps: vec![new_step(0, place.db.get_untracked())],
            schedules: vec![new_schedule(0)],
        })),
    }
    let info = StoredValue::new((classes, time_zone));
    view! {
        <Modal title=if id.is_some() { t("編輯工作") } else { t("建立工作") } on_close=on_close>
            {move || match loaded.get() {
                Some(job) => {
                    let (classes, time_zone) = info.get_value();
                    view! { <JobForm place=place id=id job=job classes=classes time_zone=time_zone on_close=on_close /> }.into_any()
                }
                None => view! { <ErrorBox error=error /> }.into_any(),
            }}
        </Modal>
    }
}

#[component]
fn JobForm(
    place: Place,
    id: Option<i32>,
    job: AgentJob,
    classes: Vec<String>,
    time_zone: String,
    on_close: Callback<()>,
) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let (name, description) = (RwSignal::new(job.name), RwSignal::new(job.description));
    let (class, host) = (RwSignal::new(job.class), RwSignal::new(job.host));
    let enabled = RwSignal::new(job.enabled);
    let next = StoredValue::new(0u32);
    let key = move || {
        next.update_value(|n| *n += 1);
        next.get_value()
    };
    let steps = RwSignal::new(job.steps.into_iter().map(|step| StepForm::new(key(), step)).collect::<Vec<_>>());
    let schedules = RwSignal::new(job.schedules.into_iter().map(|s| ScheduleForm::new(key(), s)).collect::<Vec<_>>());
    let has_batch = Memo::new(move |_| steps.with(|list| list.iter().any(|step| step.batch.get())));
    let understood = RwSignal::new(false);

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let job = AgentJob {
            name: name.get_untracked().trim().to_owned(),
            class: class.get_untracked(),
            description: description.get_untracked(),
            host: host.get_untracked().trim().to_owned(),
            enabled: enabled.get_untracked(),
            steps: steps.with_untracked(|list| list.iter().map(StepForm::read).collect()),
            schedules: schedules.with_untracked(|list| list.iter().map(ScheduleForm::read).collect()),
        };
        let url = place.url("agent/jobs");
        spawn_local(async move {
            let result = match id {
                Some(id) => api::put::<_, Empty>(&format!("{url}/{id}"), &job).await.map(|_| ()),
                None => api::post::<_, pgmote_shared::AgentJobCreated>(&url, &job).await.map(|_| ()),
            };
            match result {
                Ok(()) => {
                    place.done(tf("已儲存工作「{0}」。", &[&job.name]));
                    on_close.run(());
                }
                Err(e) => {
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    let selected = class.get_untracked();
    view! {
        <form class="job-form" on:submit=submit>
            <div class="create-form">
                <label class="field">
                    <span>{t("名稱")}</span>
                    <input maxlength="200" autofocus required prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) />
                </label>
                <label class="field">
                    <span>{t("分類")}</span>
                    <select on:change=move |e| class.set(event_target_value(&e))>
                        {classes.into_iter().map(|name| {
                            let on = name == selected;
                            view! { <option value=name.clone() selected=on>{name.clone()}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <label class="field">
                    <span>{t("說明（可不填）")}</span>
                    <input prop:value=move || description.get() on:input=move |e| description.set(event_target_value(&e)) />
                </label>
                {text_input(t("只在這台主機的 pgAgent 執行（可不填）"), host, "")}
                {check_input(t("啟用"), enabled)}
            </div>

            <div class="section-head">
                <h3>{t("步驟")} <span class="count">{move || steps.with(Vec::len)}</span></h3>
                <button type="button" class="btn small" on:click=move |_| {
                    let step = new_step(steps.with_untracked(Vec::len), place.db.get_untracked());
                    let form = StepForm::new(key(), step);
                    steps.update(|list| list.push(form));
                }>{t("新增步驟")}</button>
            </div>
            <p class="muted">{t("pgAgent 依名稱的順序執行步驟，名稱前面放數字比較好排。")}</p>
            <For each=move || steps.get() key=|step| step.key let:step>
                <StepCard place=place step=step on_remove=move |()| steps.update(|list| list.retain(|s| s.key != step.key)) />
            </For>

            <div class="section-head">
                <h3>{t("排程")} <span class="count">{move || schedules.with(Vec::len)}</span></h3>
                <button type="button" class="btn small" on:click=move |_| {
                    let form = ScheduleForm::new(key(), new_schedule(schedules.with_untracked(Vec::len)));
                    schedules.update(|list| list.push(form));
                }>{t("新增排程")}</button>
            </div>
            <p class="muted">{tf("勾選的時間照伺服器的時區 {0} 計算。", &[&time_zone])}</p>
            <For each=move || schedules.get() key=|schedule| schedule.key let:schedule>
                <ScheduleCard schedule=schedule on_remove=move |()| schedules.update(|list| list.retain(|s| s.key != schedule.key)) />
            </For>

            <Show when=move || has_batch.get()>
                <div class="notice warn">
                    <p>{t("主機指令會在執行 pgAgent 的主機上，用 pgAgent 的系統帳號執行，可以讀寫那個帳號碰得到的所有檔案。")}</p>
                    {check_input(t("我確認過指令內容"), understood)}
                </div>
            </Show>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_close.run(())>{t("取消")}</button>
                <button class="btn primary" type="submit" disabled=move || busy.get() || (has_batch.get() && !understood.get())>{t("儲存")}</button>
            </div>
        </form>
    }
}

fn choice(label: &'static str, on: impl Fn() -> bool + Send + Sync + 'static, pick: impl Fn() + 'static) -> impl IntoView {
    let on = Memo::new(move |_| on());
    view! {
        <button type="button" class="chip pick" class:active=move || on.get() aria-pressed=move || on.get().to_string() on:click=move |_| pick()>{label}</button>
    }
}

#[component]
fn StepCard(place: Place, step: StepForm, #[prop(into)] on_remove: Callback<()>) -> impl IntoView {
    let StepForm { name, description, enabled, batch, code, remote, database, connection, on_error, .. } = step;
    view! {
        <fieldset class="part-card">
            <legend>{move || name.get()}</legend>
            <div class="create-form">
                <label class="field">
                    <span>{t("名稱")}</span>
                    <input maxlength="200" required prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) />
                </label>
                <label class="field">
                    <span>{t("說明（可不填）")}</span>
                    <input prop:value=move || description.get() on:input=move |e| description.set(event_target_value(&e)) />
                </label>
                <div class="field wide">
                    <span>{t("執行什麼")}</span>
                    <div class="chips">
                        {choice(t("SQL 語句"), move || !batch.get(), move || batch.set(false))}
                        {choice(t("主機指令"), move || batch.get(), move || batch.set(true))}
                    </div>
                </div>
                <Show when=move || !batch.get()>
                    <div class="field wide">
                        <span>{t("在哪裡執行")}</span>
                        <div class="chips">
                            {choice(t("這台伺服器的資料庫"), move || !remote.get(), move || remote.set(false))}
                            {choice(t("別台（連線字串）"), move || remote.get(), move || remote.set(true))}
                        </div>
                    </div>
                    <Show when=move || remote.get() fallback=move || view! {
                        <label class="field">
                            <span>{t("資料庫")}</span>
                            <select on:change=move |e| database.set(event_target_value(&e))>
                                {
                                    let mut names = place.databases.get_untracked();
                                    let now = database.get_untracked();
                                    if now.is_empty() {
                                        database.set(place.db.get_untracked());
                                    } else if !names.contains(&now) {
                                        names.push(now);
                                    }
                                    let now = database.get_untracked();
                                    names.into_iter().map(|name| {
                                        let on = name == now;
                                        view! { <option value=name.clone() selected=on>{name.clone()}</option> }
                                    }).collect_view()
                                }
                            </select>
                        </label>
                    }>
                        <label class="field wide">
                            <span>{t("連線字串")}</span>
                            <input class="mono" placeholder="host=db2.example.com dbname=app user=job" prop:value=move || connection.get() on:input=move |e| connection.set(event_target_value(&e)) />
                            <small>{t("這裡的內容以明文存在 pgAgent 的資料表。密碼請放在 pgAgent 主機的 ~/.pgpass。")}</small>
                        </label>
                    </Show>
                </Show>
                {move || if batch.get() {
                    text_area(t("指令"), code, t("例如 pg_dump -Fc app -f /backup/app.dump")).into_any()
                } else {
                    text_area(t("SQL"), code, t("例如 REFRESH MATERIALIZED VIEW daily_sales;")).into_any()
                }}
                <label class="field">
                    <span>{t("這個步驟失敗時")}</span>
                    <select on:change=move |e| on_error.set(event_target_value(&e))>
                        {[("fail", t("停下來，整個工作算失敗")), ("success", t("停下來，整個工作算成功")), ("ignore", t("略過，繼續下一步"))]
                            .into_iter()
                            .map(|(value, label)| view! { <option value=value selected=on_error.get_untracked() == value>{label}</option> })
                            .collect_view()}
                    </select>
                </label>
                {check_input(t("啟用"), enabled)}
            </div>
            <button type="button" class="btn small ghost" on:click=move |_| on_remove.run(())>{t("移除這個步驟")}</button>
        </fieldset>
    }
}

type Preset = (&'static str, fn() -> AgentTimes);
const PRESETS: [Preset; 5] = [
    ("每 5 分鐘", || AgentTimes { minutes: (0..60).step_by(5).collect(), ..AgentTimes::default() }),
    ("每小時整點", || AgentTimes { minutes: vec![0], ..AgentTimes::default() }),
    ("每天凌晨 2 點", || AgentTimes { minutes: vec![0], hours: vec![2], ..AgentTimes::default() }),
    ("每週一凌晨 2 點", || AgentTimes { minutes: vec![0], hours: vec![2], weekdays: vec![1], ..AgentTimes::default() }),
    ("每月 1 日凌晨 2 點", || AgentTimes { minutes: vec![0], hours: vec![2], monthdays: vec![1], ..AgentTimes::default() }),
];

type Pick = fn(&mut AgentTimes) -> &mut Vec<u8>;

/// 一種時間單位的勾選格；一個都沒選就是不限
fn time_grid(
    label: &'static str,
    times: RwSignal<AgentTimes>,
    pick: Pick,
    range: std::ops::RangeInclusive<u8>,
    show: fn(u8) -> String,
    class: &'static str,
) -> impl IntoView {
    let chosen = Memo::new(move |_| pick(&mut times.get()).clone());
    let toggle = move |n: u8| {
        times.update(|times| {
            let list = pick(times);
            match list.binary_search(&n) {
                Ok(at) => {
                    list.remove(at);
                }
                Err(at) => list.insert(at, n),
            }
        })
    };
    view! {
        <div class="time-row" role="group" aria-label=label>
            <div class="time-label">
                <span>{label}</span>
                {move || if chosen.with(Vec::is_empty) {
                    view! { <span class="muted">{t("不限")}</span> }.into_any()
                } else {
                    view! { <button type="button" class="link-btn" on:click=move |_| times.update(|times| pick(times).clear())>{t("清除")}</button> }.into_any()
                }}
            </div>
            <div class=format!("time-grid {class}")>
                {range.map(|n| {
                    let on = Memo::new(move |_| chosen.with(|list| list.contains(&n)));
                    view! {
                        <button type="button" class:on=move || on.get() aria-pressed=move || on.get().to_string() on:click=move |_| toggle(n)>{show(n)}</button>
                    }
                }).collect_view()}
            </div>
        </div>
    }
}

fn date_input(label: &'static str, kind: &'static str, value: RwSignal<String>, required: bool) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input type=kind required=required prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
        </label>
    }
}

#[component]
fn ScheduleCard(schedule: ScheduleForm, #[prop(into)] on_remove: Callback<()>) -> impl IntoView {
    let ScheduleForm { name, description, enabled, start, end, times, exceptions, .. } = schedule;
    view! {
        <fieldset class="part-card">
            <legend>{move || name.get()}</legend>
            <p class="notice info">{move || describe(&times.get())}</p>
            <div class="chips">
                {PRESETS.iter().map(|(label, make)| {
                    let make = *make;
                    choice(t(label), move || times.get() == make(), move || times.set(make()))
                }).collect_view()}
            </div>
            {time_grid(t("分"), times, |t| &mut t.minutes, 0..=59, |n| format!("{n:02}"), "minutes")}
            {time_grid(t("時"), times, |t| &mut t.hours, 0..=23, |n| format!("{n:02}"), "hours")}
            {time_grid(t("星期"), times, |t| &mut t.weekdays, 0..=6, |n| t(WEEKDAYS[usize::from(n)]).to_owned(), "weekdays")}
            {time_grid(t("日"), times, |t| &mut t.monthdays, 1..=LAST_DAY, |n| if n == LAST_DAY { t("最後一天").to_owned() } else { n.to_string() }, "monthdays")}
            {time_grid(t("月"), times, |t| &mut t.months, 1..=12, |n| n.to_string(), "months")}
            <div class="create-form">
                <label class="field">
                    <span>{t("名稱")}</span>
                    <input maxlength="200" required prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) />
                </label>
                <label class="field">
                    <span>{t("說明（可不填）")}</span>
                    <input prop:value=move || description.get() on:input=move |e| description.set(event_target_value(&e)) />
                </label>
                {date_input(t("從什麼時候開始（你電腦的時區）"), "datetime-local", start, true)}
                {date_input(t("到什麼時候結束（可不填）"), "datetime-local", end, false)}
                {check_input(t("啟用"), enabled)}
            </div>
            <div class="exceptions">
                <p>{t("例外：這些日期或時間不執行。只填日期是整天不執行，只填時間是每天那個時間不執行。")}</p>
                {move || exceptions.get().into_iter().enumerate().map(|(i, (date, time))| view! {
                    <div class="exception">
                        <input type="date" aria-label=t("例外日期") prop:value=move || date.get() on:input=move |e| date.set(event_target_value(&e)) />
                        <input type="time" aria-label=t("例外時間") prop:value=move || time.get() on:input=move |e| time.set(event_target_value(&e)) />
                        <button type="button" class="link-btn" on:click=move |_| exceptions.update(|list| { list.remove(i); })>{t("移除")}</button>
                    </div>
                }).collect_view()}
                <button type="button" class="link-btn" on:click=move |_| exceptions.update(|list| list.push((RwSignal::new(String::new()), RwSignal::new(String::new()))))>{t("新增例外")}</button>
            </div>
            <button type="button" class="btn small ghost" on:click=move |_| on_remove.run(())>{t("移除這個排程")}</button>
        </fieldset>
    }
}

#[derive(Clone)]
enum ChainDialog {
    New,
    Runs(i64, String),
    Delete(i64, String),
}

#[component]
fn Chains(place: Place, info: TimetableInfo) -> impl IntoView {
    let chains = RwSignal::new(None::<Vec<TimetableChain>>);
    let dialog = RwSignal::new(None::<ChainDialog>);
    Effect::new(move |_| {
        place.version.track();
        spawn_local(async move {
            match api::get::<Items<TimetableChain>>(&place.url("timetable/chains")).await {
                Ok(found) => {
                    chains.try_set(Some(found.items));
                }
                Err(e) => {
                    place.error.try_set(Some(e));
                }
            }
        });
    });
    let workers = StoredValue::new(info.workers.clone());
    view! {
        {if info.workers.is_empty() {
            view! { <p class="notice warn">{t("沒有連線中的 pg_timetable 程式，工作到了時間也不會執行。")}</p> }.into_any()
        } else {
            view! { <p class="notice ok">{tf("pg_timetable 執行中：{0}", &[&info.workers.join(t("、"))])}</p> }.into_any()
        }}
        <div class="section-head">
            <h2>{t("工作")} <span class="count">{move || chains.with(|c| c.as_ref().map(Vec::len))}</span></h2>
            <Show when=manage>
                <button class="btn small primary" on:click=move |_| dialog.set(Some(ChainDialog::New))>{t("建立工作")}</button>
            </Show>
        </div>
        {move || chains.get().map(|items| if items.is_empty() {
            view! { <p class="empty">{t("還沒有工作。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data" data-table="chains">
                        <thead><tr>
                            <th>{t("名稱")}</th><th>{t("什麼時候")}</th><th>{t("執行什麼")}</th><th>{t("上次執行")}</th><th></th>
                        </tr></thead>
                        <tbody>{items.into_iter().map(|chain| chain_row(place, dialog, chain)).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        })}
        {move || dialog.get().map(|open| {
            let close = Callback::new(move |()| dialog.set(None));
            match open {
                ChainDialog::New => view! { <NewChain place=place workers=workers.get_value() on_close=close /> }.into_any(),
                ChainDialog::Runs(id, name) => view! { <ChainRuns place=place id=id name=name on_close=close /> }.into_any(),
                ChainDialog::Delete(id, name) => {
                    let url = place.url(&format!("timetable/chains/{id}"));
                    view! { <DeleteDialog place=place url=url name=name on_close=close /> }.into_any()
                }
            }
        })}
    }
}

fn chain_row(place: Place, dialog: RwSignal<Option<ChainDialog>>, chain: TimetableChain) -> impl IntoView {
    let TimetableChain { id, name, schedule, live, running, last_run, last_code, tasks, client_name, .. } = chain;
    let names = StoredValue::new(name.clone());
    let interval = schedule.as_ref().is_some_and(|text| text.starts_with("@every") || text.starts_with("@after"));
    let paused = move || {
        let name = names.get_value();
        if interval { tf("已停用「{0}」。固定間隔的工作最慢一分鐘後停下。", &[&name]) } else { tf("已停用「{0}」。", &[&name]) }
    };
    let control = move |action: &'static str, message: String| {
        let url = place.url(&format!("timetable/chains/{id}/{action}"));
        place.run(async move { api::post(&url, &Empty {}).await }, message);
    };
    view! {
        <tr>
            <td class="job-name">
                <strong>{name}</strong>
                <div class="tags">
                    {if live { view! { <span class="tag ok">{t("已啟用")}</span> } } else { view! { <span class="tag plain">{t("已停用")}</span> } }}
                    {running.then(|| view! { <span class="tag info">{t("執行中")}</span> })}
                    {client_name.map(|name| view! { <span class="muted">{tf("只給 {0}", &[&name])}</span> })}
                </div>
            </td>
            <td class="mono">{schedule.unwrap_or_else(|| "* * * * *".to_owned())}</td>
            <td>
                {tasks.into_iter().map(|task| view! {
                    <div class="chain-task">
                        <span class="tag plain">{task.kind}</span> " " <code class="clip">{task.command}</code>
                        {task.parameters.map(|text| view! { " " <code class="muted clip">{text}</code> })}
                        {(!task.live).then(|| view! { <span class="tag plain">{t("已停用")}</span> })}
                        {task.remote.then(|| view! { <span class="tag plain">{t("別台資料庫")}</span> })}
                    </div>
                }).collect_view()}
            </td>
            <td>
                {match last_code {
                    Some(code) => view! { {code_tag(code)} <div>{when(last_run.as_deref())}</div> }.into_any(),
                    None => t("還沒執行過").into_any(),
                }}
            </td>
            <td class="row-actions">
                <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(ChainDialog::Runs(id, names.get_value())))>{t("紀錄")}</button>
                <Show when=manage>
                    <button class="btn tiny ghost" on:click=move |_| control("run", tf("已通知 pg_timetable 執行：{0}。結果請看紀錄。", &[&names.get_value()]))>{t("立即執行")}</button>
                    {if live {
                        view! { <button class="btn tiny ghost" on:click=move |_| control("pause", paused())>{t("停用")}</button> }.into_any()
                    } else {
                        view! { <button class="btn tiny ghost" on:click=move |_| control("resume", tf("已啟用「{0}」。", &[&names.get_value()]))>{t("啟用")}</button> }.into_any()
                    }}
                    <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(ChainDialog::Delete(id, names.get_value())))>{t("刪除")}</button>
                </Show>
            </td>
        </tr>
    }
}

fn code_tag(code: i32) -> impl IntoView {
    if code == 0 {
        view! { <span class="tag ok">{t("成功")}</span> }.into_any()
    } else {
        view! { <span class="tag fail">{tf("失敗（{0}）", &[&code])}</span> }.into_any()
    }
}

#[component]
fn ChainRuns(place: Place, id: i64, name: String, on_close: Callback<()>) -> impl IntoView {
    let runs = RwSignal::new(None::<Vec<TimetableRun>>);
    let error = RwSignal::new(None::<ApiError>);
    let load = move || {
        let url = place.url(&format!("timetable/chains/{id}/runs"));
        spawn_local(async move {
            match api::get::<Items<TimetableRun>>(&url).await {
                Ok(found) => {
                    runs.try_set(Some(found.items));
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
        });
    };
    load();
    view! {
        <Modal title=tf("執行紀錄：{0}", &[&name]) on_close=on_close>
            <ErrorBox error=error />
            {move || runs.get().map(|list| if list.is_empty() {
                view! { <p class="empty">{t("還沒執行過。")}</p> }.into_any()
            } else {
                view! {
                    <ul class="run-list">{list.into_iter().enumerate().map(|(i, run)| view! {
                        <li>
                            <details open=i == 0>
                                <summary>
                                    {run.code.map(code_tag)} " " {when(run.start.as_deref())} " "
                                    <span class="muted">{took(run.duration_ms)}</span>
                                </summary>
                                {run.command.map(|text| view! { <pre class="error-raw">{text}</pre> })}
                                {run.output.filter(|text| !text.is_empty()).map(|text| view! { <pre class="error-raw">{text}</pre> })}
                            </details>
                        </li>
                    }).collect_view()}</ul>
                }.into_any()
            })}
            <div class="actions">
                <button class="btn" on:click=move |_| load()>{t("重新整理")}</button>
            </div>
        </Modal>
    }
}

const CRONS: [(&str, &str); 5] = [
    ("每 5 分鐘", "*/5 * * * *"),
    ("每小時整點", "0 * * * *"),
    ("每天凌晨 2 點", "0 2 * * *"),
    ("每週一凌晨 2 點", "0 2 * * 1"),
    ("每月 1 日凌晨 2 點", "0 2 1 * *"),
];

#[component]
fn NewChain(place: Place, workers: Vec<String>, on_close: Callback<()>) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let text = |value: &str| RwSignal::new(value.to_owned());
    let (name, schedule, command, arguments) = (text(""), text("0 2 * * *"), text(""), text(""));
    let (client, instances) = (text(""), text("1"));
    let program = RwSignal::new(false);
    let understood = RwSignal::new(false);
    let live = RwSignal::new(true);
    let (once, ignore, alone) = (RwSignal::new(false), RwSignal::new(false), RwSignal::new(false));

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let by_program = program.get_untracked();
        let request = TimetableCreate {
            name: name.get_untracked().trim().to_owned(),
            schedule: schedule.get_untracked().trim().to_owned(),
            kind: if by_program { TimetableKind::Program } else { TimetableKind::Sql },
            command: command.get_untracked(),
            arguments: if by_program { arguments.get_untracked().lines().map(str::to_owned).collect() } else { Vec::new() },
            live: live.get_untracked(),
            client_name: filled(client),
            max_instances: instances.get_untracked().trim().parse().ok(),
            self_destruct: once.get_untracked(),
            ignore_errors: ignore.get_untracked(),
            exclusive: alone.get_untracked(),
        };
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, pgmote_shared::TimetableCreated>(&place.url("timetable/chains"), &request).await {
                Ok(_) => {
                    place.done(tf("已儲存工作「{0}」。", &[&request.name]));
                    on_close.run(());
                }
                Err(e) => {
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    view! {
        <Modal title=t("建立工作") on_close=on_close>
            <form on:submit=submit>
                <div class="create-form">
                    <label class="field wide">
                        <span>{t("名稱")}</span>
                        <input maxlength="200" autofocus required prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) />
                    </label>
                    <div class="field wide">
                        <span>{t("常用頻率")}</span>
                        <div class="chips">
                            {CRONS.iter().map(|(label, cron)| choice(t(label), move || schedule.get() == *cron, move || schedule.set((*cron).to_owned()))).collect_view()}
                        </div>
                    </div>
                    <label class="field wide">
                        <span>{t("排程（cron：分 時 日 月 星期）")}</span>
                        <input class="mono" required prop:value=move || schedule.get() on:input=move |e| schedule.set(event_target_value(&e)) />
                        <small>{t("也可以寫 @every 10 minutes、@after 10 minutes 或 @reboot。")}</small>
                    </label>
                    <div class="field wide">
                        <span>{t("執行什麼")}</span>
                        <div class="chips">
                            {choice(t("SQL 語句"), move || !program.get(), move || program.set(false))}
                            {choice(t("主機程式"), move || program.get(), move || program.set(true))}
                        </div>
                    </div>
                    {move || if program.get() {
                        view! {
                            <label class="field wide">
                                <span>{t("程式路徑")}</span>
                                <input class="mono" required placeholder="/usr/bin/pg_dump" prop:value=move || command.get() on:input=move |e| command.set(event_target_value(&e)) />
                            </label>
                            {text_area(t("參數，每行一個（沒有就留空）"), arguments, "")}
                        }.into_any()
                    } else {
                        text_area(t("SQL"), command, t("例如 REFRESH MATERIALIZED VIEW daily_sales;")).into_any()
                    }}
                    <label class="field">
                        <span>{t("同時最多幾個在跑（空白不限）")}</span>
                        <input type="number" min="1" prop:value=move || instances.get() on:input=move |e| instances.set(event_target_value(&e)) />
                    </label>
                    <label class="field">
                        <span>{t("只給這個 pg_timetable 執行（可不填）")}</span>
                        <input class="mono" list="timetable-workers" prop:value=move || client.get() on:input=move |e| client.set(event_target_value(&e)) />
                        <datalist id="timetable-workers">{workers.into_iter().map(|name| view! { <option value=name></option> }).collect_view()}</datalist>
                    </label>
                    {check_input(t("建立後立即啟用"), live)}
                    {check_input(t("成功一次後自動刪除"), once)}
                    {check_input(t("失敗也當成成功"), ignore)}
                    {check_input(t("執行時暫停其他工作"), alone)}
                </div>
                <Show when=move || program.get()>
                    <div class="notice warn">
                        <p>{t("主機程式會在執行 pg_timetable 的主機上，用它的系統帳號執行，可以讀寫那個帳號碰得到的所有檔案。")}</p>
                        {check_input(t("我確認過指令內容"), understood)}
                    </div>
                </Show>
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>{t("取消")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get() || (program.get() && !understood.get())>{t("建立工作")}</button>
                </div>
            </form>
        </Modal>
    }
}
