//! 即時監控：統計快照、session、鎖定、預備交易、伺服器日誌

use pgmote_shared::{
    ConnectionCounts, LockItem, MonitorActivity, MonitorStats, PreparedItem, ReceiverInfo, ReplicaItem, ReplicationStatus,
    ServerLog, SessionItem, SlotItem, SubscriptionStat,
};
use tokio_postgres::{Client, Error};

/// 時間欄位一律轉成 UTC 的 RFC 3339 文字
const TS: &str = "YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"";

/// 全部資料庫與 WAL 的大小；需要額外權限，失敗時留空
async fn total_sizes(client: &Client) -> (Option<i64>, Option<i64>) {
    let database_bytes = client
        .query_one(
            "SELECT sum(pg_catalog.pg_database_size(oid))::bigint FROM pg_catalog.pg_database
             WHERE datallowconn AND pg_catalog.has_database_privilege(oid, 'CONNECT')",
            &[],
        )
        .await
        .ok()
        .and_then(|r| r.get::<_, Option<i64>>(0));
    let wal_bytes = client
        .query_one("SELECT COALESCE(sum(size), 0)::bigint FROM pg_catalog.pg_ls_waldir()", &[])
        .await
        .ok()
        .map(|r| r.get::<_, i64>(0));
    (database_bytes, wal_bytes)
}

/// `sizes` 為 false 時不算大小，常態輪詢用
pub async fn stats(client: &Client, sizes: bool) -> Result<MonitorStats, Error> {
    let row = client
        .query_one(
            &format!(
                "SELECT pg_catalog.to_char(pg_catalog.now() AT TIME ZONE 'UTC', '{TS}'),
                    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE backend_type = 'client backend'),
                    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE backend_type = 'client backend' AND state = 'active'),
                    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE backend_type = 'client backend' AND state = 'idle'),
                    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE backend_type = 'client backend' AND state LIKE 'idle in transaction%'),
                    (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE backend_type = 'client backend' AND wait_event_type = 'Lock'),
                    pg_catalog.current_setting('max_connections')::bigint,
                    COALESCE(sum(xact_commit), 0)::bigint, COALESCE(sum(xact_rollback), 0)::bigint,
                    COALESCE(sum(blks_hit), 0)::bigint, COALESCE(sum(blks_read), 0)::bigint,
                    COALESCE(sum(tup_returned), 0)::bigint, COALESCE(sum(tup_fetched), 0)::bigint,
                    COALESCE(sum(tup_inserted), 0)::bigint, COALESCE(sum(tup_updated), 0)::bigint,
                    COALESCE(sum(tup_deleted), 0)::bigint, COALESCE(sum(temp_bytes), 0)::bigint,
                    COALESCE(sum(deadlocks), 0)::bigint,
                    extract(epoch FROM pg_catalog.now() - pg_catalog.pg_postmaster_start_time())::bigint
             FROM pg_catalog.pg_stat_database"
            ),
            &[],
        )
        .await?;
    let (database_bytes, wal_bytes) = if sizes { total_sizes(client).await } else { (None, None) };
    Ok(MonitorStats {
        at: row.get(0),
        connections: ConnectionCounts {
            total: row.get(1),
            active: row.get(2),
            idle: row.get(3),
            idle_in_transaction: row.get(4),
            waiting: row.get(5),
        },
        max_connections: row.get(6),
        xact_commit: row.get(7),
        xact_rollback: row.get(8),
        blks_hit: row.get(9),
        blks_read: row.get(10),
        tup_returned: row.get(11),
        tup_fetched: row.get(12),
        tup_inserted: row.get(13),
        tup_updated: row.get(14),
        tup_deleted: row.get(15),
        temp_bytes: row.get(16),
        deadlocks: row.get(17),
        database_bytes,
        wal_bytes,
        uptime_seconds: row.get(18),
    })
}

