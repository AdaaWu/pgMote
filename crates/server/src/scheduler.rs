//! 排程工作：pgAgent 與 pg_timetable 的端點；只改排程器自己的資料表

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use pgmote_core::{
    pgagent, timetable,
    tokio_postgres::{Client, Error, error::SqlState},
};
use pgmote_shared::{
    AgentException, AgentJob, AgentJobCreated, AgentJobItem, AgentRun, AgentSchedule, AgentStep, AgentStepKind,
    AgentTimes, Empty, Items, SchedulerStatus, TimetableChain, TimetableCreate, TimetableCreated, TimetableRun,
};
use serde::Deserialize;

use crate::{
    audit,
    auth::{Actor, Owner},
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

const NAME_LIMIT: usize = 200;
const TEXT_LIMIT: usize = 100_000;
const MAX_PARTS: usize = 100;
const LAST_DAY: u8 = 32;

fn pg(error: Error) -> ApiErr {
    if error.code() == Some(&SqlState::QUERY_CANCELED) {
        let message = "排程器 10 秒內沒有算完，沒有儲存任何內容；請檢查排程的時間與例外";
        return ApiErr::new(StatusCode::UNPROCESSABLE_ENTITY, "scheduler_timeout", message);
    }
    let missing = [SqlState::UNDEFINED_TABLE, SqlState::INVALID_SCHEMA_NAME, SqlState::UNDEFINED_FUNCTION];
    if !error.code().is_some_and(|code| missing.contains(code)) {
        return ApiErr::pg(&error);
    }
    let mut found = ApiErr::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "scheduler_missing",
        "這個資料庫沒有裝這個排程器，或版本太舊",
    );
    found.body.server_message = error.as_db_error().map(|e| e.message().to_owned());
    found
}

/// 包在一個交易裡，失敗就全部復原；獨立執行，請求中斷時也會收尾
macro_rules! in_transaction {
    ($client:ident, $work:expr) => {
        tokio::spawn(async move {
            $client.batch_execute("BEGIN; SET LOCAL statement_timeout = '10s'").await.map_err(pg)?;
            let result = $work.await.map_err(pg);
            let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
            $client.batch_execute(end).await.map_err(pg)?;
            result
        })
        .await
        .map_err(ApiErr::internal)?
    };
}

/// 135
pub async fn status(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<SchedulerStatus>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    let sql = "SELECT reset_val FROM pg_catalog.pg_settings WHERE name = 'TimeZone'";
    let time_zone = client.query_one(sql, &[]).await.map_err(pg)?.get(0);
    let (pgagent, timetable) = (pgagent::info(&client).await.map_err(pg)?, timetable::info(&client).await.map_err(pg)?);
    Ok(Json(SchedulerStatus { pgagent, timetable, time_zone }))
}

fn check_text(fields: &mut Fields, key: &str, text: &str, limit: usize, required: bool) {
    let ok = text.chars().count() <= limit && !text.contains('\0') && !(required && text.trim().is_empty());
    let message = if required { "不可空白，也不能太長" } else { "太長，或含有不能用的字元" };
    fields.check(ok, key, message);
}

fn check_step(fields: &mut Fields, key: &str, step: &AgentStep) {
    check_text(fields, &format!("{key}.name"), &step.name, NAME_LIMIT, true);
    check_text(fields, &format!("{key}.description"), &step.description, TEXT_LIMIT, false);
    check_text(fields, &format!("{key}.code"), &step.code, TEXT_LIMIT, true);
    let place = match step.kind {
        AgentStepKind::Batch => step.database.is_empty() && step.connection.is_empty(),
        AgentStepKind::Sql => step.database.is_empty() != step.connection.is_empty(),
    };
    fields.check(place, &format!("{key}.database"), "SQL 步驟要選一個資料庫或填連線字串，主機指令兩個都不填");
    fields.check(step.database.len() <= 63 && !step.database.contains('\0'), &format!("{key}.database"), "資料庫名稱太長");
    check_text(fields, &format!("{key}.connection"), &step.connection, 1000, false);
}

fn timestamp(text: &str) -> bool {
    let shape = |c: char, like: char| if like == '0' { c.is_ascii_digit() } else { c == like };
    text.len() == 20 && text.chars().zip("0000-00-00T00:00:00Z".chars()).all(|(c, like)| shape(c, like))
}

