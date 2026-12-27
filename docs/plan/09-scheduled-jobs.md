# 09 排程工作管理（P5）

## 重點

- 管理兩種排程器：pgAgent（pgAdmin 原生支援）與 pg_timetable。
- pgAgent：工作、步驟（SQL 或主機批次）、排程、例外日期、執行紀錄、立即執行、啟用停用。
- pg_timetable：chain 與 task 的檢視、新增、刪除、執行紀錄。
- 全部透過資料庫裡排程器自己的資料表與函式操作，pgMote 不自己排程、不執行主機指令。
- 不新增 Rust 相依套件。
- 程式與畫面已完成，用模擬的資料表驗過，也接真的 pgAgent 與 pg_timetable 看過工作執行。最新的端點與決策以設計書和決策紀錄為準。
- 🟡 最大風險：pgAgent 的主機批次步驟會在 pgAgent 所在主機執行指令；建立時明確警告，並需要 `jobs.schedule` 權限。

## 開工前要下載的東西

- Docker：以 `postgres:18`、`postgres:14` 為底，apt 裝 `pgagent`（含擴充套件與常駐程式），容器內同時跑 pgagent；埠 55462、55463。
- Docker 映像：`cybertecpostgresql/pg_timetable`（接 18 的容器）。

## 決策（D64）

- **決定**：
  - 直接讀寫 `pgagent` schema 的資料表（`pga_job`、`pga_jobstep`、`pga_schedule`、`pga_exception`、`pga_joblog`、`pga_jobsteplog`、`pga_jobclass`），建立與修改在同一個交易裡完成；SQL 由後端組，名稱與值都用綁定變數。
  - pg_timetable 用它提供的函式（`timetable.add_job` 等）建立，刪除與檢視讀 `timetable.chain`、`timetable.task`、`timetable.execution_log`。
  - 排程在畫面上用勾選格（分、時、日、月、星期）編輯，和 pgAgent 的布林陣列一一對應。
  - 狀態頁顯示 pgAgent 常駐程式是否在線（登記的連線還在不在；資料表沒有心跳時間）。
- **原因**：與 pgAdmin 相同的資料來源，兩邊可以互相看到對方建的工作。
- **代價**：版本差異要靠實測；pg_timetable 的進階選項（例如並行數、自訂 chain 的 task 順序）先只讀。

## 端點（135–144）

- 135 GET `/api/links/{lid}/db/{db}/scheduler/status` → `{ pgagent: { installed, version, agents: [{ station, last_seen }] }, timetable: { installed, version } }`
- 136 GET `/api/links/{lid}/db/{db}/agent/jobs` → `{ items: [{ id, name, class, enabled, last_run, last_result, next_run }] }`
- 137 GET `/api/links/{lid}/db/{db}/agent/jobs/{id}` → 工作、步驟、排程、例外
- 138 POST `/api/links/{lid}/db/{db}/agent/jobs` → 201；Body 含工作、步驟、排程、例外的完整內容
- 139 PUT `/api/links/{lid}/db/{db}/agent/jobs/{id}` → `{}`；同上，整份取代
- 140 DELETE `/api/links/{lid}/db/{db}/agent/jobs/{id}` → `{}`
- 141 POST `/api/links/{lid}/db/{db}/agent/jobs/{id}/run` → `{}`；設下次執行為現在
- 142 GET `/api/links/{lid}/db/{db}/agent/jobs/{id}/logs?limit=50` → 執行紀錄與各步驟輸出
- 143 GET `/api/links/{lid}/db/{db}/timetable/chains` → chain、task 與最近執行紀錄
- 144 POST、DELETE `/api/links/{lid}/db/{db}/timetable/chains[/{id}]` → 建立（名稱、cron 字串、SQL 或程式指令、啟用）／刪除
- 錯誤：404 擴充套件或 schema 不存在；422 排程格式錯（cron 用 pg_timetable 的格式檢查）、名稱空白；502 資料庫錯誤
- 新權限：`jobs.schedule`（管理員預設有）

## 驗收條件（41）

