//! ERD：讀出 schema 的表與外鍵，或由設計產生建立語句

use std::collections::{HashMap, HashSet};

use pgmote_shared::{CreateColumn, CreateRequest, ErdColumn, ErdDesign, ErdModel, ErdRelation, ErdTable};
use tokio_postgres::Client;

use crate::{create, ident::quote, ops::OpError};

type Result<T> = std::result::Result<T, OpError>;

const MAX_TABLES: usize = 300;

fn field<T>(name: &'static str, message: impl Into<String>) -> Result<T> {
    Err(OpError::Field(name, message.into()))
}

/// 讀表的欄位、主鍵；`pk_only` 只留主鍵欄
async fn tables_of(client: &Client, oids: &[u32], external: bool) -> Result<Vec<ErdTable>> {
    let rows = client
        .query(
            "SELECT c.oid, n.nspname::text, c.relname::text, c.relkind::text
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = ANY($1) ORDER BY c.relname",
            &[&oids],
        )
        .await
        .map_err(OpError::Pg)?;
    let columns = client
        .query(
            "SELECT a.attrelid, a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull,
                    EXISTS (SELECT 1 FROM pg_catalog.pg_constraint p
                            WHERE p.conrelid = a.attrelid AND p.contype = 'p' AND a.attnum = ANY(p.conkey)),
                    EXISTS (SELECT 1 FROM pg_catalog.pg_constraint f
                            WHERE f.conrelid = a.attrelid AND f.contype = 'f' AND a.attnum = ANY(f.conkey))
             FROM pg_catalog.pg_attribute a
             WHERE a.attrelid = ANY($1) AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attrelid, a.attnum",
            &[&oids],
        )
        .await
        .map_err(OpError::Pg)?;
    let mut by_table: HashMap<u32, Vec<ErdColumn>> = HashMap::new();
    for row in columns {
        let column = ErdColumn { name: row.get(1), type_name: row.get(2), nullable: row.get(3), pk: row.get(4), fk: row.get(5) };
        if external && !column.pk {
            continue;
        }
        by_table.entry(row.get(0)).or_default().push(column);
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let oid: u32 = row.get(0);
            let kind = match row.get::<_, String>(3).as_str() {
                "p" => "partitioned",
                "f" => "foreign_table",
                _ => "table",
            };
            ErdTable {
                oid,
                schema: row.get(1),
                name: row.get(2),
                kind: kind.into(),
                external,
                columns: by_table.remove(&oid).unwrap_or_default(),
            }
        })
        .collect())
}

/// 讀出 schema 的關聯圖
pub async fn model(client: &Client, schema: u32) -> Result<ErdModel> {
    let oids: Vec<u32> = client
        .query(
            "SELECT c.oid FROM pg_catalog.pg_class c
             WHERE c.relnamespace = $1 AND c.relkind IN ('r', 'p', 'f') AND NOT c.relispartition",
            &[&schema],
        )
        .await
        .map_err(OpError::Pg)?
        .into_iter()
        .map(|r| r.get(0))
        .collect();
    if oids.len() > MAX_TABLES {
        return field("schema", format!("這個 schema 有 {} 張表，超過 {MAX_TABLES} 張無法畫成一張圖", oids.len()));
    }
    let relations: Vec<ErdRelation> = client
        .query(
            "SELECT f.conname::text, f.conrelid, f.confrelid,
                    ARRAY(SELECT a.attname::text FROM unnest(f.conkey) WITH ORDINALITY k(num, i)
                          JOIN pg_catalog.pg_attribute a ON a.attrelid = f.conrelid AND a.attnum = k.num ORDER BY k.i),
                    ARRAY(SELECT a.attname::text FROM unnest(f.confkey) WITH ORDINALITY k(num, i)
                          JOIN pg_catalog.pg_attribute a ON a.attrelid = f.confrelid AND a.attnum = k.num ORDER BY k.i)
             FROM pg_catalog.pg_constraint f
             WHERE f.contype = 'f' AND f.conrelid = ANY($1) AND f.conparentid = 0
             ORDER BY f.conname",
            &[&oids],
        )
        .await
        .map_err(OpError::Pg)?
        .into_iter()
        .map(|r| ErdRelation { name: r.get(0), from: r.get(1), to: r.get(2), from_columns: r.get(3), to_columns: r.get(4) })
        .collect();
    let inside: HashSet<u32> = oids.iter().copied().collect();
    let outside: Vec<u32> =
        relations.iter().map(|r| r.to).filter(|o| !inside.contains(o)).collect::<HashSet<_>>().into_iter().collect();
    let mut tables = tables_of(client, &oids, false).await?;
    if !outside.is_empty() {
        tables.extend(tables_of(client, &outside, true).await?);
    }
    Ok(ErdModel { tables, relations })
}

