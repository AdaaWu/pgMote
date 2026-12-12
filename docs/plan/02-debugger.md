# 02 預存程序除錯器（P4）

## 重點

- 用 PostgreSQL 的 pldebugger 擴充套件（pgAdmin 同一套）除錯 PL/pgSQL 函式與程序：中斷點、逐步、看變數與呼叫堆疊、改變數值。
- 兩種模式：直接模式（pgMote 代為呼叫函式）、間接模式（設全域中斷點，等任一個連線呼叫到）。
- 每個除錯階段用兩條專屬連線（目標連線跑函式、代理連線下除錯指令），綁登入狀態。
- 不新增 Rust 相依套件；測試要自建裝了 pldebugger 的容器。
- 🔴 最大風險：pldbg 函式的實際簽名與版本差異；第 1 步先在容器裡查清楚再寫 SD。

## 開工前要下載的東西

- Docker 映像：`postgres:18`、`postgres:14`（已有），在其上用 apt 裝 `postgresql-18-pldebugger`、`postgresql-14-pldebugger`（建映像時從 PGDG apt 下載）。

## 決策（D57）

- **決定**：只支援 pldebugger；兩條專屬連線；直接模式的參數以文字傳入、在 SQL 裡轉成宣告的型別；每個登入狀態最多 2 個除錯階段，閒置 30 分鐘結束。
- **原因**：pldebugger 是 PostgreSQL 唯一通行的 PL/pgSQL 除錯介面，pgAdmin 也用它；參數用綁定變數加轉型，不拼字串。
- **代價**：伺服器要裝擴充套件並把 `plugin_debugger` 加進 `shared_preload_libraries`（要重啟）；只能除錯 PL/pgSQL。

## 端點（95–99）

- 95 GET `/api/links/{lid}/db/{db}/debugger/status` → `{ installed, preloaded, superuser, version }`
  - installed：`pldbgapi` 擴充套件已建立；preloaded：`shared_preload_libraries` 含 `plugin_debugger`
- 96 POST `/api/links/{lid}/db/{db}/debug` → 201 `DebugInfo { id, function, mode, status }`
  - Body：`{ "oid": 16384, "mode": "direct" | "indirect", "args": [ { "value": "1" }, { "value": null } ] }`
  - args 只在直接模式用；數量要等於沒有預設值的 IN 參數數量到全部 IN 參數數量之間
- 97 GET `/api/debug/{id}?after={version}` → `DebugState`，沒有變化時最多等 25 秒
  - `{ version, status, oid, source, line, stack: [{ level, function, oid, line }], variables: [{ name, class, type, value }], breakpoints: [{ oid, line }], result: { columns, rows, truncated } | null, notices: [..], error }`
  - status：`waiting`（間接模式等人呼叫）、`paused`、`running`、`finished`、`failed`
  - result 最多 1000 列
- 98 POST `/api/debug/{id}/command` → `{}`
  - `{ "action": "step_into" | "step_over" | "continue" | "stop" | "toggle_breakpoint" | "deposit" | "select_frame", "line": 12, "oid": 16384, "name": "v_total", "value": "5", "frame": 1 }`
  - status 不是 paused 時，除了 stop 都回 409
- 99 DELETE `/api/debug/{id}` → `{}`；中止目標、關閉兩條連線
- 錯誤：403 沒有超級使用者權限（pldbg 函式需要）；404 不屬於這個登入狀態；409 狀態不允許；422 函式不是 PL/pgSQL、參數數量不對、超過 2 個階段、擴充套件沒建立或沒預載

## 驗收條件（34）

- 34.1 沒建擴充套件時讀狀態 → installed false；開除錯回 422 並說明要先建立
- 34.2 直接模式除錯 `add(a int, b int)` → 停在第一行，變數有 a、b
- 34.3 逐步執行到結束 → status finished，result 是正確結果
- 34.4 在第 5 行設中斷點後 continue → 停在第 5 行
- 34.5 改變數值後繼續 → 結果反映新值
- 34.6 函式呼叫另一個 PL/pgSQL 函式，step_into → 堆疊有兩層，select_frame 能看上一層變數
- 34.7 間接模式設中斷點，另一個 psql 呼叫該函式 → status 從 waiting 變 paused
- 34.8 程序（CALL）與有預設參數的函式 → 都能除錯
- 34.9 stop → 目標連線的查詢被中止，兩條連線都關閉（`pg_stat_activity` 查不到）
- 34.10 別的登入狀態讀同一個代號 → 404；第 3 個階段 → 422

## 步驟

### 第 1 步：測試容器與函式簽名調查

- 改動：新檔 `docker/test/pldebugger/Dockerfile`、`docker/test/README.md`
- 做法：`FROM postgres:${PG}`，apt 裝 `postgresql-${PG}-pldebugger`；README 寫建置與啟動指令（18 用埠 55442、14 用埠 55443，啟動加 `-c shared_preload_libraries=plugin_debugger`）。起容器後 `CREATE EXTENSION pldbgapi`，用 psql `\df+ pldbg_*` 與 `\df plpgsql_oid_debug` 列出全部函式簽名。
- 驗收：兩個版本都列得出 `pldbg_create_listener`、`pldbg_attach_to_port`、`pldbg_wait_for_breakpoint`、`pldbg_step_into`、`pldbg_step_over`、`pldbg_continue`、`pldbg_get_stack`、`pldbg_get_variables`、`pldbg_get_source`、`pldbg_set_breakpoint`、`pldbg_drop_breakpoint`、`pldbg_deposit_value`、`pldbg_select_frame`、`pldbg_abort_target`、`pldbg_set_global_breakpoint`、`pldbg_wait_for_target`，簽名貼在回報。
- 提交：`chore(docker) 除錯器測試用的 PostgreSQL 映像`