- 41.1 沒裝 pgagent 的資料庫 → status 顯示未安裝，頁面說明安裝方式
- 41.2 建 SQL 步驟、每分鐘執行的工作 → 2 分鐘內 logs 出現成功紀錄
- 41.3 立即執行 → 1 分鐘內出現紀錄
- 41.4 步驟 SQL 錯誤 → 紀錄顯示失敗與錯誤訊息
- 41.5 修改排程與停用 → 停用後不再執行
- 41.6 pgAdmin 格式相容：用 SQL 直接查 `pgagent.pga_schedule`，布林陣列與畫面勾選一致
- 41.7 建主機批次步驟 → 畫面先出現警告，確認後才送出
- 41.8 pg_timetable 建每分鐘的 chain → execution_log 出現紀錄；刪除後不再執行
- 41.9 名稱含引號與分號 → 正常建立，沒有語句被拆開
- 41.10 沒有 jobs.schedule 的帳號 → 寫入端點 403，讀取正常

## 步驟

### 第 1 步：測試容器與資料表調查

- 改動：新檔 `docker/test/pgagent/Dockerfile`、`docker/test/pgagent/start.sh`、`docker/test/README.md`
- 做法：映像裝 pgagent，啟動腳本先起 PostgreSQL 再在背景起 `pgagent host=127.0.0.1 dbname=postgres user=postgres`；建擴充套件後用 `\d pgagent.*` 列出欄位；另起 pg_timetable 容器接 18 的 postgres 資料庫，列出 `\d timetable.*` 與 `\df timetable.*`。
- 驗收：兩個版本的欄位清單與 pg_timetable 函式簽名貼在回報。
- 提交：`chore(docker) 排程工作測試用的映像`

### 第 2 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 型別：`SchedulerStatus`、`AgentJobSummary`、`AgentJob`、`AgentStep`、`AgentSchedule`（分 60、時 24、日 32、月 12、星期 7 的布林陣列，加開始、結束時間）、`AgentException`、`AgentLog`、`TimetableChain`、`TimetableChainCreate`。
- 驗收：clippy 通過。
- 提交：`docs(sd) 排程工作管理的設計與共用型別`

### 第 3 步：pgAgent 讀取

- 改動：新檔 `crates/pg-core/src/pgagent.rs`、`crates/pg-core/src/lib.rs`
- 做法：狀態、清單、詳情、紀錄四個查詢。
- 驗收：clippy 通過。
- 提交：`feat(core) 讀取 pgAgent 工作`

### 第 4 步：pgAgent 寫入

- 改動：`crates/pg-core/src/pgagent.rs`
- 做法：建立、整份取代（刪舊步驟與排程再插入，同一交易，自己送 BEGIN、COMMIT、ROLLBACK）、刪除、立即執行。
- 驗收：clippy 通過。
- 提交：`feat(core) 建立與修改 pgAgent 工作`

### 第 5 步：pg_timetable

- 改動：新檔 `crates/pg-core/src/timetable.rs`、`crates/pg-core/src/lib.rs`
- 做法：照第 1 步查到的函式簽名實作讀取、建立、刪除。
- 驗收：clippy 通過。
- 提交：`feat(core) pg_timetable 的讀取與建立`

### 第 6 步：端點 135 到 144

- 改動：新檔 `crates/server/src/scheduler.rs`、`crates/server/src/lib.rs`、`crates/server/src/permissions.rs`
- 做法：照規格；寫入類記稽核。
- 驗收：clippy 通過；41.2 到 41.6、41.8 到 41.10 用 API 腳本驗。
- 提交：`feat(server) 排程工作端點`

### 第 7 步：前端

- 改動：新檔 `crates/frontend/src/pages/scheduler.rs`、`crates/frontend/src/pages/mod.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/style.css`
- 做法：頂列「排程」頁：選連線與資料庫 → 狀態 → pgAgent 與 pg_timetable 兩個子分頁；工作清單、編輯對話框（基本、步驟、排程、例外四區）、紀錄檢視；排程的勾選格要能快速選「每小時」「每天」等常用組合。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 排程工作頁`

### 第 8 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 41.1 到 41.10，PostgreSQL 18 與 14 各一次（pg_timetable 只測 18）。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄排程工作管理驗收`
