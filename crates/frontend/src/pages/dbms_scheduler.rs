//! EDB 排程器：安裝檢查、工作、程式與排程清單、執行紀錄；變更只產生語句

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, DbmsAction, DbmsArgument, DbmsJob, DbmsJobSpec, DbmsKind, DbmsList, DbmsProgram, DbmsProgramSpec,
    DbmsRun, DbmsSchedule, DbmsScheduleSpec, DbmsStatus, EdbStatement, Items,
};

use crate::{
    api,
    edb::{Experimental, check_input, filled, text_area, text_input, write_sql},
    i18n::{t, tf},
    ui::{ErrorBox, Modal, local_time},
    workspace::Ws,
};

/// 正在看的連線與資料庫，以及共用的錯誤訊息
#[derive(Clone, Copy)]
struct Place {
    ws: Ws,
    link_id: StoredValue<String>,
    db: RwSignal<String>,
    error: RwSignal<Option<ApiError>>,
}

impl Place {
    fn url(&self, path: &str) -> String {
        format!("/api/links/{}/db/{}/{path}", api::enc(&self.link_id.get_value()), api::enc(&self.db.get_untracked()))
    }

    fn write(&self, statement: EdbStatement, error: RwSignal<Option<ApiError>>) {
        write_sql(self.ws, self.link_id.get_value(), self.db.get_untracked(), statement, error, Callback::new(|()| ()));
    }

    fn control(&self, target: DbmsKind, name: &str, action: DbmsAction) {
        self.write(EdbStatement::Control { target, name: name.to_owned(), action, force: false }, self.error);
    }
}

#[derive(Clone)]
enum Dialog {
    New(DbmsKind),
    Runs(String),
}

pub fn status_tag(status: &str) -> impl IntoView + use<> {
    let (class, text) = match status {
        "r" => ("tag info", t("執行中")),
        "s" => ("tag ok", t("成功")),
        "f" => ("tag fail", t("失敗")),
        "d" => ("tag warn", t("中斷")),
        _ => ("tag plain", t("沒有可執行的步驟")),
    };
    view! { <span class=class>{text}</span> }
}

fn when(value: Option<&str>) -> String {
    value.map_or_else(|| "—".to_owned(), local_time)
}

fn text(value: Option<String>) -> String {
    value.filter(|text| !text.is_empty()).unwrap_or_else(|| "—".to_owned())
}

#[component]
pub fn DbmsSchedulerPanel(link_id: String) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let databases = RwSignal::new(Vec::<String>::new());
    let status = RwSignal::new(None::<DbmsStatus>);
    let list = RwSignal::new(None::<DbmsList>);
    let dialog = RwSignal::new(None::<Dialog>);
    let place = Place { ws, link_id: StoredValue::new(link_id.clone()), db: RwSignal::new(String::new()), error: RwSignal::new(None) };

    spawn_local(async move {
        match api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&link_id))).await {
            Ok(found) => {
                let names: Vec<_> = found.items.into_iter().filter(|d| d.can_connect && !d.is_template).map(|d| d.name).collect();
                let wanted = ws.preferred_db(&link_id).filter(|name| names.contains(name));
                place.db.try_set(wanted.or_else(|| names.first().cloned()).unwrap_or_default());
                databases.try_set(names);
            }
            Err(e) => {
                place.error.try_set(Some(e));
            }
        }
    });
    let load = move || {
        place.error.set(None);
        status.set(None);
        list.set(None);
        if place.db.with_untracked(String::is_empty) {
            return;
        }
        spawn_local(async move {
            match api::get::<DbmsStatus>(&place.url("dbms-scheduler/status")).await {
                Ok(found) => {
                    let ready = found.dbms_scheduler;
                    status.try_set(Some(found));
                    if !ready {
                        return;
                    }
                }
                Err(e) => {
                    place.error.try_set(Some(e));
                    return;
                }
            }
            match api::get::<DbmsList>(&place.url("dbms-scheduler")).await {
                Ok(found) => {
                    list.try_set(Some(found));
                }
                Err(e) => {
                    place.error.try_set(Some(e));
                }
            }
        });
    };
    Effect::new(move |_| {
        place.db.track();
        load();
    });

    view! {
        <div class="edb-panel">
        <Experimental />
        <div class="actions left">
            <label class="field">
                <span>{t("資料庫")}</span>
                <select prop:value=move || place.db.get() on:change=move |e| place.db.set(event_target_value(&e))>
                    {move || databases.get().into_iter().map(|name| {
                        let selected = name == place.db.get_untracked();
                        view! { <option value=name.clone() selected=selected>{name.clone()}</option> }
                    }).collect_view()}
                </select>
            </label>
            <button class="btn" on:click=move |_| load()>{t("重新整理")}</button>
        </div>
        <ErrorBox error=place.error />
        {move || status.get().map(checks)}
        {move || list.get().map(|found| view! {
            {jobs(place, dialog, found.jobs)}
            {programs(place, dialog, found.programs)}
            {schedules(place, dialog, found.schedules)}
        })}
        {move || dialog.get().map(|open| {
            let close = Callback::new(move |()| dialog.set(None));
            match open {
                Dialog::Runs(job) => view! { <Runs place=place job=job on_close=close /> }.into_any(),
                Dialog::New(kind) => {
                    let known = list.get_untracked().unwrap_or(DbmsList { programs: vec![], schedules: vec![], jobs: vec![] });
                    view! { <Create place=place kind=kind known=known on_close=close /> }.into_any()
                }
            }
        })}
        </div>
    }
}

