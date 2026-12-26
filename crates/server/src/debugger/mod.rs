//! 預存程序除錯器：除錯階段表與 pldebugger 的執行流程
//! - 直接模式：目標連線呼叫函式，收到 PLDBGBREAK 通知後由代理連線接上
//! - 間接模式：代理連線設全域中斷點，等任一個連線呼叫到
//! - 逐步與繼續會等到下一個停點，所以在背景工作執行

pub mod api;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use pgmote_core::{
    connect::{Canceller, Notice},
    debugger::{self as pldbg, Step},
    tokio_postgres::{Client, Error, types::ToSql},
};
use pgmote_shared::{
    DebugBreakpoint, DebugFrame, DebugInfo, DebugMode, DebugPhase, DebugResult, DebugState, DebugVariable,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    task::JoinHandle,
};

use crate::{auth::SessionId, crypto};

/// 每個登入狀態同時進行的除錯階段上限
const MAX_PER_OWNER: usize = 2;
/// 沒有指令就自動結束的時間
const IDLE: Duration = Duration::from_secs(30 * 60);
/// 背景工作檢查閒置的間隔
const CHECK: Duration = Duration::from_secs(5);
/// 結果最多保留的列數
const MAX_ROWS: usize = 1000;
/// 通知最多保留的則數
const MAX_NOTICES: usize = 200;
/// 中止目標最多等待的時間
const ABORT_WAIT: Duration = Duration::from_secs(3);

fn message(error: &Error) -> String {
    error.as_db_error().map(|db| db.message().to_owned()).unwrap_or_else(|| error.to_string())
}

struct Inner {
    phase: DebugPhase,
    version: u64,
    /// pldebugger 的除錯代號
    debug: Option<i32>,
    frame: i32,
    oid: Option<u32>,
    source: Option<String>,
    line: Option<i32>,
    stack: Vec<DebugFrame>,
    variables: Vec<DebugVariable>,
    breakpoints: Vec<DebugBreakpoint>,
    result: Option<DebugResult>,
    notices: Vec<String>,
    error: Option<String>,
    sources: HashMap<u32, String>,
    /// 已結束，背景工作的結果不再寫入
    closed: bool,
}

