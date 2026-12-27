//! 背景程序：維護、匯入、匯出共用的登記、輸出與終止

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use pgmote_core::connect::{self, Canceller, Notice};
use pgmote_ops::doctor;
use pgmote_shared::{DdlAction, DdlRequest, Empty, Items, JobDetail, JobInfo};
use tokio::sync::{Notify, mpsc};

use crate::{
    audit,
    auth::{Actor, Owner, SessionId},
    clock, crypto,
    ddl_ops::prepare,
    error::{ApiErr, ApiJson, ApiResult},
    links::Link,
    state::AppState,
};

/// 每個登入狀態同時執行中的背景程序上限
const MAX_RUNNING: usize = 5;
/// 每個登入狀態保留的已結束程序
const MAX_FINISHED: usize = 50;
/// 每個程序保留的輸出行數
const MAX_OUTPUT: usize = 2000;

struct JobState {
    status: &'static str,
    finished_at: Option<String>,
    error: Option<String>,
    output: VecDeque<String>,
}

/// 終止背景程序的方式
pub enum Stop {
    /// 對資料庫送出取消要求
    Pg(Box<Canceller>),
    /// 通知執行外部工具的工作結束子程序
    Process(Arc<Notify>),
}

impl Stop {
    async fn stop(&self) -> Result<(), String> {
        match self {
            Stop::Pg(canceller) => canceller.cancel().await,
            Stop::Process(notify) => {
                notify.notify_one();
                Ok(())
            }
        }
    }
}

pub struct Job {
    id: String,
    owner: SessionId,
    kind: &'static str,
    title: String,
    link_name: String,
    database: String,
    started_at: String,
    stop: Stop,
    cancelled: AtomicBool,
    state: Mutex<JobState>,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_running(&self) -> bool {
        self.running()
    }

    fn running(&self) -> bool {
        self.lock().status == "running"
    }

    pub fn push(&self, line: String) {
        let mut state = self.lock();
        if state.output.len() >= MAX_OUTPUT {
            state.output.pop_front();
        }
        state.output.push_back(line);
    }

    /// 結束：成功訊息寫進輸出，失敗訊息另外保存；有人按過終止就記為已終止
    pub fn finish(&self, result: Result<String, String>) {
        let mut state = self.lock();
        state.finished_at = Some(clock::now());
        match result {
            Ok(message) => {
                state.status = "succeeded";
                state.output.push_back(message);
            }
            Err(message) => {
                state.status = if self.cancelled.load(Ordering::SeqCst) { "cancelled" } else { "failed" };
                state.error = Some(message);
            }
        }
    }

    pub fn info(&self) -> JobInfo {
        let state = self.lock();
        JobInfo {
            id: self.id.clone(),
            kind: self.kind.into(),
            title: self.title.clone(),
            link_name: self.link_name.clone(),
            database: self.database.clone(),
            status: state.status.into(),
            started_at: self.started_at.clone(),
            finished_at: state.finished_at.clone(),
            error: state.error.clone(),
        }
    }

    /// 把連線送來的通知轉成輸出，連線關閉時自動結束
    pub fn pump(self: &Arc<Self>, mut notices: mpsc::Receiver<Notice>) {
        let job = self.clone();
        tokio::spawn(async move {
            while let Some(notice) = notices.recv().await {
                job.push(format!("{}: {}", notice.severity, notice.message));
            }
        });
    }
}

