//! pg_timetable：讀取 chain、task 與紀錄，建立單一步驟的工作

use pgmote_shared::{TimetableChain, TimetableCreate, TimetableInfo, TimetableKind, TimetableRun, TimetableTask};
use tokio_postgres::{Client, Error};

use crate::pgagent::{millis, ts};

const OUTPUT_LIMIT: i32 = 20_000;

/// 沒裝時回 None
pub async fn info(client: &Client) -> Result<Option<TimetableInfo>, Error> {
    let found = client.query_one("SELECT pg_catalog.to_regclass('timetable.chain') IS NOT NULL", &[]).await?;
    if !found.get::<_, bool>(0) {
        return Ok(None);
    }
    let sql = "SELECT DISTINCT a.client_name FROM timetable.active_session a
               JOIN pg_catalog.pg_stat_activity s ON s.pid = a.server_pid ORDER BY 1";
    let workers = client.query(sql, &[]).await?;
    Ok(Some(TimetableInfo { workers: workers.iter().map(|row| row.get(0)).collect() }))
}

/// 較新的欄位經由 jsonb 讀，舊版沒有時是空的
pub async fn list(client: &Client) -> Result<Vec<TimetableChain>, Error> {
    let chains = client
        .query(
            &format!(
                "SELECT c.chain_id, c.chain_name, c.run_at::text, COALESCE(c.live, false), c.client_name, c.max_instances,
                        COALESCE(c.self_destruct, false), COALESCE(c.exclusive_execution, false),
                        EXISTS (SELECT 1 FROM timetable.active_chain a WHERE a.chain_id = c.chain_id),
                        {}, last.returncode
                 FROM timetable.chain c
                 LEFT JOIN LATERAL (SELECT l.last_run, l.returncode FROM timetable.execution_log l
                                    WHERE l.chain_id = c.chain_id ORDER BY l.last_run DESC LIMIT 1) last ON true
                 ORDER BY c.chain_name",
                ts("last.last_run")
            ),
            &[],
        )
        .await?;
    let tasks = client
        .query(
            "SELECT chain_id, task_name, kind::text, command, ignore_error,
                    COALESCE((pg_catalog.to_jsonb(t) ->> 'live')::bool, true), t.run_as,
                    COALESCE(t.database_connection, '') <> '',
                    (SELECT pg_catalog.string_agg(p.value::text, E'\\n' ORDER BY p.order_id)
                     FROM timetable.parameter p WHERE p.task_id = t.task_id)
             FROM timetable.task t ORDER BY chain_id, task_order, task_id",
            &[],
        )
        .await?;
    Ok(chains
        .iter()
        .map(|row| {
            let id = row.get::<_, i64>(0);
            TimetableChain {
                id,
                name: row.get(1),
                schedule: row.get(2),
                live: row.get(3),
                client_name: row.get(4),
                max_instances: row.get(5),
                self_destruct: row.get(6),
                exclusive: row.get(7),
                running: row.get(8),
                last_run: row.get(9),
                last_code: row.get(10),
                tasks: tasks
                    .iter()
                    .filter(|task| task.get::<_, Option<i64>>(0) == Some(id))
                    .map(|task| TimetableTask {
                        name: task.get(1),
                        kind: task.get(2),
                        command: task.get(3),
                        ignore_error: task.get(4),
                        live: task.get(5),
                        run_as: task.get(6),
                        remote: task.get(7),
                        parameters: task.get(8),
                    })
                    .collect(),
            }
        })
        .collect())
}

pub async fn create(client: &Client, spec: &TimetableCreate) -> Result<i64, Error> {
    let kind = match spec.kind {
        TimetableKind::Sql => "SQL",
        TimetableKind::Program => "PROGRAM",
    };
    let sql = "SELECT timetable.add_job(job_name => $1, job_schedule => $2::text::timetable.cron, job_command => $3,
                   job_parameters => CASE WHEN $4::text[] IS NULL THEN NULL ELSE pg_catalog.to_jsonb($4::text[]) END,
                   job_kind => $5::text::timetable.command_kind, job_client_name => $6, job_max_instances => $7,
                   job_live => $8, job_self_destruct => $9, job_ignore_errors => $10, job_exclusive => $11)";
    let arguments = (spec.kind == TimetableKind::Program).then_some(&spec.arguments);
    let row = client
        .query_one(
            sql,
            &[
                &spec.name,
                &spec.schedule,
                &spec.command,
                &arguments,
                &kind,
                &spec.client_name,
                &spec.max_instances,
                &spec.live,
                &spec.self_destruct,
                &spec.ignore_errors,
                &spec.exclusive,
            ],
        )
        .await?;
    Ok(row.get(0))
}