pub async fn activity(client: &Client) -> Result<MonitorActivity, Error> {
    let ts = |col: &str| format!("pg_catalog.to_char({col} AT TIME ZONE 'UTC', '{TS}')");
    let sessions = client
        .query(
            &format!(
                "SELECT a.pid, a.usename::text, a.datname::text, a.application_name, a.client_addr::text, a.backend_type,
                        a.state, NULLIF(concat_ws(': ', a.wait_event_type, a.wait_event), ''),
                        pg_catalog.pg_blocking_pids(a.pid), {}, {}, {}, left(a.query, 2000),
                        a.pid = pg_catalog.pg_backend_pid()
                 FROM pg_catalog.pg_stat_activity a
                 ORDER BY (a.backend_type = 'client backend') DESC, a.state = 'active' DESC, a.query_start DESC NULLS LAST",
                ts("a.backend_start"),
                ts("a.xact_start"),
                ts("a.query_start")
            ),
            &[],
        )
        .await?
        .into_iter()
        .map(|r| SessionItem {
            pid: r.get(0),
            user: r.get(1),
            database: r.get(2),
            application: r.get(3),
            client: r.get(4),
            backend_type: r.get(5),
            state: r.get(6),
            wait: r.get(7),
            blocked_by: r.get(8),
            backend_start: r.get(9),
            xact_start: r.get(10),
            query_start: r.get(11),
            query: r.get(12),
            is_self: r.get(13),
        })
        .collect();
    let locks = client
        .query(
            "SELECT l.pid, l.locktype, CASE WHEN l.relation IS NOT NULL THEN l.relation::pg_catalog.regclass::text END,
                    l.mode, l.granted
             FROM pg_catalog.pg_locks l
             WHERE l.pid IS DISTINCT FROM pg_catalog.pg_backend_pid() AND l.locktype <> 'virtualxid'
             ORDER BY l.granted, l.pid
             LIMIT 1000",
            &[],
        )
        .await?
        .into_iter()
        .map(|r| LockItem { pid: r.get(0), locktype: r.get(1), relation: r.get(2), mode: r.get(3), granted: r.get(4) })
        .collect();
    let prepared = client
        .query(
            &format!(
                "SELECT gid, owner::text, database::text, {} FROM pg_catalog.pg_prepared_xacts ORDER BY prepared",
                ts("prepared")
            ),
            &[],
        )
        .await?
        .into_iter()
        .map(|r| PreparedItem { gid: r.get(0), owner: r.get(1), database: r.get(2), prepared: r.get(3) })
        .collect();
    Ok(MonitorActivity { sessions, locks, prepared })
}

/// 取消或終止 session；回傳資料庫的結果與該 session 的使用者
pub async fn signal(client: &Client, pid: i32, terminate: bool) -> Result<(bool, Option<String>), Error> {
    let user: Option<String> = client
        .query_opt("SELECT usename::text FROM pg_catalog.pg_stat_activity WHERE pid = $1", &[&pid])
        .await?
        .and_then(|r| r.get(0));
    let sql = if terminate {
        "SELECT pg_catalog.pg_terminate_backend($1)"
    } else {
        "SELECT pg_catalog.pg_cancel_backend($1)"
    };
    let ok: bool = client.query_one(sql, &[&pid]).await?.get(0);
    Ok((ok, user))
}