/// 四個條件都符合就不顯示；缺哪個就說怎麼補
fn checks(found: DbmsStatus) -> impl IntoView {
    let items = [
        (found.preloaded, t("伺服器啟動時載入 edb_job_scheduler"), t("把 edb_job_scheduler 加進參數 shared_preload_libraries，再重新啟動伺服器。")),
        (found.database_listed, t("排程器會處理這個資料庫"), t("把這個資料庫加進參數 edb_job_scheduler.database_list，再重新啟動伺服器。")),
        (Some(found.job_scheduler), t("已安裝擴充套件 edb_job_scheduler"), t("用超級使用者執行 CREATE EXTENSION edb_job_scheduler;")),
        (Some(found.dbms_scheduler), t("已安裝擴充套件 dbms_scheduler"), t("用超級使用者執行 CREATE EXTENSION dbms_scheduler;")),
    ];
    let ready = items.iter().all(|(state, ..)| *state == Some(true));
    (!ready).then(|| view! {
        <h2>{t("安裝檢查")}</h2>
        <ul class="check-list">
            {items.into_iter().map(|(state, name, fix)| {
                let (class, label) = match state {
                    Some(true) => ("tag ok", t("符合")),
                    Some(false) => ("tag fail", t("還沒有")),
                    None => ("tag plain", t("無法確認")),
                };
                view! {
                    <li>
                        <span class=class>{label}</span>
                        <div>
                            <strong>{name}</strong>
                            {(state != Some(true)).then(|| view! { <p class="muted">{fix}</p> })}
                        </div>
                    </li>
                }
            }).collect_view()}
        </ul>
    })
}

fn head(title: &'static str, count: usize, button: &'static str, kind: DbmsKind, dialog: RwSignal<Option<Dialog>>) -> impl IntoView {
    view! {
        <div class="section-head">
            <h2>{title} <span class="count">{count}</span></h2>
            <button class="btn small" on:click=move |_| dialog.set(Some(Dialog::New(kind)))>{button}</button>
        </div>
    }
}

fn action_button(place: Place, target: DbmsKind, name: &str, action: DbmsAction, label: &'static str) -> impl IntoView + use<> {
    let name = name.to_owned();
    view! { <button class="btn tiny ghost" on:click=move |_| place.control(target, &name, action)>{label}</button> }
}

fn enabled_tag(enabled: bool) -> impl IntoView {
    if enabled { view! { <span class="tag ok">{t("已啟用")}</span> } } else { view! { <span class="tag plain">{t("已停用")}</span> } }
}

fn toggle(place: Place, target: DbmsKind, name: &str, enabled: bool) -> impl IntoView + use<> {
    let (action, label) = if enabled { (DbmsAction::Disable, t("停用")) } else { (DbmsAction::Enable, t("啟用")) };
    action_button(place, target, name, action, label)
}