### 第 2 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`docs/CHECKLIST.md`（目前進度）、`crates/shared/src/lib.rs`
- 做法：把本檔的決策、端點、驗收條件照 SD 既有格式寫入（端點清單、詳細設計、驗收條件、異動紀錄、記憶體狀態表）；附上第 1 步查到的函式簽名與「直接模式流程」：
  - 目標連線 `SELECT pldbg_oid_debug($oid)`（舊版用 `plpgsql_oid_debug`），接著執行函式；
  - 目標連線收到 `PLDBGBREAK:<port>` 通知；代理連線 `pldbg_attach_to_port(port)` 取得 session；
  - 之後所有除錯指令都在代理連線用這個 session。
- 型別：`DebugStatus`、`DebugOpen`、`DebugInfo`、`DebugState`、`DebugFrame`、`DebugVariable`、`DebugBreakpoint`、`DebugCommand`。
- 驗收：clippy 通過；SD 的錨點連結可用。
- 提交：`docs(sd) 預存程序除錯器的設計與共用型別`

### 第 3 步：pldbg 呼叫包裝

- 改動：新檔 `crates/pg-core/src/debugger.rs`、`crates/pg-core/src/lib.rs`
- 做法：每個 pldbg 函式一個 async 函式，參數用綁定變數，回傳型別化結構（中斷點位置、堆疊、變數、原始碼）。另有 `function_info(oid)`：語言、是否為程序、IN 參數的名稱與 `format_type`、預設值數量、`schema.name`。
- 驗收：clippy 通過。
- 提交：`feat(core) pldebugger 函式呼叫`

### 第 4 步：除錯階段（直接模式）

- 改動：新檔 `crates/server/src/debugger.rs`、`crates/server/src/state.rs`
- 做法：仿 `jobs.rs` 做階段表（owner、上限 2、閒置 30 分鐘）。開階段時用 link 參數另開兩條專屬連線（不用連線池）。
  - 目標連線在背景工作執行 `SELECT * FROM "schema"."fn"($1::type, …)`（程序用 `CALL`），結果存進 result，最多 1000 列；通知轉進 notices。
  - 等到 `PLDBGBREAK` 後代理連線 attach，等第一個中斷點，狀態改 paused 並抓堆疊、變數、原始碼。
  - 狀態每次改變就把 version 加 1 並喚醒等待者。
- 驗收：clippy 通過。
- 提交：`feat(server) 預存程序除錯階段`

### 第 5 步：間接模式與指令

- 改動：`crates/server/src/debugger.rs`
- 做法：間接模式用 `pldbg_create_listener`、`pldbg_set_global_breakpoint`、`pldbg_wait_for_target`（在背景工作等，狀態 waiting）。指令照端點 98 對應 pldbg 函式；每個逐步指令完成後重抓堆疊與變數；stop 呼叫 `pldbg_abort_target` 並關兩條連線。
- 驗收：clippy 通過。
- 提交：`feat(server) 除錯器的間接模式與逐步指令`

### 第 6 步：🔒 端點 95 到 99

- 改動：新檔 `crates/server/src/debugger_api.rs`（或併在 debugger.rs，檔案超過 600 行就拆）、`crates/server/src/lib.rs`
- 做法：照 SD；開始與結束記稽核 `debug.started`、`debug.stopped`（記函式名稱，不記參數值）。
- 驗收：clippy 通過；`scripts/api.sh GET /api/links/<lid>/db/postgres/debugger/status` 在一般容器回 installed false。
- 提交：`feat(server) 預存程序除錯器的端點`

### 第 7 步：API 實測

- 做法：在第 1 步的兩個容器建測試函式（加法、迴圈、呼叫另一個函式、程序、有預設參數），跑 34.1 到 34.10。
- 驗收：每條的指令與輸出；修正各自提交 `fix(server) …`。

### 第 8 步：前端除錯頁

- 改動：新檔 `crates/frontend/src/pages/debugger.rs`、`crates/frontend/src/pages/mod.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/src/workspace/object_view.rs`、`crates/frontend/style.css`
- 做法：
  - 物件分頁的函式與程序加「除錯」按鈕；狀態不符時按鈕旁顯示原因。按下後彈出參數表單（每個 IN 參數一格，可勾 NULL，有預設值的可留空），選直接或間接模式，開到 `/debugger` 頁。
  - 除錯頁：左邊原始碼（行號欄點一下切換中斷點、目前行反白），上方按鈕（逐步進入 F11、逐步跳過 F10、繼續 F5、停止），右邊變數表（值可點兩下修改）與堆疊（點一層切換），下方結果與通知。
  - 長輪詢在元件卸載時停止。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 預存程序除錯頁`

### 第 9 步：瀏覽器實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 34.2 到 34.7，含快捷鍵。
- 驗收：截圖或頁面文字證據；清單勾選補日期。
- 提交：`docs(plan) 記錄預存程序除錯器驗收`
