//! 結構比對端點

use axum::{Extension, Json, extract::State};
use pgmote_core::compare;
use pgmote_shared::{CompareRequest, CompareResult, CompareSide};

use crate::{
    auth::Owner,
    ddl_ops::op_error,
    error::{ApiErr, ApiJson, ApiResult, Fields},
    state::AppState,
};

fn check_side(fields: &mut Fields, prefix: &str, side: &CompareSide) {
    for (name, value) in [("database", &side.database), ("schema", &side.schema)] {
        let field = format!("{prefix}.{name}");
        fields.check(!value.trim().is_empty(), &field, "不可空白");
        fields.check(value.len() <= 63, &field, "不可超過 63 位元組");
    }
}

pub async fn run(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    ApiJson(request): ApiJson<CompareRequest>,
) -> ApiResult<Json<CompareResult>> {
    let mut fields = Fields::default();
    check_side(&mut fields, "source", &request.source);
    check_side(&mut fields, "target", &request.target);
    fields.check(request.source != request.target, "target", "來源與目標不可相同");
    fields.finish()?;

    // 兩邊的連線代號都先確認屬於這個登入階段
    let source_link = state.links.get(&owner, &request.source.link_id)?;
    let target_link = state.links.get(&owner, &request.target.link_id)?;

    // 同一個資料庫的連線池每次只借一條，兩邊依序讀取
    let source = {
        let client = source_link.client(&request.source.database).await?;
        compare::snapshot(&client, &request.source.schema).await.map_err(op_error)?
    };
    let target = {
        let client = target_link.client(&request.target.database).await?;
        compare::snapshot(&client, &request.target.schema).await.map_err(op_error)?
    };
    let (Some(source), Some(target)) = (source, target) else { return Err(ApiErr::not_found()) };
    Ok(Json(compare::compare(&source, &target, request.include_drops)))
}