fn check_exception(exception: &AgentException) -> bool {
    let like = |text: &Option<String>, shape: &str| {
        text.as_ref().is_none_or(|text| {
            text.len() == shape.len()
                && text.chars().zip(shape.chars()).all(|(c, s)| if s == '0' { c.is_ascii_digit() } else { c == s })
        })
    };
    (exception.date.is_some() || exception.time.is_some())
        && like(&exception.date, "0000-00-00")
        && like(&exception.time, "00:00")
}

fn check_schedule(fields: &mut Fields, key: &str, schedule: &AgentSchedule) {
    check_text(fields, &format!("{key}.name"), &schedule.name, NAME_LIMIT, true);
    check_text(fields, &format!("{key}.description"), &schedule.description, TEXT_LIMIT, false);
    fields.check(timestamp(&schedule.start), &format!("{key}.start"), "請選開始時間");
    if let Some(end) = &schedule.end {
        let ok = timestamp(end) && *end > schedule.start;
        fields.check(ok, &format!("{key}.end"), "結束時間要晚於開始時間");
    }
    let times = &schedule.times;
    let ranges = [
        (&times.minutes, 0, 59),
        (&times.hours, 0, 23),
        (&times.weekdays, 0, 6),
        (&times.monthdays, 1, 32),
        (&times.months, 1, 12),
    ];
    let ok = ranges.iter().all(|(chosen, low, high)| chosen.iter().all(|n| (low..=high).contains(&n)));
    fields.check(ok, &format!("{key}.times"), "時間超出範圍");
    let ok = schedule.exceptions.len() <= MAX_PARTS && schedule.exceptions.iter().all(check_exception);
    fields.check(ok, &format!("{key}.exceptions"), "例外要填日期或時間");
}

/// pgAgent 算下次執行時間的函式碰到這些排程會出錯或算不完，工作從此停在執行中
fn unrunnable(schedule: &AgentSchedule) -> Option<&'static str> {
    let AgentTimes { minutes, hours, monthdays, months, .. } = &schedule.times;
    if monthdays.contains(&LAST_DAY) && monthdays.len() > 1 {
        return Some("「最後一天」要單獨用一個排程；和其他日子一起選時，pgAgent 不會在最後一天執行");
    }
    let lengths = |month: u8| match month {
        2 => 28..=29,
        4 | 6 | 9 | 11 => 30..=30,
        _ => 31..=31,
    };
    let chosen = |month: &u8| months.is_empty() || months.contains(month);
    let dates = || monthdays.iter().filter(|day| **day != LAST_DAY);
    // 到了月底還沒碰到選的日子，pgAgent 會組出這個月沒有的日期
    let missing = |length: u8| !monthdays.contains(&length) && dates().any(|day| *day > length);
    // 1 月的 29、30 號過了以後，pgAgent 會往 2 月找同一天
    let spills = chosen(&1) && !monthdays.contains(&31) && dates().min().is_some_and(|day| *day > 28);
    if spills || (1..=12).filter(chosen).any(|month| lengths(month).any(missing)) {
        return Some("29 到 31 號會讓 pgAgent 算到沒有這一天的月份而停住；每月月底執行請改選「最後一天」");
    }
    let skipped = |hour: u8, minute: u8| {
        let time = format!("{hour:02}:{minute:02}");
        schedule.exceptions.iter().any(|e| e.date.is_none() && e.time.as_ref() == Some(&time))
    };
    let on = |list: &[u8], n: &u8| list.is_empty() || list.contains(n);
    let runs = (0..24).filter(|h| on(hours, h)).any(|h| (0..60).filter(|m| on(minutes, m)).any(|m| !skipped(h, m)));
    if runs { None } else { Some("例外把每一個執行時間都排除了，這個排程不會執行") }
}

fn check_job(job: &AgentJob) -> ApiResult<()> {
    let mut fields = Fields::default();
    check_text(&mut fields, "name", &job.name, NAME_LIMIT, true);
    check_text(&mut fields, "description", &job.description, TEXT_LIMIT, false);
    check_text(&mut fields, "host", &job.host, NAME_LIMIT, false);
    fields.check(job.steps.len() <= MAX_PARTS && job.schedules.len() <= MAX_PARTS, "steps", "步驟與排程各最多 100 個");
    for (i, step) in job.steps.iter().enumerate() {
        check_step(&mut fields, &format!("steps[{i}]"), step);
    }
    for (i, schedule) in job.schedules.iter().enumerate() {
        check_schedule(&mut fields, &format!("schedules[{i}]"), schedule);
        if job.enabled && schedule.enabled {
            let problem = unrunnable(schedule);
            fields.check(problem.is_none(), &format!("schedules[{i}].times"), problem.unwrap_or_default());
        }
    }
    fields.finish()
}