pub async fn delete(client: &Client, id: i64) -> Result<Option<String>, Error> {
    let row = client.query_opt("DELETE FROM timetable.chain WHERE chain_id = $1 RETURNING chain_name", &[&id]).await?;
    Ok(row.map(|row| row.get(0)))
}

pub async fn set_live(client: &Client, id: i64, live: bool) -> Result<Option<String>, Error> {
    let sql = "UPDATE timetable.chain SET live = $2 WHERE chain_id = $1 RETURNING chain_name";
    let row = client.query_opt(sql, &[&id, &live]).await?;
    Ok(row.map(|row| row.get(0)))
}

/// 工作名稱與可以執行它的 worker
pub async fn worker(client: &Client, id: i64) -> Result<Option<(String, Option<String>)>, Error> {
    let sql = "SELECT c.chain_name,
                      (SELECT a.client_name FROM timetable.active_session a
                       JOIN pg_catalog.pg_stat_activity s ON s.pid = a.server_pid
                       WHERE c.client_name IS NULL OR a.client_name = c.client_name LIMIT 1)
               FROM timetable.chain c WHERE c.chain_id = $1";
    let row = client.query_opt(sql, &[&id]).await?;
    Ok(row.map(|row| (row.get(0), row.get(1))))
}

pub async fn start(client: &Client, id: i64, worker: &str) -> Result<(), Error> {
    client.execute("SELECT timetable.notify_chain_start($1, $2)", &[&id, &worker]).await.map(|_| ())
}

/// 失敗原因只寫在日誌表；舊版沒有這個欄位，帳號也不一定能讀
const ERRORS: &str = "SELECT g.message_data ->> 'vxid' AS run, g.message_data -> 'task' ->> 'TaskID' AS task,
                             pg_catalog.max(g.message_data ->> 'error') AS error
                      FROM timetable.log g
                      WHERE g.log_level = 'ERROR' AND g.message_data ? 'error' AND g.ts >= (SELECT pg_catalog.min(last_run) FROM l)
                      GROUP BY 1, 2";
const NO_ERRORS: &str = "SELECT NULL::text AS run, NULL::text AS task, NULL::text AS error WHERE false";

pub async fn runs(client: &Client, id: i64, limit: i64) -> Result<Vec<TimetableRun>, Error> {
    let readable = "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a
                                   WHERE a.attrelid = pg_catalog.to_regclass('timetable.log') AND a.attname = 'message_data'
                                     AND pg_catalog.has_table_privilege(a.attrelid, 'SELECT'))";
    let errors = if client.query_one(readable, &[]).await?.get(0) { ERRORS } else { NO_ERRORS };
    let sql = format!(
        "WITH l AS MATERIALIZED (SELECT * FROM timetable.execution_log WHERE chain_id = $1 ORDER BY last_run DESC, txid DESC LIMIT $2),
              e AS MATERIALIZED ({errors})
         SELECT t.task_name, l.command, {}, {}, l.returncode, pg_catalog.\"left\"(COALESCE(NULLIF(l.output, ''), e.error), $3)
         FROM l LEFT JOIN timetable.task t ON t.task_id = l.task_id
                LEFT JOIN e ON l.returncode <> 0 AND e.run = l.txid::text AND e.task = l.task_id::text
         ORDER BY l.last_run DESC, l.txid DESC",
        ts("l.last_run"),
        millis("(l.finished - l.last_run)")
    );
    let rows = client.query(&sql, &[&id, &limit, &OUTPUT_LIMIT]).await?;
    Ok(rows
        .iter()
        .map(|row| TimetableRun {
            task: row.get(0),
            command: row.get(1),
            start: row.get(2),
            duration_ms: row.get(3),
            code: row.get(4),
            output: row.get(5),
        })
        .collect())
}
