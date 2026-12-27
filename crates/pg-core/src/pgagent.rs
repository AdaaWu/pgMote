//! pgAgent：讀寫排程器自己的資料表

use pgmote_shared::{
    AgentException, AgentJob, AgentJobItem, AgentOnError, AgentRun, AgentSchedule, AgentStep, AgentStepKind,
    AgentStepRun, AgentTimes, PgAgentInfo,
};
use tokio_postgres::{Client, Error, Row};

const TS: &str = "YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"";
/// 一個步驟的輸出最多回傳的字元數
const OUTPUT_LIMIT: i32 = 20_000;

pub fn ts(column: &str) -> String {
    format!("pg_catalog.to_char({column} AT TIME ZONE 'UTC', '{TS}')")
}

pub fn millis(column: &str) -> String {
    format!("(EXTRACT(EPOCH FROM {column}) * 1000)::int8")
}

/// 沒裝時回 None
pub async fn info(client: &Client) -> Result<Option<PgAgentInfo>, Error> {
    let found = client.query_one("SELECT pg_catalog.to_regclass('pgagent.pga_job') IS NOT NULL", &[]).await?;
    if !found.get::<_, bool>(0) {
        return Ok(None);
    }
    let row = client
        .query_one(
            "SELECT (SELECT extversion FROM pg_catalog.pg_extension WHERE extname = 'pgagent'),
                    ARRAY(SELECT jclname FROM pgagent.pga_jobclass ORDER BY jclid),
                    ARRAY(SELECT a.jagstation FROM pgagent.pga_jobagent a
                          JOIN pg_catalog.pg_stat_activity s ON s.pid = a.jagpid ORDER BY 1)",
            &[],
        )
        .await?;
    Ok(Some(PgAgentInfo { version: row.get(0), classes: row.get(1), agents: row.get(2) }))
}

const TIMES: &str = "jscminutes, jschours, jscweekdays, jscmonthdays, jscmonths";

/// 布林陣列換成選到的數字；全選和全不選都是不限
fn chosen(flags: &[bool], first: u8) -> Vec<u8> {
    if flags.iter().all(|on| *on) {
        return Vec::new();
    }
    (first..).zip(flags).filter(|(_, on)| **on).map(|(n, _)| n).collect()
}

fn flags(chosen: &[u8], first: u8, size: usize) -> Vec<bool> {
    (first..).take(size).map(|n| chosen.contains(&n)).collect()
}

fn times(row: &Row, at: usize) -> AgentTimes {
    let read = |i: usize, first: u8| chosen(&row.get::<_, Vec<bool>>(at + i), first);
    AgentTimes { minutes: read(0, 0), hours: read(1, 0), weekdays: read(2, 0), monthdays: read(3, 1), months: read(4, 1) }
}

pub async fn list(client: &Client) -> Result<Vec<AgentJobItem>, Error> {
    let jobs = client
        .query(
            &format!(
                "SELECT j.jobid, j.jobname, c.jclname, j.jobenabled, j.jobagentid IS NOT NULL, {}, {}, last.jlgstatus::text
                 FROM pgagent.pga_job j
                 JOIN pgagent.pga_jobclass c ON c.jclid = j.jobjclid
                 LEFT JOIN LATERAL (SELECT l.jlgstatus FROM pgagent.pga_joblog l WHERE l.jlgjobid = j.jobid
                                    ORDER BY l.jlgid DESC LIMIT 1) last ON true
                 ORDER BY j.jobname, j.jobid",
                ts("j.joblastrun"),
                ts("j.jobnextrun")
            ),
            &[],
        )
        .await?;
    let sql = format!("SELECT jscjobid, {TIMES} FROM pgagent.pga_schedule WHERE jscenabled ORDER BY jscid");
    let schedules = client.query(&sql, &[]).await?;
    Ok(jobs
        .iter()
        .map(|row| {
            let id = row.get::<_, i32>(0);
            AgentJobItem {
                id,
                name: row.get(1),
                class: row.get(2),
                enabled: row.get(3),
                running: row.get(4),
                last_run: row.get(5),
                next_run: row.get(6),
                last_status: row.get(7),
                times: schedules.iter().filter(|s| s.get::<_, i32>(0) == id).map(|s| times(s, 1)).collect(),
            }
        })
        .collect())
}

