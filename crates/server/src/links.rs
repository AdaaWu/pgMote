//! link：已開啟的伺服器連線，帳密只存在記憶體

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_core::{
    connect::{self, ConnParams, SslMode},
    pool::{Pool, Pooled},
};
use pgmote_ops::doctor;
use pgmote_shared::{IdResponse, Items, LinkInfo, OpenLinkRequest};

use crate::{
    audit,
    auth::{Account, Actor, Owner, SessionId},
    clock,
    connections::{Given, borrowed, prepare_tunnel, resolve_input, resolve_stored},
    crypto,
    error::{ApiErr, ApiJson, ApiResult},
    state::AppState,
};

const MAX_LINKS_PER_SESSION: usize = 10;

pub struct Link {
    pub info: LinkInfo,
    pub owner: SessionId,
    /// 開啟這條連線的帳號
    pub user: i64,
    pub params: ConnParams,
    pools: Mutex<HashMap<String, Arc<Pool>>>,
}

impl Link {
    fn pool(&self, database: &str) -> Arc<Pool> {
        let mut pools = self.pools.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pools.entry(database.to_owned()).or_insert_with(|| Pool::new(self.params.with_database(database))).clone()
    }

    /// 借一條指定資料庫的背景連線
    pub async fn client(&self, database: &str) -> ApiResult<Pooled> {
        let params = self.params.with_database(database);
        self.pool(database)
            .get()
            .await
            .map_err(|failure| ApiErr::pg_connect_failed(doctor::diagnose(&failure, &params)))
    }

    /// 借一條預設資料庫的背景連線
    pub async fn default_client(&self) -> ApiResult<Pooled> {
        self.client(&self.params.database).await
    }

    /// 關掉指定資料庫的背景連線，刪除或改名資料庫前要先做
    pub fn forget(&self, database: &str) {
        self.pools.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(database);
    }

    fn reap(&self) {
        let pools = self.pools.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pools.values().for_each(|pool| pool.reap());
    }
}

#[derive(Default)]
pub struct Links {
    map: Mutex<HashMap<String, Arc<Link>>>,
}

impl Links {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Link>>> {
        self.map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 取得屬於這個登入狀態的 link，其他情況一律當作不存在
    pub fn get(&self, owner: &SessionId, id: &str) -> ApiResult<Arc<Link>> {
        self.lock().get(id).filter(|link| &link.owner == owner).cloned().ok_or_else(ApiErr::not_found)
    }

    /// 移除符合條件的 link，回傳被移除的識別碼
    pub fn remove_where(&self, matches: impl Fn(&Link) -> bool) -> Vec<String> {
        let mut map = self.lock();
        let ids = map.iter().filter(|(_, link)| matches(link)).map(|(id, _)| id.clone()).collect::<Vec<_>>();
        for id in &ids {
            map.remove(id);
        }
        ids
    }

    /// 關閉閒置過久的背景連線
    pub fn reap(&self) {
        self.lock().values().for_each(|link| link.reap());
    }
}

pub async fn open(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Extension(Owner(owner)): Extension<Owner>,
    ApiJson(request): ApiJson<OpenLinkRequest>,
) -> ApiResult<(StatusCode, Json<LinkInfo>)> {
    let resolved = match (request.connection_id, request.temporary) {
        (Some(id), None) => {
            let given = Given { username: request.username, password: request.password };
            resolve_stored(&state, &account, id, given).await?
        }
        (None, Some(mut temporary)) => {
            temporary.password_mode = "prompt".into();
            temporary.passfile_path = None;
            if temporary.password.as_deref().unwrap_or("").is_empty() {
                return Err(ApiErr::field("password", "臨時連線必須輸入密碼"));
            }
            resolve_input(&account, temporary, true).await?
        }
        _ => return Err(ApiErr::field("connection_id", "connection_id 與 temporary 必須恰好提供一個")),
    };

    if state.links.lock().values().filter(|link| link.owner == owner).count() >= MAX_LINKS_PER_SESSION {
        return Err(ApiErr::limit_reached("已開啟的連線數達到上限，請先關閉不用的連線"));
    }

    if let Err(error) = prepare_tunnel(&state, &resolved, who).await {
        audit::record(&state, "link.opened", false, who, Some(resolved.name), Some(error.body.code.clone())).await;
        return Err(error);
    }
    let params = resolved.params;
    let connected = match connect::connect(&params).await {
        Ok(connected) => connected,
        Err(failure) => {
            let diagnosis = doctor::diagnose(&failure, &params);
            audit::record(&state, "link.opened", false, who, Some(resolved.name), Some(diagnosis.cause.clone())).await;
            return Err(ApiErr::pg_connect_failed(diagnosis));
        }
    };

    let info = LinkInfo {
        id: crypto::b64url(&crypto::random_bytes::<16>()),
        connection_id: resolved.connection_id,
        name: resolved.name,
        host: params.host.clone(),
        port: params.port,
        database: params.database.clone(),
        username: params.username.clone(),
        server_version: connected.server_version.clone(),
        tls: connected.tls,
        // 走通道時主機是從 SSH 主機看出去的位置，兩台之間由 SSH 加密
        ssl_downgraded: params.ssl_mode < SslMode::VerifyFull && !params.is_local(),
        ssh_tunnel: params.dialer.is_some(),
        shared: resolved.shared,
        epas: connected.epas,
        opened_at: clock::now(),
    };
    let link = Link { info: info.clone(), owner, user: account.id, pools: Mutex::new(HashMap::new()), params };
    link.pool(&link.params.database).seed(connected.client, connected.server_version_num);
    state.links.lock().insert(info.id.clone(), Arc::new(link));
    // 連線途中可能剛好被刪除或取消共用，或換了擁有者，放進清單後再確認一次
    if let Some(id) = info.connection_id {
        let error = match borrowed(&state, &account, id).await {
            Ok(shared) if shared == info.shared => None,
            Ok(_) => Some(ApiErr::conflict("這條連線剛換了擁有者，請再開一次")),
            Err(error) => Some(error),
        };
        if let Some(error) = error {
            state.close_links(|link| link.info.id == info.id);
            return Err(error);
        }
    }

    audit::record(&state, "link.opened", true, who, Some(info.name.clone()), None).await;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn list(State(state): State<AppState>, Extension(Owner(owner)): Extension<Owner>) -> Json<Items<LinkInfo>> {
    let mut items = state
        .links
        .lock()
        .values()
        .filter(|link| link.owner == owner)
        .map(|link| link.info.clone())
        .collect::<Vec<_>>();
    items.sort_by(|a, b| a.opened_at.cmp(&b.opened_at).then_with(|| a.id.cmp(&b.id)));
    Json(Items { items })
}

pub async fn close(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
) -> ApiResult<Json<IdResponse<String>>> {
    state.links.get(&owner, &id)?;
    state.close_links(|link| link.info.id == id);
    Ok(Json(IdResponse { id }))
}
