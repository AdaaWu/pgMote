//! 存取規則唯讀檢視：讀伺服器的規則檢視並標出被遮蔽的規則

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_ops::hba::{self, Entry};
use pgmote_shared::{HbaRuleItem, Items};

use crate::{
    auth::Owner,
    error::{ApiErr, ApiResult},
    state::AppState,
};

pub async fn list(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(lid): Path<String>,
) -> ApiResult<Json<Items<HbaRuleItem>>> {
    let client = state.links.get(&owner, &lid)?.default_client().await?;
    let rows = client
        .query(
            "SELECT line_number, type, database, user_name, address, netmask, auth_method, options, error
             FROM pg_catalog.pg_hba_file_rules
             ORDER BY line_number",
            &[],
        )
        .await
        .map_err(|error| {
            if error.code().map(|code| code.code()) == Some("42501") {
                let mut denied =
                    ApiErr::new(StatusCode::FORBIDDEN, "hba_permission_denied", "目前的帳號沒有讀取存取規則的權限");
                denied.body.hint = Some(
                    "改用 superuser 連線，或請 superuser 執行 GRANT SELECT ON pg_hba_file_rules TO 帳號; \
                     與 GRANT EXECUTE ON FUNCTION pg_hba_file_rules TO 帳號;"
                        .into(),
                );
                denied
            } else {
                ApiErr::pg(&error)
            }
        })?;

    let mut items = Vec::with_capacity(rows.len());
    let mut entries = Vec::new();
    for row in &rows {
        let line: i32 = row.get(0);
        let conn_type: Option<String> = row.get(1);
        let databases: Vec<String> = row.get::<_, Option<Vec<String>>>(2).unwrap_or_default();
        let users: Vec<String> = row.get::<_, Option<Vec<String>>>(3).unwrap_or_default();
        let address: Option<String> = row.get(4);
        let netmask: Option<String> = row.get(5);
        let method: Option<String> = row.get(6);
        let options: Vec<String> = row.get::<_, Option<Vec<String>>>(7).unwrap_or_default();
        let error: Option<String> = row.get(8);

        let rule = match (&conn_type, &method, &error) {
            (Some(conn_type), Some(method), None) => hba::rule_from_view(
                line as usize,
                conn_type,
                &databases,
                &users,
                address.as_deref(),
                netmask.as_deref(),
                method,
                &options,
            ),
            _ => None,
        };
        let raw_address = match (address, netmask) {
            (Some(address), Some(netmask)) => Some(format!("{address} {netmask}")),
            (address, _) => address,
        };
        let shown_address = rule.as_ref().and_then(|r| r.address.as_ref()).map(hba::address_text).or(raw_address);
        if let Some(rule) = rule {
            entries.push(Entry::Rule(rule));
        }
        items.push(HbaRuleItem {
            line,
            conn_type,
            databases,
            users,
            address: shown_address,
            method,
            options,
            error,
            shadowed_by: None,
        });
    }

    for shadow in hba::find_shadowed(&entries) {
        if let Some(item) = items.iter_mut().find(|item| item.line as usize == shadow.line) {
            item.shadowed_by = Some(shadow.by_line as i32);
        }
    }
    Ok(Json(Items { items }))
}
