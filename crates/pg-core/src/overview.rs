//! 資料庫總覽、各種物件的數量、資料表結構頁

use pgmote_shared::{DbOverview, Finding, KindCount, ProfileColumn, ProfileIndex, ProfileRef, TableProfile, TableStat};
use tokio_postgres::{Client, Error, Row, error::SqlState};

const TS: &str = "YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"";

/// 總覽最多列出的表數；先依估計頁數挑出最大的再量實際大小
const MAX_TABLES: i64 = 400;

/// 每一種需要留意的項目最多列幾筆
const MAX_FINDINGS: i64 = 20;

const USER_SCHEMA: &str = "n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'";

/// 資料表統計的共用欄位；`size` 與 `index_size` 是算大小的運算式
fn stat_columns(size: &str, index_size: &str) -> String {
    format!(
        "c.oid, n.nspname::text, c.relname::text, CASE WHEN c.relkind = 'm' THEN 'matview' ELSE 'table' END,
         ({size})::int8, ({index_size})::int8,
         CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::int8 END,
         COALESCE(s.seq_scan, 0), COALESCE(s.idx_scan, 0), COALESCE(s.n_live_tup, 0), COALESCE(s.n_dead_tup, 0),
         pg_catalog.to_char(GREATEST(s.last_vacuum, s.last_autovacuum) AT TIME ZONE 'UTC', '{TS}'),
         pg_catalog.to_char(GREATEST(s.last_analyze, s.last_autoanalyze) AT TIME ZONE 'UTC', '{TS}')"
    )
}

fn stat_of(row: &Row) -> TableStat {
    TableStat {
        oid: row.get(0),
        schema: row.get(1),
        name: row.get(2),
        kind: row.get(3),
        total_bytes: row.get(4),
        index_bytes: row.get(5),
        rows: row.get(6),
        seq_scans: row.get(7),
        index_scans: row.get(8),
        live_rows: row.get(9),
        dead_rows: row.get(10),
        last_vacuum: row.get(11),
        last_analyze: row.get(12),
    }
}

/// 對表與它的全部分割區加總
fn over_partitions(function: &str) -> String {
    format!(
        "CASE WHEN c.relkind = 'p'
              THEN (SELECT COALESCE(pg_catalog.sum({function}(p.relid)), 0) FROM pg_catalog.pg_partition_tree(c.oid) p)
              ELSE {function}(c.oid) END"
    )
}

const PAGES: &str = "CASE WHEN c.relkind = 'p'
      THEN (SELECT COALESCE(pg_catalog.sum(x.relpages), 0) FROM pg_catalog.pg_partition_tree(c.oid) p
            JOIN pg_catalog.pg_class x ON x.oid = p.relid)
      ELSE c.relpages END";

/// 量大小要取得表的共用鎖，等太久就改用估計頁數
async fn tables(client: &Client, exact: bool) -> Result<Vec<TableStat>, Error> {
    let (size, index_size) = if exact {
        (over_partitions("pg_catalog.pg_total_relation_size"), over_partitions("pg_catalog.pg_indexes_size"))
    } else {
        (format!("({PAGES}) * 8192"), "0".to_owned())
    };
    let sql = format!(
        "SELECT {} FROM (
             SELECT c.oid FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p', 'm') AND NOT c.relispartition AND {USER_SCHEMA}
             ORDER BY ({PAGES}) DESC, c.oid LIMIT {MAX_TABLES}
         ) picked
         JOIN pg_catalog.pg_class c ON c.oid = picked.oid
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_catalog.pg_stat_all_tables s ON s.relid = c.oid
         ORDER BY 5 DESC, 2, 3",
        stat_columns(&size, &index_size)
    );
    Ok(client.query(&sql, &[]).await?.iter().map(stat_of).collect())
}

