# 05 多人帳號與自訂角色權限（P5）

## 重點

- 從「單一管理員」改成多個帳號；每個帳號有一個角色，角色是一組功能權限，可自訂。
- 連線、偏好、查詢歷史、常用語句、SSH 設定都改成屬於帳號；共用連線在計劃 08 做。
- 資料金鑰（DEK）改成每個帳號各自用自己的密碼包一份；外部登入的帳號沒有密碼，金鑰來源在計劃 07 處理。
- 權限檢查集中在請求管線的一張「路由 → 權限」表，不散在各端點。
- 🔴 最大風險：遷移既有資料庫時搞丟 DEK 或連線；第 2 步要先備份 SQLite 檔並實測舊資料目錄升級。

## 開工前要下載的東西

- 無。

## 決策（D60）

- **決定**：
  - 帳號表取代管理員表；既有管理員遷移成帳號 `admin`，角色「管理員」。
  - 每個帳號存自己的密碼雜湊、KDF 鹽與用自己 KEK 包的 DEK；管理員建帳號或重設密碼時，用記憶體裡的 DEK 包一份給對方，並要求對方首次登入改密碼。
  - 權限是固定清單，角色是權限的子集合；內建「管理員」「開發者」「唯讀」三個角色，管理員角色不能改也不能刪；最後一個管理員不能被停用或降級。
  - 角色或帳號被修改、停用、刪除時，立刻結束該帳號的登入狀態。
- **原因**：取代 pgAdmin 的多人模式；DEK 每人一份才能讓任一人登入都解得開已存的密碼，又不用共用密碼。
- **代價**：管理員重設密碼時必須在線上（DEK 在記憶體）；角色只有功能層級，資料庫內的權限仍由 PostgreSQL 角色控制。

## 權限清單

- `users.manage` 帳號與角色管理
- `audit.view` 看稽核紀錄
- `connections.manage` 新增、修改、刪除自己的連線（沒有此權限只能用別人共用的連線）
- `hba.apply` 存取規則套用、精靈直接套用、遠端設定檔套用
- `server.ops` 伺服器參數套用、重載、還原點、重播、改密碼、終止 session
- `backup` 備份、還原、備份檔管理
- `terminal` 網頁版 psql
- `debugger` 預存程序除錯器
- `ai` AI 功能
- 後續計劃新增：`connections.share`（08）、`jobs.schedule`（09）、`cloud`（10）、`files`（11）
- 內建角色：管理員＝全部；開發者＝connections.manage、terminal、debugger、ai、backup；唯讀＝無

## 端點（106–113）

- 106 GET `/api/users` → `{ items: [{ id, username, display_name, role_id, role_name, source, disabled, must_change_password, last_login_at }] }`
- 107 POST `/api/users` → 201；Body `{ username, display_name, password, role_id }`；密碼規則同首次設定
- 108 PUT `/api/users/{id}` → `{}`；Body `{ display_name, role_id, disabled }`
- 109 POST `/api/users/{id}/password` → `{}`；Body `{ password }`；設定 must_change_password
- 110 DELETE `/api/users/{id}` → `{}`；Body `{ transfer_to: <user id> | null }`：連線轉給另一個帳號，null 表示一起刪
- 111 GET `/api/roles` → `{ items: [{ id, name, builtin, permissions, user_count }], permissions: [{ key, label }] }`
- 112 POST `/api/roles`、PUT `/api/roles/{id}` → 201／`{}`；Body `{ name, permissions }`
- 113 DELETE `/api/roles/{id}` → `{}`；還有帳號使用時 409
- 既有端點變更：
  - 登入 Body 加 `username`（必填）；首次設定建立 `admin`
  - `/api/auth/state` 回傳加 `user: { id, username, display_name, permissions, must_change_password }`
  - must_change_password 為 true 時，除了改密碼與登出，其他端點回 403 `password_change_required`
- 錯誤：403 `permission_denied`（缺權限）；409 帳號名稱重複、刪除自己、停用或降級最後一個管理員、角色使用中；422 欄位格式

## 驗收條件（37）