/// 指令被拒絕的原因
pub enum Rejected {
    /// 狀態不允許
    Conflict(&'static str),
    /// 輸入不正確
    Invalid(String),
}

pub struct Session {
    id: String,
    owner: SessionId,
    link_name: String,
    function: String,
    mode: DebugMode,
    started: Instant,
    inner: Mutex<Inner>,
    changed: Notify,
    last: Mutex<Instant>,
    proxy: tokio::sync::Mutex<Option<Client>>,
    proxy_cancel: Canceller,
    target_cancel: Option<Canceller>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Session {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 改狀態並喚醒等待者；已結束時不寫入
    fn update(&self, change: impl FnOnce(&mut Inner)) {
        {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            change(&mut inner);
            inner.version += 1;
        }
        self.changed.notify_waiters();
    }

    pub fn link_name(&self) -> &str {
        &self.link_name
    }

    pub fn function(&self) -> &str {
        &self.function
    }

    /// 記錄一次指令，重新計算閒置時間
    pub fn touch(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn idle(&self) -> Duration {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }

    fn closed(&self) -> bool {
        self.lock().closed
    }

    pub fn info(&self) -> DebugInfo {
        DebugInfo { id: self.id.clone(), function: self.function.clone(), mode: self.mode, status: self.lock().phase }
    }

    pub fn state(&self) -> DebugState {
        let inner = self.lock();
        DebugState {
            version: inner.version,
            status: inner.phase,
            oid: inner.oid,
            source: inner.source.clone(),
            line: inner.line,
            stack: inner.stack.clone(),
            variables: inner.variables.clone(),
            breakpoints: inner.breakpoints.clone(),
            result: inner.result.clone(),
            notices: inner.notices.clone(),
            error: inner.error.clone(),
        }
    }

    fn spawn(self: &Arc<Self>, task: impl Future<Output = ()> + Send + 'static) {
        let handle = tokio::spawn(task);
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
    }

    /// 停住後重抓堆疊、變數與原始碼
    async fn refresh(&self, client: &Client, debug: i32, frame: i32) -> Result<(), Error> {
        let stack = pldbg::stack(client, debug).await?;
        let variables = pldbg::variables(client, debug).await?;
        let current = stack.iter().find(|f| f.level == frame).or_else(|| stack.first());
        let mut source = None;
        if let Some(current) = current
            && !self.lock().sources.contains_key(&current.oid)
        {
            source = Some((current.oid, pldbg::source(client, debug, current.oid).await?));
        }
        let (oid, line) = current.map(|f| (f.oid, f.line)).unzip();
        self.update(|inner| {
            if let Some((oid, text)) = source {
                inner.sources.insert(oid, text);
            }
            inner.phase = DebugPhase::Paused;
            inner.frame = frame;
            if let Some(oid) = oid {
                inner.source = inner.sources.get(&oid).cloned();
                inner.oid = Some(oid);
                inner.line = line;
            }
            inner.stack = stack
                .into_iter()
                .map(|f| DebugFrame { level: f.level, function: f.function, oid: f.oid, line: f.line, args: f.args })
                .collect();
            inner.variables = variables
                .into_iter()
                .map(|v| DebugVariable { name: v.name, class: v.class, type_name: v.type_name, value: v.value })
                .collect();
        });
        Ok(())
    }

    /// 代理連線出錯：目標跑完時直接模式等目標查詢回報，間接模式就此結束
    fn proxy_failed(&self, error: &Error) {
        if pldbg::is_terminated(error) {
            if self.mode == DebugMode::Indirect {
                self.update(|inner| inner.phase = DebugPhase::Finished);
            }
        } else {
            let text = message(error);
            self.update(|inner| {
                inner.phase = DebugPhase::Failed;
                inner.error = Some(text);
            });
        }
    }

    /// 停住時才能下的指令：取得除錯代號
    fn paused(&self) -> Result<i32, Rejected> {
        let inner = self.lock();
        match (inner.phase, inner.debug) {
            (DebugPhase::Paused, Some(debug)) if !inner.closed => Ok(debug),
            _ => Err(Rejected::Conflict("目前沒有停在中斷點，請等函式停住再操作")),
        }
    }

    /// 逐步或繼續，在背景等到下一個停點
    pub fn step(self: &Arc<Self>, step: Step) -> Result<(), Rejected> {
        let debug = self.paused()?;
        self.update(|inner| inner.phase = DebugPhase::Running);
        let session = self.clone();
        self.spawn(async move {
            let guard = session.proxy.lock().await;
            let Some(client) = guard.as_ref() else { return };
            let outcome = match pldbg::step(client, debug, step).await {
                Ok(()) => session.refresh(client, debug, 0).await,
                Err(error) => Err(error),
            };
            if let Err(error) = outcome {
                session.proxy_failed(&error);
            }
        });
        Ok(())
    }

    /// 切換中斷點：已有就移除，沒有就加上
    pub async fn toggle_breakpoint(&self, oid: u32, line: i32) -> Result<(), Rejected> {
        let debug = self.paused()?;
        let guard = self.proxy.lock().await;
        let client = guard.as_ref().ok_or(Rejected::Conflict("除錯已結束"))?;
        let exists = self.lock().breakpoints.iter().any(|b| b.oid == oid && b.line == line);
        let done = if exists {
            pldbg::drop_breakpoint(client, debug, oid, line).await
        } else {
            pldbg::set_breakpoint(client, debug, oid, line).await
        }
        .map_err(|error| Rejected::Invalid(message(&error)))?;
        if !done {
            return Err(Rejected::Invalid(format!("第 {line} 行不能設中斷點")));
        }
        self.update(|inner| {
            if exists {
                inner.breakpoints.retain(|b| !(b.oid == oid && b.line == line));
            } else {
                inner.breakpoints.push(DebugBreakpoint { oid, line });
            }
        });
        Ok(())
    }

    /// 改目前所選堆疊層的變數值
    pub async fn deposit(&self, name: &str, value: &str) -> Result<(), Rejected> {
        let debug = self.paused()?;
        let guard = self.proxy.lock().await;
        let client = guard.as_ref().ok_or(Rejected::Conflict("除錯已結束"))?;
        let ok = pldbg::deposit(client, debug, name, value).await.map_err(|error| Rejected::Invalid(message(&error)))?;
        if !ok {
            return Err(Rejected::Invalid(format!("無法把 {name} 改成這個值，請確認名稱與型別")));
        }
        let frame = self.lock().frame;
        self.refresh(client, debug, frame).await.map_err(|error| Rejected::Invalid(message(&error)))
    }

    /// 切換到另一層堆疊，看那一層的變數與原始碼
    pub async fn select_frame(&self, frame: i32) -> Result<(), Rejected> {
        let debug = self.paused()?;
        if !self.lock().stack.iter().any(|f| f.level == frame) {
            return Err(Rejected::Invalid("沒有這一層堆疊".to_owned()));
        }
        let guard = self.proxy.lock().await;
        let client = guard.as_ref().ok_or(Rejected::Conflict("除錯已結束"))?;
        let outcome = match pldbg::select_frame(client, debug, frame).await {
            Ok(()) => self.refresh(client, debug, frame).await,
            Err(error) => Err(error),
        };
        outcome.map_err(|error| Rejected::Invalid(message(&error)))
    }

    /// 中止目標、關閉兩條連線；已結束的狀態保留給前端看
    pub async fn shutdown(&self, reason: &str) {
        let debug = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            inner.closed = true;
            (inner.phase == DebugPhase::Paused).then_some(inner.debug).flatten()
        };
        if let Some(debug) = debug
            && let Ok(guard) = self.proxy.try_lock()
            && let Some(client) = guard.as_ref()
        {
            let _ = tokio::time::timeout(ABORT_WAIT, pldbg::abort_target(client, debug)).await;
        }
        if let Some(target) = &self.target_cancel {
            let _ = target.cancel().await;
        }
        let _ = self.proxy_cancel.cancel().await;
        let tasks: Vec<JoinHandle<()>> = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for task in tasks {
            task.abort();
        }
        self.proxy.lock().await.take();
        {
            let mut inner = self.lock();
            if !matches!(inner.phase, DebugPhase::Finished | DebugPhase::Failed) {
                inner.phase = DebugPhase::Failed;
                inner.error = Some(reason.to_owned());
            }
            inner.version += 1;
        }
        self.changed.notify_waiters();
    }
}

/// 直接模式：目標連線呼叫函式，結束時寫入結果或錯誤
async fn run_target(session: Arc<Session>, client: Client, sql: String, args: Vec<Option<String>>, procedure: bool) {
    let params: Vec<&(dyn ToSql + Sync)> = args.iter().map(|arg| arg as &(dyn ToSql + Sync)).collect();
    let outcome = if procedure {
        client.execute(&sql, &params).await.map(|_| None)
    } else {
        client.query(&sql, &params).await.map(|rows| {
            let columns = rows.first().map(|row| row.get::<_, Vec<String>>(0)).unwrap_or_default();
            let truncated = rows.len() > MAX_ROWS;
            let rows = rows.iter().take(MAX_ROWS).map(|row| row.get::<_, Vec<Option<String>>>(1)).collect();
            Some(DebugResult { columns, rows, truncated })
        })
    };
    session.update(|inner| match outcome {
        Ok(result) => {
            inner.phase = DebugPhase::Finished;
            inner.result = result;
        }
        Err(error) => {
            inner.phase = DebugPhase::Failed;
            inner.error = Some(message(&error));
        }
    });
}

/// 直接模式：轉送目標連線的通知；PLDBGBREAK 交給接上的工作
async fn pump(session: Arc<Session>, mut notices: mpsc::Receiver<Notice>, port: oneshot::Sender<i32>) {
    let mut port = Some(port);
    while let Some(notice) = notices.recv().await {
        if let Some(rest) = notice.message.strip_prefix("PLDBGBREAK:") {
            if let (Some(sender), Ok(number)) = (port.take(), rest.trim().parse()) {
                let _ = sender.send(number);
            }
            continue;
        }
        session.update(|inner| {
            if inner.notices.len() < MAX_NOTICES {
                inner.notices.push(format!("{}: {}", notice.severity, notice.message));
            }
        });
    }
}

/// 直接模式：收到工作槽代號後由代理連線接上，停在第一個語句
async fn attach(session: Arc<Session>, port: oneshot::Receiver<i32>) {
    // 目標在停住前就出錯時拿不到代號，由目標的工作回報
    let Ok(port) = port.await else { return };
    let guard = session.proxy.lock().await;
    let Some(client) = guard.as_ref() else { return };
    let outcome = async {
        let debug = pldbg::attach(client, port).await?;
        session.lock().debug = Some(debug);
        pldbg::wait_for_breakpoint(client, debug).await?;
        session.refresh(client, debug, 0).await
    }
    .await;
    if let Err(error) = outcome {
        session.proxy_failed(&error);
    }
}

/// 間接模式：等任一個連線呼叫到，停在第一個語句
async fn wait_indirect(session: Arc<Session>, debug: i32) {
    let guard = session.proxy.lock().await;
    let Some(client) = guard.as_ref() else { return };
    let outcome = async {
        pldbg::wait_for_target(client, debug).await?;
        session.update(|inner| inner.phase = DebugPhase::Running);
        pldbg::wait_for_breakpoint(client, debug).await?;
        session.refresh(client, debug, 0).await
    }
    .await;
    if let Err(error) = outcome {
        session.proxy_failed(&error);
    }
}

/// 閒置逾時就結束
async fn watch(session: Arc<Session>) {
    loop {
        tokio::time::sleep(CHECK).await;
        if session.closed() {
            return;
        }
        if session.idle() >= IDLE {
            session.shutdown("閒置 30 分鐘，已結束除錯").await;
            return;
        }
    }
}

/// 開始除錯需要的連線與參數
pub struct Start {
    pub owner: SessionId,
    pub link_name: String,
    pub function: String,
    pub proxy: pgmote_core::connect::Connected,
    pub kind: StartKind,
}

pub enum StartKind {
    Direct { target: Box<pgmote_core::connect::Connected>, sql: String, args: Vec<Option<String>>, procedure: bool },
    /// 已建立監聽並設好全域中斷點的除錯代號
    Indirect { debug: i32 },
}

#[derive(Default)]
pub struct Debuggers {
    map: Mutex<HashMap<String, Arc<Session>>>,
}

impl Debuggers {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Session>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 這個登入狀態還沒結束的除錯階段數量
    pub fn live(&self, owner: &SessionId) -> usize {
        self.lock().values().filter(|s| &s.owner == owner && !s.closed()).count()
    }