pub async fn findings(client: &Client) -> Result<Vec<Finding>, Error> {
    let sql = format!(
        "(SELECT 'invalid_index', 'index', i.indexrelid,
                 pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), ''
          FROM pg_catalog.pg_index i
          JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
          WHERE NOT i.indisvalid AND c.relkind = 'i' AND {USER_SCHEMA}
          ORDER BY 4 LIMIT {MAX_FINDINGS})
         UNION ALL
         (SELECT 'needs_vacuum', 'table', c.oid,
                 pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), s.n_dead_tup::text
          FROM pg_catalog.pg_stat_user_tables s
          JOIN pg_catalog.pg_class c ON c.oid = s.relid AND c.relkind = 'r'
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
          WHERE s.n_dead_tup >= 1000 AND s.n_dead_tup > 0.2 * s.n_live_tup AND {USER_SCHEMA}
          ORDER BY s.n_dead_tup DESC LIMIT {MAX_FINDINGS})
         UNION ALL
         (SELECT 'no_primary_key', 'table', c.oid,
                 pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), ''
          FROM pg_catalog.pg_class c
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
          WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND {USER_SCHEMA}
            AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'p')
          ORDER BY c.reltuples DESC, 4 LIMIT {MAX_FINDINGS})
         UNION ALL
         (SELECT 'fk_without_index', 'table', c.oid,
                 pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), k.conname::text
          FROM pg_catalog.pg_constraint k
          JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
          WHERE k.contype = 'f' AND k.conparentid = 0 AND c.reltuples >= 1000 AND {USER_SCHEMA}
            AND NOT EXISTS (
                SELECT 1 FROM pg_catalog.pg_index i
                WHERE i.indrelid = k.conrelid AND i.indisvalid AND i.indpred IS NULL
                  AND (i.indkey::int2[])[0:pg_catalog.cardinality(k.conkey) - 1] @> k.conkey)
          ORDER BY c.reltuples DESC, 4, 5 LIMIT {MAX_FINDINGS})
         UNION ALL
         (SELECT 'unused_index', 'index', i.indexrelid,
                 pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname), (c.relpages::int8 * 8192)::text
          FROM pg_catalog.pg_index i
          JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid AND c.relkind = 'i'
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
          JOIN pg_catalog.pg_stat_all_indexes s ON s.indexrelid = i.indexrelid
          WHERE s.idx_scan = 0 AND NOT i.indisunique AND i.indisvalid AND c.relpages >= 16 AND {USER_SCHEMA}
          ORDER BY c.relpages DESC, 4 LIMIT {MAX_FINDINGS})"
    );
    Ok(client
        .query(&sql, &[])
        .await?
        .iter()
        .map(|r| Finding { code: r.get(0), kind: r.get(1), oid: r.get(2), name: r.get(3), detail: r.get(4) })
        .collect())
}

/// 需要在交易裡呼叫，逾時設定只對這個交易有效
pub async fn database(client: &Client, epas: bool) -> Result<DbOverview, Error> {
    client.batch_execute("SET LOCAL lock_timeout = '1500ms'; SET LOCAL statement_timeout = '15s'; SAVEPOINT sizes").await?;
    let (tables, estimated) = match tables(client, true).await {
        Ok(found) => (found, false),
        Err(e) if e.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => {
            client.batch_execute("ROLLBACK TO SAVEPOINT sizes").await?;
            (self::tables(client, false).await?, true)
        }
        Err(e) => return Err(e),
    };
    let row = client
        .query_one(
            "SELECT CASE WHEN pg_catalog.has_database_privilege(d.oid, 'CONNECT') THEN pg_catalog.pg_database_size(d.oid) END,
                    COALESCE(s.numbackends, 0)::int8,
                    CASE WHEN s.blks_hit + s.blks_read > 0
                         THEN (s.blks_hit * 100.0 / (s.blks_hit + s.blks_read))::float8 END
             FROM pg_catalog.pg_database d LEFT JOIN pg_catalog.pg_stat_database s ON s.datid = d.oid
             WHERE d.datname = pg_catalog.current_database()",
            &[],
        )
        .await?;
    let counts = counts(client, None, epas).await?;
    let total = counts.iter().filter(|c| c.kind == "table" || c.kind == "matview").map(|c| c.count).sum::<i64>();
    Ok(DbOverview {
        size_bytes: row.get(0),
        connections: row.get(1),
        cache_hit: row.get(2),
        truncated: total > tables.len() as i64,
        counts,
        tables,
        estimated,
        findings: findings(client).await?,
    })
}