/// 複寫狀態；落後量以這台目前的 WAL 位置為準，逐段計算
pub async fn replication(client: &Client) -> Result<ReplicationStatus, Error> {
    let ts = |col: &str| format!("pg_catalog.to_char({col} AT TIME ZONE 'UTC', '{TS}')");
    let head = client
        .query_one(
            "SELECT r.on, pg_catalog.current_setting('wal_level'), l.lsn::text
             FROM (SELECT pg_catalog.pg_is_in_recovery() AS on) r,
                  LATERAL (SELECT CASE WHEN r.on
                                       THEN COALESCE(pg_catalog.pg_last_wal_receive_lsn(), pg_catalog.pg_last_wal_replay_lsn())
                                       ELSE pg_catalog.pg_current_wal_lsn() END AS lsn) l",
            &[],
        )
        .await?;
    let in_recovery: bool = head.get(0);
    let lsn: Option<String> = head.get(2);
    let diff = |a: &str, b: &str| format!("pg_catalog.pg_wal_lsn_diff({a}, {b})::bigint");

    let replicas = client
        .query(
            &format!(
                "SELECT r.pid, r.usename::text, NULLIF(r.application_name, ''), pg_catalog.host(r.client_addr), r.state, r.sync_state, {},
                        r.sent_lsn::text, r.replay_lsn::text, {}, {}, {}, {},
                        extract(epoch FROM r.replay_lag)::float8
                 FROM pg_catalog.pg_stat_replication r
                 ORDER BY r.application_name, r.pid",
                ts("r.backend_start"),
                diff("$1::text::pg_lsn", "r.sent_lsn"),
                diff("r.sent_lsn", "r.write_lsn"),
                diff("r.write_lsn", "r.flush_lsn"),
                diff("r.flush_lsn", "r.replay_lsn"),
            ),
            &[&lsn],
        )
        .await?
        .iter()
        .map(|r| ReplicaItem {
            pid: r.get(0),
            user: r.get(1),
            application: r.get(2),
            client: r.get(3),
            state: r.get(4),
            sync_state: r.get(5),
            started: r.get(6),
            sent_lsn: r.get(7),
            replay_lsn: r.get(8),
            sent_lag: r.get(9),
            write_lag: r.get(10),
            flush_lag: r.get(11),
            replay_lag: r.get(12),
            replay_seconds: r.get(13),
        })
        .collect();
    let slots = client
        .query(
            &format!(
                "SELECT s.slot_name::text, s.slot_type, s.plugin::text, s.database::text, s.active, s.temporary,
                        s.restart_lsn::text, {}, s.wal_status
                 FROM pg_catalog.pg_replication_slots s ORDER BY s.slot_name",
                diff("$1::text::pg_lsn", "s.restart_lsn")
            ),
            &[&lsn],
        )
        .await?
        .iter()
        .map(|r| SlotItem {
            name: r.get(0),
            slot_type: r.get(1),
            plugin: r.get(2),
            database: r.get(3),
            active: r.get(4),
            temporary: r.get(5),
            restart_lsn: r.get(6),
            retained: r.get(7),
            wal_status: r.get(8),
        })
        .collect();
    let receiver = if in_recovery {
        // 接收與重播的位置相同時沒有落後，不看最後一筆交易的時間
        let row = client
            .query_one(
                "SELECT w.status, w.sender_host, w.sender_port, w.slot_name::text, p.received::text, p.replayed::text,
                        pg_catalog.pg_wal_lsn_diff(p.received, p.replayed)::bigint,
                        CASE WHEN p.received = p.replayed THEN 0
                             ELSE extract(epoch FROM pg_catalog.now() - pg_catalog.pg_last_xact_replay_timestamp()) END::float8,
                        pg_catalog.pg_is_wal_replay_paused()
                 FROM (SELECT pg_catalog.pg_last_wal_receive_lsn() AS received, pg_catalog.pg_last_wal_replay_lsn() AS replayed) p
                 LEFT JOIN pg_catalog.pg_stat_wal_receiver w ON true",
                &[],
            )
            .await?;
        Some(ReceiverInfo {
            status: row.get(0),
            sender_host: row.get(1),
            sender_port: row.get(2),
            slot: row.get(3),
            received_lsn: row.get(4),
            replayed_lsn: row.get(5),
            replay_lag: row.get(6),
            replay_seconds: row.get(7),
            paused: row.get(8),
        })
    } else {
        None
    };
    let subscriptions = client
        .query(
            &format!(
                "SELECT s.subname::text, s.pid, s.received_lsn::text, {}
                 FROM pg_catalog.pg_stat_subscription s WHERE s.relid IS NULL ORDER BY s.subname, s.pid",
                ts("s.last_msg_receipt_time")
            ),
            &[],
        )
        .await?
        .iter()
        .map(|r| SubscriptionStat { name: r.get(0), pid: r.get(1), received_lsn: r.get(2), last_message: r.get(3) })
        .collect();
    Ok(ReplicationStatus { in_recovery, wal_level: head.get(1), lsn, replicas, slots, receiver, subscriptions })
}

/// 讀目前日誌檔的最後幾個位元組
pub async fn log(client: &Client, bytes: i64) -> ServerLog {
    let file: Option<String> = match client.query_one("SELECT pg_catalog.pg_current_logfile()", &[]).await {
        Ok(row) => row.get(0),
        Err(e) => {
            return ServerLog { file: None, content: String::new(), note: Some(format!("無法查詢日誌檔位置：{}", text(&e))) };
        }
    };
    let Some(file) = file else {
        return ServerLog {
            file: None,
            content: String::new(),
            note: Some("伺服器沒有開啟 logging_collector，日誌不寫入檔案，無法從這裡讀取".into()),
        };
    };
    let sql = "SELECT pg_catalog.pg_read_file($1, GREATEST(s.size - $2, 0), LEAST(s.size, $2))
               FROM pg_catalog.pg_stat_file($1) s";
    match client.query_one(sql, &[&file, &bytes]).await {
        Ok(row) => ServerLog { file: Some(file), content: row.get(0), note: None },
        Err(e) => ServerLog { file: Some(file), content: String::new(), note: Some(format!("無法讀取日誌：{}", text(&e))) },
    }
}

fn text(error: &Error) -> String {
    error.as_db_error().map(|d| d.message().to_owned()).unwrap_or_else(|| error.to_string())
}
