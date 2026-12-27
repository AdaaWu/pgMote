//! 給 AI 的結構資訊；不讀資料列、註解與函式本體。都要在唯讀交易裡呼叫

use tokio_postgres::{Client, Error, types::ToSql};

use crate::overview;

const MAX_TABLES: i64 = 300;
const MAX_BYTES: usize = 200 * 1024;

/// 結構文字，以及放得下的表數與總表數
pub struct Schema {
    pub text: String,
    pub sent: u32,
    pub total: u32,
}

/// 逐行加入，超過上限就停；回傳加了幾行
fn fill(text: &mut String, lines: impl Iterator<Item = String>) -> u32 {
    let mut count = 0;
    for line in lines {
        if text.len() + line.len() > MAX_BYTES {
            break;
        }
        text.push_str(&line);
        text.push('\n');
        count += 1;
    }
    count
}

/// 開始唯讀交易；名稱一律帶 schema
pub async fn begin(client: &Client) -> Result<(), Error> {
    client
        .batch_execute(
            "BEGIN READ ONLY; SET LOCAL statement_timeout = '15s'; SET LOCAL lock_timeout = '1500ms';
             SET LOCAL search_path = pg_catalog",
        )
        .await
}

/// 一段標題加上每列一個 JSON 物件
async fn section(
    client: &Client,
    text: &mut String,
    title: &str,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<(), Error> {
    let rows = client.query(&format!("SELECT row_to_json(t)::text FROM ({sql}) t"), params).await?;
    text.push_str(&format!("\n## {title}\n"));
    fill(text, rows.iter().map(|row| row.get(0)));
    Ok(())
}

/// 所選 schema 的表、檢視與列舉，每個一行
pub async fn schema(client: &Client, schemas: &[String]) -> Result<Schema, Error> {
    let version: String = client.query_one("SELECT current_setting('server_version')", &[]).await?.get(0);
    let mut text = format!("PostgreSQL {version}\n");
    let enums = client
        .query(
            "SELECT format('enum %I.%I: %s', n.nspname, t.typname, string_agg(quote_literal(e.enumlabel), ', ' ORDER BY e.enumsortorder))
             FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace JOIN pg_enum e ON e.enumtypid = t.oid
             WHERE n.nspname = ANY($1) GROUP BY n.nspname, t.typname ORDER BY 1 LIMIT 200",
            &[&schemas],
        )
        .await?;
    fill(&mut text, enums.iter().map(|row| row.get(0)));
    let tables = client
        .query(
            "WITH rel AS (
                 SELECT c.oid, n.nspname, c.relname, c.relkind, count(*) OVER () AS total
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = ANY($1) AND c.relkind IN ('r', 'p', 'f', 'v', 'm') AND NOT c.relispartition
                 ORDER BY c.relkind IN ('v', 'm'), n.nspname, c.relname LIMIT $2)
             SELECT format('%s %I.%I(%s)%s', CASE WHEN relkind IN ('v', 'm') THEN 'view' ELSE 'table' END, nspname, relname,
                        (SELECT string_agg(format('%I %s%s', a.attname, format_type(a.atttypid, a.atttypmod),
                                                  CASE WHEN a.attnotnull THEN ' NOT NULL' ELSE '' END), ', ' ORDER BY a.attnum)
                         FROM pg_attribute a WHERE a.attrelid = rel.oid AND a.attnum > 0 AND NOT a.attisdropped),
                        (SELECT string_agg(' ' || pg_get_constraintdef(k.oid), ';' ORDER BY k.contype DESC, k.conname)
                         FROM pg_constraint k WHERE k.conrelid = rel.oid AND k.contype IN ('p', 'f'))),
                    total
             FROM rel ORDER BY relkind IN ('v', 'm'), nspname, relname",
            &[&schemas, &MAX_TABLES],
        )
        .await?;
    let total = tables.first().map_or(0, |row| row.get::<_, i64>(1));
    let sent = fill(&mut text, tables.iter().map(|row| row.get(0)));
    Ok(Schema { text, sent, total: u32::try_from(total).unwrap_or(u32::MAX) })
}