fn unknown_class() -> ApiErr {
    ApiErr::field("job_class", "沒有這個分類")
}

/// 稽核只記名稱與主機指令的數量，內容可能有密碼
fn summary(job: &AgentJob) -> String {
    match job.steps.iter().filter(|step| step.kind == AgentStepKind::Batch).count() {
        0 => job.name.clone(),
        count => format!("{}（主機指令 {count} 個）", job.name),
    }
}

/// 136
pub async fn jobs(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<Items<AgentJobItem>>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(Items { items: pgagent::list(&client).await.map_err(pg)? }))
}

/// 137
pub async fn job(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, id)): Path<(String, String, i32)>,
) -> ApiResult<Json<AgentJob>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    pgagent::get(&client, id).await.map_err(pg)?.map(Json).ok_or_else(ApiErr::not_found)
}

/// 138
pub async fn create_job(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(job): ApiJson<AgentJob>,
) -> ApiResult<(StatusCode, Json<AgentJobCreated>)> {
    check_job(&job)?;
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let target = summary(&job);
    let result = in_transaction!(client, pgagent::create(&client, &job));
    let ok = matches!(result, Ok(Some(_)));
    audit::record(&state, "schedule.created", ok, who, Some(link.info.name.clone()), Some(target)).await;
    let id = result?.ok_or_else(unknown_class)?;
    Ok((StatusCode::CREATED, Json(AgentJobCreated { id })))
}

/// 139
pub async fn update_job(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, id)): Path<(String, String, i32)>,
    ApiJson(job): ApiJson<AgentJob>,
) -> ApiResult<Json<Empty>> {
    check_job(&job)?;
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let current = pgagent::get(&client, id).await.map_err(pg)?.ok_or_else(ApiErr::not_found)?;
    let known = |mut new: Vec<Option<i32>>, old: Vec<Option<i32>>| {
        new.retain(Option::is_some);
        let count = new.len();
        new.sort_unstable();
        new.dedup();
        new.len() == count && new.iter().all(|id| old.contains(id))
    };
    let ids = |job: &AgentJob| -> (Vec<_>, Vec<_>) {
        (job.steps.iter().map(|s| s.id).collect(), job.schedules.iter().map(|s| s.id).collect())
    };
    let ((steps, schedules), (old_steps, old_schedules)) = (ids(&job), ids(&current));
    if !known(steps, old_steps) || !known(schedules, old_schedules) {
        return Err(ApiErr::conflict("這個工作剛被別人改過，請關掉重新開啟再修改"));
    }
    let target = summary(&job);
    let result = in_transaction!(client, pgagent::update(&client, id, &job));
    let ok = matches!(result, Ok(true));
    audit::record(&state, "schedule.updated", ok, who, Some(link.info.name.clone()), Some(target)).await;
    if result? { Ok(Json(Empty {})) } else { Err(unknown_class()) }
}

/// 140
pub async fn delete_job(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, id)): Path<(String, String, i32)>,
) -> ApiResult<Json<Empty>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let name = pgagent::delete(&client, id).await.map_err(pg)?.ok_or_else(ApiErr::not_found)?;
    audit::record(&state, "schedule.deleted", true, who, Some(link.info.name.clone()), Some(name)).await;
    Ok(Json(Empty {}))
}

/// 141
pub async fn run_job(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, id)): Path<(String, String, i32)>,
    ApiJson(_): ApiJson<Empty>,
) -> ApiResult<Json<Empty>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let (name, enabled) = pgagent::run_now(&client, id).await.map_err(pg)?.ok_or_else(ApiErr::not_found)?;
    if !enabled {
        return Err(ApiErr::conflict("停用中的工作不會執行，請先啟用"));
    }
    audit::record(&state, "schedule.run", true, who, Some(link.info.name.clone()), Some(name)).await;
    Ok(Json(Empty {}))
}

#[derive(Deserialize)]
pub struct LimitQuery {
    limit: Option<i64>,
}

