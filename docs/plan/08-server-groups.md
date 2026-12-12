# 08 伺服器分組、標籤、共用、清單匯入匯出（P5）

## 重點

- 連線可放進分組、加標籤、選顏色（固定調色盤），並可設「連線時執行的語句」。
- 連線可共用給其他帳號或角色；被共用的人用自己的資料庫帳號密碼，不會拿到擁有者的密碼。
- 連線清單可匯入匯出，相容 pgAdmin 的 `servers.json`；匯出不含任何密碼與私鑰。
- 多伺服器批次：對選定的多個連線一次測試連線，或執行同一段唯讀查詢並逐台列出結果。
- 不新增相依套件。

## 開工前要下載的東西

- 無。

## 決策（D63）

- **決定**：
  - 顏色只能從 8 色調色盤選（樣式用 class，符合內容安全政策），存色名。
  - 共用對象可以是帳號或角色；被共用者在連線上存自己的帳號與密碼（用 DEK 加密），沒存就每次詢問。SSH 設定與存取規則套用只有擁有者能用。
  - 連線時執行的語句：每條新連線建立後執行一次，失敗就不讓連線進連線池並回報錯誤。
  - 批次查詢一律在唯讀交易中執行、每台逾時 30 秒、每台最多 100 列，結果以 NDJSON 逐台回傳。
  - 匯入 pgAdmin 格式時對應欄位：Name、Group、Host、Port、MaintenanceDB、Username、SSLMode、SSLRootCert 等；不認得的欄位列在匯入報告。
- **原因**：共用連線卻共用密碼會讓權限失控；批次寫入風險太高，寫入類批次留給使用者在 SQL 分頁逐台做。
- **代價**：被共用者要有自己的資料庫帳號；批次只能查詢。

## 端點（128–134）

- 128 GET `/api/groups`、POST `/api/groups` → 清單／201；Body `{ name }`
- 129 PUT `/api/groups/{id}`、DELETE `/api/groups/{id}` → `{}`；Body `{ name, sort }`；刪除時組內連線改為未分組
- 130 PUT `/api/connections/{id}/meta` → `{}`；Body `{ group_id, tags: [..], color, on_connect_sql }`；tags 最多 10 個、每個 30 字；on_connect_sql 最多 4 KB
- 131 GET、PUT `/api/connections/{id}/shares` → `{ items: [{ kind: "user" | "role", id, name }] }`；需要 `connections.share`，只有擁有者能改
- 132 PUT `/api/connections/{id}/my-credentials` → `{}`；Body `{ username, password, save }`；被共用者存自己的帳密
- 133 GET `/api/connections/export?format=pgadmin|pgmote&ids=1,2` → 下載 JSON；POST `/api/connections/import?format=pgadmin|pgmote` → `{ created, skipped: [{ name, reason }] }`
- 134 POST `/api/batch` → NDJSON，每台一行 `{ connection_id, name, ok, elapsed_ms, columns, rows, error }`；Body `{ connection_ids, database: null | "…", action: "test" | "query", sql }`；最多 50 台、同時 5 台
- 既有端點變更：`/api/connections` 回傳加 `group_id`、`tags`、`color`、`owner`（自己為 null）、`shared: bool`
- 新權限：`connections.share`（管理員與開發者預設有）

## 驗收條件（40）