pub async fn get(client: &Client, id: i32) -> Result<Option<AgentJob>, Error> {
    let sql = "SELECT j.jobname, c.jclname, j.jobdesc, j.jobhostagent, j.jobenabled
               FROM pgagent.pga_job j JOIN pgagent.pga_jobclass c ON c.jclid = j.jobjclid WHERE j.jobid = $1";
    let Some(job) = client.query_opt(sql, &[&id]).await? else { return Ok(None) };
    // pgAgent 依名稱順序執行步驟
    let steps = client
        .query(
            "SELECT jstid, jstname, jstdesc, jstenabled, jstkind = 'b', jstcode, jstdbname::text, jstconnstr, jstonerror::text
             FROM pgagent.pga_jobstep WHERE jstjobid = $1 ORDER BY jstname, jstid",
            &[&id],
        )
        .await?;
    let sql = format!(
        "SELECT jscid, jscname, jscdesc, jscenabled, {}, {}, {TIMES} FROM pgagent.pga_schedule WHERE jscjobid = $1 ORDER BY jscid",
        ts("jscstart"),
        ts("jscend")
    );
    let schedules = client.query(&sql, &[&id]).await?;
    let exceptions = client
        .query(
            "SELECT e.jexscid, e.jexdate::text, pg_catalog.to_char(e.jextime, 'HH24:MI')
             FROM pgagent.pga_exception e JOIN pgagent.pga_schedule s ON s.jscid = e.jexscid
             WHERE s.jscjobid = $1 ORDER BY e.jexdate, e.jextime",
            &[&id],
        )
        .await?;
    Ok(Some(AgentJob {
        name: job.get(0),
        class: job.get(1),
        description: job.get(2),
        host: job.get(3),
        enabled: job.get(4),
        steps: steps
            .iter()
            .map(|row| AgentStep {
                id: Some(row.get(0)),
                name: row.get(1),
                description: row.get(2),
                enabled: row.get(3),
                kind: if row.get(4) { AgentStepKind::Batch } else { AgentStepKind::Sql },
                code: row.get(5),
                database: row.get(6),
                connection: row.get(7),
                on_error: match row.get(8) {
                    "s" => AgentOnError::Success,
                    "i" => AgentOnError::Ignore,
                    _ => AgentOnError::Fail,
                },
            })
            .collect(),
        schedules: schedules
            .iter()
            .map(|row| {
                let schedule = row.get::<_, i32>(0);
                AgentSchedule {
                    id: Some(schedule),
                    name: row.get(1),
                    description: row.get(2),
                    enabled: row.get(3),
                    start: row.get(4),
                    end: row.get(5),
                    times: times(row, 6),
                    exceptions: exceptions
                        .iter()
                        .filter(|e| e.get::<_, i32>(0) == schedule)
                        .map(|e| AgentException { date: e.get(1), time: e.get(2) })
                        .collect(),
                }
            })
            .collect(),
    }))
}

