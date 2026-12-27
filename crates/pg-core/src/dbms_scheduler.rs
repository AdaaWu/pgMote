//! EDB 排程器：讀取清單與紀錄，產生 DBMS_SCHEDULER 的呼叫；沒有在真的 EDB 上跑過

use pgmote_shared::{
    DbmsAction, DbmsJob, DbmsJobSpec, DbmsKind, DbmsList, DbmsProgram, DbmsProgramSpec, DbmsRun, DbmsSchedule,
    DbmsScheduleSpec, DbmsStatus,
};
use tokio_postgres::{Client, Error};

use crate::{
    epas::{Invalid, name},
    ident::literal,
};

const TS: &str = "YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"";

fn ts(column: &str) -> String {
    format!("pg_catalog.to_char({column} AT TIME ZONE 'UTC', '{TS}')")
}

pub async fn status(client: &Client) -> Result<DbmsStatus, Error> {
    let row = client
        .query_one(
            "SELECT (SELECT s.setting LIKE '%edb_job_scheduler%' FROM pg_catalog.pg_settings s
                     WHERE s.name = 'shared_preload_libraries'),
                    (SELECT pg_catalog.current_database()::text = ANY (pg_catalog.regexp_split_to_array(s.setting, '\\s*,\\s*'))
                     FROM pg_catalog.pg_settings s WHERE s.name = 'edb_job_scheduler.database_list'),
                    EXISTS (SELECT 1 FROM pg_catalog.pg_extension WHERE extname = 'edb_job_scheduler'),
                    EXISTS (SELECT 1 FROM pg_catalog.pg_extension WHERE extname = 'dbms_scheduler')",
            &[],
        )
        .await?;
    Ok(DbmsStatus {
        preloaded: row.get(0),
        database_listed: row.get(1),
        job_scheduler: row.get(2),
        dbms_scheduler: row.get(3),
    })
}

/// 這幾個檢視的欄位型別沒有官方說明，一律轉成文字
pub async fn list(client: &Client) -> Result<DbmsList, Error> {
    const YES: &str = "IN ('t', 'true', '1', 'y', 'yes')";
    let programs = client
        .query(
            &format!(
                "SELECT dsp_program_name::text, dsp_program_type::text, dsp_program_action::text,
                        dsp_number_of_arguments::text, COALESCE(pg_catalog.lower(dsp_enabled::text) {YES}, false),
                        dsp_comments::text
                 FROM sys.scheduler_0200_program ORDER BY 1"
            ),
            &[],
        )
        .await?;
    let schedules = client
        .query(
            "SELECT dss_schedule_name::text, dss_repeat_interval::text, dss_start_date::text, dss_end_date::text,
                    dss_comments::text
             FROM sys.scheduler_0300_schedule ORDER BY 1",
            &[],
        )
        .await?;
    let jobs = client
        .query(
            &format!(
                "SELECT v.job_name::text, v.program_name::text, v.schedule_name::text, v.job_action::text,
                        v.repeat_interval::text, COALESCE(pg_catalog.lower(v.enabled::text) {YES}, false),
                        last.status::text, {}, {}
                 FROM sys.dba_scheduler_jobs v
                 LEFT JOIN sys.scheduler_0400_job j ON j.dsj_job_name::text = v.job_name::text
                 LEFT JOIN sys.jobs q ON q.jobid = j.dsj_job_id
                 LEFT JOIN LATERAL (SELECT r.status, r.starttime FROM sys.job_run_details r
                                    WHERE r.jobid = j.dsj_job_id ORDER BY r.runid DESC LIMIT 1) last ON true
                 ORDER BY 1",
                ts("last.starttime"),
                ts("q.jobnextrun")
            ),
            &[],
        )
        .await?;
    Ok(DbmsList {
        programs: programs
            .iter()
            .map(|row| DbmsProgram {
                name: row.get(0),
                program_type: row.get(1),
                action: row.get(2),
                arguments: row.get(3),
                enabled: row.get(4),
                comments: row.get(5),
            })
            .collect(),
        schedules: schedules
            .iter()
            .map(|row| DbmsSchedule {
                name: row.get(0),
                repeat_interval: row.get(1),
                start_date: row.get(2),
                end_date: row.get(3),
                comments: row.get(4),
            })
            .collect(),
        jobs: jobs
            .iter()
            .map(|row| DbmsJob {
                name: row.get(0),
                program: row.get(1),
                schedule: row.get(2),
                action: row.get(3),
                repeat_interval: row.get(4),
                enabled: row.get(5),
                last_status: row.get(6),
                last_start: row.get(7),
                next_run: row.get(8),
            })
            .collect(),
    })
}