fn name_ok(field_name: &'static str, name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 63 || name.contains('\0') {
        return field(field_name, format!("名稱「{name}」必須是 1 到 63 位元組"));
    }
    Ok(())
}

/// 已存在的表的欄位；表不存在回 None
async fn existing_columns(client: &Client, schema: &str, table: &str) -> Result<Option<Vec<String>>> {
    let rows = client
        .query(
            "SELECT a.attname::text FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p') AND a.attnum > 0 AND NOT a.attisdropped",
            &[&schema, &table],
        )
        .await
        .map_err(OpError::Pg)?;
    if rows.is_empty() {
        let exists: bool = client
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                                WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p'))",
                &[&schema, &table],
            )
            .await
            .map_err(OpError::Pg)?
            .get(0);
        return Ok(exists.then(Vec::new));
    }
    Ok(Some(rows.into_iter().map(|r| r.get(0)).collect()))
}

/// 由設計產生建立語句：先建表，再加外鍵
pub async fn design_sql(client: &Client, design: &ErdDesign) -> Result<Vec<String>> {
    name_ok("schema", &design.schema)?;
    if design.tables.len() > 50 {
        return field("tables", "一次最多設計 50 張表");
    }
    if design.tables.is_empty() && design.relations.is_empty() {
        return field("tables", "設計裡沒有新表或關聯");
    }
    let mut statements = Vec::new();
    let mut designed: HashMap<&str, Vec<String>> = HashMap::new();
    for table in &design.tables {
        name_ok("tables", &table.name)?;
        if table.columns.is_empty() || table.columns.len() > 200 {
            return field("columns", format!("「{}」要有 1 到 200 個欄位", table.name));
        }
        if designed.contains_key(table.name.as_str()) {
            return field("tables", format!("表名「{}」重複", table.name));
        }
        let mut seen = HashSet::new();
        for column in &table.columns {
            name_ok("columns", &column.name)?;
            if !seen.insert(column.name.as_str()) {
                return field("columns", format!("「{}」的欄位「{}」重複", table.name, column.name));
            }
            if !create::type_shape_ok(&column.type_name) {
                return field("columns", format!("「{}.{}」的型別寫法不正確", table.name, column.name));
            }
        }
        let request = CreateRequest {
            kind: "table".into(),
            schema: Some(design.schema.clone()),
            name: table.name.clone(),
            columns: table
                .columns
                .iter()
                .map(|c| CreateColumn {
                    name: c.name.clone(),
                    type_name: c.type_name.clone(),
                    nullable: c.nullable,
                    default: None,
                    primary_key: c.pk,
                    identity: false,
                })
                .collect(),
            table: None,
            index_columns: Vec::new(),
            unique: false,
            method: None,
            concurrently: false,
            owner: None,
        };
        statements.push(create::statement(&request).0);
        designed.insert(table.name.as_str(), table.columns.iter().map(|c| c.name.clone()).collect());
    }
    for relation in &design.relations {
        if relation.from_columns.is_empty() || relation.from_columns.len() != relation.to_columns.len() {
            return field("relations", format!("「{}」到「{}」的關聯兩邊欄位數要相同且至少一欄", relation.from_table, relation.to_table));
        }
        for (table, columns) in [(&relation.from_table, &relation.from_columns), (&relation.to_table, &relation.to_columns)] {
            let known = match designed.get(table.as_str()) {
                Some(list) => list.clone(),
                None => existing_columns(client, &design.schema, table)
                    .await?
                    .ok_or_else(|| OpError::Field("relations", format!("找不到資料表「{table}」")))?,
            };
            if let Some(missing) = columns.iter().find(|c| !known.contains(c)) {
                return field("relations", format!("「{table}」沒有欄位「{missing}」"));
            }
        }
        let list = |columns: &[String]| columns.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
        statements.push(format!(
            "ALTER TABLE {}.{} ADD FOREIGN KEY ({}) REFERENCES {}.{} ({});",
            quote(&design.schema),
            quote(&relation.from_table),
            list(&relation.from_columns),
            quote(&design.schema),
            quote(&relation.to_table),
            list(&relation.to_columns),
        ));
    }
    Ok(statements)
}
