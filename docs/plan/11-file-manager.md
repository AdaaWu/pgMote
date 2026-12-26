# 11 檔案管理（P5）

## 重點

- 每個帳號一個伺服器端的檔案空間（資料目錄下 `files/<帳號 id>/`），可建資料夾、上傳、下載、改名、刪除。
- 備份、還原、資料匯入匯出、SQL 分頁的開啟與儲存，都能直接選這個空間裡的檔案（pgAdmin 的 Storage Manager）。
- 既有的備份檔目錄併進來：每個帳號的空間裡有 `backups/` 資料夾。
- 不新增相依套件。
- 🔴 最大風險：路徑穿越與符號連結逃出檔案空間；所有路徑都經同一個檢查函式。

## 開工前要下載的東西

- 無。

## 決策（D66）

- **決定**：
  - 路徑一律是相對於帳號空間的路徑；每段只允許英數、中日韓文字、空白、點、減號、底線，不可是 `.` 或 `..`、不可以點開頭；解析後用 `symlink_metadata` 確認沒有符號連結。
  - 每個帳號的容量上限由設定檔 `[files] quota = "50GiB"` 決定，上傳前與上傳中都檢查。
  - 舊的共用備份目錄在遷移時搬到 admin 帳號的 `backups/`。
  - 檔案空間的上傳下載沿用備份檔的串流寫法。
- **原因**：取代 pgAdmin 的 Storage Manager，並讓多人模式下的備份檔彼此隔離。
- **代價**：舊版的備份檔端點（61 到 64）改成檔案空間的別名，回傳的路徑格式改變。

## 端點（153–158）

- 153 GET `/api/files?path=` → `{ path, used, quota, items: [{ name, dir, size, modified }] }`
- 154 GET `/api/files/download?path=` → 檔案串流
- 155 POST `/api/files/upload?path=&name=` → 201；本體為檔案內容（沿用 `import_body_limit`）
- 156 POST `/api/files/mkdir` → 201；Body `{ path }`
- 157 POST `/api/files/rename` → `{}`；Body `{ from, to }`（可跨資料夾移動）
- 158 DELETE `/api/files?path=` → `{}`；資料夾要是空的，或帶 `recursive=true`
- 既有端點變更：備份（60）的輸出位置與還原（65）、匯入（53）的來源可給 `file: "<空間內路徑>"`；SQL 分頁的開啟與儲存可選空間內的 `.sql`
- 錯誤：403 缺 `files` 權限；404 路徑不存在；409 名稱已存在、資料夾不是空的；413 超過容量或單檔上限；422 路徑不合法
- 新權限：`files`（管理員與開發者預設有）

## 驗收條件（43）

- 43.1 建資料夾、上傳、下載、改名、移動、刪除 → 都成功，下載內容與上傳相同（比對 sha256）
- 43.2 路徑 `../x`、`a/../../x`、`/etc/passwd`、`a\..\x`、含空字元 → 422
- 43.3 在空間裡手動放一個指向 `/etc` 的符號連結 → 列表略過它，存取回 422
- 43.4 超過容量上傳 → 413，部分寫入的檔案被刪除
- 43.5 dev 帳號看不到 admin 的檔案；用 admin 的路徑也拿不到
- 43.6 備份到 `backups/每日/` → 檔案出現在該資料夾；從這個檔還原成功
- 43.7 資料匯入選空間裡的 CSV → 匯入成功
- 43.8 SQL 分頁「存到伺服器」再「從伺服器開啟」→ 內容相同
- 43.9 舊版資料目錄升級 → 舊備份檔出現在 admin 的 `backups/`

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`docs/SECURITY.md`、`crates/shared/src/lib.rs`
- 型別：`FileList`、`FileEntry`、`FileMkdir`、`FileRename`；備份、還原、匯入請求加 `file: Option<String>`。
- 驗收：clippy 通過。
- 提交：`docs(sd) 檔案管理的設計與共用型別`

### 第 2 步：🔒 路徑檢查與容量計算

- 改動：新檔 `crates/server/src/files/path.rs`、`crates/server/src/files/mod.rs`、`crates/server/src/lib.rs`、`crates/server/src/config.rs`
- 做法：`resolve(user_root, rel) -> Result<PathBuf>` 依決策檢查；`usage(user_root)` 加總大小。
- 驗收：clippy 通過；回報列出 43.2 每個輸入的檢查結果（暫時程式跑完刪掉）。
- 提交：`feat(server) 檔案空間的路徑檢查`

### 第 3 步：端點 153 到 158

- 改動：新檔 `crates/server/src/files/api.rs`、`crates/server/src/lib.rs`、`crates/server/src/permissions.rs`
- 做法：照規格；上傳先寫暫存檔，完成且沒超量才改名；刪除、改名記稽核。
- 驗收：clippy 通過；43.1 到 43.5 用 API 腳本驗。
- 提交：`feat(server) 檔案空間端點`

### 第 4 步：備份目錄遷移與既有功能接上

- 改動：`crates/server/src/backup.rs`、`crates/server/src/transfer.rs`、`crates/server/src/storage.rs`（啟動時搬移舊備份目錄，只做一次）
- 做法：備份輸出到帳號空間（預設 `backups/`）；還原與匯入可指定空間內檔案；61 到 64 改為操作 `backups/` 的別名。
- 驗收：clippy 通過；43.6、43.7、43.9。
- 提交：`feat(server) 備份與匯入改用檔案空間`

### 第 5 步：前端檔案頁與選檔對話框

- 改動：新檔 `crates/frontend/src/pages/files.rs`、新檔 `crates/frontend/src/file_picker.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/src/pages/mod.rs`、`crates/frontend/style.css`
- 做法：頂列「檔案」頁（麵包屑、清單、上傳、新資料夾、改名、刪除、容量條）；共用的選檔對話框（選檔或選資料夾與檔名）。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 檔案管理頁`

### 第 6 步：前端接上既有功能

- 改動：`crates/frontend/src/pages/backups.rs`、`crates/frontend/src/workspace/transfer_view.rs`、`crates/frontend/src/workspace/sql_tab.rs`
- 做法：備份選輸出資料夾、還原與匯入選來源檔、SQL 分頁加「從伺服器開啟」「存到伺服器」。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 備份、匯入與 SQL 分頁可選伺服器檔案`

### 第 7 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 43.1、43.6 到 43.8；43.2、43.3 用 API 腳本再跑一次。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄檔案管理驗收`