pub async fn runs(client: &Client, job: &str, limit: i64) -> Result<Vec<DbmsRun>, Error> {
    let rows = client
        .query(
            &format!(
                "SELECT r.runid::int8, r.status::text, {}, {}, r.error::text
                 FROM sys.scheduler_0400_job j
                 JOIN sys.job_run_details r ON r.jobid = j.dsj_job_id
                 WHERE j.dsj_job_name::text = $1
                 ORDER BY r.runid DESC LIMIT $2",
                ts("r.starttime"),
                ts("r.endtime")
            ),
            &[&job, &limit],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| DbmsRun {
            id: row.get(0),
            status: row.get(1),
            started_at: row.get(2),
            finished_at: row.get(3),
            error: row.get(4),
        })
        .collect())
}

fn call(procedure: &str, args: &[(&str, String)]) -> String {
    let args = args.iter().map(|(name, value)| format!("    {name} => {value}")).collect::<Vec<_>>();
    format!("EXEC dbms_scheduler.{procedure}(\n{});\n", args.join(",\n"))
}

fn flag(value: bool) -> String {
    if value { "TRUE" } else { "FALSE" }.to_owned()
}

fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

/// 匿名區塊要以分號結尾
fn action(kind: &str, text: &str) -> Result<String, Invalid> {
    let text = text.trim();
    if text.is_empty() {
        return Err(("action", "不可空白"));
    }
    let tail = if kind == "PLSQL_BLOCK" && !text.ends_with(';') { ";" } else { "" };
    Ok(literal(&format!("{text}{tail}")))
}

pub(crate) fn program(spec: &DbmsProgramSpec) -> Result<String, Invalid> {
    if !matches!(spec.program_type.as_str(), "PLSQL_BLOCK" | "PROCEDURE") {
        return Err(("program_type", "必須是 PLSQL_BLOCK 或 PROCEDURE"));
    }
    let program = literal(name("name", &spec.name)?);
    // 參數設完才能啟用
    let later = !spec.arguments.is_empty();
    let mut args = vec![
        ("program_name", program.clone()),
        ("program_type", literal(&spec.program_type)),
        ("program_action", action(&spec.program_type, &spec.action)?),
        ("number_of_arguments", spec.arguments.len().to_string()),
        ("enabled", flag(spec.enabled && !later)),
    ];
    args.extend(filled(&spec.comments).map(|text| ("comments", literal(text))));
    let mut sql = call("CREATE_PROGRAM", &args);
    for (at, argument) in spec.arguments.iter().enumerate() {
        let mut args = vec![("program_name", program.clone()), ("argument_position", (at + 1).to_string())];
        if !argument.name.trim().is_empty() {
            args.push(("argument_name", literal(argument.name.trim())));
        }
        args.push(("argument_type", literal(name("arguments", &argument.type_name)?)));
        args.extend(argument.default_value.as_deref().map(|value| ("default_value", literal(value))));
        sql.push_str(&call("DEFINE_PROGRAM_ARGUMENT", &args));
    }
    if later && spec.enabled {
        sql.push_str(&call("ENABLE", &[("name", program)]));
    }
    Ok(sql)
}

