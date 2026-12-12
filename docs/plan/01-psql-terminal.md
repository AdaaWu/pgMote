# 01 網頁版 psql 終端機（P4）

## 重點

- 設計已寫進 SD「90–94 網頁版 psql 終端機」、驗收 33、決策 D56；第 1 步只剩共用型別。
- 做法：在虛擬終端裡執行真的 psql；前端整行送輸入，伺服器用允許清單檢查後寫入；輸出用長輪詢。
- 預設關閉；只支援 macOS 與 Linux。
- 不新增相依套件（虛擬終端用已有的 libc）。
- 🔴 最大風險：輸入檢查漏掉能在主機上執行指令或讀寫檔案的寫法。

## 開工前要下載的東西

- 無。本機要有 psql（Homebrew 的 libpq 或 postgresql@18），或在設定檔 `[tools] bin_dir` 指定。

## 步驟

### 第 1 步：共用型別

- 改動：`crates/shared/src/lib.rs`
- 做法：新增 `TerminalList`（enabled、supported、psql: Option、items）、`TerminalInfo`（id、link_name、database、started_at、running）、`TerminalOpen`（database: Option）、`TerminalOutput`（next: u64、data、running、secret）、`TerminalInput`（line: Option、interrupt 預設 false，用 `#[serde(default)]`）。
- 驗收：clippy 通過。
- 提交：`feat(shared) 網頁版 psql 終端機的共用型別`

### 第 2 步：設定檔開關

- 改動：`crates/server/src/config.rs`、`docker/pgmote.toml`
- 做法：仿 `[tools]` 加 `[terminal] enabled`（預設 false，拒絕未知鍵），`Config` 多一個 `terminal_enabled: bool`；docker 的範例設定加註解掉的一行。
- 驗收：
  - clippy 通過
  - 設定檔寫 `[terminal]\nenabled = true` 能啟動；寫 `[terminal]\nfoo = 1` 啟動失敗並印出未知鍵
- 提交：`feat(server) 設定檔可開啟網頁版 psql`

### 第 3 步：🔒 輸入檢查函式

- 改動：新檔 `crates/server/src/terminal/filter.rs`、`crates/server/src/terminal/mod.rs`、`crates/server/src/lib.rs`（宣告模組）
- 做法：純函式 `check_line(line: &str) -> Result<(), String>`，規則逐條照 SD「輸入檢查」。
  - 掃描每個 `\`：後面是 `\` 就跳過兩字元；否則取到空白或下一個 `\` 為指令名，去掉結尾的 `+`、`S`、`x` 修飾後比對允許清單；`d` 開頭的一律允許。
  - 指令參數是指令名之後到下一個 `\` 或行尾的文字，用來檢查 `\g`、`\gx` 無參數，`\set`、`\unset`、`\prompt` 的變數名，`\pset` 的選項。
  - 錯誤訊息寫出被擋的指令，例如「已擋下 \! ：網頁終端機不允許執行主機指令」。
- 驗收：
  - clippy 通過
  - 在 agent 回報裡列出下表每一行的判定結果（用暫時的 `main` 或 `cargo run --example` 跑過後刪掉，不留檔）：
    - 放行：`select 1;`、`\dt+`、`\d public.t`、`\x`、`\timing on`、`select 1 \g`、`\set foo 1`、`\pset format aligned`、`select 1; \\ \x`
    - 擋下：`\! ls`、`\!ls`、`\copy t to '/tmp/x'`、`\o /tmp/x`、`\g /tmp/x`、`\g |cat`、`\c postgres`、`\connect x`、`\i /etc/passwd`、`\ir x`、`\e`、`\ef f`、`\s /tmp/h`、`\cd /`、`\setenv A b`、`\getenv a HOME`、`\gset`、`\lo_export 1 /tmp/x`、`\set PROMPT1 x`、`\set :a b`、`\pset pager on`、`` select `id` ``、含 `\u{7}` 的行、`select E'\n'`
- 提交：`feat(server) 網頁版 psql 的輸入檢查`

### 第 4 步：🔒 虛擬終端與 psql 子程序

- 改動：新檔 `crates/server/src/terminal/pty.rs`、`crates/server/src/backup.rs`（`tool_env`、`locate`、`dbname` 改成 `pub(crate)`）
- 做法：整檔 `#[cfg(unix)]`。
  - `libc::openpty` 開虛擬終端，設定終端屬性：關 ECHO、關 ICANON（VMIN=1、VTIME=0）、保留 ISIG；視窗大小 120 欄 40 列。
  - 用 `tokio::process::Command` 啟動 psql：stdin、stdout、stderr 都接從端；`pre_exec` 裡 `setsid()` 後 `ioctl(0, TIOCSCTTY, 0)`；`kill_on_drop(true)`。
  - 參數與環境變數照 SD「執行方式」；HOME 用資料目錄下 `terminals/<id>`（權限 0700）。
  - 主端開一條執行緒阻塞讀取，交給輸出緩衝；寫入用主端的 `File`。
  - 輸出緩衝：保留最後 1 MiB，記累計位元組數；去掉 `ESC [ … 字母` 控制序列與 `\r`；UTF-8 斷在半個字時留到下一塊。
  - 密碼提示判斷：最後輸出去掉結尾空白後以 `assword:` 結尾就是 secret。
