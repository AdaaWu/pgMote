//! ERD 端點

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use pgmote_core::erd;
use pgmote_shared::{ErdDesign, ErdModel, ErdStatements};
use serde::Deserialize;

use crate::{
    audit,
    auth::{ClientIp, Owner},
    ddl_ops::op_error,
    error::{ApiErr, ApiJson, ApiResult},
    jobs::pg_text,
    state::AppState,
};

#[derive(Deserialize)]
pub struct ErdQuery {
    schema: u32,
}

pub async fn model(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    Query(query): Query<ErdQuery>,
) -> ApiResult<Json<ErdModel>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(erd::model(&client, query.schema).await.map_err(op_error)?))
}

pub async fn sql(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(design): ApiJson<ErdDesign>,
) -> ApiResult<Json<ErdStatements>> {
    let client = state.links.get(&owner, &lid)?.client(&db).await?;
    Ok(Json(ErdStatements { statements: erd::design_sql(&client, &design).await.map_err(op_error)? }))
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(ClientIp(ip)): Extension<ClientIp>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(design): ApiJson<ErdDesign>,
) -> ApiResult<Json<ErdStatements>> {
    let link = state.links.get(&owner, &lid)?;
    let client = link.client(&db).await?;
    let statements = erd::design_sql(&client, &design).await.map_err(op_error)?;
    // 同一個交易內逐句執行，任一句失敗整批回復
    let result: Result<(), ApiErr> = async {
        client.batch_execute("BEGIN").await.map_err(|e| ApiErr::pg(&e))?;
        for (i, sql) in statements.iter().enumerate() {
            if let Err(e) = client.execute(sql.as_str(), &[]).await {
                let _ = client.batch_execute("ROLLBACK").await;
                return Err(ApiErr::pg_error(
                    e.as_db_error().map(|d| d.code().code().to_owned()),
                    format!("第 {} 句失敗，全部已回復：{}", i + 1, pg_text(&e)),
                ));
            }
        }
        client.batch_execute("COMMIT").await.map_err(|e| ApiErr::pg(&e))
    }
    .await;
    let names: Vec<String> = design.tables.iter().map(|t| format!("{}.{}", design.schema, t.name)).collect();
    let target = format!("erd {} @ {db}", if names.is_empty() { "新增關聯".to_owned() } else { names.join(", ") });
    audit::record(&state, "ddl.changed", result.is_ok(), ip, Some(link.info.name.clone()), Some(target)).await;
    result?;
    Ok(Json(ErdStatements { statements }))
}