    /// 建立階段並開始背景工作；超過上限回 None。必須在 tokio 執行環境內呼叫
    pub fn start(&self, start: Start) -> Option<Arc<Session>> {
        let mut map = self.lock();
        if map.values().filter(|s| s.owner == start.owner && !s.closed()).count() >= MAX_PER_OWNER {
            return None;
        }
        let id = format!("d_{:016x}", u64::from_be_bytes(crypto::random_bytes::<8>()));
        let proxy_cancel = start.proxy.canceller();
        let (mode, phase, debug, target_cancel) = match &start.kind {
            StartKind::Direct { target, .. } => (DebugMode::Direct, DebugPhase::Running, None, Some(target.canceller())),
            StartKind::Indirect { debug } => (DebugMode::Indirect, DebugPhase::Waiting, Some(*debug), None),
        };
        let session = Arc::new(Session {
            id: id.clone(),
            owner: start.owner,
            link_name: start.link_name,
            function: start.function,
            mode,
            started: Instant::now(),
            inner: Mutex::new(Inner {
                phase,
                version: 1,
                debug,
                frame: 0,
                oid: None,
                source: None,
                line: None,
                stack: Vec::new(),
                variables: Vec::new(),
                breakpoints: Vec::new(),
                result: None,
                notices: Vec::new(),
                error: None,
                sources: HashMap::new(),
                closed: false,
            }),
            changed: Notify::new(),
            last: Mutex::new(Instant::now()),
            proxy: tokio::sync::Mutex::new(Some(start.proxy.client)),
            proxy_cancel,
            target_cancel,
            tasks: Mutex::new(Vec::new()),
        });
        match start.kind {
            StartKind::Direct { target, sql, args, procedure } => {
                let target = *target;
                let (sender, receiver) = oneshot::channel();
                session.spawn(pump(session.clone(), target.notices, sender));
                session.spawn(attach(session.clone(), receiver));
                session.spawn(run_target(session.clone(), target.client, sql, args, procedure));
            }
            StartKind::Indirect { debug } => session.spawn(wait_indirect(session.clone(), debug)),
        }
        tokio::spawn(watch(session.clone()));
        map.insert(id, session.clone());
        Some(session)
    }

