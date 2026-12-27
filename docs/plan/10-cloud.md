# 10 雲端託管資料庫整合（P5）

> 2026-12-27：BigAnimal 改成 pgEdge Starfleet，端點與做法以設計書和決策 D65 為準，下面保留原計劃。

## 重點

- 支援四家：AWS RDS、Azure Database for PostgreSQL（Flexible Server）、Google Cloud SQL、EDB BigAnimal（pgAdmin 同樣支援這四家）。
- 三件事：列出帳戶裡的執行個體並一鍵匯入為連線、部署精靈建立新執行個體、把使用者目前的 IP 加進防火牆規則（網路設定整合）。
- 雲端憑證每個 pgMote 帳號各自存，用 DEK 加密；部署是背景程序，可看進度。
- 雲端 API 直接用 HTTP 呼叫（計劃 04 的 `hyper-rustls`），簽章自己做（AWS SigV4 用已有的 sha2 與計劃 06 的 hmac；GCP 服務帳號用計劃 07 的 jsonwebtoken 簽 JWT）。
- 🔴 最大風險：真的雲端帳號會產生費用；自動驗收全部用本機假伺服器，真帳號測試由 Sunny 決定。

## 開工前要下載的東西

- 無新套件（沿用 hyper-rustls、hmac、sha2、jsonwebtoken）。
- 真雲端測試要 Sunny 提供各家的測試帳號憑證（可只提供部分廠商）。

## 決策（D65）

- **決定**：
  - 不用各家 SDK，只實作用到的少數 API；每家一個模組，介面相同：`test`、`list_instances`、`options`（區域、版本、規格）、`deploy`、`status`、`allow_ip`。
  - 憑證：AWS access key 與 secret（可選 session token）、Azure 服務主體（tenant、client、secret、subscription）、GCP 服務帳號 JSON、BigAnimal API token。
  - 部署時資料庫管理員密碼由 pgMote 產生（32 字元），存進新連線的已存密碼，畫面只顯示一次。
  - 部署預設不開公開存取；勾「允許我目前的 IP」才加一條 /32 規則。
  - 各家 API 位址可在設定檔覆寫（給假伺服器驗收用），覆寫只允許本機位址。
- **原因**：SDK 體積大且版本更新頻繁，發行檔有 30 MB 上限；用到的 API 很少。
- **代價**：每家 API 的錯誤格式要自己處理；新功能（例如 IAM 登入）要另外做。

## 端點（145–152）

- 145 GET `/api/cloud/accounts`、POST `/api/cloud/accounts` → 清單（不含祕密）／201；Body `{ provider: "aws" | "azure" | "gcp" | "biganimal", name, credentials: {…} }`
- 146 DELETE `/api/cloud/accounts/{id}` → `{}`
- 147 POST `/api/cloud/accounts/{id}/test` → `{ ok, identity }`
- 148 GET `/api/cloud/accounts/{id}/instances?region=` → `{ items: [{ id, name, region, engine_version, status, host, port, public }] }`
- 149 POST `/api/cloud/accounts/{id}/instances/{iid}/import` → 201 連線；Body `{ name, username, password, ssl_mode }`（預設 verify-full，各家根憑證由使用者提供或用系統信任根）
- 150 GET `/api/cloud/accounts/{id}/options?region=` → 區域、可用版本、規格、儲存空間範圍
- 151 POST `/api/cloud/accounts/{id}/deploy` → 202 背景程序；Body `{ region, name, version, class, storage_gb, admin_user, public, allow_my_ip, high_availability }`
- 152 POST `/api/cloud/accounts/{id}/instances/{iid}/allow-ip` → `{}`；Body `{ cidr }`，預設為請求的來源 IP
- 錯誤：401 雲端憑證無效；403 缺 `cloud` 權限；422 欄位；502 雲端 API 錯誤（訊息照轉、去掉憑證）
- 新權限：`cloud`（管理員預設有）

## 驗收條件（42）

- 42.1 新增各家帳戶並測試（假伺服器）→ ok；錯誤憑證 → 401
- 42.2 資料庫檔裡找不到任何雲端祕密的明文；145 回應不含祕密
- 42.3 列出執行個體 → 假伺服器的兩台都出現；匯入一台 → 連線建立，主機與埠正確
- 42.4 部署 → 背景程序顯示建立中、完成後自動建立連線；密碼只出現一次
- 42.5 部署時假伺服器回錯 → 背景程序失敗，訊息清楚、沒有殘留連線
- 42.6 allow-ip → 假伺服器收到 /32 規則
- 42.7 AWS 簽章：用 AWS 官方文件的 SigV4 範例輸入，算出的簽章一致
- 42.8 覆寫 API 位址為非本機位址 → 啟動失敗
- 42.9 （Sunny 決定是否執行）真帳號：列出與匯入、部署最小規格後手動刪除

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`docs/SECURITY.md`、`crates/shared/src/lib.rs`
- 型別：`CloudProvider`、`CloudAccount`、`CloudAccountCreate`、`CloudTest`、`CloudInstance`、`CloudImport`、`CloudOptions`、`CloudDeploy`、`CloudAllowIp`。
- 驗收：clippy 通過。
- 提交：`docs(sd) 雲端託管資料庫整合的設計與共用型別`