- 37.1 用舊版資料目錄啟動 → 自動遷移；`admin` 用原密碼登入，原有連線與已存密碼都能用
- 37.2 管理員建帳號 dev（開發者）→ dev 登入後被要求改密碼，改完才能用其他功能
- 37.3 dev 看不到 admin 的連線；自己建的連線 admin 也看不到
- 37.4 dev 呼叫每個需要 server.ops、hba.apply、users.manage、audit.view 的端點 → 都 403（用腳本跑過路由表的每一條）
- 37.5 自訂角色只給 backup → 該帳號可備份，不能開終端機
- 37.6 修改 dev 的角色 → dev 的登入狀態立刻失效
- 37.7 停用或降級最後一個管理員 → 409
- 37.8 刪除 dev 並轉移連線給 admin → admin 看得到那些連線且密碼可用
- 37.9 稽核紀錄每筆都有帳號名稱；只有 audit.view 的人看得到
- 37.10 `pgmote reset-admin` → 只重設 admin，其他帳號與連線保留，說明文字同步更新

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`（資料庫規劃、登入流程圖、端點、驗收、Command 的 reset-admin）、`docs/DECISIONS.md`、`docs/SECURITY.md`（3.2 身分驗證）、`crates/shared/src/lib.rs`
- 型別：`Permission`（列舉，序列化成上面的字串）、`UserInfo`、`UserCreate`、`UserUpdate`、`UserPassword`、`UserDelete`、`RoleInfo`、`RoleWrite`、`PermissionLabel`、`CurrentUser`；`LoginRequest` 加 `username`；`AuthState` 加 `user: Option<CurrentUser>`。
- 驗收：clippy 通過（建構處先補預設值）。
- 提交：`docs(sd) 多人帳號與角色權限的設計與共用型別`

### 第 2 步：🔒 資料庫遷移

- 改動：`crates/server/src/storage.rs`
- 做法：新遷移一次做完：
  - 建 `roles`、`users`，寫入三個內建角色；把 `admin` 那一列搬進 users（id 1、username admin、角色管理員）後刪 admin 表。
  - `connections` 重建（SQLite 不能刪 UNIQUE）：加 `owner_user_id`，名稱改成「同一帳號內唯一」，既有列歸給 1。
  - `preferences` 改成 `(user_id, key)` 主鍵；`query_history`、`snippets` 加 `user_id`；`audit_log` 加 `username`（ALTER 加欄位，不碰觸發器）。
  - 遷移前把 SQLite 檔複製成 `pgmote.db.bak-<遷移序號>`。
- 驗收：clippy 通過；拿目前的開發資料目錄複製一份，用新版啟動，`sqlite3` 查得到 users 一列、connections 的 owner 都是 1，備份檔存在。
- 提交：`feat(server) 多人帳號的資料庫遷移`

### 第 3 步：🔒 登入改成帳號制

- 改動：`crates/server/src/auth.rs`、`crates/server/src/crypto.rs`（若 DEK 包裝函式要改簽名）、`crates/server/src/guard.rs`、`scripts/api.sh`
- 做法：登入狀態記 user_id 與權限快照；登入用 username；節流改成「位址＋帳號」與既有的全域時間窗；DEK 從該帳號的包裝解開；must_change_password 的限制放在 guard。首次設定建立 admin。
- 驗收：clippy 通過；37.1 用 API 腳本驗（`scripts/api.sh login` 要加 username，第 3 步同時更新腳本：讀 `PGMOTE_USER`，預設 admin）。
- 提交：`feat(server) 登入改為帳號制`

### 第 4 步：資料歸屬

- 改動：`crates/server/src/connections.rs`、`crates/server/src/preferences.rs`、`crates/server/src/history.rs`、`crates/server/src/ssh.rs`、`crates/server/src/links.rs`
- 做法：所有查詢加上目前帳號條件；開 link 時檢查連線屬於自己；稽核寫入帶 username（`audit.rs` 的 record 多一個參數，或從登入狀態取）。
- 驗收：clippy 通過；37.3 用兩個帳號的 API 腳本驗（`PGMOTE_JAR` 分開兩個 cookie 檔）。
- 提交：`feat(server) 連線、偏好、歷史改為屬於帳號`

### 第 5 步：🔒 路由權限表

- 改動：新檔 `crates/server/src/permissions.rs`、`crates/server/src/guard.rs`、`crates/server/src/lib.rs`
- 做法：一個函式把「方法＋路由樣式」對到權限（沒列的表示登入即可）；guard 在登入檢查之後比對，缺權限回 403 `permission_denied`。路由樣式用 axum 的 `MatchedPath` 取得。
- 驗收：clippy 通過；回報附上整張表（每條路由與權限），並和 `lib.rs` 的路由逐條對過，沒有漏列需要權限的路由。
- 提交：`feat(server) 依角色權限檢查每個端點`

### 第 6 步：帳號端點 106 到 110

- 改動：新檔 `crates/server/src/users.rs`、`crates/server/src/lib.rs`
- 做法：照端點規格；建立與重設密碼時用登入狀態裡的 DEK 包給對方；修改、停用、刪除時結束對方的登入狀態（`sessions_ended`）。全部寫稽核。
- 驗收：clippy 通過；37.2、37.6、37.7、37.8 用 API 腳本驗。
- 提交：`feat(server) 帳號管理端點`

### 第 7 步：角色端點 111 到 113

- 改動：新檔 `crates/server/src/roles.rs`、`crates/server/src/lib.rs`
- 做法：內建角色唯讀；改角色後結束使用該角色的所有登入狀態。
- 驗收：clippy 通過；37.5 用 API 腳本驗。
- 提交：`feat(server) 自訂角色端點`

### 第 8 步：reset-admin 與稽核顯示

- 改動：`crates/server/src/main.rs`（reset-admin）、`crates/server/src/audit.rs`
- 做法：reset-admin 只重設 admin 帳號（其他帳號的 DEK 包裝保留）；稽核列表回傳 username，可依帳號篩選。
- 驗收：clippy 通過；37.9、37.10 在複製的資料目錄驗。
- 提交：`feat(server) reset-admin 與稽核改為帳號制`

### 第 9 步：前端

- 改動：`crates/frontend/src/pages/auth.rs`、`crates/frontend/src/ctx.rs`、`crates/frontend/src/pages/shell.rs`、新檔 `crates/frontend/src/pages/users.rs`、`crates/frontend/style.css`
- 做法：登入頁加帳號欄；ctx 存目前帳號與權限，沒權限的頂列項目與按鈕不顯示；必須改密碼時只顯示改密碼對話框；新增「帳號」頁（帳號清單、新增、編輯、重設密碼、刪除與轉移；角色清單與權限勾選）。頂列右側顯示目前帳號名稱。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 帳號與角色管理頁`

### 第 10 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`、`README.md`（首次設定說明改成帳號 admin）
- 做法：37.1 到 37.10 全部用 API 與瀏覽器各跑一遍；37.4 的腳本存成 `scripts/perm-check.sh`（給定帳號 cookie，逐條打路由表的端點，列出非 403 的）。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄多人帳號驗收`