/// 步驟與排程逐筆比對：有編號的修改、沒編號的新增、少掉的刪除，留住還在的步驟的執行紀錄
async fn save_parts(client: &Client, id: i32, job: &AgentJob) -> Result<(), Error> {
    let kept = job.steps.iter().filter_map(|step| step.id).collect::<Vec<_>>();
    client.execute("DELETE FROM pgagent.pga_jobstep WHERE jstjobid = $1 AND NOT (jstid = ANY ($2))", &[&id, &kept]).await?;
    for step in &job.steps {
        let kind = if step.kind == AgentStepKind::Batch { "b" } else { "s" };
        let on_error = match step.on_error {
            AgentOnError::Fail => "f",
            AgentOnError::Success => "s",
            AgentOnError::Ignore => "i",
        };
        let sql = match step.id {
            Some(_) => {
                "UPDATE pgagent.pga_jobstep
                 SET jstname = $3, jstdesc = $4, jstenabled = $5, jstkind = $6::text, jstcode = $7,
                     jstdbname = $8::text, jstconnstr = $9, jstonerror = $10::text
                 WHERE jstjobid = $1 AND jstid = $2"
            }
            None => {
                "INSERT INTO pgagent.pga_jobstep
                     (jstjobid, jstname, jstdesc, jstenabled, jstkind, jstcode, jstdbname, jstconnstr, jstonerror)
                 SELECT $1, $3, $4, $5, $6::text, $7, $8::text, $9, $10::text WHERE $2::int4 IS NULL"
            }
        };
        let values: [&(dyn tokio_postgres::types::ToSql + Sync); 10] = [
            &id,
            &step.id,
            &step.name,
            &step.description,
            &step.enabled,
            &kind,
            &step.code,
            &step.database,
            &step.connection,
            &on_error,
        ];
        client.execute(sql, &values).await?;
    }

    let kept = job.schedules.iter().filter_map(|schedule| schedule.id).collect::<Vec<_>>();
    client.execute("DELETE FROM pgagent.pga_schedule WHERE jscjobid = $1 AND NOT (jscid = ANY ($2))", &[&id, &kept]).await?;
    // 日期加時間在整張表不能重複，先清掉這個工作的再寫，排程之間對調才不會撞到
    let sql = "DELETE FROM pgagent.pga_exception e USING pgagent.pga_schedule s WHERE s.jscid = e.jexscid AND s.jscjobid = $1";
    client.execute(sql, &[&id]).await?;
    for schedule in &job.schedules {
        let AgentTimes { minutes, hours, weekdays, monthdays, months } = &schedule.times;
        let (minutes, hours) = (flags(minutes, 0, 60), flags(hours, 0, 24));
        let (weekdays, monthdays, months) = (flags(weekdays, 0, 7), flags(monthdays, 1, 32), flags(months, 1, 12));
        let sql = match schedule.id {
            Some(_) => {
                "UPDATE pgagent.pga_schedule
                 SET jscname = $3, jscdesc = $4, jscenabled = $5, jscstart = $6::text::timestamptz, jscend = $7::text::timestamptz,
                     jscminutes = $8, jschours = $9, jscweekdays = $10, jscmonthdays = $11, jscmonths = $12
                 WHERE jscjobid = $1 AND jscid = $2 RETURNING jscid"
            }
            None => {
                "INSERT INTO pgagent.pga_schedule
                     (jscjobid, jscname, jscdesc, jscenabled, jscstart, jscend, jscminutes, jschours, jscweekdays, jscmonthdays, jscmonths)
                 SELECT $1, $3, $4, $5, $6::text::timestamptz, $7::text::timestamptz, $8, $9, $10, $11, $12
                 WHERE $2::int4 IS NULL RETURNING jscid"
            }
        };
        let values: [&(dyn tokio_postgres::types::ToSql + Sync); 12] = [
            &id,
            &schedule.id,
            &schedule.name,
            &schedule.description,
            &schedule.enabled,
            &schedule.start,
            &schedule.end,
            &minutes,
            &hours,
            &weekdays,
            &monthdays,
            &months,
        ];
        // 編號不屬於這個工作時沒有列可以改
        let Some(row) = client.query_opt(sql, &values).await? else { continue };
        let saved = row.get::<_, i32>(0);
        for exception in &schedule.exceptions {
            client
                .execute(
                    "INSERT INTO pgagent.pga_exception (jexscid, jexdate, jextime) VALUES ($1, $2::text::date, $3::text::time)",
                    &[&saved, &exception.date, &exception.time],
                )
                .await?;
        }
    }
    Ok(())
}

/// 內容都寫好才啟用，pgAgent 的觸發程序只用最後的排程算一次下次執行時間
async fn enable(client: &Client, id: i32, job: &AgentJob) -> Result<(), Error> {
    if job.enabled {
        client.execute("UPDATE pgagent.pga_job SET jobenabled = true WHERE jobid = $1", &[&id]).await?;
    }
    Ok(())
}