impl LimitQuery {
    fn check(self) -> ApiResult<i64> {
        let limit = self.limit.unwrap_or(50);
        if (1..=200).contains(&limit) { Ok(limit) } else { Err(ApiErr::field("limit", "必須是 1 到 200 的整數")) }
    }
}

/// 142
pub async fn job_runs(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, id)): Path<(String, String, i32)>,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<Items<AgentRun>>> {
    let limit = query.check()?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(Items { items: pgagent::runs(&client, id, limit).await.map_err(pg)? }))
}

/// 143
pub async fn chains(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
) -> ApiResult<Json<Items<TimetableChain>>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(Items { items: timetable::list(&client).await.map_err(pg)? }))
}

async fn cron_problem(client: &Client, schedule: &str) -> ApiResult<Option<String>> {
    match client.query_one("SELECT $1::text::timetable.cron IS NULL", &[&schedule]).await {
        Ok(_) => Ok(None),
        Err(e) => match e.as_db_error().filter(|_| {
            e.code().is_some_and(|code| code.code().starts_with("22") || *code == SqlState::CHECK_VIOLATION)
        }) {
            Some(db) => Ok(Some(db.message().to_owned())),
            None => Err(pg(e)),
        },
    }
}

/// 144
pub async fn create_chain(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(spec): ApiJson<TimetableCreate>,
) -> ApiResult<(StatusCode, Json<TimetableCreated>)> {
    let mut fields = Fields::default();
    check_text(&mut fields, "name", &spec.name, NAME_LIMIT, true);
    check_text(&mut fields, "schedule", &spec.schedule, NAME_LIMIT, true);
    check_text(&mut fields, "command", &spec.command, TEXT_LIMIT, true);
    for argument in &spec.arguments {
        check_text(&mut fields, "arguments", argument, TEXT_LIMIT, false);
    }
    fields.check(spec.arguments.len() <= MAX_PARTS, "arguments", "參數最多 100 個");
    check_text(&mut fields, "client_name", spec.client_name.as_deref().unwrap_or_default(), NAME_LIMIT, false);
    fields.check(spec.max_instances.is_none_or(|n| n > 0), "max_instances", "必須是正整數");
    fields.finish()?;

    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    if let Some(reason) = cron_problem(&client, &spec.schedule).await? {
        let mut error = ApiErr::field("schedule", "pg_timetable 看不懂這個排程");
        error.body.server_message = Some(reason);
        return Err(error);
    }
    let result = timetable::create(&client, &spec).await.map_err(pg);
    audit::record(&state, "schedule.created", result.is_ok(), who, Some(link.info.name.clone()), Some(spec.name)).await;
    Ok((StatusCode::CREATED, Json(TimetableCreated { id: result? })))
}

/// 144
pub async fn delete_chain(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, id)): Path<(String, String, i64)>,
) -> ApiResult<Json<Empty>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let name = timetable::delete(&client, id).await.map_err(pg)?.ok_or_else(ApiErr::not_found)?;
    audit::record(&state, "schedule.deleted", true, who, Some(link.info.name.clone()), Some(name)).await;
    Ok(Json(Empty {}))
}

/// 144：pause、resume、run
pub async fn control_chain(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db, id, action)): Path<(String, String, i64, String)>,
    ApiJson(_): ApiJson<Empty>,
) -> ApiResult<Json<Empty>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let (event, name) = match action.as_str() {
        "pause" | "resume" => {
            let name = timetable::set_live(&client, id, action == "resume").await.map_err(pg)?;
            ("schedule.updated", name.ok_or_else(ApiErr::not_found)?)
        }
        "run" => {
            let (name, worker) = timetable::worker(&client, id).await.map_err(pg)?.ok_or_else(ApiErr::not_found)?;
            let worker = worker.ok_or_else(|| ApiErr::conflict("沒有連線中的 pg_timetable 可以執行這個工作"))?;
            timetable::start(&client, id, &worker).await.map_err(pg)?;
            ("schedule.run", name)
        }
        _ => return Err(ApiErr::not_found()),
    };
    audit::record(&state, event, true, who, Some(link.info.name.clone()), Some(name)).await;
    Ok(Json(Empty {}))
}

/// 144
pub async fn chain_runs(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db, id)): Path<(String, String, i64)>,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<Items<TimetableRun>>> {
    let limit = query.check()?;
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(Items { items: timetable::runs(&client, id, limit).await.map_err(pg)? }))
}