/// 各種物件的數量，條件與物件樹的清單一致；沒指定 schema 時算全部使用者 schema，並附上資料庫層的種類
pub async fn counts(client: &Client, schema: Option<u32>, epas: bool) -> Result<Vec<KindCount>, Error> {
    // EPAS 的 Package 也是 pg_namespace 的一列
    let own = if epas { " AND n.nspparent = 0" } else { "" };
    let mut sql = format!(
        "WITH ns AS (SELECT n.oid FROM pg_catalog.pg_namespace n
                     WHERE CASE WHEN $1::oid IS NULL THEN {USER_SCHEMA}{own} ELSE n.oid = $1 END),
         rel AS (SELECT c.relkind, c.relispartition FROM pg_catalog.pg_class c JOIN ns ON ns.oid = c.relnamespace),
         fn AS (SELECT p.prokind, p.prorettype IN ('pg_catalog.trigger'::regtype, 'pg_catalog.event_trigger'::regtype) AS trg
                FROM pg_catalog.pg_proc p JOIN ns ON ns.oid = p.pronamespace),
         typ AS (SELECT t.typtype, t.typrelid, c.relkind, t.typisdefined,
                        EXISTS (SELECT 1 FROM pg_catalog.pg_type y WHERE y.typarray = t.oid) AS is_array FROM pg_catalog.pg_type t JOIN ns ON ns.oid = t.typnamespace
                 LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid)
         SELECT 'table', count(*) FROM rel WHERE relkind IN ('r', 'p') AND NOT relispartition
         UNION ALL SELECT 'view', count(*) FROM rel WHERE relkind = 'v'
         UNION ALL SELECT 'matview', count(*) FROM rel WHERE relkind = 'm'
         UNION ALL SELECT 'foreign_table', count(*) FROM rel WHERE relkind = 'f'
         UNION ALL SELECT 'sequence', count(*) FROM rel WHERE relkind = 'S'
         UNION ALL SELECT 'function', count(*) FROM fn WHERE prokind IN ('f', 'w') AND NOT trg
         UNION ALL SELECT 'procedure', count(*) FROM fn WHERE prokind = 'p'
         UNION ALL SELECT 'trigger_function', count(*) FROM fn WHERE prokind = 'f' AND trg
         UNION ALL SELECT 'aggregate', count(*) FROM fn WHERE prokind = 'a'
         UNION ALL SELECT 'operator', count(*) FROM pg_catalog.pg_operator x JOIN ns ON ns.oid = x.oprnamespace WHERE x.oprcode <> 0
         UNION ALL SELECT 'type', count(*) FROM typ WHERE (typrelid = 0 OR relkind = 'c')
             AND (typtype IN ('e', 'c', 'r') OR NOT typisdefined OR (typtype = 'b' AND NOT is_array))
         UNION ALL SELECT 'domain', count(*) FROM typ WHERE typtype = 'd'
         UNION ALL SELECT 'collation', count(*) FROM pg_catalog.pg_collation x JOIN ns ON ns.oid = x.collnamespace
         UNION ALL SELECT 'statistics', count(*) FROM pg_catalog.pg_statistic_ext x JOIN ns ON ns.oid = x.stxnamespace
         UNION ALL SELECT 'ts_config', count(*) FROM pg_catalog.pg_ts_config x JOIN ns ON ns.oid = x.cfgnamespace
         UNION ALL SELECT 'ts_dictionary', count(*) FROM pg_catalog.pg_ts_dict x JOIN ns ON ns.oid = x.dictnamespace
         UNION ALL SELECT 'ts_parser', count(*) FROM pg_catalog.pg_ts_parser x JOIN ns ON ns.oid = x.prsnamespace
         UNION ALL SELECT 'ts_template', count(*) FROM pg_catalog.pg_ts_template x JOIN ns ON ns.oid = x.tmplnamespace"
    );
    if schema.is_none() {
        sql.push_str(
            "
         UNION ALL SELECT 'schema', count(*) FROM ns
         UNION ALL SELECT 'extension', count(*) FROM pg_catalog.pg_extension
         UNION ALL SELECT 'cast', count(*) FROM pg_catalog.pg_cast WHERE oid >= 16384
         UNION ALL SELECT 'event_trigger', count(*) FROM pg_catalog.pg_event_trigger
         UNION ALL SELECT 'language', count(*) FROM pg_catalog.pg_language
         UNION ALL SELECT 'publication', count(*) FROM pg_catalog.pg_publication
         UNION ALL SELECT 'subscription', count(*) FROM pg_catalog.pg_subscription s
             WHERE s.subdbid = (SELECT d.oid FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database())
         UNION ALL SELECT 'fdw', count(*) FROM pg_catalog.pg_foreign_data_wrapper
         UNION ALL SELECT 'foreign_server', count(*) FROM pg_catalog.pg_foreign_server",
        );
    }
    Ok(client
        .query(&sql, &[&schema])
        .await?
        .iter()
        .map(|r| KindCount { kind: r.get(0), count: r.get(1) })
        .collect())
}