/// 執行計畫用到的表；計畫沒寫 schema 時找所有使用者 schema
pub async fn plan_tables(client: &Client, names: &[(Option<String>, String)]) -> Result<String, Error> {
    let (schemas, tables): (Vec<_>, Vec<_>) = names.iter().cloned().unzip();
    let mut text = String::new();
    section(
        client,
        &mut text,
        "Tables in the plan",
        "SELECT format('%I.%I', n.nspname, c.relname) AS name, c.reltuples::int8 AS estimated_rows, c.relpages::int8 * 8192 AS bytes,
                (SELECT string_agg(format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod)), ', ' ORDER BY a.attnum)
                 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) AS columns,
                (SELECT array_agg(pg_get_indexdef(i.indexrelid)) FROM pg_index i WHERE i.indrelid = c.oid) AS indexes
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p', 'm', 'f') AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
           AND EXISTS (SELECT 1 FROM unnest($1::text[], $2::text[]) AS want(s, t)
                       WHERE want.t = c.relname AND COALESCE(want.s, n.nspname) = n.nspname)
         ORDER BY 1 LIMIT 50",
        &[&schemas, &tables],
    )
    .await?;
    Ok(text)
}

/// 安全報告用的權限與設定
pub async fn security(client: &Client) -> Result<String, Error> {
    const USER: &str = "n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'";
    let mut text = String::new();
    let sections = [
        (
            "Roles",
            "SELECT r.rolname, r.rolsuper, r.rolcreaterole, r.rolcreatedb, r.rolcanlogin, r.rolreplication, r.rolbypassrls,
                    r.rolvaliduntil, ARRAY(SELECT g.rolname FROM pg_auth_members m JOIN pg_roles g ON g.oid = m.roleid
                                           WHERE m.member = r.oid ORDER BY 1) AS member_of
             FROM pg_roles r WHERE r.rolname !~ '^pg_' ORDER BY r.rolsuper DESC, 1 LIMIT 200"
                .to_owned(),
        ),
        (
            "Database privileges (null means defaults)",
            "SELECT d.datname, pg_get_userbyid(d.datdba) AS owner, d.datacl::text[] AS acl
             FROM pg_database d WHERE NOT d.datistemplate ORDER BY 1 LIMIT 100"
                .to_owned(),
        ),
        (
            "Schema privileges (null means defaults)",
            format!(
                "SELECT n.nspname, pg_get_userbyid(n.nspowner) AS owner, n.nspacl::text[] AS acl
                 FROM pg_namespace n WHERE {USER} ORDER BY 1 LIMIT 100"
            ),
        ),
        (
            "Tables granted to PUBLIC",
            format!(
                "SELECT format('%I.%I', n.nspname, c.relname) AS name, array_agg(DISTINCT x.privilege_type) AS privileges
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace, aclexplode(c.relacl) x
                 WHERE {USER} AND x.grantee = 0 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
                 GROUP BY 1 ORDER BY 1 LIMIT 100"
            ),
        ),
        (
            "Row level security",
            format!(
                "SELECT count(*) AS tables, count(*) FILTER (WHERE c.relrowsecurity) AS enabled,
                        (array_agg(format('%I.%I', n.nspname, c.relname)) FILTER (WHERE c.relrowsecurity
                             AND NOT EXISTS (SELECT 1 FROM pg_policy p WHERE p.polrelid = c.oid)))[1:50] AS enabled_without_policy,
                        (array_agg(format('%I.%I', n.nspname, c.relname)) FILTER (WHERE NOT c.relrowsecurity
                             AND EXISTS (SELECT 1 FROM pg_policy p WHERE p.polrelid = c.oid)))[1:50] AS policies_but_disabled
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {USER} AND c.relkind IN ('r', 'p')"
            ),
        ),
        (
            "SECURITY DEFINER functions",
            format!(
                "SELECT format('%I.%I', n.nspname, p.proname) AS name, pg_get_userbyid(p.proowner) AS owner,
                        COALESCE(array_to_string(p.proconfig, ',') ~ '(^|,)search_path=', false) AS sets_search_path,
                        p.proacl IS NULL OR EXISTS (SELECT 1 FROM aclexplode(p.proacl) x WHERE x.grantee = 0) AS public_can_execute
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE {USER} AND p.prosecdef ORDER BY 1 LIMIT 100"
            ),
        ),
        (
            "Settings",
            "SELECT s.name, s.setting FROM pg_settings s
             WHERE s.name IN ('ssl', 'ssl_min_protocol_version', 'password_encryption', 'listen_addresses', 'row_security',
                              'log_connections', 'log_disconnections', 'log_statement') ORDER BY 1"
                .to_owned(),
        ),
    ];
    for (title, sql) in &sections {
        section(client, &mut text, title, sql, &[]).await?;
    }
    // 沒有權限讀規則時照樣產生報告；options 可能有密碼，不讀
    client.batch_execute("SAVEPOINT hba").await?;
    let hba = "SELECT h.line_number, h.type, h.database, h.user_name, h.address, h.netmask, h.auth_method
               FROM pg_hba_file_rules h ORDER BY 1 LIMIT 200";
    if section(client, &mut text, "Access rules (pg_hba)", hba, &[]).await.is_err() {
        client.batch_execute("ROLLBACK TO SAVEPOINT hba").await?;
        text.push_str("\n## Access rules (pg_hba)\nNot readable by this role.\n");
    }
    Ok(text)
}