    /// 這個登入狀態的除錯階段，依開始順序
    pub fn list(&self, owner: &SessionId) -> Vec<DebugInfo> {
        let mut found: Vec<(Instant, DebugInfo)> =
            self.lock().values().filter(|s| &s.owner == owner).map(|s| (s.started, s.info())).collect();
        found.sort_by_key(|(started, _)| *started);
        found.into_iter().map(|(_, info)| info).collect()
    }

    /// 依 id 取得；不屬於這個登入狀態就是 None
    pub fn get(&self, owner: &SessionId, id: &str) -> Option<Arc<Session>> {
        self.lock().get(id).filter(|s| &s.owner == owner).cloned()
    }

    /// 從表中移除；不屬於這個登入狀態就是 None
    pub fn remove(&self, owner: &SessionId, id: &str) -> Option<Arc<Session>> {
        let mut map = self.lock();
        if !map.get(id).is_some_and(|s| &s.owner == owner) {
            return None;
        }
        map.remove(id)
    }

    /// 結束符合條件的除錯階段；條件收登入狀態與連線名稱
    pub fn remove_where(&self, matches: impl Fn(&SessionId, &str) -> bool, reason: &'static str) {
        let removed: Vec<Arc<Session>> = {
            let mut map = self.lock();
            let ids: Vec<String> = map.values().filter(|s| matches(&s.owner, &s.link_name)).map(|s| s.id.clone()).collect();
            ids.iter().filter_map(|id| map.remove(id)).collect()
        };
        for session in removed {
            tokio::spawn(async move { session.shutdown(reason).await });
        }
    }
}