pub(crate) fn schedule(spec: &DbmsScheduleSpec) -> Result<String, Invalid> {
    let mut args = vec![("schedule_name", literal(name("name", &spec.name)?))];
    let (repeat, start) = (spec.repeat_interval.trim(), filled(&spec.start_date));
    if repeat.is_empty() && start.is_none() {
        return Err(("repeat_interval", "重複頻率與開始時間至少填一個"));
    }
    args.extend(start.map(|text| ("start_date", literal(text))));
    args.push(("repeat_interval", if repeat.is_empty() { "NULL".into() } else { literal(repeat) }));
    args.extend(filled(&spec.end_date).map(|text| ("end_date", literal(text))));
    args.extend(filled(&spec.comments).map(|text| ("comments", literal(text))));
    Ok(call("CREATE_SCHEDULE", &args))
}

pub(crate) fn job(spec: &DbmsJobSpec) -> Result<String, Invalid> {
    let job = literal(name("name", &spec.name)?);
    let later = !spec.values.is_empty();
    let mut args = vec![("job_name", job.clone())];
    match (filled(&spec.program), filled(&spec.action)) {
        (Some(program), None) => {
            let schedule = filled(&spec.schedule).ok_or(("schedule", "用程式建立工作時要選排程"))?;
            args.extend([("program_name", literal(program)), ("schedule_name", literal(schedule))]);
        }
        (None, Some(text)) => {
            let kind = filled(&spec.job_type).filter(|kind| matches!(*kind, "PLSQL_BLOCK" | "STORED_PROCEDURE"));
            let kind = kind.ok_or(("job_type", "必須是 PLSQL_BLOCK 或 STORED_PROCEDURE"))?;
            let repeat = filled(&spec.repeat_interval).ok_or(("repeat_interval", "直接寫動作時要填重複頻率"))?;
            args.extend([
                ("job_type", literal(kind)),
                ("job_action", action(kind, text)?),
                ("number_of_arguments", spec.values.len().to_string()),
                ("repeat_interval", literal(repeat)),
            ]);
        }
        _ => return Err(("program", "選一個程式，或直接寫動作，兩者擇一")),
    }
    args.push(("enabled", flag(spec.enabled && !later)));
    args.extend(filled(&spec.comments).map(|text| ("comments", literal(text))));
    let mut sql = call("CREATE_JOB", &args);
    for (at, value) in spec.values.iter().enumerate() {
        let args = [("job_name", job.clone()), ("argument_position", (at + 1).to_string()), ("argument_value", literal(value))];
        sql.push_str(&call("SET_JOB_ARGUMENT_VALUE", &args));
    }
    if later && spec.enabled {
        sql.push_str(&call("ENABLE", &[("name", job)]));
    }
    Ok(sql)
}

pub(crate) fn control(target: DbmsKind, object: &str, action: DbmsAction, force: bool) -> Result<String, Invalid> {
    let object = literal(name("name", object)?);
    let (kind, key) = match target {
        DbmsKind::Program => ("PROGRAM", "program_name"),
        DbmsKind::Schedule => ("SCHEDULE", "schedule_name"),
        DbmsKind::Job => ("JOB", "job_name"),
    };
    Ok(match (action, target) {
        (DbmsAction::Enable | DbmsAction::Disable, DbmsKind::Schedule) => return Err(("action", "排程沒有啟用與停用")),
        (DbmsAction::Enable, _) => call("ENABLE", &[("name", object)]),
        (DbmsAction::Disable, _) => call("DISABLE", &[("name", object)]),
        (DbmsAction::Run, DbmsKind::Job) => call("RUN_JOB", &[("job_name", object)]),
        (DbmsAction::Run, _) => return Err(("action", "只有工作能立即執行")),
        // 官方文件寫明刪除工作時會忽略 force
        (DbmsAction::Drop, DbmsKind::Job) => call("DROP_JOB", &[(key, object)]),
        (DbmsAction::Drop, _) => call(&format!("DROP_{kind}"), &[(key, object), ("force", flag(force))]),
    })
}