- 40.1 建分組、拖連線進去、改名、刪分組 → 側邊欄跟著變，刪除後連線回到未分組
- 40.2 設顏色與標籤 → 側邊欄與分頁標題顯示顏色；可用標籤篩選
- 40.3 on_connect_sql 設 `SET search_path TO app` → SQL 分頁 `show search_path` 為 app；設錯誤語句 → 開啟連線失敗並顯示錯誤
- 40.4 admin 共用連線給 dev → dev 看得到、要輸入自己的帳密；dev 的回應裡沒有 admin 的密碼
- 40.5 dev 改共用連線設定、開 SSH 設定 → 403
- 40.6 匯出 pgAdmin 格式後匯入真的 pgAdmin 4（若已安裝）或對照 pgAdmin 文件的範例檔 → 欄位一致；匯出檔沒有密碼
- 40.7 匯入 pgAdmin 匯出的 servers.json（用文件範例）→ 連線建立、分組建立、不認得的欄位列在報告
- 40.8 批次測試 3 台（含一台關掉的）→ 兩台 ok、一台錯誤，結果逐台出現
- 40.9 批次查詢 `delete from t` → 每台都失敗、資料沒變
- 40.10 取消共用 → dev 的開啟中 link 立刻關閉

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 型別：`GroupInfo`、`GroupWrite`、`ConnectionMeta`、`ShareTarget`、`ShareList`、`MyCredentials`、`ImportReport`、`BatchRequest`、`BatchLine`；`ConnectionInfo` 加欄位（`#[serde(default)]`）。
- 驗收：clippy 通過。
- 提交：`docs(sd) 伺服器分組與共用的設計與共用型別`

### 第 2 步：資料庫遷移與分組端點

- 改動：`crates/server/src/storage.rs`（`groups`、`connections` 加 group_id、tags、color、on_connect_sql；`connection_shares`；`shared_credentials`）、新檔 `crates/server/src/groups.rs`、`crates/server/src/connections.rs`、`crates/server/src/lib.rs`
- 做法：128 到 130；連線清單加新欄位。
- 驗收：clippy 通過；40.1、40.2 的 API 部分。
- 提交：`feat(server) 連線分組、標籤與顏色`

### 第 3 步：連線時執行的語句

- 改動：`crates/pg-core/src/pool.rs`、`crates/pg-core/src/connect.rs`（`ConnParams` 加欄位）、`crates/server/src/links.rs`
- 做法：新連線建立後執行；失敗則關閉連線並回錯誤；tab 的專屬連線也要執行。
- 驗收：clippy 通過；40.3 用 API 驗。
- 提交：`feat(core) 連線時執行指定語句`

### 第 4 步：🔒 共用

- 改動：新檔 `crates/server/src/shares.rs`、`crates/server/src/connections.rs`、`crates/server/src/links.rs`、`crates/server/src/permissions.rs`、`crates/server/src/lib.rs`
- 做法：131、132；連線清單包含共用給自己（或自己角色）的；開 link 時被共用者用自己的帳密；取消共用時關閉相關 link；SSH 與存取規則相關端點檢查擁有者。
- 驗收：clippy 通過；40.4、40.5、40.10 用兩個帳號的 API 腳本驗。
- 提交：`feat(server) 共用連線`

### 第 5 步：匯入匯出

- 改動：新檔 `crates/server/src/conn_transfer.rs`、`crates/server/src/lib.rs`
- 做法：133；pgAdmin 格式依官方文件「Import/Export Servers」的欄位（開工時讀文件並在回報列出對應表）；匯入同名就略過並列入報告。
- 驗收：clippy 通過；40.6、40.7。
- 提交：`feat(server) 連線清單匯入匯出`

### 第 6 步：批次測試與查詢

- 改動：新檔 `crates/server/src/batch.rs`、`crates/server/src/lib.rs`
- 做法：134；沿用 SQL 分頁的 NDJSON 串流寫法；每台開短暫連線，用完關閉。
- 驗收：clippy 通過；40.8、40.9。
- 提交：`feat(server) 多伺服器批次測試與查詢`

### 第 7 步：前端

- 改動：`crates/frontend/src/workspace/sidebar.rs`、`crates/frontend/src/workspace/conn_dialog.rs`、新檔 `crates/frontend/src/workspace/batch_view.rs`、新檔 `crates/frontend/src/workspace/share_dialog.rs`、`crates/frontend/style.css`
- 做法：側邊欄依分組摺疊、顏色點、標籤篩選、拖曳換組；連線對話框加分組、標籤、顏色、連線時語句；右鍵或選單「共用」「匯出」；側邊欄頂端「匯入」「批次」。超過 200 行就把共用對話框與批次畫面拆成兩個 commit。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 分組、共用、匯入匯出與批次介面`

### 第 8 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 40.1 到 40.10。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄伺服器分組與共用驗收`