fn jobs(place: Place, dialog: RwSignal<Option<Dialog>>, items: Vec<DbmsJob>) -> impl IntoView {
    let empty = items.is_empty();
    view! {
        {head(t("工作"), items.len(), t("建立工作"), DbmsKind::Job, dialog)}
        {if empty {
            view! { <p class="empty">{t("還沒有工作。工作決定「什麼時候執行什麼」，可以直接寫動作與頻率，或引用下面的程式與排程。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data" data-table="jobs">
                        <thead><tr>
                            <th>{t("名稱")}</th><th>{t("執行什麼")}</th><th>{t("什麼時候")}</th>
                            <th>{t("上次執行")}</th><th>{t("下次執行")}</th><th></th>
                        </tr></thead>
                        <tbody>{items.into_iter().map(|job| {
                            let name = job.name.clone();
                            view! {
                                <tr>
                                    <td><span class="mono">{job.name.clone()}</span> " " {enabled_tag(job.enabled)}</td>
                                    <td class="mono clip">{text(job.program.or(job.action))}</td>
                                    <td class="mono clip">{text(job.schedule.or(job.repeat_interval))}</td>
                                    <td>
                                        {match job.last_status.as_deref() {
                                            Some(status) => view! { {status_tag(status)} " " {when(job.last_start.as_deref())} }.into_any(),
                                            None => t("還沒執行過").into_any(),
                                        }}
                                    </td>
                                    <td>{when(job.next_run.as_deref())}</td>
                                    <td class="row-actions">
                                        <button class="btn tiny ghost" on:click=move |_| dialog.set(Some(Dialog::Runs(name.clone())))>{t("紀錄")}</button>
                                        {action_button(place, DbmsKind::Job, &job.name, DbmsAction::Run, t("立即執行"))}
                                        {toggle(place, DbmsKind::Job, &job.name, job.enabled)}
                                        {action_button(place, DbmsKind::Job, &job.name, DbmsAction::Drop, t("刪除"))}
                                    </td>
                                </tr>
                            }
                        }).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        }}
    }
}

fn programs(place: Place, dialog: RwSignal<Option<Dialog>>, items: Vec<DbmsProgram>) -> impl IntoView {
    let empty = items.is_empty();
    view! {
        {head(t("排程程式"), items.len(), t("建立程式"), DbmsKind::Program, dialog)}
        {if empty {
            view! { <p class="muted">{t("還沒有程式。同一段動作要給多個工作用時，先存成程式。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead><tr><th>{t("名稱")}</th><th>{t("狀態")}</th><th>{t("種類")}</th><th>{t("動作")}</th><th>{t("參數數量")}</th><th>{t("註解")}</th><th></th></tr></thead>
                        <tbody>{items.into_iter().map(|p| view! {
                            <tr>
                                <td class="mono">{p.name.clone()}</td>
                                <td>{enabled_tag(p.enabled)}</td>
                                <td class="mono">{text(p.program_type)}</td>
                                <td class="mono clip">{text(p.action)}</td>
                                <td class="num">{text(p.arguments)}</td>
                                <td>{text(p.comments)}</td>
                                <td class="row-actions">
                                    {toggle(place, DbmsKind::Program, &p.name, p.enabled)}
                                    {action_button(place, DbmsKind::Program, &p.name, DbmsAction::Drop, t("刪除"))}
                                </td>
                            </tr>
                        }).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        }}
    }
}

fn schedules(place: Place, dialog: RwSignal<Option<Dialog>>, items: Vec<DbmsSchedule>) -> impl IntoView {
    let empty = items.is_empty();
    view! {
        {head(t("排程"), items.len(), t("建立排程"), DbmsKind::Schedule, dialog)}
        {if empty {
            view! { <p class="muted">{t("還沒有排程。同一個時間表要給多個工作用時，先存成排程。")}</p> }.into_any()
        } else {
            view! {
                <div class="table-wrap">
                    <table class="data">
                        <thead><tr><th>{t("名稱")}</th><th>{t("重複頻率")}</th><th>{t("開始")}</th><th>{t("結束")}</th><th>{t("註解")}</th><th></th></tr></thead>
                        <tbody>{items.into_iter().map(|s| view! {
                            <tr>
                                <td class="mono">{s.name.clone()}</td>
                                <td class="mono clip">{text(s.repeat_interval)}</td>
                                <td>{text(s.start_date)}</td>
                                <td>{text(s.end_date)}</td>
                                <td>{text(s.comments)}</td>
                                <td class="row-actions">{action_button(place, DbmsKind::Schedule, &s.name, DbmsAction::Drop, t("刪除"))}</td>
                            </tr>
                        }).collect_view()}</tbody>
                    </table>
                </div>
            }.into_any()
        }}
    }
}

#[component]
fn Runs(place: Place, job: String, on_close: Callback<()>) -> impl IntoView {
    let runs = RwSignal::new(None::<Vec<DbmsRun>>);
    let error = RwSignal::new(None::<ApiError>);
    let url = place.url(&format!("dbms-scheduler/runs?job={}", api::enc(&job)));
    spawn_local(async move {
        match api::get::<Items<DbmsRun>>(&url).await {
            Ok(found) => {
                runs.try_set(Some(found.items));
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        }
    });
    view! {
        <Modal title=tf("執行紀錄：{0}", &[&job]) on_close=on_close>
            <ErrorBox error=error />
            {move || runs.get().map(|list| if list.is_empty() {
                view! { <p class="empty">{t("還沒執行過。")}</p> }.into_any()
            } else {
                view! {
                    <div class="table-wrap">
                        <table class="data">
                            <thead><tr><th>{t("結果")}</th><th>{t("開始")}</th><th>{t("結束")}</th><th>{t("錯誤訊息")}</th></tr></thead>
                            <tbody>{list.into_iter().map(|run| view! {
                                <tr>
                                    <td>{status_tag(&run.status)}</td>
                                    <td>{when(run.started_at.as_deref())}</td>
                                    <td>{when(run.finished_at.as_deref())}</td>
                                    <td class="mono wrap">{text(run.error)}</td>
                                </tr>
                            }).collect_view()}</tbody>
                        </table>
                    </div>
                }.into_any()
            })}
        </Modal>
    }
}

const REPEATS: [(&str, &str); 4] = [
    ("每小時整點", "FREQ=HOURLY;BYMINUTE=0"),
    ("每天凌晨 2 點", "FREQ=DAILY;BYHOUR=2;BYMINUTE=0"),
    ("每週一凌晨 2 點", "FREQ=WEEKLY;BYDAY=MON;BYHOUR=2;BYMINUTE=0"),
    ("每月 1 日凌晨 2 點", "FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=2;BYMINUTE=0"),
];

fn repeat_input(value: RwSignal<String>) -> impl IntoView {
    view! {
        <div class="field wide">
            <span>{t("常用頻率")}</span>
            <div class="chips">
                {REPEATS.iter().map(|(label, rule)| view! {
                    <button type="button" class="chip pick" class:active=move || value.get() == *rule on:click=move |_| value.set((*rule).into())>{t(label)}</button>
                }).collect_view()}
            </div>
        </div>
        <label class="field wide">
            <span>{t("重複頻率")}</span>
            <input class="mono" placeholder=t("例如 FREQ=DAILY;BYHOUR=2;BYMINUTE=0") prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
        </label>
    }
}

fn pick(label: &'static str, value: RwSignal<String>, options: Vec<(String, String)>) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <select prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                {options.into_iter().map(|(code, text)| view! { <option value=code>{text}</option> }).collect_view()}
            </select>
        </label>
    }
}

/// 每行一個參數：名稱 型別 = 預設值
fn arguments(text: &str) -> Vec<DbmsArgument> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (left, default) = line.split_once('=').map_or((line, None), |(a, b)| (a.trim(), Some(b.trim().to_owned())));
            let (name, type_name) = left.split_once(char::is_whitespace).unwrap_or(("", left));
            DbmsArgument { name: name.to_owned(), type_name: type_name.trim().to_owned(), default_value: default }
        })
        .collect()
}

#[component]
fn Create(place: Place, kind: DbmsKind, known: DbmsList, on_close: Callback<()>) -> impl IntoView {
    let new = || RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let (name, action, args, values, comments) = (new(), new(), new(), new(), new());
    let (repeat, start, end) = (new(), new(), new());
    let first = |names: Vec<String>| RwSignal::new(names.into_iter().next().unwrap_or_default());
    let program = first(known.programs.iter().map(|p| p.name.clone()).collect());
    let schedule = first(known.schedules.iter().map(|s| s.name.clone()).collect());
    let type_code = RwSignal::new("PLSQL_BLOCK".to_owned());
    let enabled = RwSignal::new(true);
    // 引用現成的程式與排程，或直接寫動作與頻率
    let has_both = !known.programs.is_empty() && !known.schedules.is_empty();
    let reuse = RwSignal::new(has_both);
    let procedure = if kind == DbmsKind::Job { "STORED_PROCEDURE" } else { "PROCEDURE" };
    let known = StoredValue::new(known);

    let submit = move |_| {
        let name = name.get_untracked();
        let statement = match kind {
            DbmsKind::Program => EdbStatement::Program(DbmsProgramSpec {
                name,
                program_type: type_code.get_untracked(),
                action: action.get_untracked(),
                arguments: if type_code.get_untracked() == procedure { arguments(&args.get_untracked()) } else { Vec::new() },
                enabled: enabled.get_untracked(),
                comments: filled(comments),
            }),
            DbmsKind::Schedule => EdbStatement::Schedule(DbmsScheduleSpec {
                name,
                repeat_interval: repeat.get_untracked(),
                start_date: filled(start),
                end_date: filled(end),
                comments: filled(comments),
            }),
            DbmsKind::Job => {
                let reuse = reuse.get_untracked();
                let mine = |value: RwSignal<String>, wanted: bool| filled(value).filter(|_| wanted);
                EdbStatement::Job(DbmsJobSpec {
                    name,
                    program: mine(program, reuse),
                    schedule: mine(schedule, reuse),
                    job_type: mine(type_code, !reuse),
                    action: mine(action, !reuse),
                    repeat_interval: mine(repeat, !reuse),
                    values: if reuse { values.get_untracked().lines().map(str::to_owned).collect() } else { Vec::new() },
                    enabled: enabled.get_untracked(),
                    comments: filled(comments),
                })
            }
        };
        place.write(statement, error);
    };

    let what = move || view! {
        {pick(t("種類"), type_code, vec![
            ("PLSQL_BLOCK".to_owned(), t("程式區塊（PL/SQL）").to_owned()),
            (procedure.to_owned(), t("既有的程序").to_owned()),
        ])}
        {move || if type_code.get() == procedure {
            text_input(t("程序名稱"), action, t("例如 hr.close_month")).into_any()
        } else {
            text_area(t("要執行的內容"), action, t("例如 BEGIN hr.close_month(); END;")).into_any()
        }}
    };
    let title = match kind {
        DbmsKind::Program => t("建立程式"),
        DbmsKind::Schedule => t("建立排程"),
        DbmsKind::Job => t("建立工作"),
    };
    view! {
        <Modal title=title on_close=on_close>
            <div class="create-form">
                {text_input(t("名稱"), name, "")}
                {(kind == DbmsKind::Program).then(|| view! {
                    {what()}
                    <Show when=move || type_code.get() == procedure>
                        {text_area(t("參數，每行一個：名稱 型別 = 預設值（沒有就留空）"), args, t("例如 month date = '2026-01-01'"))}
                    </Show>
                })}
                {(kind == DbmsKind::Schedule).then(|| view! {
                    {repeat_input(repeat)}
                    {text_input(t("開始（可不填）"), start, t("例如 2026-01-01 08:00"))}
                    {text_input(t("結束（可不填）"), end, "")}
                })}
                {(kind == DbmsKind::Job).then(|| view! {
                    {has_both.then(|| view! {
                        <div class="field wide">
                            <span>{t("怎麼設定")}</span>
                            <div class="chips">
                                <button type="button" class="chip pick" class:active=move || reuse.get() on:click=move |_| reuse.set(true)>{t("用現成的程式與排程")}</button>
                                <button type="button" class="chip pick" class:active=move || !reuse.get() on:click=move |_| reuse.set(false)>{t("直接寫動作與頻率")}</button>
                            </div>
                        </div>
                    })}
                    <Show when=move || reuse.get() fallback=move || view! { {what()} {repeat_input(repeat)} }>
                        {known.with_value(|k| view! {
                            {pick(t("排程程式"), program, k.programs.iter().map(|p| (p.name.clone(), p.name.clone())).collect())}
                            {pick(t("排程"), schedule, k.schedules.iter().map(|s| (s.name.clone(), s.name.clone())).collect())}
                        })}
                        {text_area(t("傳給程式的參數值，每行一個，照順序（沒有就留空）"), values, "")}
                    </Show>
                })}
                {(kind != DbmsKind::Schedule).then(|| check_input(t("建立後立即啟用"), enabled))}
                <label class="field wide">
                    <span>{t("註解（可不填）")}</span>
                    <input prop:value=move || comments.get() on:input=move |e| comments.set(event_target_value(&e)) />
                </label>
            </div>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| on_close.run(())>{t("取消")}</button>
                <button class="btn primary" on:click=submit>{t("產生語句")}</button>
            </div>
        </Modal>
    }
}
