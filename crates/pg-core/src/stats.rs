//! 物件統計：把統計檢視的一列轉成鍵與值

use pgmote_shared::{ColumnStat, ObjectStats, StatValue};
use tokio_postgres::{Client, Error};

use crate::catalog::Kind;

/// 統計檢視的欄位各版本不同，整列轉成文字的鍵值對就不必逐版列欄位
fn relation_sql(view: &str, key: &str, extra: &str, skip: &str) -> String {
    format!(
        "SELECT e.key, e.value
         FROM (SELECT pg_catalog.to_jsonb(s) - ARRAY[{skip}] || {extra} AS doc
               FROM pg_catalog.pg_class c LEFT JOIN pg_catalog.{view} s ON s.{key} = c.oid WHERE c.oid = $1) d,
              pg_catalog.jsonb_each_text(d.doc) WITH ORDINALITY e(key, value, n)
         ORDER BY e.n"
    )
}

/// 不支援的種類回 None。需要在交易裡呼叫，逾時設定只對這個交易有效
pub async fn object(client: &Client, kind: Kind, oid: u32) -> Result<Option<ObjectStats>, Error> {
    client.batch_execute("SET LOCAL lock_timeout = '1500ms'; SET LOCAL statement_timeout = '15s'").await?;
    let sql = match kind {
        Kind::Table | Kind::MatView => relation_sql(
            "pg_stat_all_tables",
            "relid",
            "pg_catalog.jsonb_build_object(
                 'table_bytes', pg_catalog.pg_table_size(c.oid), 'indexes_bytes', pg_catalog.pg_indexes_size(c.oid),
                 'total_bytes', pg_catalog.pg_total_relation_size(c.oid), 'pages', c.relpages,
                 'frozen_xid_age', CASE WHEN c.relfrozenxid <> '0' THEN pg_catalog.age(c.relfrozenxid) END)
             || COALESCE((SELECT pg_catalog.to_jsonb(io) - ARRAY['relid', 'schemaname', 'relname']
                          FROM pg_catalog.pg_statio_all_tables io WHERE io.relid = c.oid), '{}'::jsonb)",
            "'relid', 'schemaname', 'relname'",
        ),
        Kind::Index => relation_sql(
            "pg_stat_all_indexes",
            "indexrelid",
            "pg_catalog.jsonb_build_object('total_bytes', pg_catalog.pg_relation_size(c.oid), 'pages', c.relpages)
             || COALESCE((SELECT pg_catalog.to_jsonb(io) - ARRAY['relid', 'indexrelid', 'schemaname', 'relname', 'indexrelname']
                          FROM pg_catalog.pg_statio_all_indexes io WHERE io.indexrelid = c.oid), '{}'::jsonb)",
            "'relid', 'indexrelid', 'schemaname', 'relname', 'indexrelname'",
        ),
        Kind::Sequence => relation_sql(
            "pg_statio_all_sequences",
            "relid",
            "pg_catalog.jsonb_build_object('last_value', pg_catalog.pg_sequence_last_value(c.oid),
                 'total_bytes', pg_catalog.pg_relation_size(c.oid))",
            "'relid', 'schemaname', 'relname'",
        ),
        Kind::Function => "SELECT e.key, e.value
             FROM (SELECT pg_catalog.jsonb_build_object('calls', s.calls, 'total_time', s.total_time, 'self_time', s.self_time,
                          'average_time', s.total_time / NULLIF(s.calls, 0),
                          'track_functions', pg_catalog.current_setting('track_functions')) AS doc
                   FROM pg_catalog.pg_proc p LEFT JOIN pg_catalog.pg_stat_user_functions s ON s.funcid = p.oid WHERE p.oid = $1) d,
                  pg_catalog.jsonb_each_text(d.doc) WITH ORDINALITY e(key, value, n)
             ORDER BY e.n"
            .to_owned(),
        Kind::Database => "SELECT e.key, e.value
             FROM (SELECT pg_catalog.to_jsonb(s) - ARRAY['datid', 'datname']
                          || pg_catalog.jsonb_build_object(
                                 'total_bytes', CASE WHEN pg_catalog.has_database_privilege(d.oid, 'CONNECT')
                                                     THEN pg_catalog.pg_database_size(d.oid) END,
                                 'frozen_xid_age', pg_catalog.age(d.datfrozenxid)) AS doc
                   FROM pg_catalog.pg_database d LEFT JOIN pg_catalog.pg_stat_database s ON s.datid = d.oid WHERE d.oid = $1) d,
                  pg_catalog.jsonb_each_text(d.doc) WITH ORDINALITY e(key, value, n)
             ORDER BY e.n"
            .to_owned(),
        Kind::Tablespace => "SELECT e.key, e.value
             FROM (SELECT pg_catalog.jsonb_build_object(
                          'total_bytes', CASE WHEN pg_catalog.has_tablespace_privilege(t.oid, 'CREATE')
                                                   OR t.oid = (SELECT d.dattablespace FROM pg_catalog.pg_database d
                                                               WHERE d.datname = pg_catalog.current_database())
                                              THEN pg_catalog.pg_tablespace_size(t.oid) END,
                          'databases', (SELECT pg_catalog.count(*) FROM pg_catalog.pg_tablespace_databases(t.oid)),
                          'relations', (SELECT pg_catalog.count(*) FROM pg_catalog.pg_class c WHERE c.reltablespace = t.oid)) AS doc
                   FROM pg_catalog.pg_tablespace t WHERE t.oid = $1) d,
                  pg_catalog.jsonb_each_text(d.doc) WITH ORDINALITY e(key, value, n)
             ORDER BY e.n"
            .to_owned(),
        _ => return Ok(None),
    };
    let rows = client.query(&sql, &[&oid]).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows
        .iter()
        .map(|row| {
            let (key, value): (String, Option<String>) = (row.get(0), row.get(1));
            let number = value.as_deref().and_then(|v| v.parse::<f64>().ok()).filter(|n| n.is_finite());
            StatValue { key, text: if number.is_some() { None } else { value }, number }
        })
        .collect();

    let columns = if matches!(kind, Kind::Table | Kind::MatView) {
        // 分割表只有含子表的統計，其他資料表只看自己
        client
            .query(
                "SELECT s.attname::text, s.null_frac::float8, s.avg_width,
                        CASE WHEN s.n_distinct >= 0 THEN s.n_distinct
                             WHEN c.reltuples > 0 THEN pg_catalog.round(-s.n_distinct * c.reltuples) END::float8,
                        s.correlation::float8
                 FROM pg_catalog.pg_stats s
                 JOIN pg_catalog.pg_class c ON c.oid = $1
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace AND n.nspname = s.schemaname
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attname = s.attname
                 WHERE s.tablename = c.relname AND s.inherited = (c.relkind = 'p')
                 ORDER BY a.attnum",
                &[&oid],
            )
            .await?
            .iter()
            .map(|row| ColumnStat {
                name: row.get(0),
                null_fraction: row.get(1),
                width: row.get(2),
                distinct: row.get(3),
                correlation: row.get(4),
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(Some(ObjectStats { values, columns }))
}