- 驗收：clippy 通過；`cargo build -p pgmote-server --target x86_64-pc-windows-msvc` 不用跑，但檢查 Windows 下這個模組不參與編譯（`cfg` 包好）。
- 提交：`feat(server) 在虛擬終端執行 psql`

### 第 5 步：終端機表與生命週期

- 改動：`crates/server/src/terminal/mod.rs`、`crates/server/src/state.rs`
- 做法：仿 `jobs.rs` 做 `Terminals`（id → 終端機，含 owner）。
  - 每個登入狀態最多 3 個；`sessions_ended` 時關閉該登入狀態的全部終端機。
  - 每個終端機一個背景工作：等 psql 結束或閒置 30 分鐘（最後輸入時間），閒置就結束子程序。
  - 關閉：結束子程序、刪 HOME 暫存目錄與憑證暫存檔、從表移除。
- 驗收：clippy 通過。
- 提交：`feat(server) 終端機表與閒置關閉`

### 第 6 步：🔒 端點 90 到 94

- 改動：新檔 `crates/server/src/terminal/api.rs`、`crates/server/src/lib.rs`（路由）
- 做法：照 SD 的請求、回應與錯誤碼。
  - 設定沒開時 91 到 94 回 403 `terminal_disabled`。
  - 92 的長輪詢用 `Notify`，最多等 25 秒。
  - 93 先跑 `check_line`，不過回 422 並記稽核 `terminal.blocked`（只記指令名）；通過才寫入 `line + "\n"`，並把這行（secret 時只換行）附進輸出；interrupt 寫 `0x03`。
  - 開啟、關閉記稽核 `terminal.opened`、`terminal.closed`。
- 驗收：clippy 通過；設定沒開時 `scripts/api.sh GET /api/terminals` 回 enabled false，開啟回 403。
- 提交：`feat(server) 網頁版 psql 終端機的端點`

### 第 7 步：API 實測

- 改動：無程式；結果寫進回報
- 做法：設定檔開啟後重啟伺服器，在 PostgreSQL 18 與 14 各跑一次驗收 33.1 到 33.10（33.6 的畫面部分留到第 9 步）。
- 驗收：每條的指令與輸出；33.4 每個輸入都是 422，稽核有 `terminal.blocked`；33.8 後 `ls` 資料目錄的 `terminals/` 是空的，`ps` 找不到該 psql。
- 提交：無（修正的問題各自提交 `fix(server) …`）

### 第 8 步：前端終端機頁

- 改動：新檔 `crates/frontend/src/pages/terminal.rs`、`crates/frontend/src/pages/mod.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/style.css`
- 做法：照 SD「畫面」。
  - 頂列加「終端機」，路由 `/terminal`；連線選單沿用伺服器頁的 `link_picker` 寫法。
  - 輸出區用 `<pre>` 放純文字，前端最多保留 40 萬字；新輸出時捲到底。
  - 長輪詢迴圈：元件卸載（`on_cleanup`）時停止。
  - 輸入框：Enter 送出；上下鍵翻紀錄；secret 時改成 password 型別；Ctrl+C 在沒有選取文字時送中斷；被擋時在輸出區加一行原因。
  - enabled 為 false 或 supported 為 false 時只顯示原因與設定方法。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 網頁版 psql 終端機頁`

### 第 9 步：瀏覽器實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 33.2、33.3、33.5、33.6、33.7；設定關閉時頁面顯示設定方法。
- 驗收：截圖或頁面文字證據；清單勾「網頁版 psql 終端機」補日期；資安文件記檢查範圍與沒測的項目；功能清單改成已做。
- 提交：`docs(plan) 記錄網頁版 psql 終端機驗收`