/// 效能報告用的大小、使用統計與設定
pub async fn performance(client: &Client) -> Result<String, Error> {
    let mut text = String::new();
    let sections = [
        (
            "Database",
            "SELECT current_setting('server_version') AS version, d.stats_reset, d.blks_hit, d.blks_read, d.temp_files, d.temp_bytes, d.deadlocks
             FROM pg_stat_database d WHERE d.datname = current_database()",
        ),
        (
            "Largest tables",
            "SELECT format('%I.%I', s.schemaname, s.relname) AS name, c.relpages::int8 * 8192 AS bytes, s.n_live_tup, s.n_dead_tup,
                    s.seq_scan, s.seq_tup_read, s.idx_scan, s.n_mod_since_analyze, s.last_vacuum, s.last_autovacuum, s.last_analyze, s.last_autoanalyze
             FROM pg_stat_user_tables s JOIN pg_class c ON c.oid = s.relid ORDER BY c.relpages DESC, 1 LIMIT 100",
        ),
        (
            "Largest indexes",
            "SELECT pg_get_indexdef(s.indexrelid) AS definition, c.relpages::int8 * 8192 AS bytes, s.idx_scan, i.indisunique, i.indisvalid
             FROM pg_stat_user_indexes s JOIN pg_class c ON c.oid = s.indexrelid JOIN pg_index i ON i.indexrelid = s.indexrelid
             ORDER BY c.relpages DESC, 1 LIMIT 150",
        ),
        (
            "Settings",
            "SELECT s.name, s.setting, s.unit FROM pg_settings s
             WHERE s.name IN ('shared_buffers', 'effective_cache_size', 'work_mem', 'maintenance_work_mem', 'max_connections',
                              'random_page_cost', 'effective_io_concurrency', 'max_wal_size', 'checkpoint_timeout', 'autovacuum',
                              'autovacuum_vacuum_scale_factor', 'autovacuum_analyze_scale_factor', 'default_statistics_target',
                              'max_parallel_workers_per_gather', 'track_io_timing', 'jit') ORDER BY 1",
        ),
    ];
    for (title, sql) in sections {
        section(client, &mut text, title, sql, &[]).await?;
    }
    text.push_str("\n## Problems pgMote already found\n");
    let found = overview::findings(client).await?;
    fill(&mut text, found.into_iter().map(|f| format!("{}: {} {}", f.code, f.name, f.detail)));
    Ok(text)
}
