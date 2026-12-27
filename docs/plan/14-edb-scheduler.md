# 14 EDB 排程器（P6）

## 重點

- 管理 EPAS 的 `DBMS_SCHEDULER`：程式（program）、排程（schedule）、工作（job）的檢視、建立、刪除，工作的啟用、停用、立即執行、停止，與執行紀錄。
- 建立與變更一律呼叫 `DBMS_SCHEDULER` 的程序，參數用綁定變數；讀取用 EPAS 的 scheduler 系統檢視。
- 需要 EPAS 裝好 `edb_job_scheduler` 與 `dbms_scheduler` 擴充套件，並把 `edb_job_scheduler` 加進 `shared_preload_libraries`；狀態頁檢查並說明缺什麼。
- 不新增 Rust 相依套件；測試環境沿用計劃 13 的 EPAS 容器。
- 🔴 最大風險：沒有 EPAS 測試環境；與計劃 13 相同，先取得 token。

## 做法調整（D91，2026-12-27）

- 不做實測，也不用準備 EDB 帳號與測試環境；查詢依官方文件與 pgAdmin 原始碼撰寫。
- 端點 166 到 168 改成回傳語句，不執行，也不寫稽核。
- 清單標「已完成，未在真的 EDB 上實測」，畫面標「實驗性」；一般 PostgreSQL 上不受影響的部分照常實測。
- 結果：放在伺服器頁的分頁；166 到 168 併進 159；不做「停止執行中的工作」。端點與驗收條件以系統設計書為準。

## 開工前要下載的東西

- 同計劃 13（EPAS 容器）；容器要多裝並啟用 edb_job_scheduler。

## 決策（D69）

- **決定**：
  - 只透過 `DBMS_SCHEDULER` 的公開程序寫入（CREATE_PROGRAM、CREATE_SCHEDULE、CREATE_JOB、DROP_PROGRAM、DROP_SCHEDULE、DROP_JOB、ENABLE、DISABLE、RUN_JOB、STOP_JOB、DEFINE_PROGRAM_ARGUMENT、SET_JOB_ARGUMENT_VALUE），不直接改系統表。
  - 頻率用 EPAS 的 repeat_interval 字串（`FREQ=DAILY;BYHOUR=2` 這種格式），畫面提供常用組合並允許直接輸入；格式錯由資料庫回報。
  - 放在頂列「排程」頁（計劃 09）的第三個子分頁，連到 EPAS 才出現。
- **原因**：公開程序是 EPAS 文件保證的介面；與計劃 09 放在一起，使用者在一個地方管所有排程。
- **代價**：不支援 `DBMS_JOB`（舊介面），只列出不能編輯。

## 端點（164–169）

- 164 GET `/api/links/{lid}/db/{db}/dbms-scheduler/status` → `{ installed, preloaded, database_listed }`
- 165 GET `/api/links/{lid}/db/{db}/dbms-scheduler` → `{ programs: [..], schedules: [..], jobs: [{ name, program, schedule, enabled, state, last_start, next_run }] }`
- 166 POST `/api/links/{lid}/db/{db}/dbms-scheduler/{kind}` → 201；kind 為 program、schedule、job；Body 依種類（program：name、type `PLSQL_BLOCK` 或 `STORED_PROCEDURE`、action、arguments；schedule：name、start、repeat_interval、end；job：name、program 或 action、schedule 或 repeat_interval、arguments、enabled）
- 167 DELETE `/api/links/{lid}/db/{db}/dbms-scheduler/{kind}/{name}` → `{}`；Body `{ force }`
- 168 POST `/api/links/{lid}/db/{db}/dbms-scheduler/job/{name}/{action}` → `{}`；action 為 enable、disable、run、stop
- 169 GET `/api/links/{lid}/db/{db}/dbms-scheduler/job/{name}/runs?limit=50` → 執行紀錄
- 權限：沿用 `jobs.schedule`
- 錯誤：422 非 EPAS、擴充套件沒裝；502 資料庫錯誤（例如 repeat_interval 格式錯）

## 驗收條件（46）

- 46.1 沒裝擴充套件 → 狀態列出缺的項目與設定方法
- 46.2 建 PLSQL_BLOCK 程式、每分鐘排程、用兩者建工作 → 2 分鐘內出現執行紀錄
- 46.3 有參數的 STORED_PROCEDURE 程式 → 參數值正確傳入（程序把參數寫進表）
- 46.4 停用工作 → 不再執行；立即執行 → 出現紀錄
- 46.5 刪除被工作使用中的程式，不帶 force → 資料庫錯誤照轉；帶 force → 成功
- 46.6 名稱含引號 → 正常建立
- 46.7 一般 PostgreSQL → 子分頁不出現，端點 422

## 步驟

### 第 1 步：環境與系統檢視調查

- 改動：`docker/test/epas/README.md`（加 scheduler 啟用方式）、`docs/CATALOG.md`（加 DBMS_SCHEDULER 段落）
- 做法：在 EPAS 16、17 啟用擴充套件，查出列出程式、排程、工作、執行紀錄用的系統檢視與欄位（例如 `dba_scheduler_*` 或 `sys.scheduler_*`），以及各程序的參數。
- 驗收：CATALOG 寫出查詢並實際跑過。
- 提交：`docs(catalog) EDB 排程器的系統檢視`

### 第 2 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 型別：`DbmsSchedulerStatus`、`DbmsSchedulerList`、`DbmsProgram`、`DbmsSchedule`、`DbmsJob`、`DbmsArgument`、`DbmsCreate`、`DbmsRun`。
- 驗收：clippy 通過。
- 提交：`docs(sd) EDB 排程器的設計與共用型別`

### 第 3 步：讀取與寫入

- 改動：新檔 `crates/pg-core/src/dbms_scheduler.rs`、`crates/pg-core/src/lib.rs`
- 做法：讀取四個查詢；寫入一律 `CALL dbms_scheduler.xxx($1, $2, …)`（或第 1 步確認的呼叫方式）。
- 驗收：clippy 通過。
- 提交：`feat(core) EDB 排程器的讀取與操作`

### 第 4 步：端點 164 到 169

- 改動：新檔 `crates/server/src/dbms_scheduler.rs`、`crates/server/src/lib.rs`、`crates/server/src/permissions.rs`
- 做法：照規格；寫入記稽核。
- 驗收：clippy 通過；46.2 到 46.7 用 API 腳本驗。
- 提交：`feat(server) EDB 排程器端點`

### 第 5 步：前端

- 改動：`crates/frontend/src/pages/scheduler.rs`、新檔 `crates/frontend/src/pages/dbms_scheduler.rs`、`crates/frontend/style.css`
- 做法：排程頁加「EDB 排程器」子分頁：程式、排程、工作三個清單，建立對話框，工作的動作按鈕與紀錄。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) EDB 排程器介面`

### 第 6 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器在 EPAS 16、17 跑 46.1 到 46.7。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄 EDB 排程器驗收`