/// 呼叫的人要先開交易；沒有這個分類時回 None
pub async fn create(client: &Client, job: &AgentJob) -> Result<Option<i32>, Error> {
    let sql = "INSERT INTO pgagent.pga_job (jobjclid, jobname, jobdesc, jobhostagent, jobenabled)
               SELECT jclid, $2, $3, $4, false FROM pgagent.pga_jobclass WHERE jclname = $1 RETURNING jobid";
    let row = client.query_opt(sql, &[&job.class, &job.name, &job.description, &job.host]).await?;
    let Some(id) = row.map(|row| row.get::<_, i32>(0)) else { return Ok(None) };
    save_parts(client, id, job).await?;
    enable(client, id, job).await?;
    Ok(Some(id))
}

/// 呼叫的人要先開交易；沒有這個工作或分類時回 false
pub async fn update(client: &Client, id: i32, job: &AgentJob) -> Result<bool, Error> {
    let sql = "UPDATE pgagent.pga_job j
               SET jobjclid = c.jclid, jobname = $3, jobdesc = $4, jobhostagent = $5, jobenabled = false, jobchanged = pg_catalog.now()
               FROM pgagent.pga_jobclass c WHERE j.jobid = $1 AND c.jclname = $2";
    let changed = client.execute(sql, &[&id, &job.class, &job.name, &job.description, &job.host]).await?;
    if changed == 0 {
        return Ok(false);
    }
    save_parts(client, id, job).await?;
    enable(client, id, job).await?;
    Ok(true)
}

/// 回傳被刪的工作名稱
pub async fn delete(client: &Client, id: i32) -> Result<Option<String>, Error> {
    let row = client.query_opt("DELETE FROM pgagent.pga_job WHERE jobid = $1 RETURNING jobname", &[&id]).await?;
    Ok(row.map(|row| row.get(0)))
}

/// 請 pgAgent 下一輪就執行；回傳工作名稱與是否啟用中
pub async fn run_now(client: &Client, id: i32) -> Result<Option<(String, bool)>, Error> {
    let sql = "UPDATE pgagent.pga_job SET jobnextrun = pg_catalog.now() WHERE jobid = $1 RETURNING jobname, jobenabled";
    let row = client.query_opt(sql, &[&id]).await?;
    Ok(row.map(|row| (row.get(0), row.get(1))))
}

pub async fn runs(client: &Client, id: i32, limit: i64) -> Result<Vec<AgentRun>, Error> {
    let sql = format!(
        "SELECT jlgid, jlgstatus::text, {}, {} FROM pgagent.pga_joblog WHERE jlgjobid = $1 ORDER BY jlgid DESC LIMIT $2",
        ts("jlgstart"),
        millis("jlgduration")
    );
    let runs = client.query(&sql, &[&id, &limit]).await?;
    let ids = runs.iter().map(|row| row.get::<_, i32>(0)).collect::<Vec<_>>();
    let sql = format!(
        "SELECT l.jsljlgid, s.jstname, l.jslstatus::text, l.jslresult, {}, {}, pg_catalog.\"left\"(l.jsloutput, $2)
         FROM pgagent.pga_jobsteplog l JOIN pgagent.pga_jobstep s ON s.jstid = l.jsljstid
         WHERE l.jsljlgid = ANY ($1) ORDER BY l.jslid",
        ts("l.jslstart"),
        millis("l.jslduration")
    );
    let steps = client.query(&sql, &[&ids, &OUTPUT_LIMIT]).await?;
    Ok(runs
        .iter()
        .map(|row| AgentRun {
            status: row.get(1),
            start: row.get(2),
            duration_ms: row.get(3),
            steps: steps
                .iter()
                .filter(|step| step.get::<_, i32>(0) == row.get::<_, i32>(0))
                .map(|step| AgentStepRun {
                    name: step.get(1),
                    status: step.get(2),
                    result: step.get(3),
                    start: step.get(4),
                    duration_ms: step.get(5),
                    output: step.get(6),
                })
                .collect(),
        })
        .collect())
}