async fn refs(client: &Client, oid: u32, outgoing: bool) -> Result<Vec<ProfileRef>, Error> {
    let (mine, other) = if outgoing { ("conrelid", "confrelid") } else { ("confrelid", "conrelid") };
    let sql = format!(
        "SELECT f.conname::text, c.oid, pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname),
                ARRAY(SELECT a.attname::text FROM unnest(f.conkey) WITH ORDINALITY k(num, i)
                      JOIN pg_catalog.pg_attribute a ON a.attrelid = f.conrelid AND a.attnum = k.num ORDER BY k.i),
                ARRAY(SELECT a.attname::text FROM unnest(f.confkey) WITH ORDINALITY k(num, i)
                      JOIN pg_catalog.pg_attribute a ON a.attrelid = f.confrelid AND a.attnum = k.num ORDER BY k.i)
         FROM pg_catalog.pg_constraint f
         JOIN pg_catalog.pg_class c ON c.oid = f.{other}
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE f.contype = 'f' AND f.{mine} = $1 AND NOT c.relispartition
         ORDER BY 3, 1"
    );
    Ok(client
        .query(&sql, &[&oid])
        .await?
        .iter()
        .map(|r| ProfileRef { constraint: r.get(0), oid: r.get(1), table: r.get(2), from_columns: r.get(3), to_columns: r.get(4) })
        .collect())
}

/// 資料表結構頁；不是資料表回 None。需要在交易裡呼叫
pub async fn profile(client: &Client, oid: u32) -> Result<Option<TableProfile>, Error> {
    client.batch_execute("SET LOCAL lock_timeout = '1500ms'; SET LOCAL statement_timeout = '15s'").await?;
    let sql = format!(
        "SELECT {}, ({})::int8, pg_catalog.obj_description(c.oid, 'pg_class')
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_catalog.pg_stat_all_tables s ON s.relid = c.oid
         WHERE c.oid = $1 AND c.relkind IN ('r', 'p', 'm')",
        stat_columns(
            &over_partitions("pg_catalog.pg_total_relation_size"),
            &over_partitions("pg_catalog.pg_indexes_size")
        ),
        over_partitions("pg_catalog.pg_relation_size"),
    );
    let Some(row) = client.query_opt(&sql, &[&oid]).await? else { return Ok(None) };
    let stat = stat_of(&row);
    let heap_bytes: i64 = row.get(13);
    let columns = client
        .query(
            "SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull,
                    CASE WHEN a.attgenerated = '' THEN pg_catalog.pg_get_expr(d.adbin, d.adrelid) END,
                    a.attidentity <> '',
                    CASE WHEN a.attgenerated <> '' THEN pg_catalog.pg_get_expr(d.adbin, d.adrelid) END,
                    EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k
                            WHERE k.conrelid = a.attrelid AND k.contype = 'p' AND a.attnum = ANY(k.conkey)),
                    EXISTS (SELECT 1 FROM pg_catalog.pg_index i
                            WHERE i.indrelid = a.attrelid AND i.indisunique AND i.indnkeyatts = 1 AND i.indkey[0] = a.attnum
                              AND i.indpred IS NULL),
                    pg_catalog.col_description(a.attrelid, a.attnum)
             FROM pg_catalog.pg_attribute a
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&oid],
        )
        .await?
        .iter()
        .map(|r| ProfileColumn {
            name: r.get(0),
            type_name: r.get(1),
            nullable: r.get(2),
            default: r.get(3),
            identity: r.get(4),
            generated: r.get(5),
            pk: r.get(6),
            unique: r.get(7),
            comment: r.get(8),
        })
        .collect();
    let indexes = client
        .query(
            "SELECT i.indexrelid, c.relname::text, am.amname::text,
                    COALESCE((SELECT pg_catalog.string_agg(pg_catalog.pg_get_indexdef(i.indexrelid, k, true), ', ' ORDER BY k)
                              FROM pg_catalog.generate_series(1, i.indnkeyatts::int4) AS k), ''),
                    i.indisprimary, i.indisunique, i.indisvalid, pg_catalog.pg_relation_size(i.indexrelid),
                    COALESCE(s.idx_scan, 0)
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
             JOIN pg_catalog.pg_am am ON am.oid = c.relam
             LEFT JOIN pg_catalog.pg_stat_all_indexes s ON s.indexrelid = i.indexrelid
             WHERE i.indrelid = $1
             ORDER BY i.indisprimary DESC, 8 DESC, 2",
            &[&oid],
        )
        .await?
        .iter()
        .map(|r| ProfileIndex {
            oid: r.get(0),
            name: r.get(1),
            method: r.get(2),
            columns: r.get(3),
            primary: r.get(4),
            unique: r.get(5),
            valid: r.get(6),
            bytes: r.get(7),
            scans: r.get(8),
        })
        .collect();
    Ok(Some(TableProfile {
        heap_bytes,
        toast_bytes: (stat.total_bytes - stat.index_bytes - heap_bytes).max(0),
        comment: row.get(14),
        stat,
        columns,
        indexes,
        references: refs(client, oid, true).await?,
        referenced_by: refs(client, oid, false).await?,
    }))
}
