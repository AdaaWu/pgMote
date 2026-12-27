//! PGD 節點狀態：讀 `bdr` 的檢視；照 PGD 5 文件撰寫，沒有在真的叢集上跑過

use std::collections::HashMap;

use pgmote_shared::{PgdGroup, PgdNode, PgdRaft, PgdReplication, PgdSlot, PgdStatus};
use tokio_postgres::{Client, Error, Row, error::SqlState};

/// 要連到其他節點的查詢最多等這麼久
const REMOTE_WAIT: &str = "3s";

pub async fn status(client: &Client) -> Result<PgdStatus, Error> {
    let version: Option<String> =
        client.query_opt("SELECT extversion FROM pg_catalog.pg_extension WHERE extname = 'bdr'", &[]).await?.map(|row| row.get(0));
    if version.is_none() {
        return Ok(PgdStatus { installed: false, version, node_name: None, group_name: None });
    }
    let row = client.query_opt("SELECT node_name::text, node_group_name::text FROM bdr.local_node_summary", &[]).await?;
    Ok(PgdStatus {
        installed: true,
        version,
        node_name: row.as_ref().and_then(|row| row.get(0)),
        group_name: row.as_ref().and_then(|row| row.get(1)),
    })
}

pub async fn groups(client: &Client) -> Result<Vec<PgdGroup>, Error> {
    let rows = client
        .query(
            "SELECT node_group_name::text, node_group_type::text, parent_group_name::text, location::text
             FROM bdr.node_group_summary ORDER BY parent_group_name NULLS FIRST, node_group_name",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| PgdGroup { name: row.get(0), group_type: row.get(1), parent: row.get(2), location: row.get(3) })
        .collect())
}

/// 會連到其他節點的查詢；節點沒有回應時回傳 None
async fn remote(client: &Client, sql: &str) -> Result<Option<Vec<Row>>, Error> {
    let wait: String = client.query_one("SELECT pg_catalog.current_setting('statement_timeout')", &[]).await?.get(0);
    let set = "SELECT pg_catalog.set_config('statement_timeout', $1, false)";
    client.query_one(set, &[&REMOTE_WAIT]).await?;
    let found = client.query(sql, &[]).await;
    client.query_one(set, &[&wait]).await?;
    match found {
        Ok(rows) => Ok(Some(rows)),
        Err(e) if e.code().is_some_and(|code| !is_missing(code)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 欄位、檢視或函式不存在，代表和文件上的版本不同
pub fn is_missing(code: &SqlState) -> bool {
    [SqlState::UNDEFINED_COLUMN, SqlState::UNDEFINED_TABLE, SqlState::UNDEFINED_FUNCTION, SqlState::INVALID_SCHEMA_NAME]
        .contains(code)
}

pub async fn nodes(client: &Client) -> Result<Vec<PgdNode>, Error> {
    let rows = client
        .query(
            "SELECT n.node_name::text, n.node_group_name::text, n.node_kind_name::text, n.peer_state_name::text,
                    n.peer_target_state_name::text, l.node_id IS NOT NULL
             FROM bdr.node_summary n LEFT JOIN bdr.local_node l ON l.node_id = n.node_id
             ORDER BY 2, 1",
            &[],
        )
        .await?;
    let versions = remote(client, "SELECT node_name::text, bdr_version::text FROM bdr.group_versions_details").await?;
    let mut versions: HashMap<String, Option<String>> =
        versions.iter().flatten().map(|row| (row.get(0), row.get(1))).collect();
    Ok(rows
        .iter()
        .map(|row| {
            let name: String = row.get(0);
            PgdNode {
                version: versions.remove(&name).flatten(),
                name,
                group: row.get(1),
                kind: row.get(2),
                state: row.get(3),
                target_state: row.get(4),
                is_local: row.get(5),
            }
        })
        .collect())
}

pub async fn replication(client: &Client) -> Result<PgdReplication, Error> {
    let slots = client
        .query(
            "SELECT origin_name::text, target_name::text, state::text, COALESCE(active, false),
                    pg_catalog.date_part('epoch', replay_lag)::float8, replay_lag_bytes::int8
             FROM bdr.node_slots WHERE NOT is_group_slot ORDER BY 1, 2",
            &[],
        )
        .await?;
    let all = remote(
        client,
        "SELECT node_group_name::text, max(node_name::text) FILTER (WHERE state = 'RAFT_LEADER'),
                max(voting_nodes)::int4, pg_catalog.string_agg(node_name || ':' || state, ', ' ORDER BY node_name)
         FROM bdr.group_raft_details GROUP BY 1 ORDER BY 1",
    )
    .await?;
    let raft_partial = all.is_none();
    let raft = match all {
        Some(rows) => rows,
        None => {
            client
                .query(
                    "SELECT group_name::text, leader_name::text, nvoting_nodes::int4, raft_stat::text
                     FROM bdr.stat_raft_state ORDER BY 1",
                    &[],
                )
                .await?
        }
    };
    Ok(PgdReplication {
        slots: slots
            .iter()
            .map(|row| PgdSlot {
                origin: row.get(0),
                target: row.get(1),
                state: row.get(2),
                active: row.get(3),
                lag_seconds: row.get(4),
                lag_bytes: row.get(5),
            })
            .collect(),
        raft: raft
            .iter()
            .map(|row| PgdRaft {
                group: row.get(0),
                leader: row.get(1),
                voting_nodes: row.get(2),
                states: row.get::<_, Option<String>>(3).unwrap_or_default(),
            })
            .collect(),
        raft_partial,
    })
}