#[derive(Default)]
pub struct Jobs {
    map: Mutex<HashMap<String, Arc<Job>>>,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Job>>> {
        self.map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 登記新的背景程序；執行中的達上限時拒絕，已結束的超過保留數時刪最舊的
    pub fn start(
        &self,
        owner: SessionId,
        kind: &'static str,
        title: String,
        link_name: &str,
        database: &str,
        stop: Stop,
    ) -> ApiResult<Arc<Job>> {
        let mut map = self.lock();
        let mine: Vec<Arc<Job>> = map.values().filter(|job| job.owner == owner).cloned().collect();
        if mine.iter().filter(|job| job.running()).count() >= MAX_RUNNING {
            return Err(ApiErr::limit_reached("執行中的背景程序達到上限，請等待或終止其中一個"));
        }
        let mut finished: Vec<&Arc<Job>> = mine.iter().filter(|job| !job.running()).collect();
        if finished.len() >= MAX_FINISHED {
            finished.sort_by(|a, b| a.started_at.cmp(&b.started_at));
            for job in &finished[..=finished.len() - MAX_FINISHED] {
                map.remove(&job.id);
            }
        }
        let job = Arc::new(Job {
            id: crypto::b64url(&crypto::random_bytes::<16>()),
            owner,
            kind,
            title,
            link_name: link_name.to_owned(),
            database: database.to_owned(),
            started_at: clock::now(),
            stop,
            cancelled: AtomicBool::new(false),
            state: Mutex::new(JobState { status: "running", finished_at: None, error: None, output: VecDeque::new() }),
        });
        map.insert(job.id.clone(), job.clone());
        Ok(job)
    }

    fn get(&self, owner: &SessionId, id: &str) -> ApiResult<Arc<Job>> {
        self.lock().get(id).filter(|job| &job.owner == owner).cloned().ok_or_else(ApiErr::not_found)
    }

    /// 有背景程序在跑的登入狀態
    pub fn busy_owners(&self) -> Vec<SessionId> {
        self.lock().values().filter(|job| job.running()).map(|job| job.owner).collect()
    }

    /// 取消並清除符合條件的程序；條件收登入狀態與連線名稱
    pub fn remove_where(&self, matches: impl Fn(&SessionId, &str) -> bool) {
        let removed: Vec<Arc<Job>> = {
            let mut map = self.lock();
            let ids: Vec<String> = map.values().filter(|job| matches(&job.owner, &job.link_name)).map(|job| job.id.clone()).collect();
            ids.iter().filter_map(|id| map.remove(id)).collect()
        };
        for job in removed.into_iter().filter(|job| job.running()) {
            job.cancelled.store(true, Ordering::SeqCst);
            tokio::spawn(async move {
                let _ = job.stop.stop().await;
            });
        }
    }
}

/// 資料庫錯誤的文字，含位置
pub fn pg_text(error: &pgmote_core::tokio_postgres::Error) -> String {
    match error.as_db_error() {
        Some(db) => match db.where_() {
            Some(place) => format!("{}（{place}）", db.message()),
            None => db.message().to_owned(),
        },
        None => error.to_string(),
    }
}

/// 開一條專用連線，回傳連線、取消器與通知
pub async fn dedicated(link: &Link, database: &str) -> ApiResult<connect::Connected> {
    let params = link.params.with_database(database);
    connect::connect(&params).await.map_err(|failure| ApiErr::pg_connect_failed(doctor::diagnose(&failure, &params)))
}

pub async fn list(State(state): State<AppState>, Extension(Owner(owner)): Extension<Owner>) -> Json<Items<JobInfo>> {
    let mut items: Vec<JobInfo> =
        state.jobs.lock().values().filter(|job| job.owner == owner).map(|job| job.info()).collect();
    items.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    Json(Items { items })
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobDetail>> {
    let job = state.jobs.get(&owner, &id)?;
    let output = job.lock().output.iter().cloned().collect();
    Ok(Json(JobDetail { job: job.info(), output }))
}

pub async fn cancel(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobInfo>> {
    let job = state.jobs.get(&owner, &id)?;
    if !job.running() {
        return Err(ApiErr::conflict("這個背景程序已經結束"));
    }
    job.cancelled.store(true, Ordering::SeqCst);
    job.stop.stop().await.map_err(|e| ApiErr::new(StatusCode::BAD_GATEWAY, "cancel_failed", e))?;
    Ok(Json(job.info()))
}

pub async fn remove(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Path(id): Path<String>,
) -> ApiResult<Json<Empty>> {
    let job = state.jobs.get(&owner, &id)?;
    if job.running() {
        return Err(ApiErr::conflict("執行中的背景程序要先終止"));
    }
    state.jobs.lock().remove(&id);
    Ok(Json(Empty {}))
}

/// 以背景程序執行維護操作
pub async fn start_ddl(
    State(state): State<AppState>,
    Extension(Owner(owner)): Extension<Owner>,
    Extension(who): Extension<Actor>,
    Path((lid, db)): Path<(String, String)>,
    ApiJson(request): ApiJson<DdlRequest>,
) -> ApiResult<(StatusCode, Json<JobInfo>)> {
    if !matches!(
        request.action,
        DdlAction::Vacuum { .. } | DdlAction::Analyze { .. } | DdlAction::Reindex { .. } | DdlAction::Cluster { .. }
    ) {
        return Err(ApiErr::field("action", "只有 VACUUM、ANALYZE、REINDEX、CLUSTER 可以在背景執行"));
    }
    let link = state.links.get(&owner, &lid)?;
    let connected = dedicated(&link, &db).await?;
    let (built, _) = prepare(&connected.client, &request).await?;
    let job = state.jobs.start(owner, "maintenance", built.summary.clone(), &link.info.name, &db, Stop::Pg(Box::new(connected.canceller())))?;
    job.pump(connected.notices);
    job.push(built.sql.clone());
    let info = job.info();
    let client = connected.client;
    let link_name = link.info.name.clone();
    tokio::spawn(async move {
        let result = client.execute(built.sql.as_str(), &[]).await;
        let ok = result.is_ok();
        job.finish(result.map(|_| "完成".to_owned()).map_err(|e| pg_text(&e)));
        let action = serde_json::to_value(&request.action)
            .ok()
            .and_then(|v| v.get("action").and_then(|a| a.as_str()).map(str::to_owned))
            .unwrap_or_default();
        audit::record(&state, "ddl.changed", ok, who, Some(link_name), Some(format!("{action} {} @ {db}", built.summary)))
            .await;
    });
    Ok((StatusCode::ACCEPTED, Json(info)))
}