### 第 2 步：帳戶儲存與端點 145 到 147 的骨架

- 改動：`crates/server/src/storage.rs`（`cloud_accounts`：擁有者、廠商、名稱、憑證密文）、新檔 `crates/server/src/cloud/mod.rs`、`crates/server/src/cloud/api.rs`、`crates/server/src/lib.rs`、`crates/server/src/config.rs`（`[cloud]` 各家 API 位址覆寫）
- 做法：定義各家共同的 trait（四家實作，符合「多個實作才抽介面」的規則）；145 到 147，test 先回 501 直到各家實作完成。
- 驗收：clippy 通過；42.2、42.8。
- 提交：`feat(server) 雲端帳戶的加密儲存`

### 第 3 步：假伺服器

- 改動：新檔 `scripts/cloud-mock.py`
- 做法：一個 Python 程式模擬四家用到的 API（固定回應、記錄收到的請求、可用參數讓某個 API 回錯）；AWS 部分要驗證 SigV4 標頭格式存在。
- 驗收：`python3 -I scripts/cloud-mock.py --port 18080` 啟動，curl 打每個模擬端點都有回應。
- 提交：`chore(scripts) 雲端 API 假伺服器`

### 第 4 步：🔒 AWS RDS

- 改動：新檔 `crates/server/src/cloud/aws.rs`、新檔 `crates/server/src/cloud/sigv4.rs`
- 做法：SigV4 簽章；RDS Query API 的 `DescribeDBInstances`、`DescribeDBEngineVersions`、`DescribeOrderableDBInstanceOptions`、`CreateDBInstance`；IP 規則用 EC2 的 `AuthorizeSecurityGroupIngress`（找執行個體的安全群組）；STS `GetCallerIdentity` 做測試。
- 驗收：clippy 通過；42.7；42.1、42.3、42.4、42.6 的 AWS 部分（假伺服器）。
- 提交：`feat(server) 整合 AWS RDS`

### 第 5 步：🔒 Azure

- 改動：新檔 `crates/server/src/cloud/azure.rs`
- 做法：client credentials 取 token；ARM 的 `Microsoft.DBforPostgreSQL/flexibleServers` 列出、建立、查狀態、`firewallRules` 建立；位置與版本清單用 `capabilities` API。
- 驗收：clippy 通過；Azure 部分的 42.1、42.3、42.4、42.6。
- 提交：`feat(server) 整合 Azure Database for PostgreSQL`

### 第 6 步：🔒 Google Cloud SQL

- 改動：新檔 `crates/server/src/cloud/gcp.rs`
- 做法：服務帳號 JWT 換 token；Cloud SQL Admin API 的 instances list、insert、get、patch（authorizedNetworks）、`tiers`、`flags`。
- 驗收：clippy 通過；GCP 部分的 42.1、42.3、42.4、42.6。
- 提交：`feat(server) 整合 Google Cloud SQL`

### 第 7 步：🔒 EDB BigAnimal

- 改動：新檔 `crates/server/src/cloud/biganimal.rs`
- 做法：開工時讀 BigAnimal API 文件，實作 clusters 的列出、建立、查狀態與允許 IP；在回報列出用到的 API。
- 驗收：clippy 通過；BigAnimal 部分的 42.1、42.3、42.4、42.6。
- 提交：`feat(server) 整合 EDB BigAnimal`

### 第 8 步：端點 148 到 152 與部署背景程序

- 改動：`crates/server/src/cloud/api.rs`、`crates/server/src/jobs.rs`（新增種類 `cloud.deploy`）、`crates/server/src/permissions.rs`
- 做法：部署登記為背景程序，每 15 秒查狀態並寫進輸出，完成時建立連線；失敗不建立連線；全部寫稽核。
- 驗收：clippy 通過；42.4、42.5。
- 提交：`feat(server) 雲端執行個體的列出、匯入與部署`

### 第 9 步：前端

- 改動：新檔 `crates/frontend/src/pages/cloud.rs`、`crates/frontend/src/pages/mod.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/style.css`
- 做法：頂列「雲端」頁：帳戶清單與新增（依廠商顯示不同欄位）、執行個體清單（匯入、允許我的 IP）、部署精靈（區域 → 版本與規格 → 網路 → 確認，最後顯示一次密碼並提醒複製）。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 雲端資料庫頁`

### 第 10 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：用假伺服器在瀏覽器跑 42.1 到 42.8；42.9 列在「目前進度」等 Sunny 決定。
- 驗收：每條證據；清單勾選補日期（42.9 不影響勾選）。
- 提交：`docs(plan) 記錄雲端整合驗收`
