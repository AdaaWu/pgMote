<img src="crates/frontend/assets/logo.svg" alt="pgMote 標誌" width="88">

# pgMote

單一執行檔的 PostgreSQL 網頁管理工具，目標是取代 pgAdmin 4。

## 重點

- 一個執行檔就能跑，前端已內嵌；預設只監聽本機 `127.0.0.1:8432`。
- 每項功能都在 PostgreSQL 14 與 18 實測過。
- 第一次啟動會在終端機印出一次性設定碼，用它設定管理員（帳號 `admin`）的密碼。
- 連線密碼加密存在資料目錄，資料金鑰由每個帳號的密碼各自包裝一份。

## 下載

到 GitHub Releases 下載對應平台的檔案，並用同頁的 `SHA256SUMS` 核對：

- Linux x86_64：`pgmote-linux-x86_64`
- Linux arm64：`pgmote-linux-arm64`
- macOS Apple Silicon：`pgmote-macos-arm64`
- Windows x86_64：`pgmote-windows-x86_64.exe`

```sh
sha256sum -c SHA256SUMS --ignore-missing
chmod +x pgmote-linux-x86_64
./pgmote-linux-x86_64
```

## 第一次啟動

1. 執行後終端機顯示網址與設定碼。
2. 瀏覽器開 `http://127.0.0.1:8432`，輸入設定碼並設定 12 字元以上的管理員密碼；之後用帳號 `admin` 登入，其他人的帳號在「帳號與角色」頁建立。
3. 在左側新增連線，開始使用。

## Docker

```sh
docker run -d --name pgmote -p 127.0.0.1:8432:8432 \
  -v pgmote-data:/home/nonroot ghcr.io/adaawu/pgmote:<版本>
docker logs pgmote   # 看設定碼
```

容器內對外監聽，因此預設啟用自簽憑證的 HTTPS，網址改用 `https://`。

## 設定

設定檔是資料目錄下的 `pgmote.toml`，也可用環境變數 `PGMOTE_CONFIG` 指定路徑。

- 資料目錄：macOS 為 `~/Library/Application Support/pgmote`，Linux 為 `~/.local/share/pgmote`，Windows 為 `%APPDATA%\pgmote`；可用 `PGMOTE_DATA_DIR` 改。
- `bind`：監聽位址，預設 `127.0.0.1:8432`。監聽非本機位址時必須啟用 TLS。
- `[tls] mode`：`off`、`self_signed`（首次啟動自動產生自簽憑證）或 `files`（搭配 `cert_file`、`key_file`）。
- `[tools] bin_dir`：備份還原用的 `pg_dump`、`pg_restore`、`psql` 所在目錄；空白時自動偵測。
- `[files] quota`：每個帳號的檔案空間上限，預設 `50GiB`。
- `[auth] require_mfa`：設為 `true` 時每個帳號都要啟用兩階段驗證，預設 `false`。

## 功能

- 連線管理、Connection Doctor（連不上時逐步診斷並給出存取規則）
- 物件瀏覽與建立、修改、刪除（32 種物件），SQL 定義可重放
- SQL 工作區：補全、執行計畫、歷史、常用語句、格式化、圖表
- 資料表瀏覽與編輯、匯入匯出、權限管理、維護
- 存取規則（pg_hba）檢視與安全套用，同機或經 SSH
- 背景程序、備份還原、伺服器參數、即時監控、伺服器層操作
- ERD 關聯圖、結構比對（產生同步腳本）
- 多人帳號與角色、連線分組與共用、每個帳號自己的檔案空間

完整進度見 `docs/STATUS.md`，資安設計見 `docs/SECURITY.md`。

## 從原始碼建置

```sh
cd crates/frontend && trunk build --release && cd ../..
cargo build --release -p pgmote-server
```

需要 Rust stable、`wasm32-unknown-unknown` 目標與 trunk。

## 授權

MIT
