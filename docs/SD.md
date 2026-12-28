# pgMote 系統設計書（SD v0.1）

## 重點

- 本檔是 Phase 0 與 P0 的實作規格：模組分工、請求管線、本地儲存、API、驗證規則、驗收條件。
- P1 之後只先定義 P0 會碰到的接點（存取規則安全套用流程），其餘階段開工前各補一版。
- 驗收一律人工：照〈驗收條件確認〉逐列操作，不寫自動測試。
- 待決事項 2 項已在 Phase 0 功能盤點定案，見〈待決事項〉。
- 內容安全政策與 Trunk、CodeMirror 已實測相容；目前最大風險是存取規則錯誤訊息隨伺服器語系改變。

## 📋 基本資訊

| **項目** | **內容** |
| --- | --- |
| **Feature Branch** | `main` |
| **功能名稱** | pgMote Phase 0 與 P0（最小可用版本） |
| **設計日期** | 2026-12-09 |
| **設計者** | Claude（Sunny 分身） |
| **相關 PRD** | `Spec.md`（SPEC v0.4）、`docs/SECURITY.md`、`docs/DECISIONS.md` |

### 名詞

| 名詞 | 定義 |
| --- | --- |
| 連線設定（connection） | 存在本地儲存的一筆 PostgreSQL 連線資料 |
| link | 一條已開啟並驗證過的伺服器連線，持有帳密於記憶體，依資料庫各建一個連線池 |
| tab | SQL 工作區的一個分頁，綁一條專屬資料庫連線 |
| 登入狀態（session） | 一個帳號登入後的瀏覽器工作階段，以 cookie 識別 |
| 帳號、角色、權限 | 帳號是 pgMote 的登入身分；每個帳號有一個角色，角色是一組功能權限。和 PostgreSQL 的角色無關 |
| 資料金鑰（DEK） | 加密連線密碼用的 32 位元組金鑰 |
| 包裝金鑰（KEK） | 由帳號密碼衍生、用來加密資料金鑰的金鑰；每個帳號各自包一份 |

## 📐 系統流程與架構圖

### 模組關聯

```mermaid
flowchart LR
    B[瀏覽器<br/>Leptos CSR + CodeMirror 6] -- HTTP / NDJSON --> S[server]
    S --> C[pg-core]
    S --> O[pg-ops]
    S --> DB[(SQLite 本地儲存)]
    C -- tokio-postgres --> PG[(PostgreSQL)]
    O -- tokio-postgres --> PG
    O -- 檔案讀寫，P1 起 --> HBA[存取規則檔]
    SH[shared] -.型別.-> B
    SH -.型別.-> S
```

| crate | 職責 | 不做的事 |
| --- | --- | --- |
| `shared` | API 的請求與回應型別、錯誤碼 | 不含任何 I/O |
| `server` | 設定載入、HTTP 路由、請求管線、登入、本地儲存、稽核、link 與 tab 的生命週期、內嵌前端 | 不直接寫 catalog 查詢 |
| `pg-core` | 連線建立、catalog 查詢、SQL 定義產生、查詢執行與取消、識別字引號 | 不碰 HTTP 與本地儲存 |
| `pg-ops` | 存取規則解析與遮蔽偵測、安全套用、連線診斷、精靈的語句產生 | 不碰 HTTP 與本地儲存 |
| `frontend` | 畫面、路由、快捷鍵、編輯器橋接、結果表格、檔案開啟與匯出 | 不保存任何密碼 |

`server` 內部模組：

| 模組 | 職責 |
| --- | --- |
| `config` | 讀設定檔與環境變數，啟動前檢查 |
| `storage` | SQLite 開檔、建表、遷移、各表存取 |
| `guard` | 請求管線的各層檢查與回應標頭 |
| `auth` | 設定碼、密碼雜湊、登入狀態、失敗節流、金鑰包裝 |
| `audit` | 稽核紀錄寫入、查詢、保留期清理 |
| `connections` | 連線設定的增修刪查與密碼加解密 |
| `links` | link 的開啟、連線池、關閉 |
| `tabs` | tab 的專屬連線、執行、取消、交易控制 |
| `browser` | 物件瀏覽器的端點 |
| `hba` | 存取規則檢視與精靈的端點 |
| `assets` | 內嵌前端檔案與首頁的政策標頭 |

### 請求處理管線

每個請求依序通過以下各層，任何一層拒絕就直接回應。

```mermaid
flowchart TD
    A[收到請求] --> B{內容大小 ≤ 上限?}
    B -- 否 --> B1[413 body_too_large]
    B -- 是 --> C{Host 的主機名稱<br/>在允許清單?}
    C -- 否 --> C1[403 host_not_allowed]
    C -- 是 --> D{方法是 POST PUT DELETE?}
    D -- 否 --> G
    D -- 是 --> E{來源檢查通過?}
    E -- 否 --> E1[403 origin_rejected]
    E -- 是 --> F{Content-Type 是<br/>application/json?}
    F -- 否 --> F1[415 unsupported_media_type]
    F -- 是 --> G{路徑在公開清單?}
    G -- 是 --> J[處理器]
    G -- 否 --> H{cookie 對得到<br/>未逾時的登入狀態?}
    H -- 否 --> H1[401 unauthenticated]
    H -- 是 --> I[更新最後活動時間] --> J
    J --> K[加上安全標頭後回應]
```

| 層 | 規則 |
| --- | --- |
| 內容大小 | 上限取設定值 `request_body_limit`，預設 2 MiB；資料匯入端點改用 `import_body_limit`，預設 1 GiB，串流時累計檢查 |
| 內容類型 | 寫入請求必須是 `application/json`；資料匯入端點另接受 `text/csv`、`text/plain`、`application/octet-stream`（來源檢查照常） |
| 主機名稱 | 只比對主機名稱、不比對埠號。允許清單 = `localhost`、`127.0.0.1`、`::1`、監聽位址（非萬用位址時）、設定值 `allowed_hosts` |
| 來源檢查 | `Origin` 存在時：主機名稱在允許清單，且主機與埠號等於 `Host`。`Origin` 不存在時：`Sec-Fetch-Site` 必須是 `same-origin`。兩者都不存在就拒絕 |
| 公開清單 | 靜態檔、`GET /api/health`、`GET /api/auth/state`、`POST /api/auth/setup`、`POST /api/auth/login`、`POST /api/auth/mfa`、`POST /api/auth/mfa/send`、端點 122 到 126 |
| 用戶端位址 | 只取 TCP 對端位址，不採信轉送標頭。對端在設定值 `trusted_proxies` 裡時，改取 `X-Forwarded-For` 由右往左第一個不在清單的位址；遇到不是位址的內容就停在前一個 |
| 代理的協定 | 對端在 `trusted_proxies` 裡，而 `X-Forwarded-Proto` 不是 `https` 就拒絕；沒帶這個標頭時放行 |

所有回應都加的標頭：

| 標頭 | 值 |
| --- | --- |
| `Content-Security-Policy` | `default-src 'none'; script-src 'self' 'wasm-unsafe-eval' <首頁行內腳本的 sha256>; style-src 'self' 'nonce-<每次回應產生>'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'` |
| `X-Content-Type-Options` | `nosniff` |
| `X-Frame-Options` | `DENY` |
| `Referrer-Policy` | `no-referrer` |
| `Cache-Control` | `/api` 底下一律 `no-store` |
| `Strict-Transport-Security` | 只在 TLS 模式為 `files` 時送出，`max-age=31536000` |

- 首頁行內腳本的雜湊：啟動時掃描內嵌的首頁，對每段行內腳本算 sha256 後放進政策。
- 樣式 nonce：每次送出首頁時產生 16 位元組亂數，寫進政策與首頁的 `meta[name=csp-nonce]`，編輯器橋接用它注入樣式。

### 首次設定與登入

```mermaid
flowchart TD
    A[程序啟動] --> B{本地儲存有管理員?}
    B -- 否 --> C[產生設定碼<br/>印在終端機，只存記憶體]
    B -- 是 --> L[等待登入]
    C --> D[POST /api/auth/setup]
    D --> E{該位址被鎖定?}
    E -- 是 --> E1[429 locked]
    E -- 否 --> F{設定碼相符?<br/>常數時間比對}
    F -- 否 --> F1[記一次失敗<br/>401 invalid_setup_code]
    F -- 是 --> G{密碼符合規則?}
    G -- 否 --> G1[422 validation_failed]
    G -- 是 --> H[雜湊密碼<br/>產生 DEK 並用 KEK 包裝<br/>寫入管理員資料]
    H --> I[作廢設定碼<br/>建立登入狀態並設 cookie<br/>寫稽核] --> J[201]
    L --> M[POST /api/auth/login]
    M --> N{該位址被鎖定?}
    N -- 是 --> N1[429 locked]
    N -- 否 --> O[等待遞增延遲] --> P{密碼雜湊相符?}
    P -- 否 --> P1[記一次失敗並寫稽核<br/>401 invalid_credentials]
    P -- 是 --> P2{帳號啟用中?}
    P2 -- 否 --> P1
    P2 -- 是 --> Q[衍生 KEK 解開 DEK<br/>清除密碼與 KEK]
    Q --> Q1{啟用了兩階段驗證?}
    Q1 -- 是 --> Q2[設待驗證 cookie，10 分鐘有效<br/>回 mfa_required]
    Q2 --> Q3[POST /api/auth/mfa] --> Q4{驗證碼正確?}
    Q4 -- 否 --> Q5[記一次失敗並寫稽核<br/>401 invalid_code]
    Q4 -- 是 --> R
    Q1 -- 否 --> R[建立登入狀態並設 cookie<br/>重讀帳號確認沒有被改過<br/>失敗計數歸零、寫稽核] --> S[200]
```

| 項目 | 規格 |
| --- | --- |
| 設定碼 | 20 位元組亂數，Base32 顯示為 32 字元；每次啟動且尚無管理員時重新產生 |
| 密碼雜湊 | argon2id，m = 64 MiB、t = 3、p = 1，鹽 16 位元組，存 PHC 字串 |
| KEK 衍生 | argon2id，同上參數，另一組 16 位元組鹽，輸出 32 位元組 |
| DEK 包裝 | XChaCha20-Poly1305，24 位元組亂數 nonce，關聯資料 `pgmote:dek` |
| 雜湊並行數 | 同時只跑 1 個 argon2 運算，其餘排隊 |
| cookie | 名稱 `pgmote_session`；`HttpOnly`、`SameSite=Strict`、`Path=/`；TLS 啟用或設了 `trusted_proxies` 時加 `Secure` |
| 登入狀態識別 | 32 位元組亂數，cookie 放 base64url；伺服器只存它的 sha256 |
| 逾時 | 閒置 30 分鐘、絕對 12 小時，兩者可設定 |
| 同時登入狀態數 | 每個帳號上限 5，超過時作廢這個帳號最舊的一個 |
| 待驗證 | cookie 名稱 `pgmote_mfa`，屬性同上，10 分鐘有效、最多試 5 次；只記在記憶體，不算登入狀態，其他端點一律視為未登入。每個帳號最多同時 5 個，超過時作廢最舊的 |
| 帳號不存在或停用 | 照樣跑一次密碼雜湊，回應內容與時間都和密碼錯誤相同，不透露帳號存不存在 |
| 外部登入 | OIDC、LDAP、反向代理；身分由外部驗證，見[外部登入](#122127-外部登入p5) |

登入、設定碼、變更密碼的失敗節流（以「位址＋帳號」計數）：

| 條件 | 行為 |
| --- | --- |
| 同一位址對同一帳號連續失敗第 n 次（n ≤ 4） | 下一次嘗試先等待 0.5 × 2^(n-1) 秒 |
| 同一位址對同一帳號連續失敗滿 5 次 | 鎖定這個組合 5 分鐘；鎖定期滿後每再失敗一次，鎖定時間加倍，上限 1 小時 |
| 所有位址 10 分鐘內合計失敗滿 20 次 | 鎖定所有非本機位址 10 分鐘 |
| 成功 | 這個組合的計數歸零，不影響同一位址的其他帳號 |
| 鎖定中 | 不驗密碼，直接回 429 並帶剩餘秒數 |

### 金鑰與登入狀態

```mermaid
stateDiagram-v2
    [*] --> 未設定: 無管理員
    未設定 --> 已解鎖: 設定成功
    [*] --> 已上鎖: 有管理員
    已上鎖 --> 已解鎖: 登入成功
    已解鎖 --> 已解鎖: 另一個瀏覽器登入
    已解鎖 --> 已上鎖: 最後一個登入狀態結束
    已解鎖 --> 已上鎖: 變更密碼
```

| 事件 | 動作 |
| --- | --- |
| 登入狀態結束（登出、逾時、被作廢） | 關閉它擁有的所有 tab 與 link |
| 最後一個登入狀態結束 | 記憶體中的 DEK 清零 |
| 變更自己的密碼 | 重算密碼雜湊、用新 KEK 重新包裝 DEK、作廢這個帳號的全部登入狀態（含目前這個） |
| 建立帳號、重設別人的密碼 | 用記憶體裡的 DEK 替對方包一份，標記「下次登入要改密碼」 |
| 帳號被停用、換角色、重設密碼、刪除，或角色的權限被改 | 立刻作廢相關帳號的全部登入狀態 |
| 以指令重設過的 admin 登入 | 還沒有包裝好的 DEK；記憶體裡已有 DEK（其他帳號登入中）時當場補包一份，否則需要 DEK 的操作回 423 |

`[security] key_source = "file"` 時 DEK 另外存在資料目錄的金鑰檔（權限 `0600`），啟動就讀進記憶體，最後一個登入狀態結束也不清除。外部帳號沒有 pgMote 密碼，解不開各自的 DEK，所以開啟外部登入一定要用這個方式。

| 情況 | 行為 |
| --- | --- |
| 全新安裝，或已經沒有任何帳號解得開 DEK | 啟動時產生金鑰檔 |
| 已有資料、沒有金鑰檔 | 拒絕啟動，提示先執行 `pgmote export-key` |
| 本地帳號登入時解開的 DEK 和金鑰檔不同 | 登入失敗並在日誌寫明原因 |
| 改回 `password` 但金鑰檔還在 | 照常啟動並警告：檔案刪掉才恢復保護 |

### 權限檢查

```mermaid
flowchart TD
    A[請求] --> B{有登入狀態?}
    B -- 否 --> B1[401]
    B -- 是 --> C{要先改密碼?}
    C -- 是，且不是改密碼或登出 --> C1[403 password_change_required]
    C -- 否 --> D{路由在權限表裡?}
    D -- 不在 --> D1[403 permission_denied<br/>寫程序日誌]
    D -- 只要登入 --> E[執行]
    D -- 需要權限 --> F{角色有這個權限?}
    F -- 否 --> D1
    F -- 是 --> E
```

- 整張「方法＋路由樣式 → 權限」表集中在一個檔案；沒列到的路由一律拒絕，新增端點忘了分類時不會變成人人可用。
- 角色的權限在登入時記進登入狀態；角色或帳號一改就作廢登入狀態，不會用到舊權限。

| 權限 | 可以做的事 |
| --- | --- |
| `users.manage` | 帳號與角色管理；能把任何角色給任何人，等同管理員 |
| `audit.view` | 看稽核紀錄 |
| `connections.manage` | 新增、修改、刪除自己的連線與 SSH 設定；開臨時連線；測試未儲存的內容 |
| `connections.share` | 把自己的連線共用給帳號或角色 |
| `host.files` | 連線使用 pgMote 主機上的密碼檔與服務檔 |
| `hba.apply` | 讀寫同機的規則檔、精靈直接套用、讀寫遠端設定檔 |
| `server.ops` | 套用伺服器參數、重載、還原點、重播、改密碼、取消或終止其他 session |
| `backup` | 備份、還原、管理自己檔案空間裡 `backups` 底下的檔案 |
| `files` | 使用自己的整個檔案空間；匯入匯出、備份還原、SQL 分頁都能選裡面的檔案 |
| `terminal` | 網頁版 psql |
| `debugger` | 預存程序除錯器 |
| `ai` | AI 功能；會用到管理員設定的金鑰 |
| `cloud` | 用自己的雲端帳戶列出、匯入、部署執行個體；部署會產生費用 |
| `jobs.schedule` | 建立、修改、刪除、執行 pgAgent 與 pg_timetable 的工作；工作可以在排程器的主機執行指令 |

| 內建角色 | 權限 |
| --- | --- |
| 管理員 | 全部，之後新增的權限也自動包含 |
| 開發者 | `connections.manage`、`connections.share`、`backup`、`files`、`terminal`、`debugger`、`ai` |
| 一般使用者 | 無；能用別人共用的連線做查詢與瀏覽 |

- pgMote 的權限只管功能。能不能改資料由連線使用的 PostgreSQL 角色決定；要真正唯讀，就用唯讀的資料庫帳號。

### 開啟連線與連線診斷

開啟 link 與測試連線共用同一套診斷，差別只在成功後是否保留連線。

```mermaid
flowchart TD
    A[取得連線參數與密碼] --> B{主機是 socket 目錄?}
    B -- 是 --> F
    B -- 否 --> C{DNS 解析成功?}
    C -- 否 --> C1[階段 dns]
    C -- 是 --> D{TCP 5 秒內連上?}
    D -- 被拒絕 --> D1[階段 tcp<br/>原因 tcp_refused]
    D -- 逾時 --> D2[階段 tcp<br/>原因 tcp_timeout]
    D -- 是 --> E{TLS 交握符合 ssl_mode?}
    E -- 否 --> E1[階段 tls]
    E -- 是 --> F{啟動與認證成功?}
    F -- 否 --> G[依 SQLSTATE 與訊息分類]
    F -- 是 --> H[回報成功與伺服器版本]
```

密碼來源：

| `password_mode` | 來源 |
| --- | --- |
| `stored` | 用 DEK 解開本地儲存的密文 |
| `prompt` | 取請求帶的密碼，只放在 link 的記憶體 |
| `passfile` | 讀設定的密碼檔，照 PostgreSQL 密碼檔格式比對主機、埠號、資料庫、使用者 |

認證階段的分類：

| 條件 | 階段 | 原因碼 | 給使用者的下一步 |
| --- | --- | --- | --- |
| SQLSTATE `28P01` | `auth` | `password_wrong` | 重新輸入密碼 |
| SQLSTATE `28000`，訊息含 `no pg_hba.conf entry` | `hba` | `hba_no_entry` | 顯示建議加入的規則 |
| SQLSTATE `28000`，訊息含 `does not exist` | `auth` | `role_missing` | 檢查使用者名稱 |
| SQLSTATE `28000`，其他 | `auth` | `auth_rejected` | 顯示原始訊息與存取規則通用排查步驟 |
| SQLSTATE `3D000` | `database` | `database_missing` | 檢查資料庫名稱 |
| SQLSTATE `53300` | `server` | `too_many_connections` | 稍後再試或調高連線上限 |
| 其他 | `server` | `unknown` | 顯示原始訊息 |

其他階段的提示：

| 原因碼 | 提示 |
| --- | --- |
| `dns_failed` | 檢查主機名稱拼字與 DNS 設定 |
| `tcp_refused` | 伺服器未啟動、埠號錯誤，或監聽位址只開本機 |
| `tcp_timeout` | 主機防火牆或雲端安全群組阻擋該埠號 |
| `tls_not_supported` | 伺服器未啟用 TLS；改用較低的 ssl_mode 會顯示降級警告 |
| `tls_cert_invalid` | 憑證鏈或主機名稱驗證失敗；匯入正確的根憑證 |

建議規則的組法：從 `no pg_hba.conf entry` 訊息取出主機、使用者、資料庫、是否加密，組成 `hostssl|host  <資料庫>  <使用者>  <位址>/32|128  scram-sha-256`。訊息無法解析時只給通用排查步驟。

### 查詢執行

```mermaid
flowchart TD
    A[POST /api/tabs/tid/execute] --> B{tab 存在且屬於此登入狀態?}
    B -- 否 --> B1[404 not_found]
    B -- 是 --> C{tab 正在執行?}
    C -- 是 --> C1[409 tab_busy]
    C -- 否 --> D[分類語句並寫稽核]
    D --> E{自動提交關閉<br/>且交易狀態為 idle?}
    E -- 是 --> E2[先送 BEGIN] --> F
    E -- 否 --> F[以簡單查詢協定送出整段 SQL]
    F --> G[開始串流回應 200]
    G --> H{收到的訊息}
    H -- 欄位描述 --> H1[送 columns] --> H
    H -- 資料列 --> I{已顯示列數 < 列數上限?}
    I -- 是 --> I1[裁切超長儲存格後送 row] --> H
    I -- 否 --> I2[不送，捨棄計數加一] --> H
    H -- 語句完成 --> H2[送 done] --> H
    H -- 錯誤 --> H3[送 error] --> J
    H -- 全部結束 --> J[探測交易狀態]
    J --> K[送 end，釋放 tab]
```

| 項目 | 規格 |
| --- | --- |
| 回應格式 | `application/x-ndjson`，一行一個 JSON 物件 |
| 取值方式 | 簡單查詢協定，所有值以字串傳回，NULL 以 `null` 表示 |
| 列數上限 | 每個語句各自計算；取偏好設定 `row_limit`，預設 1000 |
| 超過列數上限 | 繼續讀完但不傳給瀏覽器，不取消語句；`done` 回報捨棄列數 |
| 儲存格上限 | 取設定值 `cell_limit`，預設 1 MiB；超過就裁切並在該列標記欄位序號 |
| 取消 | 另一個請求用該連線的取消憑證送出取消；被取消的語句在串流中以 `error`（SQLSTATE `57014`）結束 |
| 交易狀態探測 | 執行結束後送一句 `SELECT now() <> statement_timestamp()`：回 SQLSTATE `25P02` 為 `failed`、真為 `in_tx`、假為 `idle` |
| 連線中斷 | 送 `error`（碼 `connection_lost`）後關閉該 tab |
| 瀏覽器斷線 | 伺服器對該語句送出取消，並釋放 tab |

稽核用的語句分類：

- 掃過註解、字串、錢字號引號後，以分號切出每個語句，取開頭的兩個關鍵字。
- 第一個關鍵字是 `CREATE`、`ALTER`、`DROP`、`TRUNCATE`、`DELETE`、`GRANT`、`REVOKE`、`REASSIGN` 時寫一筆稽核，內容只有這兩個關鍵字、連線名稱、資料庫名稱。
- 不記錄 SQL 全文與結果。

### 存取規則檢視

```mermaid
flowchart TD
    A[GET /api/links/lid/hba] --> B[查詢伺服器的規則檢視]
    B --> C{結果}
    C -- SQLSTATE 42501 --> C1[403 hba_permission_denied<br/>附授權語句提示]
    C -- 其他錯誤 --> C2[502 pg_error]
    C -- 成功 --> D[逐列轉成規則結構]
    D --> E[執行遮蔽偵測]
    E --> F[200：規則清單、每條的遮蔽來源、伺服器回報的錯誤]
```

- 資料來源只用伺服器的規則檢視，不讀檔，僅 SQL 模式也能用。
- 遮蔽判定：前面某條規則的連線類型、資料庫、使用者、位址範圍都涵蓋後面那條，後面那條標為被遮蔽。
- 伺服器回報錯誤的規則不參與遮蔽判定；位址欄顯示原始的位址與遮罩。
- 已知限制：規則檢視不保留名稱的引號，加了引號的 `"all"` 會被當成關鍵字 all 判定。

### 存取規則安全套用

Phase 0 原型的流程，P1 才接上 API。

```mermaid
flowchart TD
    A[新的規則檔內容] --> B{預檢語法通過?}
    B -- 否 --> B1[失敗：未寫入]
    B -- 是 --> C{與現有內容相同?}
    C -- 是 --> C1[結束：未變更]
    C -- 否 --> D[寫備份檔<br/>權限僅擁有者可讀寫]
    D --> E[原地覆寫規則檔並落盤]
    E --> S{伺服器讀到的內容<br/>與寫入的相同?}
    S -- 否 --> R0[還原] --> F1[失敗：檔案被拒]
    S -- 是 --> F{伺服器回報檔案有錯?}
    F -- 是 --> R1[還原] --> F1
    F -- 否 --> G{重載成功?}
    G -- 否 --> R2[還原] --> G1[失敗：重載失敗]
    G -- 是 --> H{新連線驗證成功?}
    H -- 否 --> R3[還原，確認伺服器讀到原內容<br/>再用保留連線重載] --> H1[失敗：驗證失敗]
    H -- 是 --> I[成功：回傳備份檔位置]
```

| 項目 | 規格 |
| --- | --- |
| 保留連線 | 套用開始前建立，全程不關，還原與再次重載都用它 |
| 寫入方式 | 原地覆寫後落盤，保留檔案的擁有者、權限、掛載關係 |
| 內容確認 | 由伺服器讀回規則檔與預期內容逐位元組比對；每 100 毫秒一次，最多 50 次 |
| 備份檔名 | `<原檔名>.pgmote-<毫秒時間戳>.bak`，與原檔同目錄 |
| 驗證 | 開新連線，確認設定載入時間晚於重載要求時間；每 100 毫秒一次，最多 50 次 |
| 還原失敗 | 回報備份檔位置，由使用者手動還原 |
| 檔案位置 | 只用伺服器回報的規則檔位置，不接受使用者輸入路徑 |

### 使用者與網段精靈

```mermaid
flowchart TD
    A[填寫使用者、權限、來源網段、認證方式] --> B[POST wizard/preview]
    B --> C{驗證通過?}
    C -- 否 --> C1[422 validation_failed]
    C -- 是 --> D[產生語句與規則行<br/>檢查監聽位址]
    D --> E[顯示語句、規則行、規則檔位置、警告]
    E --> F[使用者確認] --> G[POST wizard/apply]
    G --> H[在目標資料庫的單一交易內執行語句]
    H --> I{成功?}
    I -- 否 --> I1[復原交易<br/>502 pg_error]
    I -- 是 --> J[寫稽核<br/>200：規則行與重載語句供手動貼上]
```

| 項目 | 規格 |
| --- | --- |
| 密碼 | 伺服器端先算成 SCRAM-SHA-256 驗證碼再放進語句；預覽中以 `'***'` 顯示 |
| 識別字 | 一律加雙引號並跳脫 |
| 權限組合 `readonly` | 資料庫 `CONNECT`、指定 schema 的 `USAGE`、現有與未來資料表的 `SELECT` |
| 權限組合 `readwrite` | `readonly` 加上資料表的 `INSERT` `UPDATE` `DELETE`、序列的 `USAGE` `SELECT` |
| 權限組合 `all` | 資料庫的 `ALL PRIVILEGES` 加上指定 schema 的 `ALL` |
| 警告 `listen_local_only` | 來源網段不是本機，且伺服器的監聽位址只含本機；預覽與執行結果都會檢查 |
| 警告 `listen_pending_restart` | 監聽位址已修改但還沒重啟（P1） |
| 同機直接套用 | 執行完成且同機時，可把規則行插進規則檔並走安全套用流程（P1） |
| 警告 `cidr_any` | 來源網段為 `0.0.0.0/0` 或 `::/0` |
| 警告 `weak_method` | 認證方式為 `md5` |
| 警告 `role_exists` | 使用者已存在；語句改為只變更密碼與補授權 |
| 警告 `hba_line_unavailable` | 名稱含雙引號，規則檔無法表示；`hba_line` 為 `null` |
| 執行 | 所有語句放進同一個簡單查詢，伺服器當成單一交易 |

### 系統關聯

| **外部系統／專案** | **類型** | **互動／相依內容** | **失敗處理** |
| --- | --- | --- | --- |
| PostgreSQL（官方維護中的大版本） | 資料庫協定 | 連線、catalog 查詢、執行 SQL、取消、重載設定 | 依〈開啟連線與連線診斷〉分類後回報 |
| 主機上的存取規則檔 | 檔案系統（P1 起） | 讀取、備份、覆寫 | 依〈存取規則安全套用〉還原 |

| Anthropic Messages API（P4，預設關閉） | HTTPS | 送出結構與統計，取回 SQL 與建議 | 回 502 或 504 並說明原因 |
| AWS、Azure、Google Cloud、pgEdge Starfleet（P5） | HTTPS | 列出、建立執行個體，修改允許連入的位址 | 回 502 並附服務的說明，不含憑證 |

## 💾 資料庫規劃

本地儲存預設為單一 SQLite 檔 `pgmote.db`，位於資料目錄；設定檔填了 `[storage]` 時改存 PostgreSQL，見[改存 PostgreSQL](#改存-postgresqlp5)。

| 項目 | 規格 |
| --- | --- |
| 資料目錄 | 預設：Linux `$XDG_DATA_HOME/pgmote`（未設定時 `~/.local/share/pgmote`）、macOS `~/Library/Application Support/pgmote`、Windows `%APPDATA%\pgmote` |
| 權限 | 目錄 `0700`、檔案 `0600`；啟動時發現權限較寬就收緊並在終端機警告 |
| 開檔設定 | WAL 模式、`foreign_keys = ON`、`busy_timeout = 5000` |
| 存取方式 | 單一連線加互斥鎖，在阻塞執行緒池執行 |
| 結構版本 | 存在 `PRAGMA user_version`；啟動時依序套用尚未執行的遷移，全部在一個交易內 |
| 升級前備份 | 既有的檔案要升級時，先存一份 `pgmote.db.bak-<舊版本>-<時間>`，權限 `0600`；備份失敗就不升級 |
| 升級時的外鍵 | 交易開始前先關閉外鍵檢查，避免重建被參照的表時連帶刪掉子表；提交前檢查參照都完整，提交後再打開 |
| 時間欄位 | UTC，RFC 3339 字串 |

### 改存 PostgreSQL（P5）

資料表與欄位和 SQLite 相同（另外多一張 `store_state`），差別如下：

| 項目 | 規格 |
| --- | --- |
| 位置 | 指定資料庫的 `pgmote` 結構描述；結構描述已經存在但擁有者不是連線帳號時拒絕啟動 |
| 型別 | `INTEGER` 對應 `BIGINT`，`BLOB` 對應 `BYTEA`，`TEXT` 用 `C` 定序，自動遞增用識別欄位 |
| 結構版本 | 存在 `store_state.version`；版本比程式新時拒絕啟動 |
| 同時使用 | 只用一條連線，並佔住一個工作階段層級的諮詢鎖；鎖被佔用時拒絕啟動 |
| 稽核 | 同樣以觸發器擋下修改與刪除近 30 天的紀錄 |
| 編碼 | 資料庫編碼必須是 UTF8；文字裡的 NUL 字元換成 U+FFFD，因為 PostgreSQL 存不了 |
| 斷線 | 相關請求回 503 `store_unavailable`，不退回 SQLite；下一個請求自動重連，連續失敗時每 2 秒最多試一次；重連後要重新拿到鎖才繼續 |
| 斷線時的操作 | 變更狀態與匯出資料的請求一律先回 503，不會做了卻沒有稽核；登出、中斷查詢、關閉分頁與連線可以照做。做到一半才斷線時，整筆稽核印到程序日誌 |
| 換過別人 | 每次啟動把隨機代號寫進 `store_state.holder`；重連時代號不同，代表中間有別的 pgMote 用過，記憶體裡的登入狀態可能過期，維持 503 直到重新啟動 |
| 逾時 | 連線 5 秒，單一語句 15 秒 |
| 備份 | 升級前不另外備份，由資料庫的備份機制負責 |

仍留在資料目錄：檔案空間與備份檔、TLS 憑證、資料金鑰檔。

### roles

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵，自動遞增 |
| name | TEXT | 角色名稱，唯一（不分大小寫） |
| builtin | TEXT | 可空；內建角色的代號 `admin`、`developer`、`member`，自訂角色為空 |
| permissions | TEXT | 權限的 JSON 字串陣列；內建角色的權限由程式決定，不讀這一欄 |

### users

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵，自動遞增 |
| username | TEXT | 登入名稱，唯一（不分大小寫），建立後不能改 |
| display_name | TEXT | 顯示名稱 |
| role_id | INTEGER | 角色 |
| disabled | INTEGER | 1 表示停用 |
| must_change_password | INTEGER | 1 表示登入後要先改密碼 |
| password_hash | TEXT | 可空；argon2id 的 PHC 字串。空值代表等待首次設定：剛安裝，或以指令重設過 |
| kdf_salt | BLOB | 可空；KEK 衍生用的鹽，16 位元組 |
| wrapped_dek | BLOB | 可空；nonce 24 位元組接密文與驗證碼 48 位元組。空值代表還沒拿到 DEK |
| created_at | TEXT | 建立時間 |
| password_changed_at | TEXT | 最近一次變更密碼的時間 |
| last_login_at | TEXT | 可空；最近一次登入成功的時間 |
| source | TEXT | `local`、`oidc`、`ldap`、`proxy` |
| external_id | TEXT | 可空；外部來源的固定識別。和 `source` 合起來唯一 |

- 外部帳號沒有密碼、鹽與包裝過的 DEK；登入名稱和別人重複或叫 `admin` 時，後面加上來源名稱。
- `admin` 在建立資料檔時就有一筆，首次設定只是替它設密碼。舊版的管理員升級成 `admin`，密碼與 DEK 原樣沿用。

### user_mfa

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| user_id | INTEGER | 帳號；和 `method` 一起是主鍵，刪除帳號時一起刪除 |
| method | TEXT | `totp`、`email` |
| secret_enc | BLOB | 可空；驗證器密鑰或信箱地址，用 DEK 加密，關聯資料含帳號編號與方式 |
| last_step | INTEGER | 驗證器最後用掉的時間窗，同一組驗證碼不能用第二次 |
| created_at | TEXT | 啟用時間 |

### recovery_codes

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| user_id | INTEGER | 帳號；和 `code_hash` 一起是主鍵，刪除帳號時一起刪除 |
| code_hash | BLOB | 備用碼的 sha256；用過就刪除 |

### ai_settings

整台只有一列。

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵，固定為 1 |
| model | TEXT | 模型名稱 |
| key_enc | BLOB | 可空；AI 服務的金鑰，用 DEK 加密；DEK 換新時清空 |

### cloud_accounts

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵 |
| user_id | INTEGER | 擁有者；刪除帳號時一起刪除 |
| provider | TEXT | `aws`、`azure`、`gcp`、`starfleet` |
| name | TEXT | 顯示名稱，同一個擁有者不重複 |
| identity | TEXT | 驗證憑證時服務回報的身分，不是機密 |
| credentials_enc | BLOB | 憑證的 JSON，用 DEK 加密；DEK 換新時整列刪除 |
| created_at | TEXT | 建立時間 |

### connections

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵，自動遞增 |
| owner_user_id | INTEGER | 擁有者；刪除帳號時一起刪除或轉給別人 |
| name | TEXT | 顯示名稱，同一個擁有者內唯一 |
| host | TEXT | 主機名稱、IP，或以 `/` 開頭的 socket 目錄 |
| port | INTEGER | 埠號 |
| database | TEXT | 預設連入的資料庫 |
| username | TEXT | 使用者名稱 |
| password_mode | TEXT | `stored`、`prompt`、`passfile` |
| password_enc | BLOB | 可空；nonce 接密文，僅 `stored` 有值 |
| passfile_path | TEXT | 可空；僅 `passfile` 有值 |
| ssl_mode | TEXT | `disable`、`prefer`、`require`、`verify-ca`、`verify-full` |
| ssl_root_cert | TEXT | 可空；根憑證 PEM 內容 |
| ssl_client_cert | TEXT | 可空；用戶端憑證 PEM 內容 |
| ssl_client_key_enc | BLOB | 可空；用戶端私鑰 PEM 的密文 |
| service_file、service_name | TEXT | 可空；連線服務檔的絕對路徑與服務名稱，兩者同時有值或同時沒有 |
| connect_timeout | INTEGER | 可空；連線逾時秒數，1 到 300 |
| role | TEXT | 可空；連入後切換的角色 |
| params | TEXT | 可空；連入後設定的伺服器參數，JSON 字串陣列，每項 `名稱=值` |
| created_at | TEXT | 建立時間 |
| updated_at | TEXT | 最近修改時間 |

- 加密：XChaCha20-Poly1305，每次加密用新的 24 位元組亂數 nonce。
- 關聯資料：`pgmote:conn:<id>:password` 與 `pgmote:conn:<id>:client_key`，密文搬到別列就解不開。
- 新增流程：同一個交易內先寫入不含密文的列取得 id，再加密並更新。
- 不儲存的臨時連線不進這張表，只存在 link 的記憶體。
- 有服務名稱時，host、database、username 可以是空字串、port 可以是 0，代表由服務檔補上。

### audit_log

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| id | INTEGER | 主鍵，自動遞增且不重用 |
| occurred_at | TEXT | 發生時間 |
| event | TEXT | 事件碼，見下表 |
| outcome | TEXT | `ok` 或 `fail` |
| client_ip | TEXT | 用戶端位址 |
| username | TEXT | 可空；操作者的帳號名稱；登入時帳號不存在就不記，避免把誤填在帳號欄的密碼寫進紀錄；升級前的紀錄為空 |
| connection_name | TEXT | 可空；涉及的連線名稱 |
| target | TEXT | 可空；涉及的對象，內容依事件而定 |

| 事件碼 | 寫入時機 | `target` 內容 |
| --- | --- | --- |
| `auth.setup` | 設定管理員成功或失敗 | 無 |
| `auth.login` | 登入成功或失敗 | 無 |
| `auth.logout` | 登出 | 無 |
| `auth.locked` | 位址被鎖定 | 鎖定秒數 |
| `auth.password_changed` | 變更密碼成功或失敗 | 無 |
| `auth.reset` | 以指令重設管理員 | 無 |
| `auth.mfa` | 驗證碼錯誤，或用備用碼登入 | 方式 |
| `mfa.enabled`、`mfa.removed` | 啟用、移除自己的兩階段驗證；確認密碼時輸入錯誤也會記 | 方式 |
| `user.created`、`user.updated`、`user.password_reset`、`user.deleted` | 管理帳號 | 對象的帳號名稱；修改時附欄位名稱，刪除時附連線轉給誰 |
| `role.created`、`role.updated`、`role.deleted` | 管理角色 | 角色名稱 |
| `connection.created` | 新增連線設定 | 無 |
| `connection.updated` | 修改連線設定 | 被修改的欄位名稱，不含值 |
| `connection.deleted` | 刪除連線設定 | 無 |
| `link.opened` | 開啟 link 成功或失敗 | 失敗時為原因碼 |
| `sql.statement` | 執行結構變更或刪除類語句 | 開頭兩個關鍵字與資料庫名稱 |
| `wizard.applied` | 精靈執行語句成功或失敗 | 建立的使用者名稱與資料庫名稱 |
| `data.edited` | 儲存資料表變更成功或失敗 | 資料表名稱與新增、修改、刪除筆數 |
| `ddl.created` | 執行建立語句成功或失敗 | 物件種類與名稱 |
| `ddl.changed` | 執行物件操作語句成功或失敗 | 操作名稱、物件種類與名稱 |
| `data.imported` | 匯入資料成功或失敗 | 資料表名稱與寫入列數 |
| `data.exported` | 開始匯出資料 | 物件名稱與格式；存到檔案空間時附路徑 |
| `backup.created` | 備份完成或失敗 | 範圍、資料庫、檔名 |
| `backup.restored` | 還原完成或失敗 | 檔名與目標資料庫 |
| `backup.deleted` | 刪除備份檔 | 檔名 |
| `file.renamed` | 檔案空間裡改名或搬移 | 原路徑與新路徑 |
| `file.deleted` | 刪除檔案空間裡的檔案或資料夾 | 路徑 |
| `settings.changed` | 套用伺服器參數 | 參數名稱清單 |
| `session.cancelled` | 取消其他 session 的語句 | pid 與使用者 |
| `session.terminated` | 終止其他 session | pid 與使用者 |
| `ssh.profile_changed` | 儲存或刪除 SSH 設定 | 動作 |
| `ssh.host_trusted` | 確認主機金鑰 | 主機與指紋 |
| `ssh.host_mismatch` | 主機金鑰與記住的不同 | 主機與新指紋 |
| `ssh.file_applied` | 套用遠端設定檔 | 檔案種類與備份路徑 |
| `ssh.file_restored` | 套用失敗後還原 | 檔案種類 |
| `server.reloaded` | 重載設定 | 無 |
| `server.restore_point` | 建立還原點 | 還原點名稱 |
| `server.replay` | 暫停或恢復重播 | 動作 |
| `server.password_changed` | 變更連線角色密碼 | 角色名稱 |
| `hba.applied` | 套用規則檔成功或失敗 | 失敗階段；成功時為備份檔名 |

- 只可新增：更新一律被觸發器擋下；刪除只允許發生時間早於 30 天前的列。
- 保留期：設定值 `audit_retention_days`，預設 180、最小 30；清理由〈背景工作〉執行。
- 任何欄位都不寫入密碼、設定碼、SQL 全文、查詢結果。

### preferences

主鍵為 `(user_id, key)`。

| **欄位** | **型別** | **說明** |
| --- | --- | --- |
| user_id | INTEGER | 所屬帳號，刪除帳號時一起刪除 |
| key | TEXT | 只接受下表的鍵 |
| value | TEXT | 值 |

| 鍵 | 允許值 | 預設 |
| --- | --- | --- |
| `theme` | `system`、`light`、`dark` | `system` |
| `row_limit` | 100 到 100000 的整數 | 1000 |
| `language` | `system` 或有翻譯檔的語系代碼（`zh-TW`、`en`、`zh-CN`） | `system` |
| `tree/{連線編號}`、`tree/{連線編號}/{資料庫}` | 物件樹要顯示的資料庫或 schema，JSON 字串陣列（端點 187） | 沒有這一列，全部顯示 |

### query_history、snippets

- 查詢歷史與常用語句都有 `user_id`，只有本人看得到；歷史每個帳號保留最近 1000 筆，常用語句的快捷鍵在同一個帳號內唯一。

### 索引規劃

- `users`、`roles`：名稱唯一，不分大小寫
- `connections`：`UNIQUE (owner_user_id, name)`；`connection_groups`：`UNIQUE (user_id, name)`
- `connection_shares`：每筆恰好對到一個帳號或一個角色；連線、帳號、角色刪除時一起刪除
- `shared_credentials`：每人每條共用連線一筆，密碼用 DEK 加密並綁定連線與帳號
- `query_history`：`INDEX (user_id, id)`
- `snippets`：`UNIQUE (user_id, shortcut)`
- `audit_log`：`INDEX (occurred_at)`、`INDEX (event, id)`

### 設計決策

- **軟刪除**：不用。連線設定刪除即實體刪除，稽核紀錄另留一筆。
- **資料保留策略**：只有稽核紀錄有保留期，其餘資料保留到使用者刪除。

## 🔌 API 端點

### 共通規則

| 項目 | 規格 |
| --- | --- |
| 前綴 | `/api` |
| 請求內容 | JSON，`Content-Type: application/json` |
| 成功回應 | 單一物件直接回傳；清單包在 `items` |
| 錯誤回應 | 所有非 2xx 共用下方形狀；`fields` 只在 422 出現 |
| 時間 | UTC，RFC 3339 |
| 識別碼 | 連線設定為整數；link 與 tab 為 16 位元組亂數的 base64url 字串 |
| 擁有權 | link 與 tab 屬於建立它的登入狀態，其他登入狀態存取一律回 404；連線設定、偏好、歷史、常用語句屬於帳號，別人的也回 404 |
| 密碼類欄位 | 任何回應都不含密碼、私鑰、密文 |

錯誤回應：

```json
{ "code": "unauthenticated", "message": "請先登入" }
```

驗證失敗（422）：

```json
{
  "code": "validation_failed",
  "message": "欄位內容不正確",
  "fields": [ { "field": "port", "message": "埠號必須在 1 到 65535 之間" } ]
}
```

共用錯誤碼：

| 狀態碼 | `code` | 時機 |
| --- | --- | --- |
| 401 | `unauthenticated` | 沒有有效的登入狀態 |
| 403 | `host_not_allowed` | 主機名稱不在允許清單 |
| 403 | `origin_rejected` | 來源檢查未通過 |
| 403 | `https_required` | 經過反向代理，但瀏覽器到代理沒有加密 |
| 403 | `permission_denied` | 角色沒有這個功能的權限 |
| 403 | `password_change_required` | 要先變更密碼；只能改密碼、登出、查登入階段 |
| 403 | `mfa_setup_required` | 要先設定兩階段驗證；只能設定、改密碼、登出、查登入階段 |
| 404 | `not_found` | 路徑或資源不存在 |
| 409 | `conflict` | 名稱重複等狀態衝突 |
| 413 | `body_too_large` | 請求內容超過上限 |
| 415 | `unsupported_media_type` | 內容類型不是 JSON |
| 422 | `validation_failed` | 欄位驗證失敗 |
| 423 | `vault_locked` | 需要 DEK 但記憶體中沒有 |
| 503 | `store_unavailable` | 改存 PostgreSQL 時連不到那個資料庫；原因只寫在伺服器的輸出 |
| 429 | `locked` | 登入被鎖定 |
| 429 | `limit_reached` | link 或 tab 數量達上限 |
| 502 | `pg_connect_failed` | 連不上 PostgreSQL，附診斷結果 |
| 502 | `pg_error` | PostgreSQL 回報錯誤，附 SQLSTATE 與訊息 |
| 500 | `internal` | 未預期的錯誤；訊息固定，細節只寫日誌 |

### 端點清單

| # | **HTTP 方法** | **Endpoint** | **功能** | **驗收條件** |
| --- | --- | --- | --- | --- |
| 1 | GET | `/api/health` | 健康檢查（既有） | 1.1 |
| 2 | GET | `/api/auth/state` | 查詢登入階段 | 2.1 |
| 3 | POST | `/api/auth/setup` | 首次設定管理員 | 2.2–2.4 |
| 4 | POST | `/api/auth/login` | 登入 | 2.5–2.8 |
| 5 | POST | `/api/auth/logout` | 登出 | 2.9 |
| 6 | POST | `/api/auth/password` | 變更密碼 | 2.10 |
| 7 | GET | `/api/connections` | 列出連線設定 | 4.1 |
| 8 | POST | `/api/connections` | 新增連線設定 | 4.1–4.3 |
| 9 | PUT | `/api/connections/{id}` | 修改連線設定 | 4.4 |
| 10 | DELETE | `/api/connections/{id}` | 刪除連線設定 | 4.5 |
| 11 | POST | `/api/connections/test` | 測試連線與診斷 | 5.1–5.6 |
| 12 | POST | `/api/links` | 開啟 link | 4.6–4.8 |
| 13 | GET | `/api/links` | 列出已開啟的 link | 4.6 |
| 14 | DELETE | `/api/links/{lid}` | 關閉 link | 4.9 |
| 15 | GET | `/api/links/{lid}/databases` | 列出資料庫 | 6.1 |
| 16 | GET | `/api/links/{lid}/roles` | 列出角色 | 6.1 |
| 17 | GET | `/api/links/{lid}/db/{db}/schemas` | 列出 schema | 6.1 |
| 18 | GET | `/api/links/{lid}/db/{db}/schemas/{oid}/objects` | 列出 schema 內的物件 | 6.1 |
| 19 | GET | `/api/links/{lid}/db/{db}/tables/{oid}/indexes` | 列出資料表的索引 | 6.1 |
| 20 | GET | `/api/links/{lid}/db/{db}/objects/{kind}/{oid}/definition` | 取得 SQL 定義 | 6.2 |
| 21 | GET | `/api/links/{lid}/db/{db}/objects/{kind}/{oid}/dependencies` | 取得相依關係 | 6.3 |
| 22 | GET | `/api/links/{lid}/db/{db}/search` | 搜尋物件 | 6.4–6.5 |
| 23 | POST | `/api/links/{lid}/tabs` | 開啟 tab | 7.1 |
| 24 | DELETE | `/api/tabs/{tid}` | 關閉 tab | 7.2 |
| 25 | POST | `/api/tabs/{tid}/execute` | 執行 SQL | 7.3–7.8 |
| 26 | POST | `/api/tabs/{tid}/cancel` | 取消執行中的語句 | 7.9 |
| 27 | POST | `/api/tabs/{tid}/tx` | 提交或復原交易 | 7.10 |
| 28 | PUT | `/api/tabs/{tid}/autocommit` | 切換自動提交 | 7.11 |
| 29 | GET | `/api/links/{lid}/hba` | 存取規則唯讀檢視 | 8.1–8.3 |
| 30 | POST | `/api/links/{lid}/wizard/preview` | 精靈預覽 | 9.1–9.3 |
| 31 | POST | `/api/links/{lid}/wizard/apply` | 精靈執行語句 | 9.4–9.5 |
| 32 | GET | `/api/audit` | 查詢稽核紀錄 | 10.1–10.3 |
| 33 | GET | `/api/preferences` | 讀取偏好設定 | 11.1 |
| 34 | PUT | `/api/preferences` | 更新偏好設定 | 11.1 |
| 35 | GET | `/api/tabs` | 列出自己的 tab | 7.17 |
| 36 | GET | `/api/links/{lid}/hba/file` | 讀取規則檔（P1） | 13.1–13.2 |
| 37 | POST | `/api/links/{lid}/hba/preview` | 預覽規則檔變更（P1） | 13.3 |
| 38 | POST | `/api/links/{lid}/hba/apply` | 套用規則檔（P1） | 13.4–13.7 |
| 39 | POST | `/api/links/{lid}/hba/insert` | 插入規則行（P1） | 13.8 |
| 40 | POST | `/api/links/{lid}/db/{db}/tables/{oid}/rows` | 瀏覽資料表資料（P1） | 14.1–14.3 |
| 41 | POST | `/api/links/{lid}/db/{db}/tables/{oid}/edits` | 儲存資料表變更（P1） | 14.4–14.7 |
| 42 | POST | `/api/links/{lid}/db/{db}/editable` | 判斷查詢結果可否編輯（P1） | 14.8 |
| 43 | POST | `/api/links/{lid}/db/{db}/create/preview` | 預覽建立語句（P1） | 15.1–15.4 |
| 44 | POST | `/api/links/{lid}/db/{db}/create/apply` | 執行建立語句（P1） | 15.5–15.6 |
| 45 | GET | `/api/links/{lid}/db/{db}/completion` | 補全清單（P2） | 16.1 |
| 46 | POST | `/api/tabs/{tid}/explain` | 執行計畫（P2） | 16.2–16.3 |
| 47 | GET、DELETE | `/api/history` | 查詢歷史（P2） | 16.4–16.5 |
| 48 | GET、POST、PUT、DELETE | `/api/snippets`、`/api/snippets/{id}` | 常用語句（P2） | 16.6 |
| 49 | GET | `/api/links/{lid}/db/{db}/list?kind=&parent=` | 列出結構類物件（P2） | 17.1–17.3 |
| 50 | POST | `/api/links/{lid}/db/{db}/ddl/preview` | 預覽物件操作語句（P2） | 17.4–17.9 |
| 51 | POST | `/api/links/{lid}/db/{db}/ddl/apply` | 執行物件操作語句（P2） | 17.10–17.12 |
| 52 | GET | `/api/links/{lid}/db/{db}/tables/{oid}/export` | 匯出資料表（P2） | 23.1–23.3 |
| 53 | POST | `/api/links/{lid}/db/{db}/tables/{oid}/import` | 匯入資料表（P2） | 23.4–23.8 |
| 54 | POST | `/api/links/{lid}/db/{db}/ddl/job` | 以背景程序執行維護操作（P3） | 25.1–25.3 |
| 55 | GET | `/api/jobs` | 列出背景程序（P3） | 25.1 |
| 56 | GET | `/api/jobs/{id}` | 背景程序詳情與輸出（P3） | 25.2 |
| 57 | POST | `/api/jobs/{id}/cancel` | 終止背景程序（P3） | 25.4 |
| 58 | DELETE | `/api/jobs/{id}` | 清除已結束的背景程序（P3） | 25.6 |
| 59 | GET | `/api/tools` | 偵測備份還原工具（P3） | 26.1 |
| 60 | POST | `/api/links/{lid}/backup` | 以背景程序備份（P3） | 26.2–26.5 |
| 61 | GET | `/api/backups` | 列出備份檔（P3） | 26.2 |
| 62 | GET | `/api/backups/{name}` | 下載備份檔（P3） | 26.6 |
| 63 | DELETE | `/api/backups/{name}` | 刪除備份檔（P3） | 26.9 |
| 64 | POST | `/api/backups?name=` | 上傳備份檔（P3） | 26.7 |
| 65 | POST | `/api/links/{lid}/restore` | 以背景程序還原（P3） | 26.7–26.8 |
| 66 | GET | `/api/links/{lid}/settings` | 列出伺服器參數（P3） | 27.1 |
| 67 | POST | `/api/links/{lid}/settings/preview` | 預覽參數變更（P3） | 27.2–27.4 |
| 68 | POST | `/api/links/{lid}/settings/apply` | 套用參數變更（P3） | 27.2–27.6 |
| 69 | GET | `/api/links/{lid}/monitor/stats?sizes=` | 監控統計快照（P3）；`sizes=false` 不算大小 | 28.1–28.2、28.8 |
| 70 | GET | `/api/links/{lid}/monitor/activity` | Session、鎖定、預備交易（P3） | 28.3–28.4 |
| 71 | POST | `/api/links/{lid}/monitor/sessions/{pid}/{action}` | 取消或終止 session（P3） | 28.5–28.6 |
| 72 | GET | `/api/links/{lid}/monitor/log` | 伺服器日誌（P3） | 28.7 |
| 73 | GET | `/api/links/{lid}/server/status` | 伺服器狀態（P3） | 29.1 |
| 74 | POST | `/api/links/{lid}/server/reload` | 重載設定（P3） | 29.2 |
| 75 | POST | `/api/links/{lid}/server/restore-point` | 建立還原點（P3） | 29.3–29.4 |
| 76 | POST | `/api/links/{lid}/server/replay` | 暫停或恢復重播（P3） | 29.5 |
| 77 | POST | `/api/links/{lid}/server/password` | 變更連線角色的密碼（P3） | 29.6–29.7 |
| 78 | GET | `/api/links/{lid}/db/{db}/erd?schema={oid}` | 讀取 schema 的關聯圖資料（P4） | 30.1–30.2 |
| 79 | POST | `/api/links/{lid}/db/{db}/erd/sql` | 由設計產生建立語句（P4） | 30.3–30.5 |
| 80 | POST | `/api/links/{lid}/db/{db}/erd/apply` | 執行設計的建立語句（P4） | 30.6 |
| 81 | GET | `/api/connections/{id}/ssh` | 讀取連線的 SSH 設定（不含密鑰）（P3） | 31.1 |
| 82 | PUT | `/api/connections/{id}/ssh` | 儲存 SSH 設定（P3） | 31.1、31.9 |
| 83 | DELETE | `/api/connections/{id}/ssh` | 刪除 SSH 設定（P3） | 31.1 |
| 84 | POST | `/api/connections/{id}/ssh/probe` | 連到主機並回報主機金鑰指紋（P3） | 31.2 |
| 85 | POST | `/api/connections/{id}/ssh/trust` | 確認並記住主機金鑰指紋（P3） | 31.2–31.4 |
| 86 | GET | `/api/links/{lid}/remote/{file}` | 透過 SSH 讀遠端設定檔（P3） | 31.5、31.8 |
| 87 | POST | `/api/links/{lid}/remote/{file}/preview` | 預覽遠端設定檔的差異（P3） | 31.6 |
| 88 | POST | `/api/links/{lid}/remote/{file}/apply` | 套用遠端設定檔（P3） | 31.6–31.7 |
| 89 | POST | `/api/compare` | 比對兩個 schema 並產生同步腳本（P4） | 32.1–32.9 |
| 90 | GET | `/api/terminals` | 終端機是否啟用、psql 位置、開著的終端機（P4） | 33.1、33.9 |
| 91 | POST | `/api/links/{lid}/terminals` | 開一個 psql 終端機（P4） | 33.2、33.10 |
| 92 | GET | `/api/terminals/{id}/output?after={n}` | 讀取終端機輸出，沒有新輸出時等待（P4） | 33.2–33.8 |
| 93 | POST | `/api/terminals/{id}/input` | 送一行輸入或中斷目前的查詢（P4） | 33.3–33.7 |
| 94 | DELETE | `/api/terminals/{id}` | 關閉終端機（P4） | 33.8 |
| 95 | GET | `/api/links/{lid}/db/{db}/debugger/status?oid={oid}` | 除錯器能不能用：擴充套件、預載、權限；帶 oid 時附函式的參數（P4） | 34.1 |
| 96 | POST | `/api/links/{lid}/db/{db}/debug` | 開始除錯一個 PL/pgSQL 函式或程序（P4） | 34.1、34.2、34.7、34.8、34.10 |
| 97 | GET | `/api/debug/{id}?after={version}` | 讀取除錯狀態，沒有變化時等待（P4） | 34.2–34.8 |
| 98 | POST | `/api/debug/{id}/command` | 逐步、繼續、中斷點、改變數值、切換堆疊層（P4） | 34.3–34.6 |
| 99 | DELETE | `/api/debug/{id}` | 結束除錯（P4） | 34.9 |
| 174 | GET | `/api/debug` | 這個登入狀態的除錯階段，重新整理後接回分頁（P4） | 34.11 |
| 175 | GET | `/api/links/{lid}/db/{db}/overview` | 資料庫總覽：大小、物件數量、各表大小、需要留意（P4） | 48.4–48.7 |
| 176 | GET | `/api/links/{lid}/db/{db}/counts?schema={oid}` | 各種物件的數量，不帶 schema 時算整個資料庫（P4） | 48.3 |
| 177 | GET | `/api/links/{lid}/db/{db}/tables/{oid}/profile` | 資料表結構頁：欄位、索引、外鍵、大小（P4） | 48.8 |
| 178 | GET | `/api/links/{lid}/db/{db}/objects/{kind}/{oid}/stats` | 物件統計（P2） | 49.6 |
| 179 | GET | `/api/links/{lid}/monitor/replication` | 複寫狀態：備援節點、複寫槽、接收端、訂閱（P3） | 49.15、49.16 |
| 180 | GET | `/api/links/{lid}/db/{db}/objects/{kind}/{oid}/script?action={action}` | 依物件產生查詢、新增、更新、刪除、執行的語句樣板（P1、P2） | 49.7 |
| 181 | POST | `/api/links/{lid}/db/{db}/tables/{oid}/count` | 計算實際列數（P1） | 49.8 |
| 182 | GET | `/api/tabs/{id}/notifications?after={seq}&wait={bool}` | 讀取這個分頁收到的 NOTIFY 通知，沒有新通知時等待（P2） | 49.18 |
| 183 | POST | `/api/links/{lid}/db/{db}/query-exports` | 檢查查詢並準備匯出，回傳一次性的下載編號（P2） | 49.26 |
| 184 | GET | `/api/query-exports/{id}` | 下載整份查詢結果（P2） | 49.26 |
| 100 | GET | `/api/ai/settings` | AI 有沒有開、有沒有金鑰、用哪個模型（P4） | 36.1、36.2 |
| 101 | PUT | `/api/ai/settings` | 設定金鑰與模型（P4） | 36.2 |
| 102 | POST | `/api/links/{lid}/db/{db}/ai/sql` | 用一句話產生 SQL（P4） | 36.3、36.7 |
| 103 | POST | `/api/links/{lid}/db/{db}/ai/run` | 在唯讀交易中試跑一個查詢（P4） | 36.4、36.5 |
| 104 | POST | `/api/links/{lid}/db/{db}/ai/explain` | 執行計畫的改善建議（P4） | 36.6、36.7 |
| 105 | POST | `/api/links/{lid}/db/{db}/ai/report` | 安全或效能報告（P4） | 36.6、36.7 |
| 106 | GET | `/api/users` | 帳號清單（P5） | 37.2 |
| 107 | POST | `/api/users` | 新增帳號（P5） | 37.2、37.11 |
| 108 | PUT | `/api/users/{id}` | 修改顯示名稱、角色、停用（P5） | 37.6、37.7 |
| 109 | POST | `/api/users/{id}/password` | 重設別人的密碼（P5） | 37.2 |
| 110 | DELETE | `/api/users/{id}` | 刪除帳號，連線轉給別人或一起刪（P5） | 37.8 |
| 114 | GET | `/api/me/mfa` | 自己的兩階段驗證狀態（P5） | 38.1 |
| 115 | POST | `/api/me/mfa/totp` | 開始設定驗證器，回傳密鑰（P5） | 38.1 |
| 116 | POST | `/api/me/mfa/totp/verify` | 用驗證碼確認並啟用（P5） | 38.1 |
| 117 | POST | `/api/me/mfa/email` | 開始設定信箱，寄出驗證碼（P5） | 38.5 |
| 118 | POST | `/api/me/mfa/email/verify` | 用信裡的驗證碼確認並啟用（P5） | 38.5 |
| 119 | DELETE | `/api/me/mfa/totp`、`/api/me/mfa/email` | 移除一種方式（P5） | 38.10 |
| 120 | POST | `/api/auth/mfa/send` | 登入的第二步：把驗證碼寄到信箱（P5） | 38.5 |
| 121 | POST | `/api/auth/mfa` | 登入的第二步：送出驗證碼（P5） | 38.1–38.6 |
| 122 | GET | `/api/auth/providers` | 登入頁要顯示的登入方式（P5） | 39.1 |
| 123 | GET | `/api/auth/oidc/start` | 轉到身分提供者（P5） | 39.3 |
| 124 | GET | `/api/auth/oidc/callback?code=&state=` | 身分提供者轉回來，驗證後登入（P5） | 39.3、39.4 |
| 125 | POST | `/api/auth/ldap` | 用 LDAP 帳號密碼登入（P5） | 39.5、39.6、39.9 |
| 126 | GET | `/api/auth/proxy` | 用反向代理帶來的帳號登入（P5） | 39.7 |
| 127 | POST | `/api/auth/test` | 查一個 LDAP 帳號會對應到什麼（P5） | 39.12 |
| 111 | GET | `/api/roles` | 角色與權限清單（P5） | 37.5 |
| 112 | POST、PUT | `/api/roles`、`/api/roles/{id}` | 新增、修改自訂角色（P5） | 37.5、37.6 |
| 113 | DELETE | `/api/roles/{id}` | 刪除自訂角色（P5） | 37.5 |
| 128 | GET、POST | `/api/groups` | 連線分組清單、新增（P5） | 40.1 |
| 129 | PUT、DELETE | `/api/groups/{id}` | 分組改名、刪除（P5） | 40.1 |
| 130 | PUT | `/api/connections/{id}/meta` | 換分組、標籤、顏色（P5） | 40.1、40.2 |
| 131 | GET、PUT | `/api/connections/{id}/shares` | 讀取與設定共用對象（P5） | 40.4、40.10 |
| 132 | PUT | `/api/connections/{id}/my-credentials` | 被共用的人記住自己的資料庫帳密（P5） | 40.4 |
| 133 | GET、POST | `/api/connections/export`、`/api/connections/import` | 連線清單匯出、匯入（P5） | 40.6、40.7 |
| 134 | POST | `/api/batch` | 對多條連線測試或執行同一個唯讀查詢（P5） | 40.8、40.9 |
| 135 | GET | `/api/links/{lid}/db/{db}/scheduler` | 這個資料庫裝了哪些排程器（P5） | 41.1 |
| 136 | GET | `/api/links/{lid}/db/{db}/agent/jobs` | pgAgent 工作清單（P5） | 41.2 |
| 137 | GET | `/api/links/{lid}/db/{db}/agent/jobs/{id}` | 一個工作的步驟、排程、例外（P5） | 41.6 |
| 138 | POST | `/api/links/{lid}/db/{db}/agent/jobs` | 建立工作（P5） | 41.2、41.7 |
| 139 | PUT | `/api/links/{lid}/db/{db}/agent/jobs/{id}` | 修改工作（P5） | 41.5 |
| 140 | DELETE | `/api/links/{lid}/db/{db}/agent/jobs/{id}` | 刪除工作與它的紀錄（P5） | 41.5 |
| 141 | POST | `/api/links/{lid}/db/{db}/agent/jobs/{id}/run` | 請 pgAgent 下一輪就執行（P5） | 41.3 |
| 142 | GET | `/api/links/{lid}/db/{db}/agent/jobs/{id}/runs?limit=` | 執行紀錄與各步驟輸出（P5） | 41.4 |
| 143 | GET | `/api/links/{lid}/db/{db}/timetable/chains`、`…/{id}/runs?limit=` | pg_timetable 的工作與執行紀錄（P5） | 41.8 |
| 144 | POST、DELETE | `/api/links/{lid}/db/{db}/timetable/chains`、`…/{id}`、`…/{id}/{action}` | 建立、刪除、停用、啟用、立即執行（P5） | 41.8 |
| 145 | GET、POST | `/api/cloud/accounts` | 自己的雲端帳戶清單、新增（P5） | 42.1、42.2 |
| 146 | DELETE | `/api/cloud/accounts/{id}` | 刪除雲端帳戶，不動雲端上的東西（P5） | 42.1 |
| 147 | GET | `/api/cloud/my-ip` | pgMote 主機對外的 IP（P5） | 42.6 |
| 148 | GET | `/api/cloud/accounts/{id}/instances?region=` | 帳戶裡的 PostgreSQL 執行個體（P5） | 42.3 |
| 149 | POST | `/api/cloud/accounts/{id}/import` | 把執行個體匯入成連線（P5） | 42.3 |
| 150 | GET | `/api/cloud/accounts/{id}/options?region=&version=` | 部署時可以選的地區、版本、規格（P5） | 42.4 |
| 151 | POST | `/api/cloud/accounts/{id}/deploy` | 以背景程序建立執行個體（P5） | 42.4、42.5 |
| 152 | POST | `/api/cloud/accounts/{id}/allow-ip` | 允許一段位址連入執行個體（P5） | 42.6 |
| 153 | GET | `/api/files?path=` | 列出檔案空間的一個資料夾與用量（P5） | 43.1、43.3 |
| 154 | GET | `/api/files/download?path=` | 下載檔案（P5） | 43.1 |
| 155 | POST | `/api/files/upload?path=&name=` | 上傳檔案（P5） | 43.1、43.4 |
| 156 | POST | `/api/files/mkdir` | 建資料夾（P5） | 43.1 |
| 157 | POST | `/api/files/rename` | 改名或搬移（P5） | 43.1 |
| 158 | DELETE | `/api/files?path=` | 刪除檔案或資料夾（P5） | 43.1 |
| 159 | POST | `/api/links/{lid}/edb/statement` | 產生 EDB 物件與排程器的語句，不執行（P6） | 45.4、46.3 |
| 160 | GET | `/api/links/{lid}/db/{db}/packages/{oid}/members` | Package 的函式、程序與變數（P6） | 45.3 |
| 164 | GET | `/api/links/{lid}/db/{db}/dbms-scheduler/status` | EDB 排程器裝好了沒有（P6） | 46.1 |
| 165 | GET | `/api/links/{lid}/db/{db}/dbms-scheduler` | 程式、排程、工作清單（P6） | 46.2 |
| 169 | GET | `/api/links/{lid}/db/{db}/dbms-scheduler/runs?job=&limit=` | 一個工作的執行紀錄（P6） | 46.4 |
| 170 | GET | `/api/links/{lid}/pgd/status` | 這個節點有沒有 PGD（P6） | 47.1 |
| 171 | GET | `/api/links/{lid}/pgd/groups` | 節點群組（P6） | 47.2 |
| 172 | GET | `/api/links/{lid}/pgd/nodes` | 節點與狀態（P6） | 47.2 |
| 173 | GET | `/api/links/{lid}/pgd/replication` | 複寫延遲與 Raft 狀態（P6） | 47.2、47.3 |
| 185 | POST | `/api/links/{lid}/db/{db}/tables/{oid}/export` | 匯出資料表到檔案空間（P5） | 43.10 |
| 186 | PUT | `/api/connections/{id}/owner` | 把共用的連線交給另一個帳號（P5） | 40.13–40.15 |
| 187 | PUT | `/api/links/{lid}/shown` | 物件樹只顯示指定的資料庫或 schema（P1） | 49.30、49.31 |

路徑中的 `{db}` 是資料庫名稱，需做 URL 編碼。`{kind}` 為 `database`、`schema`、`table`、`view`、`index`、`function`、`role` 之一；P2 起另有 `sequence`、`type`、`domain`、`extension`、`matview`、`constraint`、`rule`、`tablespace`、`collation`、`cast`、`statistics`、`trigger`、`event_trigger`、`language`、`policy`、`publication`、`subscription`、`fdw`、`foreign_server`、`foreign_table`、`user_mapping`、`ts_config`、`ts_dictionary`、`ts_parser`、`ts_template`、`aggregate`、`operator`；連到 EPAS 時另有 `package`、`synonym`、`compound_trigger`、`resource_group`。

### 詳細設計

#### 1 健康檢查

```
GET /api/health
```

**Response (200)**：

```json
{ "status": "ok", "version": "0.0.1" }
```

**狀態碼**：`200`

#### 2 查詢登入階段

```
GET /api/auth/state
```

**Response (200)**：`state` 為 `setup_required`、`login_required`、`mfa_required`、`authenticated` 之一；登入後附上 `user`，其他階段為 `null`。`mfa_required` 另附 `methods`，內容為 `totp`、`recovery`；備用碼用完時只有 `totp`。

```json
{ "state": "authenticated",
  "user": { "id": 2, "username": "dev", "display_name": "開發", "role_name": "開發者",
            "permissions": ["connections.manage", "backup", "terminal", "debugger"], "must_change_password": false, "mfa_setup_required": false } }
```

**狀態碼**：`200`

#### 3 首次設定管理員

```
POST /api/auth/setup
```

**Request**：

```json
{ "setup_code": "K7QW2M9XZP4T6RJ8N3VB5HYD1CFA0GEL", "password": "correct horse battery staple" }
```

**Response (201)**：同時設定登入 cookie。

```json
{ "state": "authenticated" }
```

**Response (429)**：

```json
{ "code": "locked", "message": "嘗試次數過多，請稍後再試", "retry_after_secs": 300 }
```

**狀態碼**：`201`／`401 invalid_setup_code`／`409 conflict`（已有管理員）／`422`／`429 locked`

#### 4 登入

```
POST /api/auth/login
```

**Request**：

```json
{ "username": "admin", "password": "correct horse battery staple" }
```

**Response (200)**：同時設定登入 cookie；內容同端點 2。有啟用兩階段驗證時改設待驗證 cookie，`state` 為 `mfa_required`。帳號不存在、停用、密碼錯誤都回同一個 401。

**狀態碼**：`200`／`401 invalid_credentials`／`409 conflict`（尚無管理員）／`429 locked`（形狀同端點 3）

#### 5 登出

```
POST /api/auth/logout
```

**Request**：

```json
{}
```

**Response (200)**：同時清除登入 cookie。

```json
{ "state": "login_required" }
```

**狀態碼**：`200`／`401`

#### 6 變更密碼

```
POST /api/auth/password
```

**Request**：

```json
{ "current_password": "correct horse battery staple", "new_password": "another long passphrase 2026" }
```

**Response (200)**：全部登入狀態已作廢，同時清除 cookie。

```json
{ "state": "login_required" }
```

**狀態碼**：`200`／`401 invalid_credentials`（目前密碼錯誤，計入失敗節流）／`422`／`429 locked`

#### 7 列出連線設定

```
GET /api/connections
```

**Response (200)**：

```json
{
  "items": [
    {
      "id": 3,
      "name": "本機開發",
      "host": "localhost",
      "port": 5432,
      "database": "postgres",
      "username": "postgres",
      "password_mode": "stored",
      "passfile_path": null,
      "ssl_mode": "prefer",
      "has_root_cert": false,
      "has_client_cert": false,
      "ssl_root_cert": null,
      "ssl_client_cert": null,
      "created_at": "2026-12-09T08:00:00Z",
      "updated_at": "2026-12-09T08:00:00Z"
    }
  ]
}
```

**狀態碼**：`200`／`401`

#### 8 新增連線設定

```
POST /api/connections
```

**Request**（儲存密碼）：

```json
{
  "name": "正式機",
  "host": "db.example.com",
  "port": 5432,
  "database": "app",
  "username": "app_admin",
  "password_mode": "stored",
  "password": "s3cret-value",
  "passfile_path": null,
  "ssl_mode": "verify-full",
  "ssl_root_cert": "-----BEGIN CERTIFICATE-----\nMIIB...\n-----END CERTIFICATE-----\n",
  "ssl_client_cert": null,
  "ssl_client_key": null
}
```

**Request**（密碼檔）：

```json
{
  "name": "測試機",
  "host": "10.0.0.5",
  "port": 5432,
  "database": "postgres",
  "username": "postgres",
  "password_mode": "passfile",
  "password": null,
  "passfile_path": "/home/pgmote/.pgpass",
  "ssl_mode": "require",
  "ssl_root_cert": null,
  "ssl_client_cert": null,
  "ssl_client_key": null
}
```

**Response (201)**：形狀同端點 7 的單一項目。

```json
{
  "id": 4,
  "name": "正式機",
  "host": "db.example.com",
  "port": 5432,
  "database": "app",
  "username": "app_admin",
  "password_mode": "stored",
  "passfile_path": null,
  "ssl_mode": "verify-full",
  "has_root_cert": true,
  "has_client_cert": false,
  "created_at": "2026-12-09T08:10:00Z",
  "updated_at": "2026-12-09T08:10:00Z"
}
```

**狀態碼**：`201`／`401`／`409 conflict`（名稱重複）／`422`

#### 9 修改連線設定

```
PUT /api/connections/{id}
```

**Request**：欄位同端點 8。`password` 與 `ssl_client_key` 傳 `null` 表示沿用原值；改變 `password_mode` 時清除不再適用的密文。

```json
{
  "name": "正式機",
  "host": "db.example.com",
  "port": 6432,
  "database": "app",
  "username": "app_admin",
  "password_mode": "stored",
  "password": null,
  "passfile_path": null,
  "ssl_mode": "verify-full",
  "ssl_root_cert": "-----BEGIN CERTIFICATE-----\nMIIB...\n-----END CERTIFICATE-----\n",
  "ssl_client_cert": null,
  "ssl_client_key": null
}
```

**Response (200)**：形狀同端點 8 的回應，`port` 為 `6432`、`updated_at` 為修改時間。

```json
{
  "id": 4,
  "name": "正式機",
  "host": "db.example.com",
  "port": 6432,
  "database": "app",
  "username": "app_admin",
  "password_mode": "stored",
  "passfile_path": null,
  "ssl_mode": "verify-full",
  "has_root_cert": true,
  "has_client_cert": false,
  "created_at": "2026-12-09T08:10:00Z",
  "updated_at": "2026-12-09T09:00:00Z"
}
```

已開啟的 link 不受修改影響，下次開啟才用新設定。

**狀態碼**：`200`／`401`／`404`／`409 conflict`／`422`

#### 10 刪除連線設定

```
DELETE /api/connections/{id}
```

**Response (200)**：同時關閉由它開啟的 link 與其 tab。

```json
{ "id": 4 }
```

**狀態碼**：`200`／`401`／`404`

#### 11 測試連線與診斷

```
POST /api/connections/test
```

**Request**（測試已存的連線設定；`password` 只在 `prompt` 模式需要）：

```json
{ "connection_id": 4, "password": null, "params": null }
```

**Request**（測試尚未儲存的內容；`params` 欄位同端點 8 去掉 `name`）：

```json
{
  "connection_id": null,
  "password": null,
  "params": {
    "host": "db.example.com",
    "port": 5432,
    "database": "app",
    "username": "alice",
    "password_mode": "prompt",
    "password": "s3cret-value",
    "passfile_path": null,
    "ssl_mode": "require",
    "ssl_root_cert": null,
    "ssl_client_cert": null,
    "ssl_client_key": null
  }
}
```

**Response (200)**（連線成功）：

```json
{ "ok": true, "server_version": "17.2", "tls": true, "diagnosis": null }
```

**Response (200)**（連線失敗；`suggested_rule` 只在原因碼為 `hba_no_entry` 且訊息可解析時有值）：

```json
{
  "ok": false,
  "server_version": null,
  "tls": null,
  "diagnosis": {
    "stage": "hba",
    "cause": "hba_no_entry",
    "message": "伺服器的存取規則沒有允許這個來源",
    "server_message": "no pg_hba.conf entry for host \"203.0.113.7\", user \"alice\", database \"app\", SSL encryption",
    "steps": [
      "在伺服器的存取規則檔加入下方規則",
      "執行 SELECT pg_reload_conf(); 重新載入設定"
    ],
    "suggested_rule": "hostssl  app  alice  203.0.113.7/32  scram-sha-256"
  }
}
```

**狀態碼**：`200`／`401`／`404`（`connection_id` 不存在）／`422`／`423 vault_locked`

#### 12 開啟 link

```
POST /api/links
```

**Request**（由連線設定開啟）：

```json
{ "connection_id": 4, "password": null, "temporary": null }
```

**Request**（臨時連線；`temporary` 欄位同端點 8，`password_mode` 固定為 `prompt`）：

```json
{
  "connection_id": null,
  "password": null,
  "temporary": {
    "name": "臨時：db2",
    "host": "db2.example.com",
    "port": 5432,
    "database": "postgres",
    "username": "postgres",
    "password_mode": "prompt",
    "password": "s3cret-value",
    "passfile_path": null,
    "ssl_mode": "verify-full",
    "ssl_root_cert": null,
    "ssl_client_cert": null,
    "ssl_client_key": null
  }
}
```

**Response (201)**：

```json
{
  "id": "Zq3v8Jm1Tn0aB5cD7eF9gA",
  "connection_id": 4,
  "name": "正式機",
  "host": "db.example.com",
  "port": 5432,
  "database": "app",
  "username": "app_admin",
  "server_version": "17.2",
  "tls": true,
  "ssl_downgraded": false,
  "opened_at": "2026-12-09T08:20:00Z"
}
```

**Response (502)**：`diagnosis` 形狀同端點 11。

```json
{
  "code": "pg_connect_failed",
  "message": "連不上資料庫",
  "diagnosis": {
    "stage": "tcp",
    "cause": "tcp_timeout",
    "message": "連線逾時，埠號可能被防火牆阻擋",
    "server_message": null,
    "steps": [ "確認主機防火牆或雲端安全群組已開放 5432 埠" ],
    "suggested_rule": null
  }
}
```

- `ssl_downgraded`：`ssl_mode` 低於 `verify-full` 且主機不是本機位址或 socket 目錄時為 `true`，前端據此顯示降級警告。
- 每個登入狀態最多 10 個 link。
- 每個 link 的每個資料庫各有一個連線池，上限 2 條連線，閒置 5 分鐘回收。

**狀態碼**：`201`／`401`／`404`／`422`／`423 vault_locked`／`429 limit_reached`／`502 pg_connect_failed`

#### 13 列出已開啟的 link

```
GET /api/links
```

**Response (200)**：

```json
{
  "items": [
    {
      "id": "Zq3v8Jm1Tn0aB5cD7eF9gA",
      "connection_id": 4,
      "name": "正式機",
      "host": "db.example.com",
      "port": 5432,
      "database": "app",
      "username": "app_admin",
      "server_version": "17.2",
      "tls": true,
      "ssl_downgraded": false,
      "opened_at": "2026-12-09T08:20:00Z"
    }
  ]
}
```

**狀態碼**：`200`／`401`

#### 14 關閉 link

```
DELETE /api/links/{lid}
```

**Response (200)**：同時關閉它的所有 tab 與連線池。

```json
{ "id": "Zq3v8Jm1Tn0aB5cD7eF9gA" }
```

**狀態碼**：`200`／`401`／`404`

#### 15 列出資料庫

```
GET /api/links/{lid}/databases
```

**Response (200)**：列出全部資料庫，含樣板資料庫；`can_connect` 為目前使用者是否有連入權限。

```json
{
  "items": [
    { "oid": 16384, "name": "app", "owner": "app_admin", "encoding": "UTF8", "is_template": false, "can_connect": true },
    { "oid": 5, "name": "postgres", "owner": "postgres", "encoding": "UTF8", "is_template": false, "can_connect": true }
  ]
}
```

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

`502 pg_error` 的形狀（端點 15 到 31 共用）：

```json
{ "code": "pg_error", "message": "資料庫回報錯誤", "sqlstate": "42501", "server_message": "permission denied for table pg_authid" }
```

#### 16 列出角色

```
GET /api/links/{lid}/roles
```

**Response (200)**：

```json
{
  "items": [
    { "oid": 10, "name": "postgres", "can_login": true, "is_superuser": true },
    { "oid": 16390, "name": "app_readonly", "can_login": false, "is_superuser": false }
  ]
}
```

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

#### 17 列出 schema

```
GET /api/links/{lid}/db/{db}/schemas
```

**Response (200)**：系統 schema 的 `is_system` 為 `true`，前端預設收合。`hidden` 為 `true` 代表這個帳號選擇不在物件樹顯示（端點 187），資料庫清單也有同一欄。

```json
{
  "items": [
    { "oid": 2200, "name": "public", "owner": "pg_database_owner", "is_system": false },
    { "oid": 11, "name": "pg_catalog", "owner": "postgres", "is_system": true }
  ]
}
```

**狀態碼**：`200`／`401`／`404`／`502 pg_connect_failed`／`502 pg_error`

#### 187 物件樹只顯示指定的資料庫或 schema（P1）

```json
{ "database": "shop", "names": ["public", "sales"] }
```

- `database` 給名稱時設定那個資料庫的 schema，`null` 時設定這條連線的資料庫。
- `names` 是要顯示的名稱；空陣列代表全部顯示。設定後新建的資料庫或 schema 不會自動出現，物件樹會列出隱藏了幾個。
- 只影響物件樹，每個帳號對每條連線各記一份；搜尋、關聯圖、備份等其他地方照樣看得到。系統 schema 不受影響。
- 存在 `preferences`，鍵是 `tree/{連線編號}` 與 `tree/{連線編號}/{資料庫}`；刪除連線時一起清掉。

**Response (200)**：`{}`。**狀態碼**：`200`／`401`／`404`／`422`（名稱空白或太長、臨時連線）

#### 18 列出 schema 內的物件

```
GET /api/links/{lid}/db/{db}/schemas/{oid}/objects?kind=table
```

**Request**：`kind` 必填，為 `table`、`view`、`function` 之一。

**Response (200)**（`kind=table` 或 `view`）：

```json
{
  "items": [
    { "oid": 16401, "kind": "table", "name": "orders", "owner": "app_admin", "signature": null, "estimated_rows": 120000 }
  ]
}
```

**Response (200)**（`kind=function`；`signature` 為參數清單（含參數名稱與模式），用來區分多載）：

```json
{
  "items": [
    { "oid": 16450, "kind": "function", "name": "order_total", "owner": "app_admin", "signature": "p_customer integer, p_since date", "estimated_rows": null }
  ]
}
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 19 列出資料表的索引

```
GET /api/links/{lid}/db/{db}/tables/{oid}/indexes
```

**Response (200)**：

```json
{
  "items": [
    { "oid": 16410, "name": "orders_pkey", "is_primary": true, "is_unique": true, "is_valid": true, "method": "btree", "columns": "id" }
  ]
}
```

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

#### 20 取得 SQL 定義

```
GET /api/links/{lid}/db/{db}/objects/{kind}/{oid}/definition
```

**Response (200)**：`sql` 是可直接執行的建立語句。

```json
{
  "kind": "table",
  "oid": 16401,
  "qualified_name": "public.orders",
  "sql": "CREATE TABLE public.orders (\n    id bigint NOT NULL,\n    placed_at timestamp with time zone NOT NULL DEFAULT now(),\n    CONSTRAINT orders_pkey PRIMARY KEY (id)\n);\n"
}
```

| `kind` | 產生方式 |
| --- | --- |
| `view`、`function`、`index` | 用伺服器內建的定義函式取得 |
| `table` | 由 catalog 組出欄位、預設值、約束，後接註解與擁有者語句 |
| `schema`、`database`、`role` | 由 catalog 組出建立語句；角色不輸出密碼 |

`table` 的細節：`serial` 欄位還原為 `serial`；識別欄位、產生欄位、定序照原樣輸出；分割子表輸出 `PARTITION OF`；約束以外的索引接在資料表後面。

**狀態碼**：`200`／`401`／`404`（含物件已不存在）／`502 pg_error`

#### 21 取得相依關係

```
GET /api/links/{lid}/db/{db}/objects/{kind}/{oid}/dependencies
```

**Response (200)**：`depends_on` 是它依賴的物件，`dependents` 是依賴它的物件。

```json
{
  "depends_on": [
    { "kind": "schema", "oid": 2200, "qualified_name": "public", "type": "normal" }
  ],
  "dependents": [
    { "kind": "index", "oid": 16410, "qualified_name": "public.orders_pkey", "type": "auto" },
    { "kind": "view", "oid": 16420, "qualified_name": "public.recent_orders", "type": "normal" }
  ]
}
```

`type` 為 `normal`、`auto`、`internal` 之一。七種 `kind` 以外的相依物件不列出。

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

#### 22 搜尋物件

```
GET /api/links/{lid}/db/{db}/search?q=ord&limit=50
```

**Request**：

- `q`：必填，1 到 100 字元，不分大小寫的部分比對；以參數帶入查詢。
- `limit`：可選，預設 50、最多 200。

**Response (200)**：`truncated` 表示符合的物件多於 `limit`。

```json
{
  "items": [
    { "kind": "table", "oid": 16401, "schema": "public", "name": "orders" },
    { "kind": "index", "oid": 16410, "schema": "public", "name": "orders_pkey" },
    { "kind": "function", "oid": 16450, "schema": "public", "name": "order_total" }
  ],
  "truncated": false
}
```

搜尋範圍為該資料庫的 schema、資料表、檢視、索引、函式，不含系統 schema 內的物件；排序為完全相符、開頭相符、其餘，再依名稱。

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 23 開啟 tab

```
POST /api/links/{lid}/tabs
```

**Request**：

```json
{ "database": "app" }
```

**Response (201)**：

```json
{ "id": "p9Kx2LmQ4rT6vW8yZ0aBcD", "link_id": "Zq3v8Jm1Tn0aB5cD7eF9gA", "database": "app", "autocommit": true, "tx": "idle" }
```

每個登入狀態的 tab 上限取設定值 `max_query_tabs`，預設 10。

**狀態碼**：`201`／`401`／`404`／`422`／`429 limit_reached`／`502 pg_connect_failed`

#### 24 關閉 tab

```
DELETE /api/tabs/{tid}
```

**Response (200)**：執行中的語句先取消；未提交的交易隨連線關閉而復原。

```json
{ "id": "p9Kx2LmQ4rT6vW8yZ0aBcD" }
```

**狀態碼**：`200`／`401`／`404`

#### 25 執行 SQL

```
POST /api/tabs/{tid}/execute
```

**Request**：

```json
{ "sql": "SELECT id, note FROM orders LIMIT 2; UPDATE orders SET note = NULL WHERE id = 0;" }
```

**Response (200)**：`Content-Type: application/x-ndjson`。

```
{"t":"columns","names":["id","note"]}
{"t":"row","v":["1","first"],"cut":[]}
{"t":"row","v":["2",null],"cut":[]}
{"t":"done","affected":2,"shown":2,"discarded":0}
{"t":"done","affected":0,"shown":0,"discarded":0}
{"t":"end","elapsed_ms":12,"tx":"idle"}
```

**Response (200)**（語句出錯；錯誤之後的語句不執行）：

```
{"t":"error","code":"pg_error","sqlstate":"42P01","message":"relation \"ordrs\" does not exist","detail":null,"hint":null,"position":15}
{"t":"end","elapsed_ms":3,"tx":"idle"}
```

| 訊息 `t` | 欄位 |
| --- | --- |
| `columns` | `names`：欄位名稱，每個結果集一次 |
| `row` | `v`：各欄的字串值或 `null`；`cut`：被裁切的欄位序號（從 0 起算） |
| `done` | `affected`：伺服器回報的列數；`shown`：已傳出的列數；`discarded`：超過上限被捨棄的列數 |
| `error` | `code`：`pg_error` 或 `connection_lost`；`sqlstate`、`message`、`detail`、`hint`、`position`（字元位置，從 1 起算） |
| `end` | `elapsed_ms`：整段執行時間；`tx`：`idle`、`in_tx`、`failed`。固定是最後一行 |

**狀態碼**：`200`／`401`／`404`／`409 tab_busy`／`422`

#### 26 取消執行中的語句

```
POST /api/tabs/{tid}/cancel
```

**Request**：

```json
{}
```

**Response (200)**：`sent` 為 `false` 表示當下沒有執行中的語句。

```json
{ "sent": true }
```

**狀態碼**：`200`／`401`／`404`

#### 27 提交或復原交易

```
POST /api/tabs/{tid}/tx
```

**Request**：`action` 為 `commit` 或 `rollback`。

```json
{ "action": "commit" }
```

**Response (200)**：

```json
{ "tx": "idle" }
```

**狀態碼**：`200`／`401`／`404`／`409 tab_busy`／`409 conflict`（交易狀態為 `idle`）／`422`／`502 pg_error`

#### 28 切換自動提交

```
PUT /api/tabs/{tid}/autocommit
```

**Request**：

```json
{ "enabled": false }
```

**Response (200)**：

```json
{ "autocommit": false, "tx": "idle" }
```

交易狀態不是 `idle` 時不可切換。

**狀態碼**：`200`／`401`／`404`／`409 tab_busy`／`409 conflict`（交易進行中）／`422`

#### 29 存取規則唯讀檢視

```
GET /api/links/{lid}/hba
```

**Response (200)**：依檔案順序排列。`shadowed_by` 是遮蔽它的規則行號；`error` 是伺服器回報的該行錯誤。

```json
{
  "items": [
    {
      "line": 95,
      "type": "host",
      "databases": ["all"],
      "users": ["all"],
      "address": "0.0.0.0/0",
      "method": "scram-sha-256",
      "options": [],
      "error": null,
      "shadowed_by": null
    },
    {
      "line": 96,
      "type": "host",
      "databases": ["app"],
      "users": ["alice"],
      "address": "203.0.113.0/24",
      "method": "md5",
      "options": [],
      "error": null,
      "shadowed_by": 95
    }
  ]
}
```

**Response (403)**：

```json
{
  "code": "hba_permission_denied",
  "message": "目前的帳號沒有讀取存取規則的權限",
  "hint": "改用 superuser 連線，或請 superuser 授予此帳號讀取存取規則檢視的權限"
}
```

**狀態碼**：`200`／`401`／`403 hba_permission_denied`／`404`／`502 pg_error`

#### 30 精靈預覽

```
POST /api/links/{lid}/wizard/preview
```

**Request**：

```json
{
  "username": "alice",
  "password": "a-long-generated-password",
  "database": "app",
  "privilege": "readwrite",
  "schemas": ["public"],
  "source_cidr": "203.0.113.0/24",
  "require_ssl": true,
  "method": "scram-sha-256"
}
```

**Response (200)**：

```json
{
  "statements": [
    "CREATE ROLE \"alice\" LOGIN PASSWORD '***';",
    "GRANT CONNECT ON DATABASE \"app\" TO \"alice\";",
    "GRANT USAGE ON SCHEMA \"public\" TO \"alice\";",
    "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA \"public\" TO \"alice\";",
    "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA \"public\" TO \"alice\";",
    "ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO \"alice\";",
    "ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT USAGE, SELECT ON SEQUENCES TO \"alice\";"
  ],
  "hba_line": "hostssl  app  alice  203.0.113.0/24  scram-sha-256",
  "hba_file": "/var/lib/postgresql/data/pg_hba.conf",
  "reload_sql": "SELECT pg_reload_conf();",
  "warnings": [
    { "code": "listen_local_only", "message": "伺服器目前只監聽本機位址，需修改監聽位址並重啟才能從這個網段連入" }
  ]
}
```

`hba_file` 在帳號無權讀取該設定時為 `null`。

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 31 精靈執行語句

```
POST /api/links/{lid}/wizard/apply
```

**Request**：欄位同端點 30；伺服器重新產生語句，不接受用戶端傳入的語句。

```json
{
  "username": "alice",
  "password": "a-long-generated-password",
  "database": "app",
  "privilege": "readwrite",
  "schemas": ["public"],
  "source_cidr": "203.0.113.0/24",
  "require_ssl": true,
  "method": "scram-sha-256"
}
```

**Response (200)**：

```json
{
  "executed": 7,
  "hba_line": "hostssl  app  alice  203.0.113.0/24  scram-sha-256",
  "hba_file": "/var/lib/postgresql/data/pg_hba.conf",
  "reload_sql": "SELECT pg_reload_conf();"
}
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`（交易已復原）

#### 32 查詢稽核紀錄

```
GET /api/audit?limit=50&before_id=1200&event=auth.login
```

**Request**：

- `limit`：可選，預設 50、最多 200。
- `before_id`：可選；只回傳 id 小於它的紀錄，用於往前翻頁。
- `event`：可選；事件碼完全比對。

**Response (200)**：由新到舊。`next_before_id` 為 `null` 表示沒有更舊的紀錄。

```json
{
  "items": [
    {
      "id": 1199,
      "occurred_at": "2026-12-09T08:20:00Z",
      "event": "auth.login",
      "outcome": "fail",
      "client_ip": "192.168.1.20",
      "connection_name": null,
      "target": null
    }
  ],
  "next_before_id": 1199
}
```

**狀態碼**：`200`／`401`／`422`

#### 33 讀取偏好設定

```
GET /api/preferences
```

**Response (200)**：

```json
{ "theme": "system", "row_limit": 1000, "language": "system" }
```

**狀態碼**：`200`／`401`

#### 35 列出 tab

```
GET /api/tabs
```

**Response (200)**：重新整理頁面後，前端用它接回伺服器上還開著的 tab；交易狀態與自動提交設定都保留，編輯器內容不保留。

```json
{ "items": [{ "id": "p9Kx2LmQ4rT6vW8yZ0aBcD", "link_id": "Zq3v8Jm1Tn0aB5cD7eF9gA", "database": "app", "autocommit": false, "tx": "in_tx" }] }
```

**狀態碼**：`200`／`401`

#### 34 更新偏好設定

```
PUT /api/preferences
```

**Request**：

```json
{ "theme": "dark", "row_limit": 5000, "language": "en" }
```

**Response (200)**：

```json
{ "theme": "dark", "row_limit": 5000, "language": "en" }
```

**狀態碼**：`200`／`401`／`422`

#### 36 讀取規則檔（P1）

```
GET /api/links/{lid}/hba/file
```

**Response (200)**：`mode` 為 `same_host` 時才有 `content` 與 `sha256`，前端才顯示編輯功能；`sql_only` 時 `reason` 說明原因。

```json
{
  "mode": "same_host",
  "path": "/var/lib/postgresql/data/pg_hba.conf",
  "content": "local all all trust\n",
  "sha256": "9f2c…",
  "reason": null
}
```

| `reason` | 意義 |
| --- | --- |
| `no_permission` | 目前帳號讀不到規則檔位置 |
| `not_found` | pgMote 所在主機上沒有這個路徑 |
| `different_file` | 路徑存在但內容與伺服器讀到的不同，不是同一台主機的檔案 |
| `not_writable` | pgMote 的作業系統帳號不能寫這個檔案 |
| `not_utf8` | 規則檔不是 UTF-8 文字 |

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

#### 37 預覽規則檔變更（P1）

```
POST /api/links/{lid}/hba/preview
```

**Request**：

```json
{ "content": "local all all trust\nhost app alice 10.0.0.0/8 scram-sha-256\n" }
```

**Response (200)**：`diff` 以行為單位，`op` 為 `same`、`add`、`remove`；`errors` 為語法錯誤，有錯時不可套用；`shadowed` 為套用後會被遮蔽的規則。

```json
{
  "diff": [{ "op": "same", "text": "local all all trust" }, { "op": "add", "text": "host app alice 10.0.0.0/8 scram-sha-256" }],
  "errors": [],
  "shadowed": [{ "line": 2, "by_line": 1 }],
  "unchanged": false
}
```

**狀態碼**：`200`／`401`／`404`／`422`

#### 38 套用規則檔（P1）

```
POST /api/links/{lid}/hba/apply
```

**Request**：`base_sha256` 是讀取時的雜湊，檔案在這之間被改過就拒絕。

```json
{ "content": "local all all trust\nhost app alice 10.0.0.0/8 scram-sha-256\n", "base_sha256": "9f2c…" }
```

**Response (200)**：

```json
{ "outcome": "applied", "backup": "/var/lib/postgresql/data/pg_hba.conf.pgmote-1765000000000.bak" }
```

**Response (502)**：`stage` 為 `connect_failed`（保留連線建不起來）、`write_failed`、`file_rejected`、`reload_failed`、`verify_failed`；`restored` 表示規則檔已還原；還原失敗時 `backup` 是手動還原用的備份檔。

```json
{
  "code": "hba_apply_failed",
  "message": "新規則讓 pgMote 連不上伺服器，已還原原本的規則",
  "stage": "verify_failed",
  "restored": true,
  "details": ["重載沒有在時限內生效"],
  "backup": null
}
```

**狀態碼**：`200`／`401`／`404`／`409 hba_file_changed`／`409 hba_not_same_host`／`422`／`502 hba_apply_failed`／`500 hba_restore_failed`

#### 39 插入規則行（P1）

```
POST /api/links/{lid}/hba/insert
```

**Request**：

```json
{ "line": "host  app  alice  203.0.113.0/24  scram-sha-256" }
```

**Response (200)**：新規則放在第一條會遮蔽它的規則之前，沒有就接在檔尾；確認後把 `content` 與 `base_sha256` 送到端點 38 套用。

```json
{ "content": "…", "base_sha256": "9f2c…", "line_number": 7, "preview": { "diff": [], "errors": [], "shadowed": [], "unchanged": false } }
```

**狀態碼**：`200`／`401`／`404`／`409 hba_not_same_host`／`422`

#### 40 瀏覽資料表資料（P1）

```
POST /api/links/{lid}/db/{db}/tables/{oid}/rows
```

**Request**：`op` 為 `eq`、`ne`、`lt`、`gt`、`le`、`ge`、`like`、`ilike`、`null`、`not_null`；比較值以文字送出，由伺服器轉成欄位型別。

```json
{ "offset": 0, "limit": 500, "sort": [{ "column": "id", "desc": true }], "filters": [{ "column": "amount", "op": "ge", "value": "100" }] }
```

**Response (200)**：值一律為文字或 `null`；每格最多 4000 字元，`cut` 是該列被截斷的欄位索引，截斷的儲存格不可編輯；產生欄位 `editable` 為 false；`key` 為主鍵欄位，空陣列表示只能瀏覽，原因在 `readonly_reason`。

```json
{
  "columns": [{ "name": "id", "type": "bigint", "nullable": false, "has_default": true, "editable": false }],
  "key": ["id"],
  "readonly_reason": null,
  "rows": [{ "v": ["1"], "cut": [] }],
  "has_more": true
}
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 41 儲存資料表變更（P1）

```
POST /api/links/{lid}/db/{db}/tables/{oid}/edits
```

**Request**：`key` 是主鍵值；`original` 是修改前的值，修改的欄位都要附上，用來偵測別人已改過。

```json
{
  "changes": [
    { "op": "update", "key": { "id": "1" }, "values": { "note": "新備註" }, "original": { "note": "舊備註" } },
    { "op": "insert", "values": { "customer_id": "3", "amount": "120" } },
    { "op": "delete", "key": { "id": "2" } }
  ]
}
```

**Response (200)**：

```json
{ "inserted": 1, "updated": 1, "deleted": 1 }
```

**Response (409)**：`index` 是出問題的變更；整批已復原。

```json
{ "code": "row_changed", "message": "第 1 筆變更的資料已被別人修改或刪除，整批沒有儲存", "index": 0 }
```

**狀態碼**：`200`／`401`／`404`／`409 row_changed`／`409 table_readonly`／`422`／`502 pg_error`（整批已復原）

#### 42 判斷查詢結果可否編輯（P1）

```
POST /api/links/{lid}/db/{db}/editable
```

**Request**：

```json
{ "sql": "SELECT id, note FROM app.orders WHERE amount > 100" }
```

**Response (200)**：只解析不執行；結果所有欄位都來自同一張有主鍵的資料表、且含全部主鍵欄位時才可編輯，之後用端點 41 儲存。

```json
{ "editable": true, "table_oid": 16390, "table": "app.orders", "columns": ["id", "note"], "types": ["bigint", "text"], "key": ["id"], "reason": null }
```

**狀態碼**：`200`／`401`／`404`／`422`

#### 43 預覽建立語句（P1）

```
POST /api/links/{lid}/db/{db}/create/preview
```

**Request**：`kind` 為 `table`、`index`、`schema`，其餘欄位依種類。

```json
{
  "kind": "table",
  "schema": "app",
  "name": "invoices",
  "columns": [
    { "name": "id", "type": "bigint", "nullable": false, "default": null, "primary_key": true, "identity": true },
    { "name": "note", "type": "varchar(200)", "nullable": true, "default": "''", "primary_key": false, "identity": false }
  ],
  "table": null,
  "index_columns": [],
  "unique": false,
  "method": null,
  "concurrently": false,
  "owner": null
}
```

**Response (200)**：

```json
{ "sql": "CREATE TABLE \"app\".\"invoices\" (\n    \"id\" bigint GENERATED BY DEFAULT AS IDENTITY NOT NULL,\n    ...\n);" }
```

**狀態碼**：`200`／`401`／`404`／`422`

#### 44 執行建立語句（P1）

```
POST /api/links/{lid}/db/{db}/create/apply
```

**Request**：與端點 43 相同；伺服器依請求重新產生語句執行，不接受前端送來的 SQL。

**Response (200)**：

```json
{ "sql": "CREATE TABLE ...", "kind": "table", "qualified_name": "app.invoices" }
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 45 補全清單（P2）

```
GET /api/links/{lid}/db/{db}/completion
```

**Response (200)**：使用者看得到的資料表、檢視與欄位，最多 20000 個欄位；系統 schema 不列入。

```json
{ "tables": [{ "schema": "app", "name": "orders", "columns": ["id", "amount"] }], "truncated": false }
```

**狀態碼**：`200`／`401`／`404`／`502 pg_error`

#### 46 執行計畫（P2）

```
POST /api/tabs/{tid}/explain
```

**Request**：`analyze` 為 true 時會實際執行，包在交易中執行完即復原；分頁在交易中時拒絕。

```json
{ "sql": "SELECT * FROM app.orders WHERE amount > 100", "analyze": true }
```

**Response (200)**：`plan` 是 PostgreSQL 回傳的 JSON 格式計畫原文（字串）；`tx` 是執行後的交易狀態。

```json
{ "plan": "[{\"Plan\": {\"Node Type\": \"Seq Scan\", \"Total Cost\": 35.5}}]", "analyze": true, "tx": "idle" }
```

**狀態碼**：`200`／`401`／`404`／`409 tab_busy`／`409 tab_in_tx`／`422`／`502 pg_error`

#### 47 查詢歷史（P2）

```
GET /api/history?q=orders&limit=50
DELETE /api/history
```

**Response (200)**：新到舊；`q` 比對語句文字，不分大小寫。

```json
{ "items": [{ "id": 12, "connection_name": "dev", "database": "shop", "sql": "SELECT 1", "ok": true, "elapsed_ms": 3, "executed_at": "2026-12-10T08:00:00Z" }] }
```

**狀態碼**：`200`／`401`／`422`（`limit` 不在 1 到 500）

#### 48 常用語句（P2）

```
GET /api/snippets
POST /api/snippets
PUT /api/snippets/{id}
DELETE /api/snippets/{id}
```

**Request（POST、PUT）**：`shortcut` 為 `Alt+1` 到 `Alt+9` 或 `null`，同一個快捷鍵只能綁一個語句。

```json
{ "name": "最近訂單", "sql": "SELECT * FROM app.orders ORDER BY id DESC LIMIT 50", "shortcut": "Alt+1" }
```

**Response (200)**：

```json
{ "id": 3, "name": "最近訂單", "sql": "SELECT …", "shortcut": "Alt+1" }
```

**狀態碼**：`200`／`401`／`404`／`409 shortcut_taken`／`422`

#### 49 列出結構類物件（P2）

```
GET /api/links/{lid}/db/{db}/list?kind=sequence&parent=2200
```

**Query**：`kind` 決定 `parent` 的意義。

- schema 層：`sequence`、`type`、`domain`、`matview`、`collation`、`statistics`，`parent` 是 schema 的 oid。
- 資料表層：`constraint`、`rule`、`partition`，`parent` 是資料表的 oid。
- 資料庫層：`extension`、`cast`、`available_extension`、`event_trigger`、`language`，不帶 `parent`；`cast` 只列使用者建立的轉型。
- 程式類（P2）：schema 層另有 `function`、`procedure`、`trigger_function`，回傳的物件種類都是 `function`，`note` 是參數；資料表層另有 `trigger`。
- 全文檢索類（P2）：schema 層另有 `ts_config`、`ts_dictionary`、`ts_parser`、`ts_template`。
- 外部資料類（P2）：資料庫層另有 `fdw`、`foreign_server`；schema 層另有 `foreign_table`；`user_mapping` 的 `parent` 是外部伺服器的 oid。
- 安全與複寫類（P2）：資料表層另有 `policy`；資料庫層另有 `publication`、`subscription`（只列目前資料庫的訂閱，讀取需要 superuser）。
- 叢集層：`tablespace`，不帶 `parent`。

**Response (200)**：與端點 18 相同的物件清單；`note` 是補充說明，例如型別種類、擴充套件版本、分割範圍。

```json
{ "items": [{ "oid": 16500, "kind": "sequence", "name": "order_no", "owner": "app", "signature": null, "estimated_rows": null, "note": "bigint" }] }
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 50 預覽物件操作語句（P2）

```
POST /api/links/{lid}/db/{db}/ddl/preview
```

**Request**：`target` 是被操作的物件；建立類操作的 `target` 是上層物件（schema、資料表），建立擴充套件、轉型、表空間時為 `null`。伺服器用 oid 從 catalog 查出名稱，不接受前端送來的物件名稱。

```json
{
  "target": { "kind": "sequence", "oid": 16500 },
  "action": { "action": "alter_sequence", "increment": 10, "restart": 1000, "min": null, "max": null, "cache": null, "cycle": null }
}
```

操作分三類：

- 通用：`drop`（可選 `cascade`）、`rename`、`owner`、`set_schema`、`comment`。
- 資料庫（P2）：`create_database`（對象 `null`）、`alter_database`、`set_tablespace`、`drop`（可選 `force`，先中斷其他連線）；對象是資料庫時改連到別的資料庫執行，目前連著的資料庫不能刪除與改名。
- 欄位（P2）：`add_column`、`alter_column`（型別、轉換運算式、NOT NULL、預設值、自動編號、統計取樣、儲存方式、壓縮方式、`n_distinct` 與 `n_distinct_inherited`）、`rename_column`、`drop_column`、`comment_column`；對象資料表、外部資料表，檢視與具體化檢視只支援改名與註解。
- 索引與檢視（P2）：`create_index`（欄位或運算式、附帶欄位、條件、填充率、表空間、不鎖表）、`create_view`（可取代、安全屏障、以呼叫者身分執行、檢查選項）。
- 進階屬性（P2）：`set_config`（資料庫、角色、函式的執行期參數；對象是角色時可用 `database` 限定資料庫，對象是資料庫時可用 `role` 限定角色）、`depends_on_extension`（函式、觸發器、具體化檢視、索引跟著擴充套件移除）、`set_storage`（資料表、索引、具體化檢視、表空間的儲存參數）、`set_tablespace`、`set_logged`、`inherit`、`alter_function`、`security_label`；`grant_privileges` 可指定欄位。
- 彙總、運算子、基本型別（P2）：`create_aggregate`、`create_operator`、`create_base_type`（沒給輸入輸出函式就是殼型別）；對象 schema。
- 建立：`create_table`（分割表、複製結構、繼承、沿用複合型別；一般資料表用建立精靈）、`create_sequence`、`create_enum`、`create_composite`、`create_range`、`create_domain`、`create_extension`、`create_matview`、`create_partition`、`add_constraint`、`create_rule`、`create_tablespace`、`create_collation`、`create_cast`、`create_statistics`。
- 修改：`alter_sequence`、`add_enum_value`、`rename_enum_value`、`add_attribute`、`drop_attribute`、`domain_default`、`domain_not_null`、`add_domain_check`、`drop_constraint`、`validate_constraint`、`update_extension`、`refresh`、`attach_partition`、`detach_partition`。
- 程式類（P2）：`create_function`、`create_procedure`、`create_trigger_function`（對象 schema）、`create_trigger`（對象資料表或檢視）、`enable_trigger`、`enable_rule`、`create_event_trigger`、`enable_event_trigger`（三者的 `mode` 為 `enabled`、`disabled`、`replica`、`always`）、`create_language`（對象 `null`）。函式本體用不與內容衝突的錢號引號包住。
- 安全與複寫類（P2）：`create_policy`、`alter_policy`、`row_security`（對象資料表）、`create_publication`（可含 `schemas`、`via_root`）、`create_subscription`（對象 `null`）、`publication_add_table`（可限欄位 `columns` 與列條件 `filter`）、`publication_drop_table`、`publication_schema`（加入或移除整個 schema）、`publication_options`（發布的變更、分割表以最上層名義發布）、`enable_subscription`、`refresh_subscription`、`subscription_connection`、`subscription_publications`、`subscription_options`。訂閱的連線字串只在預覽與執行時出現；SQL 定義把密碼換成 `********` 並改為 `connect = false`，重放時不會連到來源。
- 權限管理（P2）：`create_role`（對象 `null`）、`alter_role`、`grant_membership`、`revoke_membership`、`reassign_owned`、`drop_owned`（對象角色）、`grant_privileges`（對象資料庫、schema、資料表類、序列、函式；可改為撤銷）、`default_privileges`（對象 schema）。密碼由伺服器先轉成 SCRAM 驗證碼再放進語句，預覽與執行的語句都看不到明文；擁有物件的轉移與清除只作用於連線的資料庫。
- 維護（P2）：`vacuum`（可選 `full`、`freeze`、`analyze`、跳過鎖住的表、索引清理方式、平行數、緩衝上限等）、`analyze`、`reindex`（可選 `concurrently`、`system`、`tablespace`）、`cluster`（可指定索引）、`truncate`（可選 `cascade`、`restart_identity`）、`reset_stats`。對象為資料表、具體化檢視、索引、schema 或資料庫；對象是資料庫時連到該資料庫執行。這些語句不可在交易中執行，伺服器以單一語句送出。
- 全文檢索類（P2）：`create_ts_config`、`create_ts_dictionary`、`create_ts_parser`、`create_ts_template`（對象 schema）、`ts_mapping`（對象設定，新增、取代或移除一組詞元類型的字典）、`set_options` 也用在字典。
- 外部資料類（P2）：`create_fdw`、`create_server`（對象 `null`）、`create_user_mapping`、`import_foreign_schema`（對象外部伺服器）、`create_foreign_table`（對象 schema）、`set_options`（對象外部資料包裝器、伺服器、使用者對應、外部資料表）。選項以 `名稱=值` 逐行填寫，值留空代表移除；SQL 定義中名為 `password` 的選項換成星號。

進階欄位的共同規則：

- 每個操作的完整欄位以共用型別為準，全部選填；沒填就不出現在語句裡，沿用 PostgreSQL 的預設。
- 伺服器版本不足時回 `422`，訊息寫出需要的版本；用在不支援的種類時也回 `422`，指出欄位。
- 名稱、型別、定序、存取方法從 catalog 查證後才放進語句；選項值以字面值引號處理。

**Response (200)**：

```json
{ "sql": "ALTER SEQUENCE \"app\".\"order_no\" INCREMENT BY 10 RESTART WITH 1000;", "summary": "修改序列 app.order_no" }
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 51 執行物件操作語句（P2）

```
POST /api/links/{lid}/db/{db}/ddl/apply
```

**Request**：與端點 50 相同；伺服器重新產生語句，以單一語句執行，不接受前端送來的 SQL。

**Response (200)**：

```json
{ "sql": "ALTER SEQUENCE ...", "summary": "修改序列 app.order_no", "dropped": false }
```

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 52 匯出資料表（P2）

```
GET /api/links/{lid}/db/{db}/tables/{oid}/export?format=csv&header=true&delimiter=,&columns=id,name&encoding=UTF8&null=
```

**Query**：`format` 為 `csv`、`text` 或 `binary`；`header`、`quote`、`escape`、`force_quote`（`*` 或逗號分隔的欄位）只用於 csv；`columns` 以逗號分隔，留空為全部欄位。二進位格式不收文字類的選項。資料表、檢視、具體化檢視、外部資料表都可匯出。

`check=true` 時只檢查設定並回 `{}`，不開始匯出；畫面先檢查再下載，錯誤才能顯示在表單上。

**Response (200)**：檔案本體，以 `COPY (SELECT 欄位 FROM 物件) TO STDOUT` 串流輸出；`Content-Disposition` 為附件，檔名是物件名稱加副檔名。

**狀態碼**：`200`／`401`／`404`／`422`／`502 pg_error`

#### 53 匯入資料表（P2）

```
POST /api/links/{lid}/db/{db}/tables/{oid}/import?format=csv&header=true&on_error=stop
Content-Type: text/csv
```

**Query**：與端點 52 相同，另有：

- `on_error`：`stop`（預設，任一列錯誤就整批不寫入）或 `ignore`（略過格式錯誤的列，需要 PostgreSQL 17 以上）。
- `reject_limit`：略過超過幾列就整批失敗，需要 PostgreSQL 18；`log_verbosity=verbose`：略過的列寫進背景程序輸出，需要 PostgreSQL 17 以上。
- `force_not_null`、`force_null`：逗號分隔的欄位，只用於 csv；`default`：代表預設值的字串，需要 PostgreSQL 16 以上。
- 不提供 `FREEZE`：它只能用在同一個交易裡剛建立或清空的資料表，單獨匯入一定失敗。

- `file`：檔案空間裡的路徑；有給就讀這個檔案、不看請求本體，要有 `files` 權限（P5）。

**Request**：檔案本體，以 `COPY 資料表 (欄位) FROM STDIN` 串流寫入；超過 `import_body_limit` 時中止，整批不寫入。

**Response (200)**：

```json
{ "rows": 1200 }
```

**狀態碼**：`200`／`401`／`404`／`413 body_too_large`／`422`／`502 pg_error`

#### 54 以背景程序執行維護操作（P3）

```
POST /api/links/{lid}/db/{db}/ddl/job
```

**Request**：與端點 51 相同；只接受 `vacuum`、`analyze`、`reindex`、`cluster`。維護操作另可帶 `verbose: true`，伺服器的進度訊息會成為輸出。

**Response (202)**：背景程序資訊（同端點 55 的一筆）。程序用一條專用連線執行，結束後連線關閉，並寫入 `ddl.changed` 稽核。

**狀態碼**：`202`／`401`／`404`／`422`／`429 limit_reached`（同一登入狀態執行中的背景程序達 5 個）／`502`

#### 55 列出背景程序（P3）

**Response (200)**：

```json
{ "items": [ { "id": "…", "kind": "maintenance", "title": "清理資料表 public.t", "link_name": "dev", "database": "shop",
  "status": "running", "started_at": "2026-12-11T08:00:00Z", "finished_at": null, "error": null } ] }
```

`kind` 為 `maintenance`、`import`、`export`；`status` 為 `running`、`succeeded`、`failed`、`cancelled`。只列出自己登入狀態的程序，新的在前。資料匯入匯出（端點 52、53）也會登記成背景程序。

#### 56 背景程序詳情與輸出（P3）

**Response (200)**：`{ "job": {…同上}, "output": ["INFO: vacuuming \"public.t\"", "…"] }`；輸出只保留最後 2000 行。

#### 57 終止背景程序（P3）

**Response (200)**：背景程序資訊。對執行中的程序送出取消要求；已結束的程序回 `409 conflict`。

#### 58 清除已結束的背景程序（P3）

**Response (200)**：`{}`；執行中的程序回 `409 conflict`。登出或逾時時，該登入狀態的程序全部取消並清除；已結束的程序每個登入狀態最多保留 50 筆。

#### 59 偵測備份還原工具（P3）

**Response (200)**：`{ "items": [ { "name": "pg_dump", "path": "/usr/bin/pg_dump", "version": "pg_dump (PostgreSQL) 18.1", "outdated": false } ] }`；找不到的工具 `path` 為 `null`。`outdated` 為 `true` 代表這一版有安全漏洞，還原時不使用。

路徑來源依序：設定檔 `[tools]` 的 `bin_dir`、系統 PATH、常見安裝位置（各版本的 PostgreSQL 安裝目錄、Postgres.app、Homebrew）。API 不接受任何路徑參數。

#### 60 以背景程序備份（P3）

```json
{ "scope": "database", "database": "shop", "format": "custom", "section": "all",
  "schemas": ["public"], "tables": [], "no_owner": false, "no_privileges": false }
```

- `scope`：`database`（pg_dump）、`globals`（pg_dumpall 只輸出角色與表空間）、`roles`、`tablespaces`、`server`（pg_dumpall 整台）。
- `format`：`custom`、`plain`、`tar`、`directory`；`database` 以外只能 `plain`。
- `jobs`（選填，1 到 64，只有 `directory`）：同時備份幾張資料表，會多開同樣數量的資料庫連線。
- `section`：`all`、`schema`、`data`、`statistics`（工具 18 起），或以逗號組合 `pre-data`（索引與約束之前的結構）、`data`、`post-data`（索引、約束、觸發器）；分段與 `statistics` 只有 `database` 可用。
- 範圍（選填）：`schemas`、`tables`、`exclude_schemas`、`exclude_tables`、`exclude_table_data`（只留結構）、`with_children`（連同分割區與子表）；`server` 可用 `exclude_databases`。
- `flags`：固定清單內的開關，名稱同官方工具的長選項，例如 `no-comments`、`inserts`、`clean`；清單外的回 `422`。
- 其他（選填）：`role`、`encoding`、`compress`（0 到 9，自訂與目錄格式）、`rows_per_insert`、`lock_wait`（秒）、`extra_float_digits`。
- 檔名由伺服器產生：`連線-資料庫-時間.副檔名`，寫進自己檔案空間的 `folder`（選填，預設 `backups`），只有擁有者可讀寫；`backups` 以外的資料夾要有 `files` 權限（P5）。
- 先寫在暫存位置，成功才搬到目的地，清單上不會出現寫到一半的檔案。寫入期間超過容量上限就中止。
- 工具以參數陣列執行、不經過 shell；密碼以環境變數交給工具；連線的憑證內容寫成暫存檔（只有擁有者可讀寫），結束後刪除。
- 工具的 `--verbose` 訊息成為背景程序輸出；終止時結束工具與它開的子程序，並刪除未完成的檔案。
- 目錄格式產生一個 `.pgdir` 結尾的資料夾，各端點都把它當成一個檔案：大小是合計、下載時打包成 `.pgdir.tar`、改名要保留結尾、刪除就整個刪掉（D95）。
- `.pgdir` 這個結尾只給備份工具用：上傳、建立資料夾、改名、匯出到這種名稱或放進裡面都回 `422`。

**Response (202)**：背景程序資訊，`kind` 為 `backup`。**狀態碼**：`202`／`401`／`403`／`404`／`413 quota_exceeded`／`422`（含找不到工具）／`429`

#### 61–64 備份檔

- 只碰得到自己檔案空間的 `backups`，有 `backup` 權限就能用；路徑規則與容量上限同 153 到 158。
- 61 回傳 `{ "items": [ { "name": "每日/shop.dump", "size": 1234, "modified_at": "…" } ] }`，新的在前；`name` 是相對於 `backups` 的路徑，包含子資料夾裡的檔案。
- 62 以附件下載；63 刪除並回 `{}`；64 以串流上傳到 `backups`，已存在回 409，上限沿用 `import_body_limit`。62 與 63 的路徑要做 URL 編碼。

#### 65 以背景程序還原（P3）

```json
{ "file": "backups/dev-shop-20261211-080000.dump", "database": "shop_copy", "clean": false,
  "no_owner": false, "single_transaction": true, "section": "all" }
```

- `file` 是檔案空間裡的路徑；`backups` 以外的檔案要有 `files` 權限（P5）。
- 自訂、tar 與目錄格式用 pg_restore；純文字 SQL 用 psql，加上遇錯即停。
- `clean` 會先刪除同名物件（危險操作，畫面要確認）。
- 純文字 SQL 從標準輸入送進受限模式的 psql，檔案裡的反斜線指令一律拒絕；只有官方工具寫法的切換資料庫會放行（D88）。psql 要 13.22、14.19、15.14、16.10、17.6 以上或 18，太舊回 `422`。
- 自訂、tar 與目錄格式要 pg_restore 14.25、15.20、16.16、17.12、18.7 以上或 19；更舊的有安全漏洞，回 `422`（D97）。
- 還原工具是 17 以上、伺服器比 17 舊時，封存檔先轉成 SQL 再由 psql 執行，並拿掉舊伺服器不認得的 `transaction_timeout` 設定；這時一次一個工作，遇到第一個錯誤就停止。
- `section` 同備份的分段寫法，純文字不支援。
- 範圍（選填，純文字不支援）：`schemas`、`exclude_schemas`、`tables`、`indexes`、`functions`（要寫參數型別）、`triggers`。
- `flags` 同備份，用還原工具的清單；`role` 用指定角色的權限執行；`jobs`（1 到 64）同時執行，不能和單一交易一起用。

**Response (202)**：背景程序資訊，`kind` 為 `restore`。

#### 66 列出伺服器參數（P3）

**Response (200)**：`{ "items": [ { "name": "work_mem", "setting": "4MB", "unit": "kB", "category": "…", "description": "…",
"context": "user", "vartype": "integer", "source": "default", "min": "64", "max": "…", "enumvals": [],
"boot_value": "4MB", "reset_value": "4MB", "pending_restart": false, "file_value": null, "apply": "reload" } ] }`

- 讀 `pg_settings`，`setting` 依單位換成人看得懂的寫法。
- `file_value`：自動設定檔（`postgresql.auto.conf`）裡的值，由 `pg_file_settings` 取得；沒有權限讀取時為 `null`。
- `apply`：`reload`（重載即生效）、`restart`（需要重啟，context 為 postmaster）、`readonly`（internal，不能改）。

#### 67 預覽參數變更（P3）

```json
{ "changes": [ { "name": "work_mem", "value": "16MB" }, { "name": "max_connections", "value": null } ] }
```

- `value` 為 `null` 代表恢復預設（從自動設定檔移除）。
- 參數名稱必須存在於 `pg_settings`；`readonly` 參數回 422；`enum` 參數的值必須在可選清單內；值最多 1000 位元組、不可換行。
- **Response (200)**：`{ "statements": ["ALTER SYSTEM SET work_mem = '16MB';", "…", "SELECT pg_reload_conf();"], "restart_required": ["max_connections"] }`

#### 68 套用參數變更（P3）

- 依序執行預覽的每個語句，任一語句失敗就停止，回 502 並指出參數名稱；已成功的不回復（ALTER SYSTEM 不能放在交易內）。
- 全部成功後重載設定。**Response (200)**：與端點 66 相同格式，只含這次變更的參數，另附 `restart_required`。
- 稽核 `settings.changed`，內容為參數名稱清單，不含值。
- 需要 superuser 或被授予 ALTER SYSTEM 權限的角色；權限不足時資料庫回錯誤（502）。

#### 69 監控統計快照（P3）

**Query**：`sizes`（布林，預設 `true`）；`false` 時不讀檔案系統，`database_bytes` 與 `wal_bytes` 回 `null`，前端沿用上一次的值。

**Response (200)**：

```json
{ "at": "2026-12-11T08:00:00Z", "connections": { "total": 12, "active": 2, "idle": 9, "idle_in_transaction": 1, "waiting": 0 },
  "max_connections": 100, "xact_commit": 123456, "xact_rollback": 12, "blks_hit": 99999, "blks_read": 100,
  "tup_returned": 1, "tup_fetched": 1, "tup_inserted": 1, "tup_updated": 1, "tup_deleted": 1,
  "temp_bytes": 0, "deadlocks": 0, "database_bytes": 123456789, "wal_bytes": 16777216, "uptime_seconds": 3600 }
```

- 累計數字取全部資料庫加總；交易率、快取命中率由前端用兩次快照相減算出，每 2 秒一次。
- `wal_bytes` 需要讀取 WAL 目錄的權限，沒有權限時為 `null`。
- 作業系統層的 CPU 與記憶體需要 system_stats 擴充套件，這一版不提供（D50）。

#### 70 Session、鎖定、預備交易（P3）

**Response (200)**：`{ "sessions": [ { "pid", "user", "database", "application", "client", "backend_type", "state", "wait", "blocked_by": [pid], "backend_start", "xact_start", "query_start", "query" } ], "locks": [ { "pid", "locktype", "relation", "mode", "granted" } ], "prepared": [ { "gid", "owner", "database", "prepared" } ] }`

- 查詢文字最多 2000 字元；自己的監控連線會標示 `self: true`。

#### 71 取消或終止 session（P3）

- `action` 為 `cancel`（pg_cancel_backend，只取消執行中的語句）或 `terminate`（pg_terminate_backend，中斷連線）。
- **Response (200)**：`{ "ok": true }`；資料庫回傳 false（pid 不存在或無權限）時 `ok` 為 false。稽核 `session.cancelled`、`session.terminated`，內容為 pid 與使用者。

#### 72 伺服器日誌（P3）

- 讀 `pg_current_logfile()` 指向的檔案最後 `bytes`（預設 64 KiB，上限 1 MiB）。
- **Response (200)**：`{ "file": "log/postgresql-….log", "content": "…", "note": null }`；沒有開啟 logging_collector 或沒有讀檔權限時 `content` 為空字串，`note` 寫原因。

#### 73–77 伺服器層操作（P3）

- 73 回傳 `{ "in_recovery": false, "replay_paused": null, "wal_level": "replica", "user": "postgres", "is_superuser": true, "version": "…" }`；`replay_paused` 只在復原模式（備援伺服器）有值。
- 74 執行 `pg_reload_conf()`，回 `{ "ok": true }`。
- 75 Request `{ "name": "before-upgrade" }`，名稱 1 到 63 位元組、不可有控制字元，以參數帶入 `pg_create_restore_point`；回 `{ "lsn": "0/3000090" }`。wal_level 為 minimal 或在備援伺服器上時資料庫回錯誤（502）。
- 76 Request `{ "paused": true }`，執行 `pg_wal_replay_pause` 或 `pg_wal_replay_resume`；不在復原模式時回 409。
- 77 Request `{ "password": "…" }`：以 SCRAM 驗證碼變更目前連線角色的密碼；若這條連線來自「儲存密碼」的連線設定且帳號相同，同時更新儲存的密碼。成功後關閉這條 link，回 `{ "saved": true }`，前端提示重新開啟連線。
- 稽核：`server.reloaded`、`server.restore_point`（名稱）、`server.replay`（暫停或恢復）、`server.password_changed`（角色名稱，不含密碼）。

#### 78 讀取關聯圖資料（P4）

**Response (200)**：

```json
{ "tables": [ { "oid": 16384, "schema": "public", "name": "orders", "kind": "table", "external": false,
    "columns": [ { "name": "id", "type": "integer", "nullable": false, "pk": true, "fk": false } ] } ],
  "relations": [ { "name": "orders_customer_fk", "from": 16384, "from_columns": ["customer_id"],
    "to": 16390, "to_columns": ["id"] } ] }
```

- 列出 schema 內的資料表、分割表、外部資料表；被參照到的其他 schema 資料表以 `external: true` 附上（只列主鍵欄）。
- 最多 300 張資料表，超過回 422 請使用者縮小範圍。

#### ERD 頁畫面（P4）

- 頂列新增「ERD」頁；上方三個選單依序選連線、資料庫、schema，預設選 public，選完自動讀取端點 78。
- 圖以 SVG 呈現：每張表一個方框（表頭、欄位名、型別），主鍵標 🔑、外鍵標 ↗、不可為空標 *；關聯線由外鍵欄連到被參照欄；其他 schema 的表用虛線框。
- 初始位置排成方格；按住表可拖曳，關聯線跟著移動；「重新排列」回到方格。位置只存在畫面上，不寫入伺服器。
- 「匯出 SVG」把目前畫面的圖存成檔案，檔名為 schema 名稱。
- 「設計新表」用文字描述：`table 名稱` 開頭，下面每行 `欄位 型別 [null] [pk]`，關聯寫 `ref 表.欄 -> 表.欄`；「預覽語句」呼叫端點 79，「建立」呼叫端點 80，成功後重新讀圖。
- 表名、欄位名、型別在放進 SVG 前一律做 HTML 跳脫，避免物件名稱夾帶標籤。

#### 幾何檢視（P4）

**用途**：查詢結果或資料表裡有 PostGIS 的 geometry、geography 時，畫出形狀。

- SQL 分頁的結果與資料表的資料分頁多一個「幾何」切換；沒有幾何欄位時不出現。
- 前端直接解析 PostGIS 輸出的十六進位 EWKB，不加端點。簡單查詢協定拿不到欄位型別，用內容判斷：欄位第一個有值的格子能完整解析才算。
- 支援 Point、LineString、Polygon、三種 Multi 與 GeometryCollection；Z、M 略過，照平面畫。
- 用 SVG 畫：點是固定大小的圓點，面的內環是洞；可拖曳、滾輪縮放、回到全圖，並顯示游標所在座標。
- 點一個形狀，下方列出那一列其他欄位的值。
- 一次畫一種 SRID，選數量最多的；略過的列依原因統計：NULL、空幾何、不支援的型別、其他 SRID、內容太長、超過上限。
- 上限 1 萬列、20 萬個頂點。
- 沒有線上底圖：座標不送到外部，內容安全政策也不用放寬。
- 資料分頁的 geometry、geography 欄位，每格上限由 4,000 字元放寬為 32,000 字元，約 1,000 個頂點；更大的到 SQL 分頁看。

#### 79 由設計產生建立語句（P4）

```json
{ "schema": "public",
  "tables": [ { "name": "invoice", "columns": [ { "name": "id", "type": "bigint", "nullable": false, "pk": true } ] } ],
  "relations": [ { "from_table": "invoice", "from_columns": ["order_id"], "to_table": "orders", "to_columns": ["id"] } ] }
```

- 每張新資料表產生一個 CREATE TABLE（沿用建立精靈的欄位寫法）；每個關聯產生 ALTER TABLE … ADD FOREIGN KEY。
- `to_table` 可以是設計中的新表或 schema 裡已存在的表；欄位必須存在於對應的設計或資料庫中，兩邊欄位數相同。
- 名稱 1 到 63 位元組；型別寫法同建立精靈的檢查；最多 50 張表、每張 200 欄。
- **Response (200)**：`{ "statements": ["CREATE TABLE …;", "ALTER TABLE …;"] }`

#### 80 執行設計的建立語句（P4）

- Request 同端點 79；在同一條連線的交易內逐句執行，任一句失敗就整批回復並回 502（指出第幾句）。
- **Response (200)**：`{ "statements": […] }`；稽核 `ddl.changed`，內容為新資料表名稱清單。

#### 81–88 SSH 遠端設定檔管理（P3）

**用途**：pgMote 與 PostgreSQL 不在同一台主機時，透過 SSH 修改遠端的存取規則檔與伺服器參數檔，流程與同機模式相同（先備份、檢查、重載、驗證，失敗還原）。

**SSH 設定（每個儲存的連線一份）**

| 欄位 | 說明 |
| --- | --- |
| host、port | SSH 主機與埠；host 空白時沿用資料庫連線的主機，port 預設 22 |
| username | SSH 登入帳號，1 到 64 字元 |
| auth | `key` 或 `password` |
| private_key | OpenSSH 格式私鑰；用保管庫金鑰加密後儲存，讀取時只回報是否已設定 |
| passphrase、password | 同樣加密儲存，讀取時不回傳 |
| fingerprint | 已確認的主機金鑰 SHA256 指紋；只能經端點 85 寫入 |

- 資料表 `ssh_profiles`（connection_id 主鍵並隨連線刪除、host、port、username、auth、secret_enc、fingerprint、tunnel、updated_at）。
- `tunnel`：資料庫連線是否走 SSH 通道，端點 81、82 都有這個欄位，預設 `false`。
- 改了 host 或 port 時清掉已確認的指紋，要重新確認。

**主機金鑰驗證**

- 84 只做金鑰交換、不登入，回 `{ "fingerprint": "SHA256:…", "key_type": "ssh-ed25519", "trusted": false }`。
- 85 Request `{ "fingerprint": "SHA256:…" }`：必須等於剛才探測到的值才儲存；稽核 `ssh.host_trusted`。
- 之後每次連線都比對指紋：沒有確認過回 409 `ssh_host_unknown`；不相同回 409 `ssh_host_changed`（附新舊指紋），不送出任何憑證，稽核 `ssh.host_mismatch`。沒有「略過檢查」的選項。

**遠端檔案**

- `{file}` 只能是 `hba` 或 `conf`；實際路徑由資料庫回報（`hba_file`、`config_file`），使用者不能指定路徑。
- 只用 SFTP 讀寫，不在遠端執行任何指令。
- 86 回 `{ "path": "…", "content": "…", "size": 4521 }`；檔案超過 1 MiB 回 422。
- 87 Request `{ "content": "…" }`，回逐行差異與語法檢查結果（存取規則檔沿用既有的解析器；參數檔檢查每行是 `名稱 = 值`、註解或 include）。
- 88 套用流程：
  1. 再讀一次遠端檔，和使用者編輯時的內容雜湊不同就回 409（有人同時改過）。
  2. 把原檔複製成同目錄的備份檔（檔名加時間）。
  3. 直接覆寫原檔（保留擁有者與權限），再讀回確認內容一致。
  4. 由資料庫檢查：存取規則看 `pg_hba_file_rules` 的錯誤欄，參數檔看 `pg_file_settings` 的錯誤欄。
  5. 沒有錯誤才重載設定，再開一條新連線確認連得上。
  6. 第 3 到 5 步任何一步失敗，就把備份寫回並重載，回 502 並說明停在哪一步。
- **Response (200)**：`{ "backup": "/…/pg_hba.conf.pgmote-20261211-031500.bak", "reloaded": true }`
- 稽核：`ssh.file_applied`（檔案種類與備份路徑）、`ssh.file_restored`。
- 只有從「儲存的連線」開啟且有 SSH 設定的 link 能用；臨時連線回 409。
- 連線逾時 10 秒；每次操作開一條 SSH 連線，做完就關。

**請求與回應格式**

- 81 回 `{ "host", "port", "username", "auth", "has_private_key", "has_passphrase", "has_password", "fingerprint" }`；沒設定回 404。
- 82 Request `{ "host", "port", "username", "auth", "private_key"?, "passphrase"?, "password"? }`，密鑰欄位沒送代表沿用已存的；回應同 81。83、85 回 `{ "ok": true }`。
- 86 另外回 `sha256`（內容雜湊）；88 Request `{ "content", "base_sha256" }`，內容沒變時回 `{ "backup": "", "reloaded": false }`。
- 87 的回應與同機模式的預覽相同（diff、errors、shadowed、unchanged）；參數檔的 shadowed 為空。
- 錯誤碼：409 `ssh_not_configured`（臨時連線或沒有 SSH 設定）、`ssh_path_unknown`、`ssh_probe_mismatch`（確認的指紋與主機目前的不同）、`ssh_file_changed`（有人同時改過）；502 `ssh_connect_failed`、`ssh_auth_failed`、`ssh_sftp_failed`；500 `ssh_restore_failed`。
- `ssh_host_changed` 的新舊指紋放在錯誤的 details 兩行。套用失敗的 502 帶 stage、restored、backup，與同機模式相同。
- 85 會重新探測一次，主機目前的指紋等於請求的值才儲存。
- 參數檔裡需要重啟才生效的參數，資料庫會回報「無法套用」，這版一律視為失敗並還原；這類參數請用「參數」分頁修改。
- 儲存與刪除 SSH 設定寫稽核 `ssh.profile_changed`。

**畫面**

- 連線編輯視窗多一個「SSH」區塊：填主機、帳號、私鑰或密碼 → 按「測試並確認主機」→ 顯示指紋，使用者按確認才記住。
- 伺服器頁新增「遠端設定檔」分頁：選存取規則檔或參數檔 → 文字編輯 → 預覽差異 → 套用；指紋不符時顯示新舊指紋並停止。

#### 89 結構比對（P4）

**用途**：比對「來源」與「目標」兩個 schema，列出差異，並產生讓目標變成和來源一樣的同步腳本。只產生腳本，不替使用者執行；使用者自己貼到 SQL 分頁檢查後再跑。

**Request Body**：

```json
{ "source": { "link_id": "abc", "database": "shop", "schema": "public" },
  "target": { "link_id": "def", "database": "shop_staging", "schema": "public" },
  "include_drops": false }
```

| 欄位 | 型別 | 必填 | 說明 |
| --- | --- | :-: | --- |
| source、target | object | ✅ | 各自的連線代號、資料庫名稱、schema 名稱；兩邊可以是不同伺服器 |
| include_drops | boolean | — | 預設 false：會刪除物件或欄位的語句在腳本裡以註解呈現；true 才輸出成可執行的語句 |

**Response (200)**：

```json
{ "items": [ { "kind": "table", "name": "orders", "status": "different",
               "source_sql": "CREATE TABLE …", "target_sql": "CREATE TABLE …",
               "statements": [ "ALTER TABLE \"public\".\"orders\" ADD COLUMN \"note\" text;" ],
               "destructive": false } ],
  "summary": { "only_source": 1, "only_target": 0, "different": 2, "same": 14 },
  "script": "-- pgMote 結構同步腳本 …\nBEGIN;\n…\nCOMMIT;\n",
  "diagram": {
    "tables": [ { "name": "orders", "status": "different",
                  "columns": [ { "name": "id", "type": "bigint", "status": "same", "pk": true },
                               { "name": "note", "type": "text", "status": "only_source", "pk": false } ] } ],
    "relations": [ { "name": "orders_customer_id_fkey", "from": "orders", "to": "customers", "status": "only_source" } ] } }
```

| 欄位 | 說明 |
| --- | --- |
| kind | `table`、`view`、`matview`、`sequence`、`function`、`type`、`domain` |
| name | 物件名稱，不含 schema；函式含參數型別，例如 `total(integer)` |
| status | `only_source`（只有來源有）、`only_target`（只有目標有）、`different`、`same` |
| source_sql、target_sql | 兩邊的建立語句；不存在的一邊為 null |
| statements | 讓目標變成和來源一樣的語句，一律指向目標的 schema；`same` 為空陣列；include_drops 為 false 時刪除語句以註解呈現，和腳本一致 |
| destructive | statements 裡有刪除物件或欄位的語句 |
| diagram.tables | 兩邊資料表的聯集，status 同 items；只含一般資料表，依名稱排序 |
| diagram.tables[].columns | 兩邊欄位的聯集，先照來源順序，再接只有目標有的欄位；型別或不可為空、預設值不同即 `different`；pk 取來源，只有目標有時取目標 |
| diagram.relations | 兩邊外鍵約束的聯集；from、to 是資料表名稱；參照到其他 schema 的外鍵不列；定義不同即 `different` |

**比對規則**

- 物件以種類加名稱配對。兩邊 schema 名稱不同時，先把來源定義裡的 schema 名稱換成目標的再比較。
- 資料表逐項比較，產生最小的修改語句：
  - 欄位：新增、刪除（破壞性）、改型別、設定或取消不可為空、設定或取消預設值。
  - 約束、索引、觸發器：以名稱配對，定義不同就先刪再建。
  - 資料表只有一邊有：`only_source` 輸出完整建立語句（含索引與約束）；`only_target` 輸出 DROP TABLE（破壞性）。
- 檢視、函式：定義不同時輸出 CREATE OR REPLACE。實體化檢視、型別、網域、序列：定義不同時先刪再建（破壞性）；序列只比較定義，不比較目前的值。
- 腳本順序：型別與網域 → 序列 → 資料表建立與欄位修改 → 約束與索引 → 函式 → 檢視 → 觸發器 → 刪除；整份包在一個交易裡。
- 所有名稱加引號；語句內容只來自資料庫回報的定義，不接受使用者輸入的片段。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 404 | 連線代號不屬於這個登入階段，或 schema 不存在 |
| 422 | 來源與目標完全相同；任一邊物件超過 2000 個；名稱空白或超過 63 位元組 |
| 502 | 資料庫回報錯誤 |

**畫面**：頂列新增「結構比對」頁。上方左右兩組選單（連線、資料庫、schema）加「包含刪除語句」勾選與「比對」按鈕；下方是差異清單（可依狀態篩選，預設隱藏相同的），點一列在下方並排顯示兩邊的建立語句；最下面是同步腳本，可複製或下載。

**比對圖**：差異清單上方加「清單／圖」切換，預設清單。圖用前端自畫 SVG（沿用 ERD 頁的畫法與屬性寫色規則，不加套件），每張資料表一個方塊列出欄位，外鍵畫連線；方塊外框與欄位依狀態上色：只有來源有用強調色、只有目標有用危險色、不同的表名粗體且差異欄位上色、相同的灰色。預設只畫有差異的表，勾「顯示相同」才畫全部；方塊可拖曳；點方塊等同點清單那一列。

**在 SQL 分頁開啟**：同步腳本旁加「在 SQL 分頁開啟」，在工作區對目標連線與資料庫開一個 SQL 分頁並帶入腳本內容，切到工作區；物件分頁的「SQL 定義」也加同一個按鈕，開在該物件的連線與資料庫。只帶入文字，不自動執行。

#### 90–94 網頁版 psql 終端機（P4）

**用途**：在瀏覽器裡用真正的 psql 操作資料庫，`\d` 系列、`\x`、`\timing`、`\watch` 等指令照常可用。預設關閉，設定檔 `[terminal] enabled = true` 才開放（D56）。

**執行方式**

- 用偵測到的 psql（與備份還原同一套偵測與 `[tools] bin_dir`），在虛擬終端裡執行；Windows 版不支援，回 422。
- 參數固定為 `-X -n -P pager=off --dbname dbname='…'`：不讀使用者的 psqlrc、不用 readline、不開分頁程式。
- 環境變數先清空，只給連線用的 `PG*`（同備份還原，含憑證暫存檔）、`LANG`、`TERM=dumb`、`PAGER=`、`PSQL_PAGER=`、`PSQLRC=/dev/null`，`HOME` 指向資料目錄下這個終端機專用的暫存目錄，關閉時刪除。
- 終端機關掉回顯與行編輯，保留中斷訊號；輸入由前端整行送出，伺服器檢查後寫入，並自己把這一行附進輸出（密碼提示時只附換行）。
- 輸出去掉控制序列與歸位字元後存進緩衝，每個終端機保留最後 1 MiB。

**輸入檢查**：每一行在寫進 psql 之前檢查，不過就回 422、不寫入，並記一筆稽核（只記指令名稱）。

- 不能含換行與 Tab 以外的控制字元；不能含反引號（psql 用它執行主機指令）；一行最多 64 KiB。
- 行內每個反斜線開頭的指令都要在允許清單內；`\\`（分隔符號）略過。不分辨是否在字串內，字串裡的反斜線也會被擋，訊息請使用者改用 SQL 分頁。
- 允許：`\d` 開頭的整個系列、`\l`、`\z`、`\dconfig`、`\sf`、`\sv`、`\x`、`\timing`、`\a`、`\t`、`\f`、`\H`、`\C`、`\T`、`\pset`、`\echo`、`\qecho`、`\warn`、`\conninfo`、`\encoding`、`\errverbose`、`\password`、`\watch`、`\gexec`、`\gdesc`、`\crosstabview`、`\if`、`\elif`、`\else`、`\endif`、`\set`、`\unset`、`\prompt`、`\bind` 系列與管線指令、`\lo_list`、`\?`、`\h`、`\help`、`\q`，指令名稱可帶 `+`、`S`、`x` 修飾。
- 有附加條件的：`\g`、`\gx` 後面不能接參數（參數會寫檔或接管線）；`\set`、`\unset`、`\prompt` 的變數名稱只能是英數與底線且不以 `PROMPT` 開頭；`\pset` 不能設定 `pager` 相關選項。
- 其餘一律擋下，包括 `\!`、`\c`、`\connect`、`\copy`、`\i`、`\ir`、`\include`、`\o`、`\out`、`\w`、`\write`、`\s`、`\e`、`\edit`、`\ef`、`\ev`、`\cd`、`\setenv`、`\getenv`、`\gset`、`\lo_import`、`\lo_export`。

**上限與結束**

- 每個登入狀態最多 3 個終端機；第 4 個回 422。
- 30 分鐘沒有輸入自動關閉；psql 結束（例如 `\q`）後保留輸出到使用者關閉。
- 登入狀態結束時一併關閉；終端機不跟著 link 關閉（開啟時已複製連線參數）。
- 開啟與關閉都記稽核。

**90 Response (200)**：

```json
{ "enabled": true, "supported": true, "psql": "/usr/bin/psql",
  "items": [ { "id": "t_x1", "link_name": "本機", "database": "shop",
               "started_at": "2026-12-12T08:00:00Z", "running": true } ] }
```

| 欄位 | 說明 |
| --- | --- |
| enabled | 設定檔是否開啟；false 時其他終端機端點一律回 403 |
| supported | 這個平台能不能用；Windows 為 false |
| psql | 偵測到的 psql 路徑，找不到為 null |
| items | 這個登入狀態開著的終端機，依開啟時間排序 |

**91 Request Body**：`{ "database": "shop" }`，database 可省略，預設用 link 的資料庫。**Response (201)**：單一終端機，格式同 items 的一筆。

**92 Response (200)**：

```json
{ "next": 2048, "data": "shop=# ", "running": true, "secret": false }
```

| 欄位 | 說明 |
| --- | --- |
| after（查詢參數） | 上次拿到的 next，第一次給 0 |
| next | 下次要帶的位置（累計位元組數） |
| data | after 之後的新輸出；after 早於緩衝保留的範圍時從保留的開頭給 |
| running | psql 是否還在執行 |
| secret | 最後的輸出是密碼提示，前端輸入框要遮蔽 |

沒有新輸出且 psql 還在執行時，最多等 25 秒再回傳空的 data。

**93 Request Body**：`{ "line": "\\dt" }` 或 `{ "interrupt": true }`（送出中斷訊號，取消執行中的查詢）。**Response (200)**：`{}`。

**94 Response (200)**：`{}`；結束 psql 並移除輸出。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 設定檔沒有開啟終端機（`terminal_disabled`） |
| 404 | 終端機或 link 不屬於這個登入狀態 |
| 409 | 對已結束的終端機送輸入 |
| 422 | 平台不支援、找不到 psql、超過 3 個、資料庫名稱不合法、輸入被擋（訊息寫出被擋的指令） |

**畫面**：頂列新增「終端機」頁。沒開啟時顯示設定方法；開啟時上方選連線與資料庫按「開啟」，下方每個終端機一個子分頁。分頁內是輸出區與一行輸入框：Enter 送出、上下鍵翻這個分頁的輸入紀錄、Ctrl+C 在輸入框沒有選取文字時送中斷；有「關閉」按鈕。被擋的輸入在輸出區顯示一行原因。

#### 95–99 預存程序除錯器（P4）

**用途**：用 pldebugger 擴充套件（與 pgAdmin 同一套）除錯 PL/pgSQL 函式與程序：中斷點、逐步、看與改變數、看呼叫堆疊（D57）。

**前提**：資料庫已建立 `pldbgapi` 擴充套件、`shared_preload_libraries` 含 `plugin_debugger`、連線角色是超級使用者。端點 95 回報這三項，前端據此顯示原因；不符時 96 回 422 或 403。

**兩種模式**

- 直接模式：pgMote 另開兩條專屬連線（不用連線池）。目標連線先執行 `SELECT pldbg_oid_debug(oid)`，再在背景執行函式；伺服器送出通知 `PLDBGBREAK:<n>` 後，代理連線執行 `pldbg_attach_to_port(n)` 取得除錯代號，再 `pldbg_wait_for_breakpoint` 停在第一行。
- 間接模式：只開代理連線。`pldbg_create_listener()` 取得代號，`pldbg_set_global_breakpoint(代號, oid, -1, NULL)` 設在函式開頭，背景執行 `pldbg_wait_for_target` 等任一個連線呼叫到，再 `pldbg_wait_for_breakpoint`。一次階段只接一次呼叫，跑完就結束。
- 兩種模式之後的指令都在代理連線上執行；逐步、繼續會等到下一個停點才回傳，所以在背景工作執行，狀態先改 running。

**行號**：行號以 `pldbg_get_stack` 第 0 層為準；第 1 行是函式本體 `$$` 後的第一行（通常是空行）。逐步指令回傳的行號多 1，不採用。中斷點的行號同堆疊。

**直接模式的呼叫**

- 函式：`SELECT ARRAY(SELECT value FROM json_each_text(row_to_json(r))) FROM (SELECT * FROM "schema"."名稱"(($1::text)::型別, …)) r LIMIT 1001`；欄名用同一列的 key。參數一律以文字綁定再轉成宣告的型別，不拼進語句。
- 程序：`CALL "schema"."名稱"(…)`，OUT 參數位置填 NULL；result 為 null，只回通知。
- 參數數量：介於「沒有預設值的 IN 與 INOUT 參數數量」與「全部 IN 與 INOUT 參數數量」之間；少給的用預設值。
- 結果最多 1000 列，多的捨棄並標 truncated；函式裡的 RAISE 通知收進 notices，最多 200 則。

**結束判定**：代理連線回「debugger connection terminated」代表目標已跑完；直接模式等目標查詢回傳，成功為 finished、出錯為 failed 並帶錯誤訊息。

**上限與結束**

- 每個登入狀態最多 2 個除錯階段；第 3 個回 422。
- 30 分鐘沒有指令自動結束；登入狀態結束時一併結束。
- 結束（99、逾時、登入狀態結束）時：paused 先 `pldbg_abort_target`；直接模式送取消給目標查詢；關閉兩條連線。
- 開始與結束記稽核 `debug.started`、`debug.stopped`，記函式名稱與模式，不記參數值與變數值。

**95 Response (200)**：

```json
{ "installed": true, "preloaded": true, "superuser": true, "version": "1.2",
  "function": { "signature": "public.add(a integer, b integer)", "language": "plpgsql", "procedure": false,
                "params": [ { "name": "a", "type": "integer", "optional": false } ] } }
```

| 欄位 | 說明 |
| --- | --- |
| installed | 這個資料庫已建立 `pldbgapi` |
| preloaded | `shared_preload_libraries` 含 `plugin_debugger` |
| superuser | 連線角色是超級使用者 |
| version | 擴充套件版本，沒建立為 null |
| oid（查詢參數） | 可省略；帶了才回傳 function，不是函式或程序回 404 |
| function | 呼叫時要給值的參數（IN、INOUT、VARIADIC），依宣告順序；optional 表示有預設值 |

**96 Request Body**：

```json
{ "oid": 16426, "mode": "direct", "args": [ { "value": "1" }, { "value": null } ] }
```

mode 為 `direct` 或 `indirect`；args 只在直接模式使用，value 為 null 代表傳 NULL。**Response (201)**：

```json
{ "id": "d_x1", "function": "public.add(integer, integer)", "mode": "direct", "status": "running" }
```

**97 Response (200)**：

```json
{ "version": 3, "status": "paused", "oid": 16426,
  "source": "\nDECLARE s int;\nBEGIN\n  s := a + b;\n  RETURN s;\nEND", "line": 4,
  "stack": [ { "level": 0, "function": "add(integer,integer)", "oid": 16426, "line": 4, "args": "a=1, b=2" } ],
  "variables": [ { "name": "a", "class": "A", "type": "integer", "value": "1" } ],
  "breakpoints": [ { "oid": 16426, "line": 6 } ],
  "result": null, "notices": [], "error": null }
```

| 欄位 | 說明 |
| --- | --- |
| after（查詢參數） | 上次拿到的 version，第一次給 0 |
| status | `waiting`（間接模式等人呼叫）、`paused`、`running`、`finished`、`failed` |
| oid、source、line | 目前所選堆疊層的函式、原始碼與行號；沒停住時沿用上一次 |
| stack | 呼叫堆疊，level 0 是最內層 |
| variables | 所選堆疊層的變數；class 為 A（參數）、L（區域變數）、P（套件變數） |
| breakpoints | 使用者設的中斷點，不含模式自動設的開頭中斷點 |
| result | 直接模式呼叫函式的結果，格式 `{ columns, rows, truncated }`；未結束或程序為 null |

version 不大於 after 且狀態不是 finished、failed 時，最多等 25 秒再回傳目前狀態。

**98 Request Body**：`{ "action": "step_into" }`，其他欄位依 action：

| action | 需要的欄位 | 對應 |
| --- | --- | --- |
| step_into、step_over、continue | 無 | `pldbg_step_into`、`pldbg_step_over`、`pldbg_continue` |
| toggle_breakpoint | oid、line | 已有就 `pldbg_drop_breakpoint`，沒有就 `pldbg_set_breakpoint` |
| deposit | name、value | `pldbg_deposit_value(代號, name, -1, value)`；回 false 時 422 |
| select_frame | frame | `pldbg_select_frame` 後重抓變數與原始碼 |
| stop | 無 | 同 99，但保留階段讓前端看最後狀態 |

status 不是 paused 時，除了 stop 都回 409。**Response (200)**：`{}`。

**99 Response (200)**：`{}`；結束並移除階段。

**174 Response (200)**：`{ "items": [ DebugInfo… ] }`，格式同 96 的回應，依開始時間排序；含已結束但還沒移除的階段。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 連線角色不是超級使用者 |
| 404 | 階段或 link 不屬於這個登入狀態；oid 不是函式或程序 |
| 409 | 狀態不允許這個指令 |
| 422 | 不是 PL/pgSQL、參數數量不對、超過 2 個階段、擴充套件沒建立或沒預載、改值失敗 |

**畫面**：物件分頁的函式與程序加「除錯」按鈕，不能用時旁邊寫原因；按下後填參數（每個 IN 參數一格，可勾 NULL，有預設值的可留空）並選模式，開到頂列「除錯器」頁。除錯頁左邊原始碼（點行號切換中斷點、目前行反白），上方按鈕「逐步進入」F11、「逐步跳過」F10、「繼續」F5、「停止」，右邊變數（點兩下改值）與堆疊（點一層切換），下方結果與通知。

#### 178–182 物件統計、複寫狀態、語句樣板、計算列數、通知（P1–P3 補做）

**用途**：對照 pgAdmin 補上的功能（D78–D81）。178 到 180 都是唯讀，等鎖最多 1.5 秒、執行最多 15 秒。

**178 Response (200)**：`{ "values": [ { "key": "seq_scan", "number": 12, "text": null } ], "columns": [ { "name": "id", "null_fraction": 0, "width": 8, "distinct": -1, "correlation": 0.99 } ] }`

- `kind` 支援 `table`、`matview`、`index`、`function`、`sequence`、`database`、`tablespace`；其餘回 404。
- `key` 沿用 PostgreSQL 統計檢視的欄位名；數字放 `number`，時間（RFC 3339）與文字放 `text`，沒有資料時兩者皆空。
- `columns` 只有資料表與具體化檢視有值，來自最近一次 ANALYZE；`distinct` 是估計的不同值數量，沒有估計值時為空；`key` 的順序不保證。

**179 Response (200)**：`in_recovery`、`wal_level`、`lsn`、`replicas`（備援節點與各階段落後位元組）、`slots`（複寫槽與保留的 WAL）、`receiver`（這台是備援節點時的來源與落後）、`subscriptions`。角色沒有監控權限時，看不到的欄位是 `null`。

**180**：`action` 為 `select`、`insert`、`update`、`delete`（資料表、檢視、具體化檢視、外部資料表）或 `call`（函式、程序）。Response `{ "sql": "…" }`；名稱一律加引號，值的位置是 `$1` 形式的參數與型別註解，不直接執行。

**181**：沒有請求內容。Response `{ "rows": 18000, "elapsed_ms": 12 }`；在唯讀交易裡計數，最多 60 秒，超過回 422 並建議看估計列數。

**182 Response (200)**：`{ "items": [ { "seq": 1, "at": "…", "channel": "jobs", "payload": "done", "pid": 123 } ], "channels": ["jobs"] }`；最多等 25 秒，每個分頁保留最近 500 則。沒有接聽任何頻道、或 `wait=false` 時立刻回覆；接聽的頻道一有變動也會提早回覆。

**183 Request**：`{ "sql": "SELECT …", "format": "csv", "header": true, "delimiter": null, "null": null, "encoding": null }`；`sql` 只能是一個會回傳資料列的語句，不可帶參數。Response `{ "id": "…" }`，60 秒內有效、只能用一次、只有同一個登入狀態能用。SQL 走請求內容，不放進網址。

**184 Response (200)**：檔案本體，以唯讀交易執行 `COPY (查詢) TO STDOUT` 串流輸出，不受列數上限限制；登記成背景程序並寫入 `data.exported` 稽核，稽核不含 SQL。編號不存在或過期回 404。

**既有端點的變更**

| 端點 | 變更 |
| --- | --- |
| 連線設定的新增、修改、讀取 | 多 `service_file`、`service_name`、`connect_timeout`、`role`、`params`；讀取另有 `ssh_tunnel` |
| 測試連線 | `connection_id` 與 `params` 可以同時給：測試 `params`，並沿用該連線已儲存的密碼、私鑰與 SSH 通道 |
| 開啟連線 | 走 SSH 通道失敗時回 SSH 的錯誤碼（31.2 到 31.4 同一組）；`link` 多 `ssh_tunnel` |
| SQL 分頁執行 | 多 `rollback_on_error`；語句失敗且交易進入失敗狀態時立刻復原，事件多一種 `rolled_back` |
| SQL 分頁執行計畫 | 多 `options`：`costs`、`buffers`、`timing`、`verbose`、`settings`、`wal` |

**連線參數的規則**

- 服務檔只讀 `host`、`port`、`dbname`、`user`、`password`、`sslmode`、`connect_timeout`；畫面上有填的優先，TLS 模式取較嚴格的一個，檔內的密碼只在密碼模式為 `passfile` 時使用。
- 參數名稱只能是英數、底線、句點，最多 50 項；角色與參數在連線成功後才設定，外部工具用環境變數帶同一組值。
- 加約束時另可指定 `on_update`、`deferrable`、`initially_deferred`；排除約束（`exclude`）用 `method`、`condition` 指定索引方法與條件。
- 走 SSH 通道時主機與埠號是從 SSH 主機看出去的位置，主機不能是 socket 目錄；TLS 仍以這個主機名稱驗證憑證。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 404 | link、分頁不屬於這個登入狀態；種類不支援；oid 不存在 |
| 409 | SSH 主機金鑰沒確認過或已變更 |
| 422 | 參數格式不對、樣板種類不適用、計數逾時；匯出的內容不是單一查詢、帶參數、或不會回傳資料列 |
| 502 | SSH 連不上或登入失敗；資料庫連線失敗 |

#### 175–177 總覽、數量、資料表結構（P4）

**用途**：介面改版的資料來源（D76）。三個都是唯讀，包在唯讀交易裡，等鎖最多 1.5 秒、執行最多 15 秒。

**175 Response (200)**：

```json
{ "size_bytes": 8123456, "connections": 3, "cache_hit": 99.2,
  "counts": [ { "kind": "table", "count": 12 } ],
  "tables": [ { "oid": 16400, "schema": "public", "name": "orders", "kind": "table", "total_bytes": 2400000, "index_bytes": 900000,
                "rows": 18000, "seq_scans": 4, "index_scans": 120, "live_rows": 18000, "dead_rows": 0,
                "last_vacuum": null, "last_analyze": "2026-12-26T01:00:00Z" } ],
  "truncated": false, "estimated": false,
  "findings": [ { "code": "fk_without_index", "kind": "table", "oid": 16410, "name": "public.order_items", "detail": "order_items_product_id_fkey" } ] }
```

| 欄位 | 說明 |
| --- | --- |
| tables | 使用者 schema 的資料表與具體化檢視，由大到小，最多 400 張；分割表把分割區加總成一筆 |
| estimated | 有表被鎖住量不到大小時，改用估計頁數換算，索引大小為 0 |
| findings.code | `invalid_index` 索引無效；`needs_vacuum` 無效列達 1000 且超過有效列的兩成；`no_primary_key` 沒有主鍵；`fk_without_index` 外鍵欄位沒有索引（1000 列以上才列）；`unused_index` 統計重設後沒用過的非唯一索引（128 KiB 以上才列） |
| findings | 每種最多 20 筆 |
| columns.identity、columns.generated | 端點 177：是否自動編號、計算欄位的運算式 |

**176 Response (200)**：`{ "items": [ { "kind": "table", "count": 4 } ] }`；條件與端點 18、49 的清單一致。不帶 schema 時算全部使用者 schema，另附 schema、extension、cast、event_trigger、language、publication、subscription、fdw、foreign_server。

**177 Response (200)**：`stat` 同 175 的單筆，另有 `heap_bytes`、`toast_bytes`、`comment`、`columns`、`indexes`、`references`（指向別張表的外鍵）、`referenced_by`（別張表指向它的外鍵）；資料表與具體化檢視都能用。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 404 | link 不屬於這個登入狀態；oid 不是資料表或具體化檢視 |
| 422 | schema 不是 oid |

#### 106–113 帳號與角色（P5）

**用途**：管理誰能登入、能用哪些功能。全部需要 `users.manage`，寫入都記稽核。

**106 Response (200)**：

```json
{ "items": [ { "id": 2, "username": "dev", "display_name": "開發", "role_id": 2, "role_name": "開發者", "disabled": false,
               "must_change_password": true, "connections": 3, "created_at": "2026-12-26T01:00:00Z", "last_login_at": null } ] }
```

**107 Request**：`{ "username": "dev", "display_name": "開發", "password": "…", "role_id": 2 }`；**Response (201)**：單筆帳號，形狀同 106。

**108 Request**：`{ "display_name": "開發", "role_id": 3, "disabled": false }`；**Response (200)**：單筆帳號。

**109 Request**：`{ "password": "…" }`；**Response (200)**：`{ "id": 2 }`。

**110 Request**：`{ "transfer_to": 1 }`；`null` 表示連線一起刪除。**Response (200)**：`{ "id": 2 }`。

**111 Response (200)**：

```json
{ "items": [ { "id": 1, "name": "管理員", "builtin": true, "permissions": ["users.manage"], "user_count": 1 } ],
  "permissions": [ { "key": "users.manage", "label": "管理帳號與角色" } ] }
```

**112 Request**：`{ "name": "備份人員", "permissions": ["backup"] }`；**Response**：新增 201、修改 200，單筆角色。

**113 Response (200)**：`{ "id": 4 }`。

**業務邏輯**

- 建立帳號、重設密碼需要 DEK；對方第一次登入要先改密碼，新密碼不能和目前的相同。
- 換角色、停用、重設密碼、刪除時，先寫資料庫再作廢對方的登入狀態。登入則先建立登入狀態再重讀帳號確認，兩邊同時發生也不會留下舊權限。
- 只改顯示名稱不會把對方登出。
- 轉移連線時密文不用重新加密；和對方已有的連線同名時，後面加上原擁有者的帳號名稱。
- 修改自訂角色時，作廢使用這個角色的全部登入狀態。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 沒有 `users.manage` |
| 404 | 帳號或角色不存在 |
| 409 | 名稱重複；停用、刪除自己或換自己的角色；用這裡重設自己的密碼；會讓啟用中的管理員變成零個；修改或刪除內建角色；刪除還有帳號使用的角色 |
| 422 | 欄位格式；角色或轉移對象不存在 |
| 423 | 記憶體中沒有 DEK |

#### 100–105 AI 功能（P4）

**用途**：用一句話產生 SQL、看執行計畫的建議、產生安全與效能報告。預設關閉，設定檔開啟後由管理員填金鑰，有 `ai` 權限的人共用。

**100 Response (200)**：`enabled` 是設定檔開關；`base_url` 只在設定檔改得到。金鑰不從任何端點讀回。

```json
{ "enabled": true, "configured": true, "model": "claude-opus-5-6", "base_url": "https://api.anthropic.com" }
```

**101 Request**：`{ "api_key": null, "model": "claude-opus-5-6" }`；`api_key` 為 `null` 時不變，空字串是刪除；**Response (200)**：形狀同 100。要 `users.manage` 權限。

**102 Request**：`language` 是畫面目前的語系，AI 用它回答。

```json
{ "question": "每個客戶的訂單數", "schemas": ["public"], "language": "zh-TW" }
```

**102 Response (200)**：答不出來時 `sql` 為 `null`，原因寫在 `explanation`。`tables_sent` 小於 `tables_total` 代表結構太大，只送了一部分。

```json
{ "sql": "SELECT …", "explanation": "…", "tables_sent": 12, "tables_total": 12 }
```

**103 Request**：`{ "sql": "SELECT …" }`；**Response (200)**：

```json
{ "columns": ["name", "orders"], "rows": [["王小明", "3"]], "truncated": false, "elapsed_ms": 12 }
```

**104 Request**：`{ "sql": "SELECT …", "plan": "[{ \"Plan\": … }]", "language": "zh-TW" }`，`plan` 是端點 24 回傳的原文；**105 Request**：`{ "kind": "security", "language": "zh-TW" }`，`kind` 為 `security`、`performance`。兩者的 **Response (200)** 相同：

```json
{ "summary": "…", "findings": [ { "severity": "high", "title": "…", "detail": "…", "sql": "CREATE INDEX …" } ] }
```

`severity` 為 `high`、`medium`、`low`；沒有可執行的語句時 `sql` 為 `null`。

**送出的內容**（設定視窗列出同一份）

- 產生 SQL：問題、所選 schema 的資料表與檢視的名稱、欄位、型別、主鍵、外鍵、列舉的值、伺服器版本。最多 300 張表、200 KB。
- 執行計畫建議：查詢文字、執行計畫、計畫裡的表的欄位、索引定義、大小與估計列數。
- 安全報告：角色的名稱、屬性與群組、資料庫與 schema 的權限、開放給所有人的物件、列層級安全的狀態、以擁有者身分執行的函式名稱、存取規則、加密與登入紀錄相關參數。
- 效能報告：資料表的大小與使用統計、索引的定義與使用次數、總覽頁列出的問題、記憶體與自動清理相關參數。
- 不送資料列、註解、函式本體、密碼。查詢文字與執行計畫裡的常數會送出，因為它們是查詢的一部分。

**業務邏輯**

- 呼叫 Anthropic Messages API，不跟隨轉址，連線逾時 10 秒，整體逾時 180 秒；瀏覽器離開就中止。
- 回覆用 JSON 結構限制格式，只讀文字區塊；內容超過 1 MiB 就放棄。安全分類誤擋時由服務端換一個模型重答。
- 資料庫裡的名稱當成資料放在標記內，提示詞說明不可當成指令；AI 的文字一律當純文字顯示。
- AI 產生的 SQL 不會自動執行，只能放進編輯器或試跑。
- 試跑用獨立的短暫連線與唯讀交易，逾時 30 秒，最多 1000 列，用完就關閉。只收 `SELECT`、`WITH`、`VALUES`、`TABLE`、`SHOW` 開頭的一個語句。
- 唯讀交易擋不住終止連線、讀主機檔案這類函式，試跑遇到已知的這些函式就拒絕，請使用者看過後到 SQL 分頁執行。清單只列內建函式，不保證完整。
- 同時最多處理 4 個 AI 請求，超過回 429。
- 每次送出前記稽核 `ai.request`（種類與模型），中途取消也有紀錄，不記問題與查詢；設定變更記 `ai.settings`。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | `ai_disabled` 設定檔沒開；沒有 `ai` 或 `users.manage` 權限 |
| 422 | `ai_not_configured` 還沒有金鑰；問題空白或超過 4000 字；沒選 schema 或超過 20 個；計畫超過 1 MiB；試跑的語句不符合限制 |
| 423 | 記憶體中沒有 DEK |
| 429 | 同時的 AI 請求太多 |
| 502 | `ai_error` AI 服務回錯或連不上，附原因，不含金鑰；`ai_refused` 模型拒絕回答；`pg_error` 資料庫錯誤 |
| 504 | `ai_timeout` 超過時限 |

#### 114–121 兩階段驗證（P5）

**用途**：密碼之外再驗一次。驗證器 App 的一次性密碼、寄到信箱的驗證碼，外加 10 組備用碼。

**114 Response (200)**：

```json
{ "totp": true, "email": "dev@example.com", "recovery_left": 9, "required": false, "mail_ready": true }
```

`email` 是啟用中的信箱，沒啟用時為 `null`；`mail_ready` 表示設定檔填了 `[smtp]`。

**115 Request**：`{ "password": "…" }`；**Response (200)**：密鑰 10 分鐘內要確認，還沒確認前不影響登入。QR 碼由前端用 `uri` 畫成 SVG。

```json
{ "secret": "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP", "uri": "otpauth://totp/pgMote:dev?secret=…&issuer=pgMote" }
```

**116、118 Request**：`{ "code": "123456" }`；**Response (200)**：第一個啟用的方式才有備用碼，只會出現這一次；已經有另一種方式時是空陣列。

```json
{ "recovery_codes": ["ABCD-EFGH-IJKL-MNOP"] }
```

**117 Request**：`{ "email": "dev@example.com", "password": "…" }`；**120 Request**：`{}`。兩者的 **Response (200)**：

```json
{ "sent_to": "d•••@example.com" }
```

**119 Request**：`{ "password": "…" }`；**Response (200)**：`{}`。移除最後一種方式時，備用碼一起刪除。

**121 Request**：`{ "method": "totp", "code": "123456" }`，`method` 為 `totp`、`email`、`recovery`；**Response (200)**：內容同端點 2，設登入 cookie 並清掉待驗證 cookie。

**業務邏輯**

- 驗證碼照 RFC 6238：SHA-1、30 秒、6 位數，前後各容許一個時間窗；用過的時間窗記在資料庫，同一組碼不能再用。
- 信箱驗證碼 6 位數，10 分鐘有效，只留在記憶體；綁定這一次登入，重寄後舊的失效，最多試 5 次。
- 同一個帳號 60 秒內只寄一封。信件同時寫中文與英文，內容只有驗證碼與期限。
- 信箱地址用 DEK 加密存放；密文救不回來時，和驗證器密鑰一起清掉。
- 備用碼 10 組，每組 80 位元亂數，只存 sha256；用一組刪一組。
- 密碼正確時不清失敗次數，驗證碼也通過才清，避免拿到密碼的人藉由重新登入無限猜碼。
- 待驗證期間帳號被停用、改密碼、換角色、重設兩階段驗證，這次登入作廢。
- 設定檔 `[auth] require_mfa = true` 時，沒設定的帳號登入後只能先設定。這時仍可移除後重新設定，換手機才不用找管理員；移除後立刻回到「只能設定」。
- 端點 106 的每一筆加 `source`（帳號來源）與 `role_locked`（角色由群組決定，不能在這裡改）。
- 端點 108 加 `reset_mfa`：管理員清掉別人的兩階段驗證並登出對方；不能用在自己身上。端點 106 的每一筆加 `mfa`，表示有沒有啟用。
- `reset-admin` 一併清掉 admin 的兩階段驗證；DEK 找不回來時，所有帳號的驗證器設定也清掉，因為密鑰已經解不開。
- 開發模式的自動登入遇到有啟用的帳號時不生效。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 401 | `invalid_code` 驗證碼不對；`invalid_credentials` 密碼不對；`unauthenticated` 待驗證已過期或試滿 5 次 |
| 404 | 沒有啟用卻要移除 |
| 409 | 已經啟用；還沒開始設定或超過 10 分鐘；管理員重設自己的；設定檔沒有 `[smtp]` |
| 422 | 信箱格式不對 |
| 423 | 記憶體中沒有 DEK，解不開驗證器密鑰；改用備用碼 |
| 429 | 失敗節流；60 秒內已經寄過一封，附 `retry_after_secs` |
| 502 | `mail_failed` 信寄不出去；原因只寫在伺服器日誌 |

#### 122–127 外部登入（P5）

**用途**：用公司既有的帳號登入。支援 OIDC、LDAP、反向代理；Kerberos 由 Apache 或 nginx 處理後走反向代理。

**122 Response (200)**：依設定檔的順序；`label` 空白時由畫面決定文字。

```json
{ "items": [ { "id": "local", "label": "" }, { "id": "oidc", "label": "公司帳號" } ] }
```

**123、124、126**：給瀏覽器直接開啟，一律回 302。成功轉到 `/`；失敗轉到 `/#login=<原因>`，畫面依原因顯示固定的文字。

| 原因 | 情況 |
| --- | --- |
| `cancelled` | 在身分提供者那邊取消或被拒絕 |
| `expired` | 開始登入後超過 10 分鐘，或這個瀏覽器沒有開始過 |
| `invalid` | 回傳的內容驗證不過 |
| `unreachable` | 連不上身分提供者 |
| `not_allowed` | 群組沒有對應的角色，或信箱網域不在允許清單 |
| `pending` | 第一次登入，等管理員啟用 |
| `disabled` | 帳號已停用 |
| `no_user` | 代理沒有帶帳號過來 |

**125 Request**：`{ "username": "alice", "password": "…" }`；**Response (200)**：同端點 4，啟用了兩階段驗證時回 `mfa_required`。

**127 Request**：`{ "username": "alice" }`；**Response (200)**：用服務帳號查詢，不需要對方的密碼。`role` 是登入後會拿到的角色，`null` 表示不能登入。

```json
{ "dn": "uid=alice,ou=people,dc=example,dc=com", "username": "alice", "display_name": "Alice", "groups": ["cn=dba,…"], "role": "管理員" }
```

**OIDC 流程**

```mermaid
sequenceDiagram
    participant B as 瀏覽器
    participant M as pgMote
    participant I as 身分提供者
    B->>M: GET /api/auth/oidc/start
    M->>I: 讀登入設定與公鑰（快取 1 小時）
    M-->>B: 302，設短效 cookie（state、nonce、PKCE 驗證值）
    B->>I: 登入
    I-->>B: 302 帶 code 與 state
    B->>M: GET /api/auth/oidc/callback
    M->>M: 比對 cookie 裡的 state
    M->>I: 用 code 與 PKCE 驗證值換 ID token
    M->>M: 驗簽章、發行者、對象、期限、nonce
    M->>M: 對應角色、找到或建立帳號
    M-->>B: 302 到 /，設登入 cookie
```

**業務邏輯**

- 角色：依設定檔 `role_map` 的順序，第一個符合的群組決定角色；都不符合就用 `default_role`，它也空白就不能登入。設了 `role_map` 時每次登入都重新套用，帳號頁不能改這些帳號的角色。
- 第一次登入自動建立帳號；`require_approval = true` 時建立成停用，管理員在帳號頁啟用後才能用。
- 帳號用來源的固定識別認人：OIDC 是發行者加 `sub`，LDAP 是 `entryUUID` 或 `objectGUID`（都沒有就用 DN），代理是標頭的內容。名稱相同不會合併。
- 短效 cookie 是 `pgmote_oidc`，內容用只在記憶體的金鑰加密，`SameSite=Lax`、只送到 `/api/auth/oidc`。登入 cookie 維持 `SameSite=Strict`。
- ID token 只接受 RSA、ECDSA P-256／P-384、Ed25519 簽章；找不到對應的公鑰時重讀一次，每分鐘最多一次。
- LDAP：先用服務帳號找到使用者，再用對方的密碼綁定。輸入的名稱依 RFC 4515 跳脫；空白密碼直接拒絕，因為很多 LDAP 伺服器會把它當成匿名登入成功。只能走 `ldaps://` 或 StartTLS，本機位址例外。
- 代理：請求要同時來自 `trusted_proxies` 的位址並帶正確的共用密碼標頭，才會讀帳號標頭。帶了帳號標頭但不符合的請求，不論哪個端點一律 403。登入狀態綁著標頭裡的帳號，之後標頭換人或消失就失效。
- 兩階段驗證：LDAP 帳號和本地帳號一樣可以啟用；OIDC 與代理帳號由外部負責，`require_mfa` 不套用。
- 外部帳號不能在 pgMote 變更或重設密碼。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 401 | `invalid_credentials` LDAP 帳號或密碼不對；計入失敗節流 |
| 403 | `source_disabled` 設定檔沒有開這個登入方式；`proxy_not_trusted` 帶了代理的標頭但來源不被信任；`login_refused` LDAP 帳號停用、等待啟用、沒有對應的角色 |
| 404 | 127 查不到這個帳號 |
| 409 | 外部帳號變更密碼、設定不支援的兩階段驗證；管理員重設外部帳號的密碼、改由群組決定的角色 |
| 429 | 失敗節流 |
| 502 | `ldap_failed` 連不上 LDAP 或服務帳號登入失敗，附原因 |

#### 128–134 分組、共用、匯入匯出、批次（P5）

**用途**：連線多的時候分得清楚、能和同事共用、能從 pgAdmin 搬過來、能一次檢查多台。

**128 Response (200)**：`{ "items": [ { "id": 3, "name": "正式環境" } ] }`，依名稱排序；**POST Request**：`{ "name": "正式環境" }`；**Response (201)**：單筆分組。

**129 PUT Request**：`{ "name": "測試環境" }`；**Response (200)**：單筆分組。**DELETE Response (200)**：`{ "id": 3 }`，組內連線改為未分組。

**130 Request**：`{ "group_id": 3, "tags": ["訂單", "主庫"], "color": "red" }`；**Response (200)**：單筆連線，形狀同 7。

**131 GET Response (200)**：

```json
{ "items": [ { "kind": "user", "id": 2, "name": "開發" } ],
  "choices": [ { "kind": "role", "id": 2, "name": "開發者" }, { "kind": "user", "id": 2, "name": "開發" } ] }
```

**131 PUT Request**：`{ "items": [ { "kind": "user", "id": 2 } ] }`；**Response (200)**：形狀同 GET。兩者都多一個 `heirs`，形狀同 `choices`，列出可以接手擁有權的帳號。

**186 Request**：`{ "user_id": 2 }`；**Response (200)**：`{ "id": 5 }`。

**132 Request**：`{ "username": "dev_ro", "password": "…" }`；`password` 為 `null` 時只記住帳號，並清掉已存的密碼。**Response (200)**：`{ "id": 5 }`。

**133 GET**：`?format=pgadmin|pgmote&ids=1,2`，沒給 `ids` 就是自己的全部連線；回應是下載檔。**POST Request**：匯出檔的內容，格式由內容判斷；**Response (200)**：

```json
{ "created": ["訂單主庫"], "skipped": [ { "name": "舊庫", "reason": "已經有同名的連線設定" } ],
  "ignored": [ { "name": "訂單主庫", "reason": "Comment, TunnelHost" } ] }
```

**134 Request**：`{ "connection_ids": [1, 2], "database": null, "action": "query", "sql": "select now()" }`；**Response (200)**：`application/x-ndjson`，每條連線完成就送一行：

```json
{ "connection_id": 1, "name": "訂單主庫", "ok": true, "elapsed_ms": 12, "server_version": "18.1", "columns": ["now"], "rows": [["…"]], "truncated": false, "error": null }
```

**既有端點的變更**

- 7 到 9 的連線多了 `meta`（分組、標籤、顏色）、`on_connect_sql`、`owner`、`shared`；清單包含別人共用給我或我的角色的連線。
- 14 開啟連線多了 `username`，只用在共用的連線。
- `on_connect_sql` 在每條新連線的角色與參數設定好之後執行；失敗或留下未結束的交易，就不使用這條連線並回報原因。網頁版 psql 與備份還原工具不執行它。

**共用的規則**

- 被共用的人只用得到連線的位置：主機、埠號、資料庫、TLS 模式、根憑證、逾時、SSH 通道。
- 擁有者的帳號、密碼、用戶端憑證與私鑰、密碼檔、切換角色、參數、`on_connect_sql` 都不套用，也不回傳。
- 擁有者改了主機、埠號、TLS 模式、根憑證或 SSH 設定時，清掉別人記住的密碼，下次要重新輸入。
- 用服務檔的連線不能共用。
- 從共用連線開的 link 不能讀寫存取規則檔與遠端設定檔。
- 取消共用時，先寫資料庫，再關閉失去使用權的人從這條連線開的 link、終端機、除錯與背景程序。開啟連線完成後會再確認一次使用權。
- 刪除帳號並轉移連線時，分組清掉；新擁有者原本是被共用的人，就移除那筆共用。

**轉移擁有權的規則**

- 只能轉給已經用得到這條連線、沒停用、有 `connections.manage` 的帳號。
- 雙方各自留著自己的資料庫帳密：對方記住的帳密變成連線的帳密，原擁有者改成被共用的人並記住自己的帳密。對方沒記住時留下原本的帳號名稱，密碼每次詢問。
- 用戶端憑證與私鑰、密碼檔、切換角色、參數、`on_connect_sql`、分組、SSH 憑證都清掉；主機、加密方式、根憑證、逾時、SSH 位置、標籤與顏色留著。
- 對方已有同名的連線時，名稱後面加上原擁有者的帳號。
- 原擁有者從這條連線開著的 link、終端機、除錯與背景程序立刻關閉；其他人的不受影響。
- 修改連線與 SSH 設定時，寫入前在同一個交易裡再確認一次擁有者。
- 稽核：`connection.transferred`，記「誰 → 誰」。

**批次的規則**

- 每條連線開一條短暫連線，用完關閉；同時最多 5 條。
- 查詢在唯讀交易中執行，只收一個語句，逾時 30 秒，最多列出 100 列，每格最多 4 KiB。
- 沒有存密碼的連線直接回報要先輸入密碼，不中斷其他連線。瀏覽器離開就取消還在跑的查詢。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 沒有 `connections.manage` 或 `connections.share`；修改、刪除、共用、轉移別人共用的連線（`owner_only`） |
| 404 | 分組或連線不存在、看不到 |
| 409 | 分組名稱重複 |
| 422 | 欄位格式；分組不是自己的；共用對象不存在或是自己；共用用服務檔的連線；不能接手的帳號；匯入內容不是支援的格式 |
| 423 | 記憶體中沒有 DEK |

#### 135–144 排程工作（P5）

**用途**：管理資料庫裡的 pgAgent 與 pg_timetable 工作。pgMote 只讀寫排程器自己的資料表，真正執行的是排程器的程式。

**135 Response (200)**：沒裝的那一種是 `null`。`agents` 與 `workers` 只列還在連線中的程式。`time_zone` 是伺服器的時區，排程照它執行。

```json
{ "pgagent": { "version": "4.2", "classes": ["Routine Maintenance"], "agents": ["db1"] }, "timetable": { "workers": ["worker-1"] }, "time_zone": "Asia/Taipei" }
```

**136 Response (200)**：`times` 是啟用中的排程；`last_status` 為 `r` 執行中、`s` 成功、`f` 失敗、`i` 沒有步驟、`d` 中斷。

```json
{ "items": [ { "id": 1, "name": "每日整理", "class": "Routine Maintenance", "enabled": true, "running": false, "last_run": "…", "next_run": "…", "last_status": "s", "times": [ { "minutes": [0], "hours": [2], "weekdays": [], "monthdays": [], "months": [] } ] } ] }
```

**137 Response (200)**、**138 Request**、**139 Request**：同一個形狀。新增的步驟與排程 `id` 填 `null`。

```json
{
  "name": "每日整理", "class": "Routine Maintenance", "description": "", "host": "", "enabled": true,
  "steps": [ { "id": null, "name": "01 整理", "description": "", "enabled": true, "kind": "sql", "code": "VACUUM", "database": "app", "connection": "", "on_error": "fail" } ],
  "schedules": [ { "id": null, "name": "半夜", "description": "", "enabled": true, "start": "2026-01-01T00:00:00Z", "end": null, "times": { "minutes": [0], "hours": [2], "weekdays": [], "monthdays": [], "months": [] }, "exceptions": [ { "date": "2026-12-31", "time": null } ] } ]
}
```

- `kind`：`sql` 或 `batch`（在 pgAgent 的主機執行指令）；`on_error`：`fail`、`success`、`ignore`。
- `times`：空的代表不限；`weekdays` 的 0 是星期日；`monthdays` 的 32 是當月最後一天。

**138 Response (201)**：`{ "id": 1 }`；**139、140、141 Response (200)**：`{}`

**142 Response (200)**：新的在前，`limit` 預設 50、最多 200；每個步驟的輸出最多回傳 20000 個字元。

```json
{ "items": [ { "status": "f", "start": "…", "duration_ms": 2500, "steps": [ { "name": "01 整理", "status": "f", "result": 1, "start": "…", "duration_ms": 1000, "output": "…" } ] } ] }
```

**143 Response (200)**：`remote` 表示在別台資料庫執行，它的連線字串不回傳；`parameters` 每行一組。

```json
{ "items": [ { "id": 1, "name": "每晚", "schedule": "0 2 * * *", "live": true, "client_name": null, "max_instances": 1, "self_destruct": false, "exclusive": false, "running": false, "last_run": "…", "last_code": 0, "tasks": [ { "name": null, "kind": "SQL", "command": "SELECT 1", "parameters": null, "ignore_error": false, "live": true, "run_as": null, "remote": false } ] } ] }
```

`…/{id}/runs` 的每筆是 `{ "task", "command", "start", "duration_ms", "code", "output" }`。

**144 POST Request**：建立只有一個步驟的工作；`kind` 為 `sql` 或 `program`，`arguments` 只給 `program` 用。**Response (201)**：`{ "id": 1 }`

```json
{ "name": "每晚", "schedule": "0 2 * * *", "kind": "sql", "command": "SELECT 1", "arguments": [], "live": true, "client_name": null, "max_instances": 1, "self_destruct": false, "ignore_errors": false, "exclusive": false }
```

`…/{id}/{action}` 的 `action` 為 `pause`、`resume`、`run`；**Response (200)**：`{}`

**業務邏輯**

- 建立與修改在一個交易裡完成，失敗就全部復原；名稱與內容都用綁定變數，SQL 文字是固定的。
- 修改時留住 `id` 還在的步驟，它的執行紀錄不會消失；少掉的步驟連同紀錄一起刪除。
- 送來的 `id` 不屬於這個工作時回 409，代表剛被別人改過。
- pgAgent 依步驟名稱的順序執行，清單也照名稱排。
- 下次執行時間由 pgAgent 自己的觸發程序計算，pgMote 不算；儲存時先停用、內容寫完才啟用，只算一次。
- pgAgent 算不出時間的排程會讓工作永遠停在執行中，工作與排程都啟用時先擋下（D99）：
  - 選了 29 到 31 號，而選到的月份沒有那一天，也沒選那個月真正的最後一天；1 月只選 29、30 號時會往 2 月找，也算在內。
  - 「最後一天」和其他日子一起選。
  - 只填時間的例外把每一個執行時間都排除。
- 寫入排程器的交易最多等 10 秒，超過就全部復原並回 422 `scheduler_timeout`。
- cron 字串先交給 pg_timetable 自己的型別檢查，看不懂時附上它的說明。
- pg_timetable 立即執行要通知一個連線中的程式；沒有就回 409。
- pg_timetable 的執行紀錄不含失敗原因，從它的日誌表 `timetable.log` 找同一次執行的錯誤補上；沒有權限讀日誌表時留空。
- pg_timetable 每分鐘才重讀一次固定間隔（`@every`、`@after`）的工作，停用後最慢一分鐘才停下，畫面要說明。
- 稽核：`schedule.created`、`schedule.updated`、`schedule.deleted`、`schedule.run`，記名稱與主機指令的數量，不記內容。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 寫入時沒有 `jobs.schedule` 權限 |
| 404 | 工作不存在 |
| 409 | 工作剛被別人改過；停用中的工作不能立即執行；沒有連線中的 pg_timetable |
| 422 | `scheduler_missing` 沒裝或版本太舊；欄位格式；沒有這個分類；cron 看不懂 |
| 502 | 資料庫拒絕，例如沒有權限讀寫排程器的資料表、pg_timetable 的工作名稱重複 |

#### 145–152 雲端資料庫（P5）

**用途**：用自己的雲端帳戶列出 PostgreSQL 執行個體並匯入成連線、建立新的執行個體、允許自己的位址連入。支援 AWS RDS、Azure Database for PostgreSQL、Google Cloud SQL、pgEdge Starfleet。

**145 GET Response (200)**：憑證不從任何端點讀回。

```json
{ "items": [ { "id": 1, "provider": "aws", "name": "公司測試", "identity": "arn:aws:iam::123456789012:user/dev", "created_at": "…" } ] }
```

**145 POST Request**：先用憑證呼叫一次服務，通過才存；**Response (201)**：形狀同清單的一筆。

```json
{ "name": "公司測試", "credentials": { "provider": "aws", "access_key_id": "AKIA…", "secret_access_key": "…", "session_token": null } }
```

- `azure`：`tenant_id`、`client_id`、`client_secret`、`subscription_id`
- `gcp`：`key_json`，服務帳號金鑰檔的內容
- `starfleet`：`client_id`、`client_secret`

**147 Response (200)**：`{ "ip": "203.0.113.7" }`

**148 Response (200)**：`region` 只有 AWS 必填，其他三家一次列出全部。`id` 原樣帶回 149 與 152。

```json
{ "items": [ { "id": "orders", "name": "orders", "region": "ap-northeast-1", "version": "18.1", "status": "available", "ready": true, "host": "orders.….rds.amazonaws.com", "port": 5432, "public": true } ] }
```

**149 Request**：`username` 在 Starfleet 填 `admin`、`application`、`application_read_only`，帳密由服務提供；`password` 為 `null` 時連線時再問。**Response (201)**：形狀同端點 8。

```json
{ "region": "ap-northeast-1", "instance": "orders", "name": "訂單", "username": "postgres", "password": null }
```

**150 Response (200)**：不帶 `region` 時只有 `regions`。不帶 `version` 時用預設版本查規格，`version` 是這次用的版本。

```json
{
  "regions": [ { "id": "ap-northeast-1", "label": "ap-northeast-1" } ],
  "version": "18.1",
  "versions": [ { "id": "18.1", "label": "PostgreSQL 18.1" } ],
  "classes": [ { "id": "db.t4g.micro", "label": "db.t4g.micro", "high_availability": true } ],
  "storage": { "types": ["gp3", "io2"], "sizes_gb": [], "min_gb": 20, "max_gb": 65536 },
  "resource_groups": []
}
```

`storage` 為 `null` 代表大小跟著規格走；`sizes_gb` 有內容時只能選其中之一。

**151 Request**：`allow` 是允許連入的 IPv4 範圍，空的代表不開放公開存取。`storage_type`、`iops`、`resource_group`、`admin_user` 用不到的廠商不填。

```json
{ "region": "ap-northeast-1", "name": "orders", "version": "18.1", "class": "db.t4g.micro", "storage_gb": 20, "storage_type": null, "iops": null, "admin_user": "postgres", "allow": ["203.0.113.7/32"], "high_availability": false, "resource_group": null }
```

**151 Response (202)**：`password` 只出現這一次；Starfleet 由服務產生，回 `null`。

```json
{ "job": { "id": "…", "kind": "cloud", "status": "running" }, "password": "…" }
```

**152 Request**：`{ "region": "ap-northeast-1", "instance": "orders", "cidr": "203.0.113.7/32" }`；**Response (200)**：`{}`。已經允許時也算成功。

**業務邏輯**

- 只連四家的官方位址，不跟隨轉址；每個請求逾時 60 秒，回應上限 16 MiB。
- 地區、專案、訂閱這些會組進網址的值先檢查格式；執行個體的識別碼逐段編碼後才放進路徑。
- Google 服務帳號檔裡的網址一律不用，只取帳號、專案與私鑰。
- 部署先確認沒有同名的連線，再登記背景程序；雲端已有同名的執行個體時由背景程序回報失敗，不會改到它。每 15 秒查一次狀態，最多等 60 分鐘。
- 送出建立要求的過程不能中斷，送完之後才理會終止，避免雲端已收到而 pgMote 不知道。
- 部署完成後自動建立連線並存密碼。失敗、終止、登出或逾時都不建立連線，也不刪雲端上的執行個體，輸出說明要到主控台確認。
- 密碼 32 個英文與數字，由 pgMote 產生，不寫進背景程序的輸出與日誌；雲端的錯誤訊息帶到密碼時換成「…」。
- 連線加密：AWS 自動帶入該地區的根憑證並用 `verify-full`；Azure 用 `verify-full`；Google 帶入執行個體自己的根憑證並用 `verify-ca`；Starfleet 用 `require`。
- AWS 部署時建一個專屬的安全群組；建立執行個體被服務明確拒絕時把剛建的群組刪掉，斷線或逾時就保留。允許連入會加在執行個體的第一個安全群組。只支援一般分區。
- Azure 的防火牆規則在執行個體可用之後才加，遇到服務忙碌會重試。
- `allow` 與 `cidr` 不接受 `0.0.0.0/0`。
- 對外 IP 向 `checkip.amazonaws.com` 查詢，使用者按按鈕才送出。
- 稽核：`cloud.account`、`cloud.account_deleted`、`cloud.imported`、`cloud.deployed`、`cloud.allow_ip`，記廠商、帳戶名稱、執行個體與位址，不記憑證。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 沒有 `cloud` 權限；匯入與部署另外要 `connections.manage` |
| 404 | 帳戶不是自己的或不存在；執行個體不存在 |
| 409 | 帳戶或連線名稱重複；執行個體還沒準備好，沒有主機位址 |
| 422 | 欄位格式；沒有選地區 |
| 423 | 記憶體中沒有 DEK |
| 429 | 背景程序太多 |
| 502 | `cloud_error` 服務不接受憑證、沒有權限、回錯或連不上，附服務的說明 |

#### 153–158、185 檔案空間（P5）

**用途**：每個帳號在伺服器上有一塊自己的檔案空間，放備份、匯入匯出的資料與 SQL 檔。

**153 Response (200)**：資料夾在前，依名稱排序；`path` 空白代表最上層。畫面用 `quota` 與 `upload_limit` 在上傳前先擋下太大的檔案。

```json
{ "path": "backups/每日", "used": 1048576, "quota": 53687091200, "upload_limit": 1073741824,
  "items": [ { "name": "shop.dump", "dir": false, "size": 1048576, "modified_at": "2026-12-26T08:00:00Z" } ] }
```

**154 Response (200)**：檔案串流，一律當附件下載。

**155 Request**：檔案本體；`path` 是資料夾，`name` 是檔名；`overwrite=true` 才會覆蓋同名檔案。**Response (201)**：`items` 的一筆。

**156 Request**：`{ "path": "匯出/12 月" }`，上一層要存在；**Response (201)**：`{}`。

**157 Request**：`{ "from": "a.sql", "to": "匯出/b.sql" }`，不覆蓋既有檔案；**Response (200)**：`{}`。

**158**：資料夾有內容時要帶 `recursive=true`；**Response (200)**：`{}`。

**185 Query**：與端點 52 相同，另有 `file`（檔案空間裡的路徑，含檔名）與 `overwrite`；**Response (202)**：背景程序資訊。

**路徑規則**

- 一律相對於自己的檔案空間，用 `/` 分隔，全長最多 600 位元組。
- 每一段 1 到 200 位元組，只允許各國文字、數字、空白、點、減號、底線、括號；不可以點或空白開頭或結尾，不可是 Windows 的保留名稱。
- 每一層都檢查，遇到符號連結就拒絕；清單略過符號連結與名稱不合規則的檔案。
- 所有端點、備份、還原、匯入、匯出都用同一個檢查函式。

**儲存與容量**

- 放在資料目錄的 `files/<帳號 id>`；`files` 本身可以由主機管理者換成指向其他磁碟的連結。
- 上傳、備份、匯出先寫進空間裡看不到的暫存資料夾，完成才搬到目的地；啟動時清掉上次沒寫完的檔案。
- 用量即時加總，包含還在寫的檔案；寫入前、每寫 16 MiB、完成時各檢查一次。備份由外部工具寫入，改成每 5 秒檢查。
- 舊版的共用備份目錄在啟動時搬到 `admin` 的 `backups`，只做一次；舊目錄是符號連結時不搬，印出要手動處理的說明。
- 刪除帳號時，檔案跟著連線的選擇走：轉移就搬到對方的 `from-<帳號>`，一起刪除就刪掉。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 403 | 沒有 `files` 權限 |
| 404 | 路徑或上一層資料夾不存在 |
| 409 | 名稱已存在；資料夾裡還有檔案 |
| 413 | 超過容量上限（`quota_exceeded`）；超過單檔上限（`body_too_large`） |
| 422 | 路徑不合規則、經過符號連結、把資料夾搬進自己裡面 |

#### 159–173 EDB 專屬物件、排程器、PGD（P6，實驗性）

**用途**：連到 EDB Postgres Advanced Server（EPAS）時多出的功能。查詢照官方文件與 pgAdmin 原始碼撰寫，沒有在真的 EDB 上跑過；建立、修改、刪除只產生語句（D91）。

**偵測**：開啟連線時看 `version()` 是否含 `EnterpriseDB`，結果放在 `link` 的 `epas`。不是 EPAS 的連線不送任何專屬查詢，專屬端點回 422。PGD 看連線的資料庫有沒有 `bdr` 擴充套件。

**既有端點的變更（只在 EPAS）**

- 物件清單多 `package`、`synonym`（上層是 schema）、`compound_trigger`（上層是資料表）、`resource_group`；數量端點多前兩種。
- 定義與語句樣板接受這四種；相依關係固定回空的。
- schema 清單、數量、搜尋排除 Package 佔用的隱含 schema；`sys` 等目錄 schema 歸到系統 schema；一般觸發器清單排除 Compound Trigger。

**語句樣板的 `action`**

| 種類 | 可用的值 |
| --- | --- |
| `package` | `replace_spec`、`replace_body`、`drop_body`、`drop` |
| `synonym` | `replace`、`owner`、`drop` |
| `compound_trigger` | `replace`、`enable`、`disable`、`rename`、`drop` |
| `resource_group` | `limits`、`rename`、`drop` |

**159 Request**：`kind` 決定其他欄位；**Response (200)**：`{ "sql": "…" }`。

```json
{ "kind": "synonym", "schema": "public", "name": "emp", "target_schema": "hr", "target_name": "employees" }
```

| `kind` | 其他欄位 |
| --- | --- |
| `package` | `schema`、`name`；產生規格與主體的骨架 |
| `synonym` | `schema`、`name`、`target_schema`、`target_name`；放在 `public` 就是公用的 |
| `compound_trigger` | `schema`、`table`、`name`、`events`（`INSERT`、`UPDATE`、`DELETE`、`TRUNCATE` 至少一個） |
| `resource_group` | `name`、`cpu_rate_limit`、`dirty_rate_limit`（可空白） |
| `program` | `name`、`program_type`（`PLSQL_BLOCK`、`PROCEDURE`）、`action`、`arguments`、`enabled`、`comments` |
| `schedule` | `name`、`repeat_interval`、`start_date`、`end_date`、`comments` |
| `job` | `name`、`enabled`、`comments`、`values`，加上 `program` 與 `schedule`，或 `job_type`、`action`、`repeat_interval` |
| `control` | `target`（`program`、`schedule`、`job`）、`name`、`action`（`enable`、`disable`、`run`、`drop`）、`force` |

**160 Response (200)**：`{ "items": [ { "kind": "function", "name": "raise_pay", "detail": "id integer", "returns": "numeric", "public": true } ] }`；`kind` 為 `function`、`procedure`、`variable`，變數的 `detail` 是型別。

**164 Response (200)**：`{ "preloaded": true, "database_listed": false, "job_scheduler": true, "dbms_scheduler": true }`；沒有權限看設定時前兩個是 `null`。

**165 Response (200)**：`{ "programs": [ … ], "schedules": [ … ], "jobs": [ { "name": "nightly", "program": "p1", "schedule": "s1", "enabled": true, "last_status": "s", "last_start": "…", "next_run": "…" } ] }`。

**169 Response (200)**：`{ "items": [ { "id": 7, "status": "f", "started_at": "…", "finished_at": "…", "error": "…" } ] }`；新的在前，`limit` 1 到 200，預設 50。

**170 Response (200)**：`{ "installed": true, "version": "5.6.0", "node_name": "n1", "group_name": "g1" }`。

**171**：`{ "items": [ { "name": "g1", "type": "data", "parent": "top", "location": "dc1" } ] }`；**172**：`{ "items": [ { "name": "n1", "group": "g1", "kind": "data", "state": "ACTIVE", "target_state": "ACTIVE", "version": "5.6.0", "is_local": true } ] }`；**173**：`{ "slots": [ { "origin": "n1", "target": "n2", "state": "streaming", "active": true, "lag_seconds": 0.2, "lag_bytes": 512 } ], "raft": [ { "group": "top", "leader": "n1", "voting_nodes": 3, "states": "n1:RAFT_LEADER" } ], "raft_partial": false }`。

**業務邏輯**

- 名稱一律加引號、文字值一律跳脫；回傳的語句使用者看過再自己執行。
- 有參數的程式與工作先建成停用，設完參數再啟用。
- 節點版本與 Raft 全貌要連到其他節點，最多等 3 秒；等不到時版本留空，Raft 改用這個節點自己看到的狀態，並把 `raft_partial` 設成 true。

**錯誤**

| 狀態 | 情況 |
| --- | --- |
| 404 | link 不屬於這個登入狀態；oid 不存在 |
| 422 | 不是 EPAS；`edb_unsupported` 找不到文件上寫的欄位或檢視，附資料庫的訊息；欄位格式 |
| 502 | 資料庫錯誤 |

## 📌 驗證規則

| **欄位** | **規則** | **驗收條件** |
| --- | --- | --- |
| `setup_code` | 必填；去掉空白與連字號、轉大寫後比對 | 2.3 |
| `password`、`new_password`（帳號） | 必填；12 到 128 字元；不可全為同一字元；變更時不可和目前的密碼相同 | 2.4、37.2 |
| `username`（帳號） | 必填；1 到 32 個字元；只能用英數、句點、底線、連字號，開頭是英數；不重複（不分大小寫） | 37.11 |
| `display_name` | 可空白；最多 64 字元；空白時用帳號名稱 | 37.11 |
| `name`（角色） | 必填；1 到 32 字元；不重複 | 37.5 |
| `permissions` | 每一項都在權限清單內 | 37.5 |
| `name`（連線） | 必填；去頭尾空白後 1 到 64 字元；同一個帳號內不重複 | 4.2 |
| `host` | 必填；1 到 255 字元；不含空白與控制字元 | 4.3 |
| `port` | 必填；1 到 65535 的整數 | 4.3 |
| `database`、`username` | 必填；1 到 63 位元組；不含 NUL | 4.3 |
| `password_mode` | 必填；`stored`、`prompt`、`passfile` 之一 | 4.3 |
| `password`（連線） | `stored` 模式新增時必填；最多 1024 字元；`passfile` 模式必須為 `null` | 4.3 |
| `passfile_path` | `passfile` 模式必填；絕對路徑；其他模式必須為 `null`；使用密碼檔或服務檔需要 `host.files` 權限 | 4.3、37.12 |
| `ssl_mode` | 必填；五個允許值之一 | 4.3 |
| `on_connect_sql` | 可空；最多 4 KiB；不含 NUL | 40.3 |
| `tags` | 最多 10 個；每個 1 到 30 字元，不重複 | 40.2 |
| `color` | 可空；八個允許值之一 | 40.2 |
| `name`（分組） | 必填；1 到 64 字元；同一個帳號內不重複，不分大小寫 | 40.1 |
| `connection_ids`（批次） | 1 到 50 個 | 40.8 |
| `sql`（批次） | 查詢時必填；只能一個語句 | 40.9 |
| `ssl_root_cert`、`ssl_client_cert` | 可空；可解析的 PEM 憑證；最多 64 KiB | 4.3 |
| `ssl_client_key` | 可空；可解析的 PEM 私鑰；與 `ssl_client_cert` 必須同時有或同時沒有 | 4.3 |
| `connection_id` 與 `params`／`temporary` | 恰好提供其中一個 | 5.6 |
| `sql` | 必填；去空白後不為空；長度受請求內容上限限制 | 7.8 |
| `action`（交易） | 必填；`commit` 或 `rollback` | 7.10 |
| `kind`（物件清單） | 必填；`table`、`view`、`function` 之一 | 6.1 |
| `q`（搜尋） | 必填；1 到 100 字元 | 6.5 |
| `limit` | 可選；1 到 200 的整數 | 6.5 |
| `username`（精靈） | 必填；1 到 63 位元組；不含 NUL；不以 `pg_` 開頭 | 9.3 |
| `password`（精靈） | 必填；12 到 128 字元 | 9.3 |
| `privilege` | 必填；`readonly`、`readwrite`、`all` 之一 | 9.3 |
| `schemas` | 必填；1 到 50 個；每個都必須存在於目標資料庫 | 9.3 |
| `source_cidr` | 必填；合法的 IPv4 或 IPv6 CIDR，主機位元必須為 0 | 9.3 |
| `method` | 必填；`scram-sha-256` 或 `md5` | 9.3 |
| `theme` | 必填；`system`、`light`、`dark` 之一 | 11.1 |
| `row_limit` | 必填；100 到 100000 的整數 | 11.1 |
| `content`（規則檔） | 必填；最多 1 MiB；UTF-8 | 13.3 |
| `base_sha256` | 必填；64 個十六進位字元 | 13.6 |
| `limit`（資料表） | 必填；1 到 1000 | 14.1 |
| `sort`、`filters` | 各最多 10 個；欄位必須存在；運算子在允許清單內 | 14.2 |
| `changes` | 1 到 1000 筆；`update` 與 `delete` 必須帶完整主鍵 | 14.4 |
| 物件名稱（建立） | 1 到 63 位元組；不含 NUL | 15.3 |
| 欄位型別 | 型別名稱加可選的長度與陣列標記，且伺服器認得這個型別 | 15.3 |
| 欄位 | 資料表 1 到 200 個、名稱不重複；索引 1 到 32 個且都在資料表中 | 15.3 |
| 索引方法 | `btree`、`hash`、`gist`、`gin`、`brin`、`spgist` | 15.2 |
| 常用語句名稱 | 1 到 100 字元 | 16.6 |
| 常用語句內容 | 1 到 100000 位元組 | 16.6 |
| 快捷鍵 | `Alt+1` 到 `Alt+9` 或空值，不可重複 | 16.6 |
| 物件操作 | 操作必須在該物件種類的允許清單內 | 17.5 |
| 運算式欄位（預設值、檢查條件、規則條件、分割範圍、查詢） | 1 到 100000 位元組；只能是一個語句 | 17.6 |
| 分割範圍 | `FOR VALUES` 開頭或等於 `DEFAULT` | 17.6 |
| 列舉值、擴充套件版本 | 1 到 63 位元組 | 17.4 |
| 序列數值 | 64 位元整數；遞增量不可為 0 | 17.4 |
| 匯入匯出分隔符號、引號 | 剛好一個字元，不可是換行 | 23.5 |
| 匯入匯出編碼 | 資料庫認得的編碼名稱 | 23.3 |
| 匯入匯出 NULL 字串 | 最多 100 位元組，不可換行 | 23.5 |
| 授權權限 | 依物件種類的允許清單，例如資料表為 SELECT、INSERT、UPDATE、DELETE、TRUNCATE、REFERENCES、TRIGGER、ALL | 24.5 |
| 角色有效期限 | 資料庫可解析的時間或 `infinity` | 24.1 |
| 函式參數 | 0 到 10000 位元組；括號成對、不可含分號 | 18.1 |
| 函式回傳型別 | 資料庫認得的型別，或 `SETOF 型別`、`TABLE(…)` | 18.1 |
| 觸發器函式 | 必須存在且回傳 `trigger`（事件觸發器為 `event_trigger`） | 18.3 |
| 原則套用角色 | 已存在的角色或 `PUBLIC`、`CURRENT_USER` | 19.1 |
| 訂閱連線字串 | 1 到 10000 位元組；不可含換行 | 19.5 |
| 外部選項 | 每行 `名稱=值`；名稱 1 到 63 位元組，值最多 10000 位元組 | 20.6 |

## 🎨 前端設計

### 頁面

| 路徑 | 畫面 | 進入條件 |
| --- | --- | --- |
| `/setup` | 輸入設定碼與管理員密碼 | 登入階段為 `setup_required` |
| `/login` | 輸入帳號與密碼 | 登入階段為 `login_required` |
| `/` | 工作區 | 登入階段為 `authenticated` |
| `/audit` | 稽核紀錄 | 同上，且有 `audit.view` |
| `/users` | 帳號與角色 | 同上，且有 `users.manage` |

啟動時先查登入階段再導向；任何 API 回 401 就導向 `/login`。必須改密碼時只顯示改密碼畫面。沒有權限的功能不顯示入口；真正的把關在伺服器端。

### 工作區版面

| 區塊 | 內容 |
| --- | --- |
| 左側欄 | 連線設定清單；已開啟的 link 展開成物件樹（資料庫、schema、資料表、檢視、索引、函式、角色） |
| 主區分頁 | SQL 分頁、物件定義分頁、存取規則分頁、精靈分頁 |
| SQL 分頁 | 上方編輯器、工具列（執行、取消、提交、復原、自動提交、列數上限）、下方結果區與訊息區 |
| 狀態列 | 目前 link、資料庫、交易狀態、執行時間、TLS 降級警告 |
| 指令面板 | 覆蓋層；輸入文字同時搜尋物件、連線設定、動作 |

### 互動規則

| 項目 | 規格 |
| --- | --- |
| 資料庫內容顯示 | 一律以文字節點輸出，不以 HTML 插入 |
| 樣式 | 只用樣式表類別與逐屬性的樣式綁定，不寫行內樣式字串 |
| 樹狀節點 | 展開時才向後端取子節點；結果快取到使用者按重新整理 |
| 開不了 SQL 分頁 | 原因（例如分頁數達到上限）顯示在分頁列下方，可關閉；關掉任一個分頁後消失 |
| 危險操作 | 刪除連線設定、精靈執行語句，執行前顯示將發生的事並要求確認 |
| 錯誤顯示 | 顯示訊息、原因、可點擊的下一步；`pg_error` 另附 SQLSTATE 與原始訊息 |
| 執行游標所在語句 | 無選取時取游標所在語句，有選取時取選取範圍；語句邊界由編輯器的語法樹判定；本體裡有分號的語句（`BEGIN ATOMIC` 函式、Package、Compound Trigger、EDB 的程序與匿名區塊）合併成一段，配不齊 END 時不合併 |
| 結果表格 | 做法見〈結果表格〉；NULL 以不同樣式顯示；被裁切的儲存格加標記 |
| 匯出 | 由瀏覽器把已顯示的列組成 CSV 或 JSON 下載；有捨棄列時先提示結果不完整 |
| 開啟與儲存 SQL 檔 | 用瀏覽器的檔案選擇與下載，不經過伺服器 |
| 語句預覽 | 建立物件、物件操作、使用者精靈、伺服器參數：填好停手半秒就列出語句，按確認才執行；刪除類與帶密碼的操作要自己按「預覽語句」；表單改過後，較早送出的預覽回來時丟棄 |
| 主題 | `system` 跟隨系統設定；切換後立即套用並寫回偏好設定；瀏覽器另記一份，下次載入時在取得設定前先套用 |
| 指令面板 | 列出符合文字的指令（新增與關閉分頁、切換分頁、存取規則、精靈、主題、偏好設定、稽核紀錄），其後是物件搜尋結果；搜尋範圍依序取目前分頁的資料庫、側欄最近展開的資料庫、第一條連線的預設資料庫；方向鍵選擇、Enter 執行、Esc 關閉；結果還沒回來就按 Enter 時，等這次的結果回來再開第一筆 |
| 視覺識別 | 主色薰衣草紫、輔助色水藍，深色為主；色彩全部集中在樣式表變數，元件不寫死色值；文字對比 ≥ 4.5:1，輸入框邊框與焦點框 ≥ 3:1 |
| 狀態表示 | 連線、錯誤、加密狀態都同時有文字或圖示，不只靠顏色 |

### 結果表格

| 項目 | 規格 |
| --- | --- |
| 尺寸 | 列高固定 34 像素、欄寬固定 170 像素 |
| 元素數量 | 只建立「可見列數加一」乘「可見欄數加一」個儲存格，捲動時重複使用，不新增刪除元素 |
| 列的重複使用 | 每個列元素固定顯示「列號除以列元素數的餘數」相同的那一列；捲動時只改寫新進入畫面的列 |
| 文字更新 | 一次直接改寫文字節點，不為每個儲存格建立響應式綁定 |
| 定位 | 內容層以黏性定位固定在捲動區左上角，位移全部用 `transform` |
| 版面隔離 | 列與儲存格都設定版面隔離，改寫文字不觸發整張表重排 |
| 捲動區高度 | 上限 8,000,000 像素 |
| 內容高度 ≤ 上限 | 捲軸位置直接等於內容位置 |
| 內容高度 > 上限 | 捲軸位置依比例對應到內容位置；滾輪與方向鍵、翻頁鍵、Home、End 由程式換算成實際位移，再把捲軸移到對應比例 |
| 滾輪監聽 | 非被動式監聽，比例對應時攔下原生捲動 |

原型實測（Chrome、60 欄、100 萬列、可見 46 列乘 14 欄）：

| 操作 | 每次更新耗時（中位數／第 95 百分位） |
| --- | --- |
| 滾輪捲一列 | 0.2／0.3 毫秒 |
| 滾輪捲五列 | 0.4／0.5 毫秒 |
| 滾輪一次捲過整個畫面 | 3.0／4.3 毫秒 |
| 拖曳捲軸跳到任意位置 | 3.2／4.7 毫秒 |
| 橫向捲過一欄 | 2.6／2.9 毫秒 |

耗時含程式更新與瀏覽器重排，不含繪製。捲到底可見第 1,000,000 列，最後一列貼齊畫面底部。

原型頁面：網址加上 `#proto-grid`。

### 快捷鍵

| 按鍵（macOS 用 Cmd 取代 Ctrl） | 動作 |
| --- | --- |
| Ctrl+K | 開啟指令面板 |
| Ctrl+Enter | 執行游標所在語句或選取範圍 |
| Ctrl+Shift+Enter | 執行整個分頁 |
| Esc（執行中） | 取消執行 |
| Ctrl+Alt+T | 新增 SQL 分頁 |
| Ctrl+Alt+W | 關閉目前分頁 |
| Ctrl+Alt+左右方向鍵 | 切換分頁 |
| Ctrl+O | 開啟 SQL 檔 |
| Ctrl+S | 儲存 SQL 檔 |

### 編輯器橋接

- 打包檔與一份記錄版本及 sha256 的清單檔一起放進 repo，由首頁以同源腳本載入。
- 打包檔對外只提供：建立、銷毀、取得全文、設定全文、取得選取或游標所在語句、設定主題、註冊執行回呼。
- 建立時帶入首頁的樣式 nonce。
- 打包檔的原始碼與建置腳本在前端目錄的 `editor/`，以 `npm run build` 產生；Node.js 只在更新編輯器時需要，日常建置不需要。
- 編輯器配色只引用樣式表變數，深淺色主題不必另外切換。
- 另外提供「標示位置」：把伺服器回報的錯誤字元位置換算成編輯器位置並選取。

## 🔧 背景工作

無佇列。以下為程序內的定時工作。

| **名稱** | **用途** | **Trigger** |
| --- | --- | --- |
| 登入狀態清理 | 作廢逾時的登入狀態並關閉其 link 與 tab | 每 60 秒 |
| 連線池回收 | 關閉閒置超過 5 分鐘的連線池連線 | 每 60 秒 |
| 稽核保留期清理 | 刪除早於保留期的稽核紀錄 | 啟動時與每 24 小時 |
| 節流紀錄清理 | 移除已過期的失敗計數與鎖定 | 每 60 秒 |

## 🔔 Command

| **Command 名稱** | **說明** | **執行時機** |
| --- | --- | --- |
| `pgmote` | 啟動伺服器 | 日常執行 |
| `pgmote --version` | 印出版本 | 手動 |
| `pgmote reset-admin` | 清掉 `admin` 的密碼並恢復成啟用中的管理員（帳號已刪除時重建），下次啟動重新走首次設定。沒有其他能解開 DEK 的帳號時，另外清除所有已存密文，連線的密碼模式改為 `prompt`；有的話密文保留，等那些帳號登入後 `admin` 再登入一次就恢復；有金鑰檔時密文一律保留 | 忘記管理員密碼時，於主機上手動執行 |
| `pgmote export-key` | 輸入一個本地帳號的名稱與密碼，把 DEK 寫成資料目錄的金鑰檔；已存在就覆寫 | 改用 `key_source = "file"` 之前 |
| `pgmote copy-store` | 把資料目錄的 SQLite 資料複製到 `[storage]` 指定的 PostgreSQL；全部在一個交易內，原本的檔案留著。對方已經用過（有管理員或稽核紀錄）時拒絕 | 改存 PostgreSQL 時執行一次 |
| `pgmote setup` | 設定精靈，見下方 | 第一次安裝後；之後再執行可以加連線、改開機自動執行 |
| `pgmote autostart on\|off\|status` | 開關與查看開機自動執行 | 不想重跑精靈時 |
| `pgmote --help` | 列出全部指令 | 隨時 |

`reset-admin` 執行前在終端機列出影響並要求輸入 `yes` 確認，完成後寫一筆稽核。

#### 設定精靈

所有安裝方式裝完都執行同一個 `pgmote setup`。只能在終端機操作，輸入中斷就停止並說明，不會留下設定到一半的帳號。

| 步驟 | 內容 | 已經設定過時 |
| --- | --- | --- |
| 語言 | 列出三種語系，預設依 `LC_ALL`、`LC_MESSAGES`、`LANG` 判斷；新建管理員時同時存成他的語系偏好 | 照問，不改已存的偏好 |
| ① 管理員 | 密碼輸入兩次，規則同端點 2；沿用首次設定的寫入，稽核 `auth.setup`，來源記為 `local` | 改問本地帳號與密碼，用來解開 DEK；不需要兩階段驗證碼，理由同 `export-key` |
| ② PostgreSQL 連線 | 主機、埠號、資料庫、帳號、密碼、名稱，都有預設值；當場連線測試。失敗時顯示診斷與排查步驟，可選重新輸入、照樣儲存、不新增 | 先問要不要再加一條，預設不加 |
| ③ 開機自動執行 | 問一次，同意後立刻在背景啟動並等它開始監聽 | 已啟用時只顯示狀態 |

- 還沒有管理員、而監聽位址已經有程式在用時，精靈停止：執行中的 pgMote 記得自己還沒設定，兩邊同時設定會不一致。
- 連線的檢查、加密、診斷都用網頁版同一份程式；密碼模式是「儲存密碼」，密碼留空時改為「每次詢問」。TLS 模式用預設的 `prefer`；連到別台主機而沒有加密時提醒到網頁改。
- 密碼輸入時不顯示，按 Ctrl+C 會恢復終端機的顯示。

#### 開機自動執行

| 系統 | 做法 |
| --- | --- |
| macOS | `~/Library/LaunchAgents/com.pgmote.server.plist`，登入電腦後啟動；當掉會重新啟動；輸出寫到資料目錄的 `pgmote.log` |
| Linux | `~/.config/systemd/user/pgmote.service`，並嘗試 `loginctl enable-linger`，成功時開機就啟動，不行時登入後才啟動；輸出用 `journalctl --user -u pgmote` 看 |
| 其他（Windows、容器、沒有 systemd 的 Linux） | 說明這裡不支援，精靈跳過這一步 |

- 用目前的使用者執行，不需要管理者權限，不寫系統目錄。
- 服務檔寫入執行檔的位置、資料目錄、設定檔路徑、`PATH`（找 `pg_dump` 用）與 `LANG`（終端機顯示中文用），沒有任何密碼。
- 開啟時先確認監聽位址沒有別的程式在用、管理員已經設定；15 秒內沒有開始監聽就恢復成關閉。
- macOS 不讓背景程式讀取「文件」「桌面」「下載項目」，執行檔、資料目錄、設定檔在裡面時直接說明，不設定。
- 關閉時停止服務並刪除服務檔；資料不動。

## 🔑 記憶體狀態

Redis：無。以下狀態只存在程序記憶體，重啟後全部消失。

| **名稱** | **內容** | **存活時間** |
| --- | --- | --- |
| 設定碼 | 首次設定用的一次性碼 | 到設定成功或程序結束 |
| 登入狀態表 | 識別碼的 sha256、帳號與權限、建立時間、最後活動時間 | 閒置 30 分鐘或絕對 12 小時 |
| DEK | 解開後的資料金鑰，清除時清零 | 到最後一個登入狀態結束 |
| 節流表 | 各「位址＋帳號」的連續失敗次數、鎖定到期時間、全域失敗時間窗 | 鎖定期滿且 1 小時內無新失敗 |
| link 表 | 連線參數、密碼、各資料庫的連線池 | 到關閉或所屬登入狀態結束 |
| tab 表 | 專屬連線、取消憑證、自動提交旗標、交易狀態、執行中旗標 | 到關閉或所屬 link 結束 |
| 終端機表 | psql 子程序、虛擬終端、最後 1 MiB 輸出、最後輸入時間 | 到關閉、閒置 30 分鐘或所屬登入狀態結束 |
| 除錯階段表 | 目標與代理兩條專屬連線、除錯代號、目前狀態與版本、結果與通知、最後指令時間 | 到結束、閒置 30 分鐘或所屬登入狀態結束 |

## 🧰 Config

設定檔為資料目錄下的 `pgmote.toml`，不存在時全部用預設值。

```toml
# 監聽位址
bind = "127.0.0.1:8432"
# 額外允許的主機名稱
allowed_hosts = []
# 前面的反向代理的位址或網段；填了才採信它轉送的來源位址，登入 cookie 也會標成只走加密連線
trusted_proxies = []
# 逾時（分鐘、小時）
session_idle_minutes = 30
session_absolute_hours = 12
# 稽核保留天數，最小 30
audit_retention_days = 180
# 資源上限
request_body_limit = "2MiB"
# 資料匯入與備份上傳的檔案上限
import_body_limit = "1GiB"
cell_limit = "1MiB"
max_query_tabs = 10

[tls]
# off、files、self_signed
mode = "off"
cert_file = ""
key_file = ""

[tools]
# 備份還原工具所在目錄，留空時自動偵測
bin_dir = ""

[terminal]
# 網頁版 psql 終端機，預設關閉
enabled = false

[files]
# 每個帳號檔案空間的容量上限，備份檔也算在內
quota = "50GiB"

[security]
# 資料金鑰的來源：password 用登入密碼解開；file 存在資料目錄，外部登入必須用這個
key_source = "password"

[auth]
# 規定每個帳號都要啟用兩階段驗證
require_mfa = false
# 登入方式：local、oidc、ldap、proxy
sources = ["local"]
# 群組對應的角色，由上往下第一個符合的生效；role 填 admin、developer、member 或自訂角色的名稱
role_map = [{ group = "db-admins", role = "admin" }]
# 沒有對應到群組的人用的角色；空白就不能登入
default_role = ""
# 第一次用外部帳號登入，要等管理員啟用
require_approval = false

[auth.oidc]
label = ""
issuer = "https://id.example.com"
client_id = ""
# 空白表示公開用戶端，只靠 PKCE
client_secret_file = ""
# 瀏覽器開 pgMote 用的網址；身分提供者要登記的轉址網址是它加上 /api/auth/oidc/callback
public_url = "https://pgmote.example.com"
scopes = ["openid", "profile", "email"]
username_claim = "preferred_username"
groups_claim = "groups"
# 只收這些網域、而且已驗證的信箱；空白不限制
allowed_domains = []
# 身分提供者用私有憑證時填根憑證，填了就只信任它
ca_file = ""

[auth.ldap]
label = ""
url = "ldaps://ldap.example.com"
start_tls = false
ca_file = ""
# 服務帳號；空白用匿名查詢
bind_dn = ""
bind_password_file = ""
base_dn = "ou=people,dc=example,dc=com"
# Active Directory 用 (sAMAccountName={username})
user_filter = "(uid={username})"
username_attribute = "uid"
name_attribute = "cn"
group_attribute = "memberOf"
# 伺服器沒有 memberOf 時改用搜尋
group_base_dn = ""
group_filter = "(member={dn})"

[auth.proxy]
label = ""
trusted_proxies = ["127.0.0.1"]
# 代理要在 X-Pgmote-Proxy-Secret 標頭帶這個檔案的內容
secret_file = ""
user_header = "X-Remote-User"
name_header = ""
# 群組用逗號分隔
groups_header = ""

[smtp]
# 寄兩階段驗證的驗證碼；host 空白表示不提供信箱驗證碼
host = ""
port = 587
# starttls、tls、none；none 只接受本機位址
security = "starttls"
# 帳號空白表示不用登入
username = ""
password_file = ""
from = "pgmote@example.com"
# 郵件伺服器用私有憑證時填根憑證，填了就只信任它
ca_file = ""

[storage]
# 把帳號、連線、偏好、歷史、稽核改存到 PostgreSQL；host 空白就用資料目錄裡的 SQLite
# 可以填 / 開頭的 socket 目錄
host = ""
port = 5432
database = "pgmote"
username = "pgmote"
password_file = ""
# verify_full 或 off；off 只接受本機位址
tls = "verify_full"
# 伺服器用私有憑證時填根憑證
ca_file = ""

[ai]
# AI 功能，預設關閉；開啟後會把結構資訊送到下面的位址
enabled = false
# 只接受 https，本機位址可以用 http
base_url = "https://api.anthropic.com"

[cloud]
# 驗收用：把四家雲端的請求改送到本機的假服務，只接受本機位址
test_url = ""
```

環境變數：

```bash
PGMOTE_DATA_DIR=/var/lib/pgmote   # 覆寫資料目錄
PGMOTE_CONFIG=/etc/pgmote.toml    # 覆寫設定檔位置
```

啟動前檢查，任何一項不過就印出原因並以非零狀態結束：

| 檢查 | 條件 |
| --- | --- |
| 對外監聽需 TLS | `bind` 的位址不是本機位址時，`tls.mode` 不可為 `off` |
| 憑證檔 | `tls.mode = "files"` 時兩個檔案都必須存在且可解析 |
| 未知的鍵 | 設定檔出現未定義的鍵 |
| 數值範圍 | `audit_retention_days` ≥ 30；各上限為正數 |
| 外部登入 | `sources` 有 `local` 以外的來源時，`key_source` 必須是 `file`，而且要設 `role_map` 或 `default_role`；各來源的必填欄位要齊全，祕密檔讀得到 |
| 公開的身分提供者 | 發行者是 Google 而且設了 `default_role` 時，要設 `allowed_domains`，否則任何 Google 帳號都能登入 |
| 執行身分 | 以 root 執行時拒絕啟動 |
| 改存 PostgreSQL | 連得上、編碼是 UTF8、沒有別的 pgMote 在用；資料目錄有 `pgmote.db` 而對方還沒用過時，提示先執行 `pgmote copy-store` |

`tls.mode = "self_signed"`：首次啟動時產生金鑰與憑證存進資料目錄（權限 `0600`），主體別名含 `localhost`、監聽位址、`allowed_hosts`；啟動時在終端機印出憑證的 sha256 指紋。

## 📦 相依套件

P0 新增的相依套件，原因記在決策紀錄 D24。

| 套件 | 用途 | 使用的 crate |
| --- | --- | --- |
| `rusqlite`（內建 SQLite） | 本地儲存 | `server` |
| `argon2` | 密碼雜湊與 KEK 衍生 | `server` |
| `chacha20poly1305` | DEK 包裝與密文加解密 | `server` |
| `rand` | 設定碼、識別碼、nonce、鹽 | `server` |
| `zeroize` | 清除記憶體中的密碼與金鑰 | `server` |
| `subtle` | 常數時間比對 | `server` |
| `sha2` | 識別碼雜湊、行內腳本雜湊 | `server` |
| `base64` | 識別碼與政策雜湊的編碼 | `server` |
| `toml` | 讀設定檔 | `server` |
| `libc` | 判斷是否以 root 執行 | `server` |
| `rustls`、`tokio-rustls` | 對外監聽的 TLS | `server` |
| `rcgen` | 產生自簽憑證 | `server` |
| `tokio-postgres-rustls`、`webpki-roots` | 連到 PostgreSQL 的 TLS 與預設信任根 | `pg-core` |
| `rustls`、`zeroize`、`tokio` | TLS 設定、清除記憶體中的密碼、連線與逾時 | `pg-core` |
| `futures-util` | 處理查詢結果串流 | `pg-core`、`server` |
| `postgres-protocol` | 精靈把密碼算成 SCRAM 驗證碼；已是資料庫驅動的相依，不增加套件 | `pg-ops` |
| `hyper-rustls`、`hyper-util`、`http-body-util` | 呼叫 AI 服務（D59）與雲端服務（D65） | `server` |
| `quick-xml` | 讀 AWS 的 XML 回應（D65） | `server` |
| `ring` | 簽 Google 服務帳號的登入憑證（D65）、驗 OIDC 的簽章（D62）；本來就是 TLS 的相依 | `server` |
| `web-sys`、`wasm-bindgen`、`wasm-bindgen-futures`、`js-sys` | 串流讀取、檔案開啟與下載、編輯器橋接 | `frontend` |
| CodeMirror 6（`@codemirror/*`、`@lezer/highlight`） | SQL 編輯器；打包成同源腳本放進 repo，版本與雜湊記在清單檔 | `frontend` 的編輯器打包檔 |
| `esbuild` | 只在打包編輯器時使用，不進發行檔 | `frontend` 的編輯器打包檔 |

## 📋 驗收條件確認

人工驗收：照輸入操作，對照預期輸出。API 類用 `curl` 或瀏覽器開發者工具確認狀態碼。

### 1 骨架與啟動

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 1.1 | 預設設定啟動後 `GET /api/health` | 200；終端機顯示監聽 `127.0.0.1:8432` |
| 1.2 | 瀏覽器開首頁 | 載入前端；開發者工具無內容安全政策違規訊息 |
| 1.3 | `bind = "0.0.0.0:8432"`、`tls.mode = "off"` 啟動 | 拒絕啟動並印出原因 |
| 1.4 | `tls.mode = "self_signed"` 對外監聽啟動 | 啟動成功；印出憑證指紋；HTTPS 可連 |
| 1.5 | 以 root 啟動 | 拒絕啟動 |
| 1.6 | 檢查資料目錄與本地儲存檔權限 | `0700` 與 `0600` |
| 1.7 | 發行建置後跑體積檢查 | 執行檔 ≤ 30 MB |

### 2 登入

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 2.1 | 全新資料目錄啟動，查登入階段 | `setup_required`；終端機印出設定碼 |
| 2.2 | 正確設定碼加 12 字元密碼 | 201；cookie 帶 `HttpOnly` 與 `SameSite=Strict`；階段變 `authenticated` |
| 2.3 | 錯誤設定碼 | 401 `invalid_setup_code` |
| 2.4 | 正確設定碼加 11 字元密碼 | 422；管理員未建立 |
| 2.5 | 正確密碼登入 | 200；階段為 `authenticated` |
| 2.6 | 錯誤密碼連續 4 次 | 每次 401；回應時間逐次變長（約 0.5、1、2、4 秒） |
| 2.7 | 錯誤密碼第 5 次之後再試 | 429 `locked`，帶 `retry_after_secs` |
| 2.8 | 鎖定中輸入正確密碼 | 429；不登入 |
| 2.9 | 登出後用舊 cookie 呼叫 API | 401 |
| 2.10 | 變更密碼後用舊 cookie 呼叫；再用新密碼登入並開啟原有 `stored` 連線 | 舊 cookie 得 401；新密碼登入成功；連線仍可開啟 |
| 2.11 | 閒置逾時設為 1 分鐘，登入後等 2 分鐘 | API 回 401；該登入狀態的 link 已關閉 |
| 2.12 | 重啟程序後查登入階段 | `login_required`；登入前開啟 `stored` 連線不可行 |
| 2.13 | `pgmote reset-admin` 並確認 | 階段回到 `setup_required`；連線設定仍在，密碼模式變 `prompt` |

### 3 瀏覽器端防護

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 3.1 | `Host: evil.example` 的請求 | 403 `host_not_allowed` |
| 3.2 | 已登入，`Origin: http://evil.example` 的 POST | 403 `origin_rejected` |
| 3.3 | 已登入，不帶 `Origin` 與 `Sec-Fetch-Site` 的 POST | 403 `origin_rejected` |
| 3.4 | 已登入，`Content-Type: text/plain` 的 POST | 415 |
| 3.5 | 超過 2 MiB 的請求內容 | 413 |
| 3.6 | 檢查任一回應的標頭 | 含〈請求處理管線〉列出的安全標頭 |
| 3.7 | 資料表某格存 `<script>alert(1)</script>`，查詢後檢視結果 | 以文字顯示，腳本不執行 |
| 3.8 | 用另一個網頁的框架嵌入 pgMote | 瀏覽器拒絕顯示 |
| 3.9 | 未登入呼叫 `GET /api/connections` | 401 |
| 3.10 | 照 README 的範例放在 nginx（HTTPS）後面，用瀏覽器登入、查詢、匯入 5 MB 檔案、下載匯出、開終端機、跑超過 60 秒的查詢 | 都和直接連線相同；登入 cookie 帶 `Secure` |
| 3.11 | 經過 nginx 登入；自己另外帶 `X-Forwarded-For: 1.2.3.4` | 稽核記的是瀏覽器到 nginx 的位址，不是 1.2.3.4 |
| 3.12 | 沒設 `trusted_proxies` 時帶 `X-Forwarded-For` | 不採信，稽核記 TCP 對端 |
| 3.13 | 兩個來源經過同一個代理，其中一個一直輸錯密碼 | 只鎖定那一個來源 |
| 3.14 | 瀏覽器到 nginx 用 http | 403 `https_required` |
| 3.15 | `trusted_proxies` 填 `0.0.0.0/0` 或不是位址的內容 | 拒絕啟動並說明 |

### 4 連線管理

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 4.1 | 新增 `stored` 連線後列出 | 201；清單含該筆；回應不含密碼 |
| 4.2 | 用相同名稱再新增 | 409 `conflict` |
| 4.3 | 埠號 0、埠號 65536、`passfile` 模式缺路徑、只給用戶端憑證不給私鑰 | 各回 422 並指出欄位 |
| 4.4 | 修改埠號且 `password` 傳 `null` | 200；原密碼仍可用來開啟 |
| 4.5 | 刪除一個已開啟 link 的連線設定 | 200；該 link 與 tab 已關閉 |
| 4.6 | 開啟 `stored` 連線 | 201；回傳伺服器版本；列出 link 時看得到 |
| 4.7 | 開啟 `prompt` 連線但不帶密碼 | 422 |
| 4.8 | 開啟臨時連線後查連線設定清單 | link 建立；清單沒有新增項目 |
| 4.9 | 關閉 link 後用它的識別碼呼叫 | 404 |
| 4.10 | 用工具直接打開本地儲存檔看 `connections` | 找不到明文密碼 |
| 4.11 | 對遠端主機用 `ssl_mode = "prefer"` 開啟 | `ssl_downgraded` 為 `true`；狀態列顯示警告 |
| 4.12 | 開第 11 個 link | 429 `limit_reached` |

### 5 連線診斷

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 5.1 | 不存在的主機名稱 | 階段 `dns` |
| 5.2 | 主機存在但埠號沒有服務 | 階段 `tcp`、原因 `tcp_refused` |
| 5.3 | 錯誤密碼 | 階段 `auth`、原因 `password_wrong` |
| 5.4 | 來源未列在存取規則 | 階段 `hba`、原因 `hba_no_entry`；`suggested_rule` 含正確的資料庫、使用者、位址 |
| 5.5 | 不存在的資料庫 | 階段 `database`、原因 `database_missing` |
| 5.6 | 同時給 `connection_id` 與 `params` | 422 |

### 6 物件瀏覽器

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 6.1 | 逐層展開樹 | 七種物件都列得出來，與 `psql` 的 `\l` `\dn` `\dt` `\dv` `\di` `\df` `\du` 一致 |
| 6.2 | 取資料表、檢視、函式、索引的定義，在空資料庫執行 | 語句執行成功，建出結構相同的物件 |
| 6.3 | 取被檢視引用的資料表的相依關係 | `dependents` 含該檢視 |
| 6.4 | 搜尋 `ord` | 列出名稱含 `ord` 的物件，完全相符排最前 |
| 6.5 | 搜尋字串為 `'; DROP TABLE x; --`、空字串、101 字元 | 第一個回 200 且無副作用；後兩個回 422 |
| 6.6 | 名稱含雙引號與大寫的資料表，取定義 | 識別字正確加引號，語句可執行 |

### 7 SQL 工作區

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 7.1 | 開兩個 tab，各自建同名暫存表 | 互不影響 |
| 7.2 | 交易中關閉 tab 再開新 tab 查詢 | 未提交的變更不存在 |
| 7.3 | 執行回傳 10 列的查詢 | 顯示 10 列、欄位名稱、執行時間 |
| 7.4 | 列數上限 1000，執行回傳 1001 列的查詢 | 顯示 1000 列；`discarded` 為 1；畫面提示結果不完整 |
| 7.5 | 一次送兩個語句 | 兩個結果各自顯示 |
| 7.6 | 查詢不存在的資料表 | 顯示 SQLSTATE `42P01`、訊息、錯誤位置 |
| 7.7 | 同一 tab 執行中再送執行 | 409 `tab_busy` |
| 7.8 | 送空白 SQL | 422 |
| 7.9 | 執行 `SELECT pg_sleep(60)` 後取消 | 數秒內結束，顯示 SQLSTATE `57014` |
| 7.10 | 關閉自動提交，執行 UPDATE，再復原 | 交易狀態依序為 `in_tx`、`idle`；資料未變 |
| 7.11 | 交易進行中切換自動提交 | 409 `conflict` |
| 7.12 | 游標放在三個語句的第二個，按 Ctrl+Enter | 只執行第二個語句 |
| 7.13 | 匯出結果為 CSV 與 JSON | 檔案內容與畫面一致；含逗號、引號、換行的值正確跳脫 |
| 7.14 | 開啟本機 SQL 檔、修改、儲存 | 內容載入編輯器；下載的檔案含修改 |
| 7.15 | 含單格 2 MiB 文字的查詢 | 該格被裁切並有標記 |
| 7.16 | 開第 11 個 tab | 429 `limit_reached` |
| 7.17 | 交易進行中重新整理頁面 | SQL 分頁接回，交易狀態仍為 `in_tx` |

### 8 存取規則檢視

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 8.1 | 以 superuser 開啟檢視 | 規則依檔案順序列出 |
| 8.2 | 規則檔中後一條被前一條涵蓋 | 後一條標示被遮蔽，並指出遮蔽它的行號 |
| 8.3 | 以一般帳號開啟檢視 | 403 `hba_permission_denied`，附提示 |

### 9 使用者與網段精靈

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 9.1 | 預覽 `readwrite`、網段 `203.0.113.0/24` | 語句與規則行正確；密碼顯示為 `'***'` |
| 9.2 | 伺服器只監聽本機時預覽外部網段 | `warnings` 含 `listen_local_only` |
| 9.3 | 使用者名稱 `pg_x`、網段 `203.0.113.5/24`、認證方式 `trust`、不存在的 schema | 各回 422 並指出欄位 |
| 9.4 | 執行後用新帳號從本機連線並讀寫資料表 | 讀寫成功；伺服器上儲存的是 SCRAM 驗證碼 |
| 9.5 | 使用者名稱含雙引號執行 | 建出名稱完全相同的角色，無其他副作用 |

### 10 稽核

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 10.1 | 做完登入失敗、登入成功、新增連線、執行 `DROP TABLE` 後查稽核 | 四筆都在，由新到舊；`DROP TABLE` 那筆只有關鍵字與資料庫名稱 |
| 10.2 | 用工具直接對本地儲存檔更新或刪除當天的稽核紀錄 | 被觸發器拒絕 |
| 10.3 | 在稽核紀錄與程序日誌中搜尋測試用的密碼字串 | 找不到 |

### 11 介面基礎

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 11.1 | 切換深色主題後重新整理；`row_limit` 設 99 | 主題維持；99 回 422 |
| 11.2 | 按 Ctrl+K 輸入資料表名稱後按 Enter | 開啟該資料表的定義分頁 |
| 11.3 | 只用鍵盤完成：開分頁、輸入查詢、執行、切換分頁 | 全程不需滑鼠 |

### 12 Phase 0 原型

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 12.1 | 套用合法的新規則 | 套用成功；新規則生效；備份檔存在 |
| 12.2 | 套用伺服器會回報錯誤的規則內容 | 失敗為「檔案被拒」；規則檔內容與套用前相同 |
| 12.3 | 套用會擋掉自己的規則 | 失敗為「驗證失敗」；規則檔已還原且舊規則已重新載入；原帳號仍連得上 |
| 12.4 | 60 欄、100 萬列的假資料在表格原型中快速捲動 | 捲動不卡頓；可捲到最後一列 |
| 12.5 | 在 GitHub 上推一次提交 | CI 的編譯、格式、lint、體積、漏洞與授權檢查都通過 |

### 13 存取規則安全套用（P1）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 13.1 | 規則檔與 pgMote 在同一台主機且可寫 | `mode` 為 `same_host`，附內容與雜湊 |
| 13.2 | 以一般帳號、或 pgMote 看不到該路徑 | `mode` 為 `sql_only`，`reason` 對應原因 |
| 13.3 | 預覽加一行規則、加一行語法錯誤 | 前者差異只有一行新增；後者 `errors` 指出行號 |
| 13.4 | 套用合法的新規則 | 200；新規則生效；備份檔只有擁有者可讀寫；稽核有 `hba.applied` |
| 13.5 | 套用會擋掉 pgMote 自己的規則 | 502 `verify_failed`、`restored` 為真；原連線仍可用 |
| 13.6 | 讀取後有人改了檔案再套用 | 409 `hba_file_changed`，檔案不動 |
| 13.7 | 套用伺服器會拒絕的內容 | 502 `file_rejected`；規則檔內容與套用前相同 |
| 13.8 | 同機模式下精靈完成後直接加入規則檔，檔中已有涵蓋該網段的 reject | 新規則插在 reject 之前；套用成功 |
| 13.9 | 監聽位址已修改但未重啟時執行精靈 | 結果含 `listen_pending_restart` 警告 |

### 14 資料表瀏覽與編輯（P1）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 14.1 | 開啟 2500 列的資料表 | 每頁 500 列，可翻到最後一頁；超過 4000 字元的儲存格標示截斷 |
| 14.2 | 依金額過濾並依日期倒序 | 只出現符合條件的列且順序正確；欄位名稱含特殊字元也正確 |
| 14.3 | 開啟沒有主鍵的資料表或檢視 | 可瀏覽、不可編輯，顯示原因 |
| 14.4 | 修改一格、新增一列、刪除一列後儲存 | 三種變更都生效；稽核有 `data.edited` |
| 14.5 | 儲存前別人已改了同一格 | 409 `row_changed`；整批都沒有寫入 |
| 14.6 | 把某格設為 NULL、在 JSON 欄位輸入不合法的 JSON | 前者寫入 NULL；後者在送出前被擋下 |
| 14.7 | 修改後的值不符合欄位型別 | 502 `pg_error`；整批已復原 |
| 14.8 | SQL 分頁執行單表查詢後編輯結果 | 可修改並儲存；多表合併的查詢顯示不可編輯的原因 |

### 15 建立精靈（P1）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 15.1 | 建立資料表：自動編號主鍵、可空文字欄位、預設值 | 預覽語句正確；名稱一律加引號 |
| 15.2 | 建立唯一索引並選 CONCURRENTLY | 預覽為 `CREATE UNIQUE INDEX CONCURRENTLY` |
| 15.3 | 型別填 `int); DROP TABLE x; --`、欄位名稱重複 | 422；不執行任何語句 |
| 15.4 | 建立 schema 並指定擁有者 | 預覽含 `AUTHORIZATION` |
| 15.5 | 執行 15.1 到 15.4 | 物件建立成功；稽核有 `ddl.created` |
| 15.6 | 建立已存在的名稱 | 502 `pg_error`，訊息來自資料庫 |

### 16 查詢工具進階（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 16.1 | 在 SQL 分頁輸入 `SELECT * FROM app.` | 提示 app 下的資料表；輸入資料表別名加點後提示欄位 |
| 16.2 | 對單表查詢看執行計畫 | 圖形、表格、統計三種檢視；不實際執行 |
| 16.3 | 勾選實際執行看 `DELETE` 的計畫 | 顯示實際時間與列數；資料沒有被刪除 |
| 16.4 | 執行幾個語句後打開歷史 | 新到舊列出，可搜尋，點一下放回編輯器 |
| 16.5 | 執行 `ALTER ROLE x PASSWORD '…'` | 歷史只記「含密碼，內容未保存」，找不到密碼 |
| 16.6 | 新增常用語句並綁 `Alt+1` | 在編輯器按 `Alt+1` 插入語句；重複綁定回 409 |
| 16.7 | 格式化一段單行查詢 | 子句分行、關鍵字大寫；字串與註解內容不變 |
| 16.8 | 執行會 `RAISE NOTICE` 的語句 | 訊息分頁依序顯示通知與層級 |
| 16.9 | 對查詢結果畫圖 | 選類別欄與數值欄，畫出長條圖或折線圖 |

### 17 結構類物件（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 17.1 | 展開 schema | 多出序列、型別、Domain、具體化檢視、定序、擴充統計六組，各自列出物件 |
| 17.2 | 展開分割表與一般資料表 | 分割表列出分割區與範圍；資料表下有索引、約束、規則三組 |
| 17.3 | 展開資料庫與連線 | 資料庫下有擴充套件與轉型；連線下有表空間 |
| 17.4 | 對序列、列舉型別、Domain、擴充套件、具體化檢視、定序、擴充統計各做一次建立 | 預覽語句正確、名稱一律加引號；執行後出現在樹中 |
| 17.5 | 對檢視送出 `alter_sequence` | 422；不執行任何語句 |
| 17.6 | 檢查條件填 `true); DROP TABLE x; --` | 422 或 502，資料表 x 仍存在 |
| 17.7 | 對資料表新增檢查、唯一、外鍵約束，再驗證與刪除 | 預覽為 `ALTER TABLE … ADD CONSTRAINT`，執行成功 |
| 17.8 | 分割表新增分割區、卸離、再掛回 | 分割區清單隨之變動 |
| 17.9 | 每種物件看 SQL 定義 | 定義可直接在空資料庫重放 |
| 17.10 | 刪除有相依物件的序列，不勾連帶刪除 | 502 `pg_error`，提示有物件依賴它 |
| 17.11 | 改名、改擁有者、搬 schema、加註解 | 定義隨之更新 |
| 17.12 | 執行任一操作 | 稽核有 `ddl.changed`，含操作名稱與物件名稱 |

### 18 程式類物件（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 18.1 | 在 schema 建立函式、程序、觸發函式 | 樹中的函式、程序、觸發函式三組各多一個；定義可重放 |
| 18.2 | 函式本體含 `$$` | 預覽改用其他錢號標籤，執行成功 |
| 18.3 | 對資料表建立觸發器，函式填一般函式 | 422，提示必須回傳 trigger |
| 18.4 | 停用再啟用觸發器 | 觸發器清單標示已停用，再啟用後標示消失 |
| 18.5 | 建立、停用、刪除事件觸發器 | 資料庫下事件觸發器清單隨之變動 |
| 18.6 | 展開資料庫的程序語言 | 列出 plpgsql 等語言與是否可信任 |
| 18.7 | 觸發器、事件觸發器、語言看 SQL 定義 | 定義可直接在空資料庫重放 |
| 18.8 | 參數填 `int); DROP TABLE x; --` | 422，資料表 x 仍存在 |

### 19 安全與複寫類物件（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 19.1 | 對資料表建立原則，指定角色、USING 與 WITH CHECK | 資料表下的原則清單多一筆；定義可重放 |
| 19.2 | 開啟資料表的列層級安全與強制模式 | 資料表定義多出 `ENABLE`／`FORCE ROW LEVEL SECURITY` |
| 19.3 | 建立指定資料表的發布，再加入、移除資料表 | 發布定義的資料表清單隨之變動 |
| 19.4 | 建立全部資料表的發布 | 定義為 `FOR ALL TABLES` |
| 19.5 | 建立不連線的訂閱，連線字串含密碼 | 訂閱清單多一筆；SQL 定義看不到密碼 |
| 19.6 | 啟用與停用訂閱 | 清單標示隨之變動 |
| 19.7 | 原則的角色填 `x; DROP TABLE y` | 422，資料表 y 仍存在 |

### 20 外部資料類物件（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 20.1 | 安裝 postgres_fdw 後展開資料庫 | 外部資料包裝器列出 postgres_fdw |
| 20.2 | 建立外部伺服器與含密碼的使用者對應 | 伺服器下列出使用者對應；SQL 定義看不到密碼 |
| 20.3 | 建立外部資料表並查詢 | 查到來源資料表的內容 |
| 20.4 | 從外部伺服器匯入 schema，只匯入指定資料表 | 目標 schema 多出對應的外部資料表 |
| 20.5 | 修改伺服器選項：新增、改值、移除 | 預覽依現有選項產生 `ADD`、`SET`、`DROP` |
| 20.6 | 選項名稱填 `a') ; DROP TABLE x; --` | 名稱加引號後由資料庫拒絕或 422，資料表 x 仍存在 |
| 20.7 | 外部伺服器、外部資料表看 SQL 定義 | 定義可直接在已安裝 postgres_fdw 的空資料庫重放 |

### 21 全文檢索類物件（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 21.1 | 複製 english 建立全文檢索設定 | schema 下的設定清單多一筆；定義含所有詞元對應 |
| 21.2 | 用 simple 樣板建立含停用詞選項的字典 | 字典清單多一筆；`to_tsvector` 用新設定可查 |
| 21.3 | 設定新增、取代、移除詞元對應 | 預覽為 `ALTER TEXT SEARCH CONFIGURATION … MAPPING`，定義隨之變動 |
| 21.4 | 字典修改選項 | 預覽為 `ALTER TEXT SEARCH DICTIONARY … (…)` |
| 21.5 | 展開 pg_catalog | 列出內建的設定、字典、解析器、樣板 |
| 21.6 | 設定與字典看 SQL 定義 | 定義可直接在空資料庫重放 |

### 22 維護與物件操作（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 22.1 | 對資料表執行 VACUUM（含 ANALYZE） | 成功；`pg_stat_user_tables` 的最後清理時間更新 |
| 22.2 | 對資料庫執行 ANALYZE | 成功 |
| 22.3 | 對索引、資料表執行 REINDEX，含 CONCURRENTLY | 成功 |
| 22.4 | 依指定索引 CLUSTER 資料表 | 成功；該索引標為叢集索引 |
| 22.5 | TRUNCATE 有外鍵參照的資料表，不勾連帶 | 502；勾連帶與重設序號後成功，序號從 1 開始 |
| 22.6 | 重設資料表統計 | 該表的掃描次數歸零 |
| 22.7 | 對檢視送出 `vacuum` | 422 |

### 23 資料匯入與匯出（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 23.1 | 匯出資料表為含標題的 CSV | 下載檔第一行是欄名，列數與資料表相同 |
| 23.2 | 只匯出兩個欄位、分隔符號 `;` | 每行兩個值、以 `;` 分隔 |
| 23.3 | 以 BIG5 編碼匯出中文資料 | 檔案內容是 BIG5 位元組 |
| 23.4 | 匯入含標題的 CSV | 回傳列數；資料表多出相同筆數 |
| 23.5 | 分隔符號填兩個字元 | 422 |
| 23.6 | 匯入的第 3 列型別錯誤，錯誤處理為停止 | 502，訊息指出第 3 列；資料表筆數不變 |
| 23.7 | 同上，錯誤處理為略過（PostgreSQL 17 以上） | 成功，只寫入正確的列；PostgreSQL 14 回 422 |
| 23.8 | 執行匯入與匯出 | 稽核有 `data.imported`、`data.exported`，含物件名稱與列數 |
| 23.9 | 以二進位格式匯出；二進位加上標題列 | 前者下載 `.bin` 檔；後者 422 |
| 23.10 | 匯出選「全部欄位都加引號」 | 每個值都有引號 |
| 23.11 | 匯入時指定空字串與空值的處理欄位、預設值字串 | 依設定寫入空字串、空值、欄位預設值；PostgreSQL 14 的預設值字串回 422 |
| 23.12 | 略過錯誤並記錄；略過上限 1 而檔案有 2 列錯誤 | 前者的輸出列出略過的列；後者整批不寫入 |

### 24 權限管理（P2）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 24.1 | 建立可登入、有密碼、屬於某群組的角色 | 語句中的密碼是 SCRAM 驗證碼；新角色可用該密碼登入 |
| 24.2 | 修改角色屬性與連線上限，再改密碼 | 角色屬性隨之變動；新密碼可登入 |
| 24.3 | 把角色加入群組、再移出 | 成員關係隨之變動 |
| 24.4 | 對 schema 批次授權全部資料表的 SELECT 給兩個角色 | 兩個角色都能查詢該 schema 的每張資料表 |
| 24.5 | 對序列授權 TRIGGER | 422，不執行 |
| 24.6 | 設定 schema 的預設權限，之後新建資料表 | 新資料表自動帶有授權 |
| 24.7 | 把角色擁有的物件轉給另一個角色，再清除並刪除角色 | 物件擁有者改變；角色刪除成功 |
| 24.8 | 撤銷授權 | 角色不能再查詢 |

### 25 背景程序監看（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 25.1 | 以背景程序對資料表 VACUUM VERBOSE | 202；清單出現 running 或 succeeded 的維護程序 |
| 25.2 | 讀取該程序詳情 | 狀態 succeeded，輸出含伺服器的進度訊息 |
| 25.3 | 以背景程序執行建立 schema | 422，不執行 |
| 25.4 | 背景執行一個長時間的維護操作後終止 | 狀態 cancelled；對已結束的程序再終止回 409 |
| 25.5 | 匯入與匯出資料 | 清單出現 import、export 程序，匯入的輸出含列數 |
| 25.6 | 清除已結束的程序；換另一個登入狀態讀取 | 清單不再出現；其他登入狀態讀取回 404 |

### 26 備份與還原（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 26.1 | 讀取工具偵測結果 | 列出 pg_dump、pg_dumpall、pg_restore、psql 的路徑與版本 |
| 26.2 | 備份單一資料庫為自訂格式 | 背景程序完成，備份檔清單出現新檔，輸出含工具進度 |
| 26.3 | 只備份一個 schema 的結構 | 純文字檔只有該 schema 的建立語句，沒有資料 |
| 26.4 | 備份全域物件 | 檔案含角色建立語句 |
| 26.5 | 範圍為 globals 卻選自訂格式；schema 名稱含 `;` 與換行 | 前者 422；後者只當成名稱傳給工具，不執行其他指令 |
| 26.6 | 下載備份檔；檔名帶 `../` | 下載內容與伺服器上的檔案相同；後者 422 |
| 26.7 | 上傳備份檔後還原到另一個空資料庫 | 背景程序完成，資料表與筆數相同 |
| 26.8 | 還原中終止 | 狀態 cancelled，工具程序結束 |
| 26.9 | 刪除備份檔 | 清單不再出現；稽核有建立、還原、刪除紀錄 |
| 26.10 | 備份時排除資料表、只留結構、只要後段、改用 INSERT 寫法 | 檔案內容與選項相符 |
| 26.11 | 只備份角色、只備份表空間、整台略過一個資料庫 | 檔案內容與選項相符 |
| 26.12 | 開關填清單外的名稱、名稱以減號開頭、壓縮 10、整台指定 schema | 皆 422 |
| 26.13 | 上傳含主機指令、讀寫檔案、管線、反引號、切換到別台主機的 SQL 檔並還原 | 還原失敗，pgMote 主機沒有多出檔案 |
| 26.14 | 用 18 以上的工具還原到 PostgreSQL 14，純文字與自訂格式各一次 | 成功，內容相同 |
| 26.15 | 自訂格式同時 2 個工作還原前段與資料，再只還原主鍵 | 前者沒有主鍵；後者補上 |
| 26.16 | 目錄格式用 4 個工作備份，再用 4 個工作還原到空資料庫 | 兩邊筆數相同；清單顯示一個項目與合計大小 |
| 26.17 | 下載目錄格式的備份，解開後用官方工具列內容 | tar 解得開，官方工具讀得到 |
| 26.18 | 上傳、建資料夾、改名、匯出成 `.pgdir` 結尾，或存取裡面的檔案 | 皆 422，備份內容沒有變 |
| 26.19 | 目錄格式備份或還原做到一半終止 | 工具與它開的子程序都結束，資料庫端的語句停止，沒有留下檔案 |
| 26.20 | 其他格式填 `jobs`、工作數 0 或 65 | 皆 422 |
| 26.21 | pg_restore 是有漏洞的版本時還原自訂、tar、目錄格式 | 422 並說明要更新到哪一版；純文字還原與備份不受影響；備份頁標出這個工具 |

### 27 伺服器參數管理（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 27.1 | 列出參數 | 含 work_mem、max_connections；前者 `reload`、後者 `restart` |
| 27.2 | 把 work_mem 改成 16MB 並套用 | 重新連線後 `SHOW work_mem` 為 16MB；稽核有 `settings.changed` |
| 27.3 | 把 max_connections 改成 120 | 預覽列出需要重啟；套用後 `pending_restart` 為 true，實際值不變 |
| 27.4 | 參數名稱不存在；enum 參數填不在清單的值；值含換行 | 皆 422 |
| 27.5 | 值為 `'; DROP TABLE t; --` 的字串參數 | 值原樣寫入參數或被資料庫拒絕，不執行其他語句 |
| 27.6 | 把前面改過的參數恢復預設 | 自動設定檔不再有這些參數 |

### 28 即時監控（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 28.1 | 讀取統計快照兩次 | 第二次的交易累計大於等於第一次；連線數與 max_connections 合理 |
| 28.2 | 監控頁開著 10 秒 | 連線數、交易率、快取命中率的圖持續更新 |
| 28.3 | 另一條連線執行 `pg_sleep(60)` | session 清單出現該查詢，狀態 active |
| 28.4 | 兩條連線搶同一列的鎖 | 被擋的 session 顯示 blocked_by；鎖定清單有未取得的鎖 |
| 28.5 | 取消執行中的 `pg_sleep` | 對方的語句被取消，連線仍在 |
| 28.6 | 終止 session | 對方連線中斷；稽核有紀錄 |
| 28.7 | 讀取日誌（容器未開 logging_collector） | content 為空，note 說明原因 |
| 28.8 | 讀統計帶 `sizes=false` | 資料庫大小與 WAL 大小是空值，其餘照常；監控頁每 30 秒才算一次大小，中間沿用上一次的 |
| 28.9 | 開啟連線看總覽 10 秒 | 連線數、每秒交易、每秒讀取與寫入的列持續更新 |
| 28.10 | 總覽切到 SQL 分頁或別的功能頁 | 不再送統計請求；切回來重新開始畫 |

### 29 伺服器層操作（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 29.1 | 讀取伺服器狀態 | in_recovery 為 false，wal_level 與使用者正確 |
| 29.2 | 重載設定 | 200；稽核有紀錄 |
| 29.3 | 建立還原點 `before-29` | 回傳 LSN；稽核有名稱 |
| 29.4 | 還原點名稱 64 位元組或含換行 | 422 |
| 29.5 | 在主伺服器暫停重播 | 409 |
| 29.6 | 變更連線角色密碼（儲存密碼的連線） | 新密碼可登入、舊密碼不行；link 已關閉；重新開啟連線成功 |
| 29.7 | 密碼空白 | 422 |

### 30 ERD 關聯圖（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 30.1 | 讀取含外鍵的 schema | 每張表與欄位、主鍵與外鍵標記、關聯線都正確 |
| 30.2 | 外鍵指向其他 schema | 被參照的表以 external 出現 |
| 30.3 | 設計兩張新表與一條關聯 | 產生兩個 CREATE TABLE 與一個 ADD FOREIGN KEY，名稱都加引號 |
| 30.4 | 關聯的欄位不存在；兩邊欄位數不同 | 422 |
| 30.5 | 表名含 `"; DROP TABLE x; --`；型別含 `;` | 前者只建出同名表；後者 422 |
| 30.6 | 執行設計，其中第二句會失敗 | 502 指出第幾句；第一張表也沒有建立 |
| 30.7 | 開啟 ERD 頁選 schema | 表、欄位、關聯線顯示；可拖曳；匯出 SVG 可下載 |
| 30.8 | 表名含 `<script>` 標籤 | 圖上顯示為文字，不會執行 |

### 31 SSH 遠端設定檔管理（P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 31.1 | 儲存、讀取、刪除 SSH 設定 | 讀取不含私鑰與密碼，只有是否已設定；資料庫檔裡找不到明文 |
| 31.2 | 探測主機後確認指紋 | 指紋與主機上 ssh-keygen 算出的相同；確認後 trusted 為 true |
| 31.3 | 沒確認指紋就讀遠端檔 | 409 `ssh_host_unknown` |
| 31.4 | 主機金鑰換掉後讀遠端檔 | 409 `ssh_host_changed`，附新舊指紋；沒有送出憑證；稽核有紀錄 |
| 31.5 | 讀存取規則檔與參數檔 | 內容與主機上的檔案相同 |
| 31.6 | 加一條合法規則後套用 | 遠端檔已更新、有備份檔、資料庫已重載並看得到新規則 |
| 31.7 | 套用語法錯的內容；套用會把自己擋在外面的規則 | 前者不寫入；後者自動還原，遠端檔與原本相同 |
| 31.8 | `{file}` 給其他值或路徑片段 | 404 或 422，不讀任何檔案 |
| 31.9 | 私鑰錯誤、密碼錯誤 | 502 說明驗證失敗；日誌沒有憑證 |
| 31.10 | 兩邊同時改同一個檔 | 後套用的回 409 |

### 32 結構比對（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 32.1 | 兩個內容相同的 schema | 全部 same，腳本沒有修改語句 |
| 32.2 | 來源多一張有索引與外鍵的表 | only_source；腳本含建立語句、索引與外鍵 |
| 32.3 | 目標多一張表；include_drops 為 false 與 true | 前者 DROP 是註解，後者是語句；destructive 為 true |
| 32.4 | 同一張表：來源多一欄、改型別、改不可為空、改預設值 | 各自對應的 ALTER 語句 |
| 32.5 | 檢視與函式定義不同 | CREATE OR REPLACE |
| 32.6 | 把 include_drops 的腳本在目標執行後再比一次 | 全部 same |
| 32.7 | 來源在 PostgreSQL 18、目標在 14 | 能比對；同樣內容判為 same |
| 32.8 | 來源與目標相同；別人的連線代號 | 422；404 |
| 32.9 | 表名與欄位名含雙引號、單引號、分號 | 腳本裡名稱都加引號；執行後再比全部 same，標記表還在 |
| 32.10 | 來源多一張有外鍵的表、同一張表多一欄 | diagram 有該表 only_source、該欄 only_source、外鍵 only_source |
| 32.11 | 切到「圖」 | 預設只畫有差異的表，顏色依狀態；勾「顯示相同」後畫全部；點方塊下方顯示該物件定義 |
| 32.12 | 同步腳本按「在 SQL 分頁開啟」 | 工作區出現目標連線的 SQL 分頁，內容等於腳本，沒有自動執行 |
| 32.13 | 物件 SQL 定義按「在 SQL 分頁開啟」 | 開在該物件的連線與資料庫，內容等於定義 |

### 33 網頁版 psql 終端機（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 33.1 | 設定檔沒開；讀狀態、開終端機 | enabled 為 false；開啟回 403 |
| 33.2 | 開啟後讀輸出 | 出現 psql 的提示字元，例如 `shop=# ` |
| 33.3 | 輸入 `select 1;`、`\dt`、`\x`、`\timing` | 輸出與本機 psql 相同 |
| 33.4 | 輸入 `\! ls`、`\copy t to '/tmp/x'`、`\o /tmp/x`、`\g /tmp/x`、`\c postgres`、`\i /etc/passwd`、含反引號的行、`\set PROMPT1 x`、`\gset` | 都回 422，psql 沒收到；稽核有 terminal.blocked |
| 33.5 | `select pg_sleep(30);` 後送中斷 | 數秒內出現取消訊息，提示字元回來 |
| 33.6 | `\password` | 輸出 secret 為 true，輸入框遮蔽，密碼不出現在輸出 |
| 33.7 | `\q` | running 變 false；再送輸入回 409 |
| 33.8 | 關閉終端機 | psql 子程序結束，暫存目錄刪除；再讀輸出回 404 |
| 33.9 | 別的登入狀態讀同一個終端機代號 | 404 |
| 33.10 | 開第 4 個終端機 | 422 |

### 34 預存程序除錯器（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 34.1 | 沒建擴充套件時讀狀態、開除錯 | installed 為 false；開除錯回 422 並說明要先建立 |
| 34.2 | 直接模式除錯 `add(a int, b int)` | 停在第一個語句，變數有 a、b |
| 34.3 | 逐步執行到結束 | status 為 finished，result 是正確結果 |
| 34.4 | 在後面一行設中斷點後 continue | 停在那一行 |
| 34.5 | 改變數值後繼續 | 結果反映新值 |
| 34.6 | 函式呼叫另一個 PL/pgSQL 函式，step_into | 堆疊兩層；select_frame 能看上一層的變數 |
| 34.7 | 間接模式，另一個連線呼叫該函式 | status 從 waiting 變 paused |
| 34.8 | 程序（CALL）與有預設參數的函式 | 都能除錯 |
| 34.9 | 停止 | 目標的查詢被中止，兩條連線都關閉（`pg_stat_activity` 查不到） |
| 34.10 | 別的登入狀態讀同一個代號；開第 3 個階段 | 404；422 |
| 34.11 | 除錯中重新整理除錯器頁 | 分頁接回原來的階段，狀態不變 |

### 35 幾何檢視（P4）

| # | 操作 | 預期 |
|---|---|---|
| 35.1 | 執行 `select 'POINT(1 2)'::geometry` | 出現「幾何」切換，畫出一個點，標示 SRID 0 |
| 35.2 | 線、有內環的面、三種 Multi、GeometryCollection 各一列 | 都畫得出，面的內環是洞 |
| 35.3 | geography 欄位，SRID 4326 | 畫得出，標示 4326 |
| 35.4 | 有 NULL、空幾何、CircularString 的列 | 略過，並列出列數與原因 |
| 35.5 | 兩種 SRID 混在一起 | 只畫多數的那種，另一種列為略過 |
| 35.6 | 1 萬個點 | 3 秒內畫完；可拖曳、滾輪縮放、回到全圖 |
| 35.7 | 點一個形狀 | 下方顯示該列其他欄位的值 |
| 35.8 | 資料表的資料分頁有 geometry 欄位 | 一樣能切換 |
| 35.9 | 含 Z 座標的點 | 照平面畫，不報錯 |
| 35.10 | 一般文字、雜湊值、bytea 欄位 | 不出現「幾何」切換 |

### 44 多國語系（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 44.1 | 偏好設定切到英文、簡中 | 重新載入後各頁的固定文字都是該語系 |
| 44.2 | 英文下送出錯誤的欄位值 | 欄位錯誤是英文 |
| 44.3 | 英文下觸發帶參數的錯誤 | 訊息是英文，參數正確 |
| 44.4 | 執行 `select 1/0` | 顯示 PostgreSQL 原文 |
| 44.5 | 瀏覽器語言是英文的新使用者 | 登入頁就是英文 |
| 44.6 | 執行語系檢查 | 沒有未包的字串、沒有缺漏的鍵、參數數量相同 |
| 44.7 | 偏好設定送出不存在的語系代碼 | 422，欄位 `language` |

### 48 介面改版（P4）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 48.1 | 登入後看功能列 | 九個功能頁分成四組，每個都有圖示與文字；目前頁面有標示 |
| 48.2 | 點頂列搜尋或按 Ctrl+K | 開啟指令面板；主題、教學、帳號在頂列右側 |
| 48.3 | 展開一個 schema | 只列有物件的種類並標數量，其餘收進「其他種類」；數量與展開後的筆數相同 |
| 48.4 | 開啟連線 | 總覽顯示大小、數量、連線、快取命中率與資料庫地圖 |
| 48.5 | 點地圖上的一塊 | 開啟那張表；從點連線算起共 2 步 |
| 48.6 | 有無效索引、沒主鍵、外鍵沒索引的表 | 列在「需要留意」，點了開該物件 |
| 48.7 | 另一條連線把表鎖住時看總覽 | 2 秒內顯示估計大小並標示 |
| 48.8 | 資料表的「結構」分頁 | 欄位標出主鍵、外鍵、唯一；大小分成資料、索引、大型欄位；外鍵可點過去 |
| 48.9 | 相依關係 | 左邊是它依賴的、右邊是依賴它的，點節點開該物件；下方清單內容相同 |
| 48.10 | 監控圖 | 有刻度與目前值，滑過顯示該點的時間與數值 |
| 48.11 | 淺色與深色主題 | 文字對比 4.5:1 以上，圖示與圖形 3:1 以上 |
| 48.12 | 視窗寬 1024 | 沒有元素重疊或被裁掉 |
| 48.13 | 跑完整導覽 | 亮框都對到元素 |
| 48.14 | 滑過標題旁的 ⓘ；點一下再移開；按 Esc | 顯示說明手冊；固定不消失；關閉並把焦點還給圖示 |
| 48.15 | 用腳本量各頁文字 | 沒有小於 16px 的文字 |
| 48.16 | 拖曳連線側欄邊線、點兩下、收起；收合功能列 | 寬度在 240 到 640 之間；還原預設；重新整理後維持 |
| 48.17 | 用開發腳本啟動後打開網頁 | 直接進工作區；別的網站發出的請求與正式版都不會自動登入 |
| 48.18 | 連續快速換頁、查詢執行中關分頁、監控更新中登出 | 畫面照常可用，主控台沒有錯誤 |
| 48.19 | SQL 分頁按 Ctrl+Enter，macOS 另按 ⌘Enter | 都執行游標所在語句 |
| 48.20 | 在操作表單填好欄位後停手 | 半秒後列出語句與確認按鈕；欄位不完整時不跳錯誤 |
| 48.21 | 預覽還沒回來就再改表單 | 只顯示最後一次內容的語句，不會出現舊語句 |
| 48.22 | 選「刪除」這類危險操作 | 不自動預覽，要自己按「預覽語句」 |
| 48.23 | 連上的資料庫不是清單第一個時開備份頁 | 資料庫欄位顯示連線的資料庫，和實際備份的一致；換連線後跟著換 |
| 48.24 | 指令面板打完名稱立刻按 Enter | 開啟這次輸入找到的第一個物件 |
| 48.25 | 視窗寬 390 | 頂列不超出畫面；連線側欄浮在內容上層，開了分頁或點內容就收起；SQL 分頁可以整頁捲動，結果區看得到 |

### 36 AI 功能（P4）

| # | 操作 | 預期 |
| --- | --- | --- |
| 36.1 | 設定檔沒開 | 100 的 `enabled` 為 false；101 到 105 都 403；畫面說明怎麼開 |
| 36.2 | 存金鑰後讀設定、搜尋資料庫檔 | `configured` 為 true；回應與檔案都找不到金鑰明文；刪除後變 false |
| 36.3 | 問「每個客戶的訂單數」 | 回傳 SQL 與說明，畫面不自動執行 |
| 36.4 | 試跑 `DELETE`、兩個語句、`COPY … TO PROGRAM`、`pg_terminate_backend` | 都 422，資料與連線不變；在 `WITH` 裡改資料回 502 且資料不變 |
| 36.5 | 試跑超過 1000 列 | 只回 1000 列，`truncated` 為 true |
| 36.6 | 計畫建議、安全報告、效能報告 | 都有內容；附的 SQL 只能放進 SQL 分頁 |
| 36.7 | 檢查假伺服器收到的請求 | 只有上面列的種類；沒有資料列、註解、函式本體、密碼 |
| 36.8 | 位址設成 `http://example.com`；設成 `http://127.0.0.1:…` | 拒絕啟動並說明；可以啟動 |
| 36.9 | AI 服務回 401、429、529、轉址、不是 JSON、超過時限 | 502 或 504，訊息說明原因，不含金鑰 |
| 36.10 | 回覆含 `<script>` | 當文字顯示，不執行 |
| 36.11 | 沒有 `ai` 權限的帳號；有 `ai` 但不是管理員的帳號改設定 | 403；畫面沒有 AI 按鈕；設定唯讀 |

### 37 多人帳號與角色權限（P5）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 37.1 | 用舊版資料目錄啟動 | 自動升級並留下備份檔；`admin` 用原密碼登入，原有連線、已存密碼、SSH 設定都能用 |
| 37.2 | 管理員建立開發者帳號 dev，dev 登入 | 只能改密碼或登出，其他端點回 403 `password_change_required`；改完重新登入後可用 |
| 37.3 | dev 與 admin 各自建連線、偏好、歷史、常用語句 | 互相看不到；直接用對方的識別碼存取回 404 |
| 37.4 | 用沒有權限的帳號逐條呼叫權限表列出的端點 | 全部 403；權限表涵蓋每一條路由 |
| 37.5 | 自訂角色只給備份 | 可以備份，不能開終端機；有帳號使用時不能刪除 |
| 37.6 | 換 dev 的角色、修改 dev 所用角色的權限 | dev 的登入狀態立刻失效 |
| 37.7 | 停用、降級最後一個管理員；停用或刪除自己 | 409 |
| 37.8 | 刪除 dev 並把連線轉給 admin；另一次選一起刪除 | 轉移後 admin 看得到且已存密碼可用；一起刪除時連線消失 |
| 37.9 | 看稽核紀錄並依帳號篩選 | 每筆都有帳號名稱；沒有 `audit.view` 的帳號回 403 |
| 37.10 | 還有其他帳號時執行 `pgmote reset-admin` | 只重設 `admin`；其他帳號與連線保留；其他帳號登入後 `admin` 再登入，已存密碼恢復可用 |
| 37.11 | 帳號名稱重複（大小寫不同）、含空白、33 個字元 | 409、422、422；32 個字元成功 |
| 37.12 | 沒有 `host.files` 的帳號用密碼檔或服務檔 | 新增、修改、測試、開啟都回 403，不讀取檔案 |
| 37.13 | 不存在的帳號、停用的帳號、錯誤密碼登入 | 都是同樣的 401 與訊息，回應時間相近 |

### 38 兩階段驗證（P5）

| # | 操作 | 預期 |
|---|---|---|
| 38.1 | 啟用驗證器，登出再登入 | 拿到 10 組備用碼；登入要多一步驗證碼 |
| 38.2 | 只通過密碼時呼叫其他端點 | 401 |
| 38.3 | 同一組驗證碼用第二次 | 401 |
| 38.4 | 用備用碼登入，再用同一組 | 第一次成功且剩餘數減 1；第二次 401 |
| 38.5 | 用信箱驗證碼啟用與登入；用過期、舊的、別次登入的碼；60 秒內重寄 | 都成功；401；429 |
| 38.6 | 連錯 5 次；中間重新輸入密碼 | 進入節流；重新輸入密碼不會讓次數歸零 |
| 38.7 | 規定要啟用，沒設定的帳號登入 | 只能設定、改密碼、登出；設定完可以使用 |
| 38.8 | 管理員重設 dev 的兩階段驗證 | dev 被登出，下次登入只要密碼 |
| 38.9 | 搜尋資料庫檔 | 找不到驗證器密鑰與備用碼的明文 |
| 38.10 | 移除時密碼錯誤；密碼正確 | 401 且仍啟用；移除成功，下次登入只要密碼 |
| 38.11 | 待驗證期間密碼被管理員重設 | 送出正確驗證碼也登不進去 |
| 38.12 | 用掃描工具讀畫面上的 QR 碼 | 內容和 `uri` 相同；中文與很長的帳號名稱也掃得到 |
| 38.13 | 郵件伺服器連不上、憑證不受信任、帳密錯誤 | 502，畫面沒有細節，日誌有原因；密碼不出現在日誌 |
| 38.14 | 兩種方式都啟用，移除其中一種 | 備用碼保留，下次登入仍要驗證碼 |

### 39 外部登入（P5）

| # | 操作 | 預期 |
|---|---|---|
| 39.1 | 只開 local 時讀登入方式、呼叫外部登入的端點 | 只有 local；其他都 403 |
| 39.2 | 開 OIDC 但資料金鑰不是用檔案；沒有設角色 | 啟動失敗並說明怎麼修 |
| 39.3 | OIDC 登入兩次 | 第一次自動建立帳號並套用角色；第二次是同一個帳號 |
| 39.4 | 竄改 state、重放舊的 code、簽章不對、別的用戶端的 token、過期、nonce 不符、演算法改成 none 或 HMAC | 都登不進去，沒有建立帳號 |
| 39.5 | LDAP 正確密碼；群組對應到管理員 | 登入成功並拿到管理員 |
| 39.6 | LDAP 錯誤密碼 5 次；空白密碼；名稱填 `*)(uid=*` | 進入節流；後兩者 401 |
| 39.7 | 經過代理登入；直接連 pgMote 帶同樣的標頭；代理換成另一個人 | 登入成功；403；原本的登入狀態失效 |
| 39.8 | 外部帳號存一條有密碼的連線，伺服器重啟後再用 | 解得開密碼 |
| 39.9 | LDAP 帳號啟用驗證器；規定啟用時用 OIDC 登入 | 下次登入要驗證碼；OIDC 不用設定 |
| 39.10 | 停用外部帳號；刪除後再登入 | 登不進去；刪除後會重新建立一個新帳號 |
| 39.11 | 既有資料執行 `export-key` 後改用金鑰檔啟動 | 舊連線的密碼可用；密碼錯誤時不會寫出檔案 |
| 39.12 | 用測試功能查 LDAP 帳號 | 顯示群組與會拿到的角色；查不到回 404 |
| 39.13 | 移出管理員群組後重新登入 | 角色改掉，其他瀏覽器的登入狀態失效 |
| 39.14 | 外部帳號的名稱和本地帳號相同，或叫 `admin` | 建立另一個帳號，名稱後面加來源；不影響首次設定與重設管理員 |
| 39.15 | 設定要核准，第一次登入 | 顯示等待啟用；管理員啟用後可以登入 |

### 40 伺服器分組、共用、匯入匯出、批次（P5）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 40.1 | 建分組、把連線拖進去、改名、刪除分組 | 側邊欄跟著變；刪除後連線回到未分組 |
| 40.2 | 設定顏色與標籤，再用標籤篩選 | 側邊欄與分頁標題顯示顏色；只列有這個標籤的連線 |
| 40.3 | `on_connect_sql` 設 `SET search_path TO app`；改成會失敗的語句；改成只有 `BEGIN` | SQL 分頁 `show search_path` 為 app；後兩者開啟失敗並說明原因 |
| 40.4 | 把連線共用給 dev | dev 看得到，要輸入自己的資料庫帳密；回應裡沒有擁有者的帳號、密碼、憑證與執行語句 |
| 40.5 | dev 修改、刪除、再共用這條連線，或讀它的 SSH 設定與遠端設定檔 | 403 |
| 40.6 | 匯出 pgAdmin 格式 | 欄位和 pgAdmin 文件一致；檔案裡沒有密碼與私鑰 |
| 40.7 | 匯入 pgAdmin 文件的範例檔 | 建立連線與分組；沒帶進來的欄位、略過的連線都列在報告 |
| 40.8 | 批次測試三條連線，其中一條的主機沒開 | 兩條成功、一條失敗，結果逐條出現 |
| 40.9 | 批次執行 `delete from t`；執行兩個語句 | 都失敗，資料沒有變 |
| 40.10 | 取消共用 | dev 開著的 link、分頁、終端機立刻關閉，連線從清單消失 |
| 40.11 | 擁有者改主機後，dev 再開啟 | 要重新輸入密碼，不會把記住的密碼送到新主機 |
| 40.12 | 沒有 `connections.share` 的帳號設定共用 | 403 |
| 40.13 | 把共用的連線轉給對方 | 對方用自己的帳密直接連上，能修改與再共用；自己變成被共用的人，不用重輸密碼 |
| 40.14 | 轉移前設好執行語句、參數、用戶端憑證、SSH 密碼；同時送出修改與轉移 | 對方的連線都沒有這些內容 |
| 40.15 | 轉給沒共用的、停用的、不能管理連線的帳號、自己 | 422 |

### 41 排程工作（P5）

端點與畫面用自建的模擬資料表驗收；工作的執行接真的 pgAgent 4.2.3 與 pg_timetable 7.1.0，PostgreSQL 18 與 14 各跑一次。

| # | 操作 | 預期 |
| --- | --- | --- |
| 41.1 | 開沒裝排程器的資料庫 | 說明兩種排程器的安裝方式 |
| 41.2 | 建立 SQL 步驟、每分鐘執行的工作 | 清單顯示下次執行時間；2 分鐘內出現成功紀錄 |
| 41.3 | 立即執行；對停用中的工作立即執行 | 1 分鐘內出現紀錄；409 |
| 41.4 | 步驟的 SQL 寫錯 | 紀錄顯示失敗與錯誤訊息 |
| 41.5 | 改名、少一個步驟、停用、刪除 | 還在的步驟保留紀錄；停用後沒有下次執行時間；刪除後 404 |
| 41.6 | 儲存後再讀一次；直接查資料表 | 與送出的內容相同；布林陣列與勾選一致 |
| 41.7 | 建立主機指令的步驟 | 畫面先警告，勾選確認後才能儲存 |
| 41.8 | pg_timetable 建立、停用、立即執行、刪除；cron 寫錯 | 通知送到指定的程式並執行；停用與刪除後不再執行；422 附說明 |
| 41.9 | 名稱與說明含引號、分號 | 原樣存入，沒有語句被拆開 |
| 41.10 | 沒有 `jobs.schedule` 的帳號 | 寫入 403，讀取正常 |
| 41.11 | 每月 31 號、1 月 30 號、2 月 29 號、1 號加最後一天、例外排除全部時間 | 422 並說明；停用中的工作可以存，啟用時才擋 |
| 41.12 | 別的工具建了 41.11 的排程 | 在 pgMote 能停用，也能改成正常的排程 |
| 41.13 | 排程器的資料表被鎖住時儲存 | 10 秒後 422，沒有留下任何內容，之後儲存正常 |

### 42 雲端資料庫（P5）

用本機的假服務驗收，還沒用真的雲端帳戶測過。

| # | 操作 | 預期 |
| --- | --- | --- |
| 42.1 | 四家各新增一個帳戶；憑證錯誤；刪除帳戶 | 清單看得到身分；502 且不存；雲端沒有收到刪除請求 |
| 42.2 | 搜尋資料庫檔、日誌、回應 | 找不到任何憑證與部署密碼的明文 |
| 42.3 | 列出執行個體並匯入 | 清單正確；連線的主機、埠、加密方式、根憑證正確 |
| 42.4 | 四家各部署一個 | 背景程序顯示進度，完成後有連線且密碼可用；密碼只出現在 151 的回應 |
| 42.5 | 建立時服務回錯；建立後變成失敗；中途終止 | 訊息說明原因；沒有殘留連線；AWS 剛建的安全群組已刪除 |
| 42.6 | 查自己的 IP；允許連入；重複允許；`0.0.0.0/0` | 服務收到正確的範圍；第二次也成功；422 |
| 42.7 | AWS 簽章 | 官方文件的範例輸入算出相同的簽章；假服務逐一驗證簽章 |
| 42.8 | `test_url` 設成 `http://example.com` | 拒絕啟動並說明 |
| 42.9 | 地區填 `x.example.com/`、執行個體填 `../..`、名稱含 `&` | 422 或 404，沒有請求送到別的位址或路徑 |
| 42.10 | 用別人的帳戶編號；沒有 `cloud` 權限 | 404；403 |

### 43 檔案管理（P5）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 43.1 | 建資料夾、上傳、下載、改名、移動、刪除 | 都成功；下載內容與上傳的 sha256 相同；刪除有內容的資料夾要另外確認 |
| 43.2 | 路徑 `../x`、`a/../../x`、`/etc/passwd`、`a\..\x`、含空字元、以點開頭、結尾是點或空白 | 422 |
| 43.3 | 在空間裡手動放一個指向別處的符號連結 | 清單略過它；下載、上傳到裡面、改名、刪除都回 422 |
| 43.4 | 超過容量上傳；備份寫到一半超過容量 | 413；背景程序失敗並說明原因；都沒有留下檔案 |
| 43.5 | dev 列出檔案；用 admin 的檔案路徑存取 | 看不到；404 |
| 43.6 | 備份到 `backups/每日`，再從這個檔還原 | 檔案出現在該資料夾；還原成功 |
| 43.7 | 匯入檔案空間裡的 CSV | 匯入成功，筆數相同 |
| 43.8 | SQL 分頁存到伺服器，再從伺服器開啟 | 內容相同；同名檔案要確認才覆蓋 |
| 43.9 | 用舊版的資料目錄啟動 | 舊備份檔出現在 `admin` 的 `backups` |
| 43.10 | 把資料表匯出到檔案空間 | 內容與直接下載的相同；中途失敗不留檔案 |
| 43.11 | 只有 `backup` 權限的帳號：備份、還原、存取 `backups` 以外的路徑 | 前兩項成功；最後一項 403 |
| 43.12 | 刪除帳號並轉給 admin；另一次選一起刪除 | 檔案搬到 admin 的 `from-<帳號>`；一起刪除時檔案不存在 |

### 45 EDB 專屬物件（P6，未在真的 EDB 上實測）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 45.1 | 連一般 PostgreSQL | `epas` 為 false，樹與建立頁沒有這幾種；專屬端點 422；資料庫日誌沒有專屬查詢 |
| 45.2 | 模擬的 EPAS：展開 schema、資料表、伺服器層 | 出現 Package、Synonym、Compound Trigger、資源群組；隱含的 schema 不出現在清單 |
| 45.3 | 模擬的 EPAS：開 Package | 成員分公開與私有；定義含規格與主體 |
| 45.4 | 各種語句樣板與建立表單 | 開 SQL 分頁帶入語句，不自動執行；畫面標「實驗性」 |
| 45.5 | 名稱含雙引號、單引號、分號 | 語句正確加引號 |
| 45.6 | 游標放在 `BEGIN ATOMIC` 函式、Package、Compound Trigger 中間按「執行」 | 送出完整的一段，不從裡面的分號切開 |

### 46 EDB 排程器（P6，未在真的 EDB 上實測）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 46.1 | 沒裝擴充套件 | 逐項列出缺什麼與設定方法 |
| 46.2 | 模擬的系統檢視 | 程式、排程、工作三個清單正確 |
| 46.3 | 建立、啟用、停用、立即執行、刪除 | 只產生語句；含參數、引號、反斜線時跳脫正確 |
| 46.4 | 看一個工作的執行紀錄 | 新的在前，失敗的顯示錯誤訊息 |
| 46.5 | 檢視少了欄位 | 422 並說明和文件不同，不報 500 |

### 47 PGD 複寫節點（P6，未在真的 EDB 上實測）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 47.1 | 一般 PostgreSQL | `installed` 為 false，伺服器頁沒有 PGD 分頁 |
| 47.2 | 模擬的 `bdr` schema | 四個端點都有資料，畫面正確 |
| 47.3 | 模擬其他節點沒有回應 | 3 秒後照樣顯示節點與延遲，Raft 標示只有這個節點看到的狀態 |
| 47.4 | 模擬 schema 少了欄位 | 422 並說明和文件不同，不報 500 |

### 49 對照 pgAdmin 補上的功能（P1–P3）

| # | 輸入 | 預期輸出 |
| --- | --- | --- |
| 49.1 | 展開含彙總函式與運算子的 schema | 各自一類並標數量；看得到屬性、SQL 定義、相依；定義可以重放 |
| 49.2 | 建立、改名、刪除彙總函式；建立、刪除運算子 | 先預覽再執行；運算子沒有改名 |
| 49.3 | 對資料表新增欄位、改型別（附轉換運算式）、改預設值、NOT NULL、註解、改名、刪除 | 每項先預覽再執行；結構頁立刻看到變化 |
| 49.4 | 建立資料庫、改連線上限、設定參數、改名、刪除；刪除目前連著的資料庫 | 前五項成功；最後一項被擋並說明原因 |
| 49.5 | 建立檢視（取代、安全屏障）、運算式索引（條件、附帶欄位、填充率） | 建立成功，SQL 定義包含這些設定 |
| 49.6 | 資料表、索引、函式、序列、資料庫、表空間的「統計」分頁 | 數字與統計檢視一致；資料表另列每個欄位的空值比例與不同值數量 |
| 49.7 | 對資料表產生查詢、新增、更新、刪除樣板；對函式產生執行樣板 | 開新的 SQL 分頁並帶入語句，不自動執行；特殊字元的名稱有加引號 |
| 49.8 | 計算列數 | 顯示實際列數與耗時；超過 60 秒停止並說明 |
| 49.9 | 連線填服務檔與服務名稱，主機留空 | 連得上，連入的位置與服務檔一致；服務名稱不存在時指出是哪個欄位 |
| 49.10 | 連線設定角色與參數（例如 `statement_timeout=5s`） | SQL 分頁、背景查詢、終端機、備份都用同一個角色與參數 |
| 49.11 | 連線逾時設 2 秒，連到不回應的主機 | 約 2 秒後回報逾時 |
| 49.12 | 開啟 SSH 通道的連線 | 連得上；查詢、取消查詢、終端機、備份都正常；連線旁標示 SSH |
| 49.13 | SSH 主機金鑰沒確認過、已變更 | 不送出任何憑證，畫面引導到確認指紋或警告 |
| 49.14 | SSH 連線中斷後再執行查詢 | 自動重新登入 SSH，查詢成功 |
| 49.15 | 主機端看複寫頁 | 流向圖畫出備援節點與落後量；下方表格列複寫槽 |
| 49.16 | 備援節點看複寫頁 | 標示這台是備援節點、來源主機、落後秒數、是否暫停重播 |
| 49.17 | 執行計畫勾選時間、成本、WAL、設定、詳細 | 計畫多出對應內容；選擇下次維持 |
| 49.18 | 分頁執行 `LISTEN`，另一條連線送 `NOTIFY` | 「通知」頁不必重新查詢就出現頻道、內容、時間 |
| 49.19 | 關閉自動提交並勾選失敗自動復原，執行會失敗的語句 | 錯誤照常顯示，交易狀態回到閒置並註明已復原 |
| 49.20 | SQL 分頁切換到另一個資料庫或連線 | 文字保留，改用新連線執行；有未提交的交易時先詢問 |
| 49.21 | 開幾個物件與 SQL 分頁後重新整理 | 分頁、目前分頁、還沒存檔的文字都還原；登出後清掉 |
| 49.22 | 設定頁按「重設版面」 | 側欄寬度、收合、分頁回到預設 |
| 49.23 | 種類底下超過 15 個物件時輸入篩選文字 | 只留名稱符合的項目，清掉文字就全部顯示 |
| 49.24 | 草稿區輸入文字、把選取的 SQL 送進草稿區 | 切換分頁仍在，登出後清掉 |
| 49.26 | 結果頁按「匯出全部」 | 下載的檔案含所有列，不受列數上限影響；會修改資料的語句被擋下 |
| 49.27 | 結果表格選取一塊儲存格後複製，再用含欄名複製 | 貼到試算表時列與欄對齊；含欄名時第一列是欄名 |
| 49.28 | 選取 SQL 文字按轉大寫、轉小寫、切換註解 | 只改選取的文字，可以復原 |
| 49.25 | 新增欄位、角色、檢視等名稱含引號與分號 | 語句正確跳脫，只執行一個語句 |
| 49.29 | 重新開啟瀏覽器後看物件樹 | 上次選的顯示範圍還在；別的帳號看到的不受影響 |
| 49.30 | 選擇只顯示兩個 schema，再新建一個 schema | 樹上只有那兩個，另外一列寫出隱藏了幾個；點那一列可以改回全部顯示 |
| 49.31 | 選擇只顯示一個資料庫；臨時連線；名稱空白 | 樹上只剩那個資料庫；臨時連線沒有這個按鈕，直接呼叫回 422；空白回 422 |

### 50 設定改存外部資料庫（P5）

| **編號** | **操作** | **預期結果** |
| --- | --- | --- |
| 50.1 | 填 `[storage]` 指到空的資料庫後啟動 | 建立 `pgmote` 結構描述，走首次設定；資料目錄沒有 `pgmote.db` |
| 50.2 | 改存後重跑帳號、共用、兩階段驗證、外部登入、雲端、AI 的驗收 | 結果和 SQLite 相同 |
| 50.3 | 資料目錄已有資料，沒有先複製就啟動 | 拒絕啟動，提示 `pgmote copy-store`；兩邊的資料都沒有變 |
| 50.4 | 執行 `pgmote copy-store` 後啟動 | 帳號、連線、已存密碼、共用、歷史、稽核都在；新增的連線編號比舊的大；原檔還在，內容不變 |
| 50.5 | 對方已經有帳號時再執行一次 | 拒絕，資料不變 |
| 50.6 | 啟動第二個 pgMote 指到同一個資料庫 | 拒絕啟動，說明已有另一個在用 |
| 50.7 | 執行中資料庫停止，再啟動 | 停止期間回 503 `store_unavailable`，沒有當掉；恢復後不用重啟就能用 |
| 50.8 | 斷線期間另一個 pgMote 接手 | 原本的那個維持 503，不會兩邊同時寫；接手的停掉之後，原本的要重新啟動才能再用 |
| 50.9 | 直接更新或刪除當天的稽核紀錄 | 被觸發器拒絕 |
| 50.10 | 主機不是本機而 `tls = "off"`、密碼檔讀不到、未知的鍵 | 拒絕啟動並說明原因 |
| 50.11 | 伺服器憑證不受信任 | 拒絕啟動 |
| 50.12 | 查 API 回應、程序輸出、資料庫內容 | 找不到設定資料庫的密碼與任何明文密碼 |
| 50.13 | 結構描述的擁有者是別人、編碼不是 UTF8、結構版本比程式新 | 拒絕啟動並說明原因 |
| 50.14 | 帳號名稱大小寫不同 | 登入、重複檢查都視為同一個，和 SQLite 相同 |
| 50.15 | 斷線前開好的連線，斷線後執行 SQL、伺服器操作、匯出 | 都回 503，資料庫沒有收到；中斷查詢、關閉分頁與連線可以做 |

### 51 安裝與設定精靈（P7）

| **編號** | **操作** | **預期結果** |
| --- | --- | --- |
| 51.1 | 全新環境用打包好的套件執行 `cargo install`，再執行 `pgmote setup` | 兩道指令後可以登入網頁，看得到剛才的連線並連得上 |
| 51.2 | 精靈裡管理員密碼太短、兩次不同 | 說明原因並重新詢問 |
| 51.3 | 連線的埠號填錯；選重新輸入 | 顯示診斷；重新輸入時帶出剛才的值；改對後顯示伺服器版本 |
| 51.4 | 連不上時選照樣儲存、選不新增 | 前者存下連線；後者沒有連線，其餘步驟照常 |
| 51.5 | 同意開機自動執行 | 服務檔存在、pgMote 在背景執行；程序被強制結束後自動重新啟動 |
| 51.6 | `pgmote autostart off`、`status` | 停止並刪除服務檔；資料還在；狀態顯示已關閉 |
| 51.7 | 設定完再執行一次 `pgmote setup` | 不會重設管理員；密碼錯誤時停止；可以加第二條連線 |
| 51.8 | 還沒有管理員而 pgMote 正在執行時執行 `pgmote setup` | 停止並說明，資料沒有變動 |
| 51.9 | 輸入途中按 Ctrl+C、輸入被關閉 | 停止，終端機恢復顯示輸入 |
| 51.10 | 三種語系各跑一次 | 文字都有翻譯；登入網頁後是同一個語系 |
| 51.11 | 查服務檔、紀錄檔、程序參數 | 找不到管理員與資料庫密碼 |
| 51.12 | 安裝腳本：正常、雜湊值不符、不支援的系統 | 裝好並可執行；不符時不留下檔案；不支援時說明其他安裝方式 |
| 51.13 | 沒有先建前端就建置發行版 | 建置失敗並說明要先建前端，不會產生沒有畫面的執行檔 |

## ⚡ 效能與風險評估

### 效能指標

| **項目** | **預期指標** | **備註** |
| --- | --- | --- |
| 發行檔大小 | ≤ 30 MB | CI 檢查 |
| 閒置記憶體 | ≤ 30 MB | 無進行中的查詢與雜湊運算時 |
| 啟動時間 | ≤ 500 毫秒 | 到開始監聽為止 |
| 登入回應時間 | ≤ 1 秒 | 含兩次 argon2 運算，不含節流延遲 |
| 樹狀節點展開 | ≤ 300 毫秒 | 本機資料庫、1000 個物件以內 |
| 查詢第一列顯示 | 伺服器回第一列後 ≤ 100 毫秒 | 串流，不等全部結果 |
| 結果表格捲動 | 每幀 ≤ 16 毫秒 | 1000 列、60 欄 |

**最佳化策略**：

- 查詢結果邊收邊送，伺服器不累積整個結果集。
- 樹狀節點逐層載入，前端快取。
- 表格只渲染可見範圍的列與欄。
- argon2 運算同時只跑一個，避免記憶體尖峰疊加。

### 風險評估

| **風險** | **等級** | **緩解措施** |
| --- | --- | --- |
| 交易狀態探測語句的判定在特定情況失準（7.10、7.11 在 PostgreSQL 18 與 14 已實測正確） | 🟡 中 | 失準時改為由驅動層讀取協定回報的狀態 |
| 存取規則錯誤訊息隨伺服器語系改變，無法解析 | 🟡 中 | 解析失敗時退回通用排查步驟，不猜測規則 |
| 超過列數上限的查詢仍在伺服器跑完 | 🟡 中 | 畫面持續顯示捨棄計數與取消按鈕 |
| 稽核的語句分類看不到函式與匿名區塊內部的語句 | 🟡 中 | 列為已知限制，寫進資安設計 |
| 管理員忘記密碼 | 🟡 中 | `reset-admin` 指令；已存密碼需重新輸入 |
| 能改設定資料庫的人可以改帳號與權限 | 🟡 中 | 用專用帳號與專用資料庫；連線憑證以 DEK 加密，只拿到資料庫解不開 |
| 同網段攻擊者持續觸發登入鎖定 | 🟡 中 | 全域鎖定不影響本機位址，管理員可從主機本機登入 |
| 密碼檔路徑由管理員輸入，可指向任意檔案 | 🟢 低 | 只在連線時讀取並依格式比對，內容不回傳、不寫日誌 |

## 🚀 發行

| 項目 | 規格 |
| --- | --- |
| 觸發 | 推送 `v` 開頭的版本標籤；手動觸發時只建置與驗證，不發布 |
| 執行檔 | Linux x86_64、Linux arm64（交叉編譯）、macOS arm64、Windows x86_64；Linux 在較舊的系統上建置，讓舊發行版也能執行 |
| 體積 | 每個執行檔都跑體積檢查，上限 30 MB |
| 安裝腳本 | `scripts/install.sh`：依系統下載對應的執行檔，核對 `SHA256SUMS` 相符才放進 `~/.local/bin`，再提示執行 `pgmote setup` |
| crates.io | 發布 `pgmote` 與它用到的 `pgmote-shared`、`pgmote-core`、`pgmote-ops`；`pgmote` 內含建好的前端與第三方授權聲明。`scripts/publish.sh` 預設只檢查，加 `--upload` 才上傳 |
| 安裝驗證 | 在乾淨的 Linux 與 macOS 上用打包好的套件 `cargo install`，照精靈設定一次，確認開機自動執行、登入與連線 |
| 雜湊值 | 發行頁附 `SHA256SUMS`，涵蓋全部執行檔與授權聲明 |
| 第三方授權 | `scripts/notices.py` 依 `Cargo.lock` 與編輯器套件產生授權聲明，附在發行頁；映像檔放在 `/usr/share/doc`，內附工具與函式庫的授權也一起帶上 |
| Docker 映像檔 | 精簡基底放執行檔，以及從官方映像檔取出的 pg_dump、pg_dumpall、pg_restore、psql 與函式庫，沒有 shell（D98）；以非 root 帳號執行；容器內對外監聽，預設啟用自簽 TLS；資料目錄宣告為卷冊；同時建置 amd64 與 arm64 |
| 映像檔驗證 | 推送前檢查執行帳號不是 root、健康檢查有回應，並在映像檔裡實際備份、還原三種格式與開終端機 |

## ❓ 待決事項

| # | 事項 | 定案時機 |
| --- | --- | --- |
| 1 | 七種物件的 catalog 查詢內容與各大版本差異 | 已定案（2026-12-10），見 `CATALOG.md` |
| 2 | P0 操作步數驗收的 5 個任務與 pgAdmin 基準步數 | 已定案（2026-12-10），見 `UX-BASELINE.md`；pgAdmin 的步數為推算，不裝起來重數（D100） |

## 📝 異動紀錄

### 2026-12-28 · Claude（52）（1 則）

- 安裝體驗（P7）：`setup` 設定精靈、`autostart` 開機自動執行、crates.io 套件、安裝腳本、驗收 51。
  📍 [51 安裝與設定精靈](#51-安裝與設定精靈p7)

### 2026-12-28 · Claude（51）（6 則）

- 排程工作接真的 pgAgent 與 pg_timetable 驗收：擋下會讓 pgAgent 停住的排程，寫入加時間上限，補上 pg_timetable 的失敗原因。
  📍 [41 排程工作](#41-排程工作p5)
- Docker 映像檔內附用戶端工具，推送前先驗證備份、還原與終端機。
  📍 [發行](#-發行)
- 新增設定值 `trusted_proxies`：放在反向代理後面時，稽核與登入節流用真正的來源位址。
  📍 [請求處理管線](#請求處理管線)
- 總覽加上整台伺服器的即時負載；統計端點可以不算大小，驗收 28.8 到 28.10。
  📍 [28 即時監控](#28-即時監控p3)
- 發行頁與映像檔附上第三方授權聲明。
  📍 [發行](#-發行)
- 操作表單填好就自動預覽語句，過期的預覽不採用，驗收 48.20 到 48.25。
  📍 [48 介面改版](#48-介面改版p4)

### 2026-12-28 · Claude（50）（2 則）

- 物件樹可以只顯示指定的資料庫與 schema（P1）：端點 187、驗收 49.29 到 49.31。
  📍 [列出 schema](#17-列出-schema)
- 目錄格式與多工備份（P3）：`directory`、`jobs`、驗收 26.16 到 26.20；有漏洞的 pg_restore 不使用，驗收 26.21。
  📍 [以背景程序備份](#60-以背景程序備份p3)

### 2026-12-28 · Claude（49）（1 則）

- 改存 PostgreSQL（P5）：`[storage]` 設定、`copy-store` 指令、錯誤碼 `store_unavailable`、驗收 50。
  📍 [改存 PostgreSQL](#改存-postgresqlp5)

### 2026-12-28 · Claude（48）（1 則）

- 共用連線的擁有權轉移（P5）：端點 186、轉移的規則、驗收 40.13 到 40.15。
  📍 [分組、共用、匯入匯出、批次](#128134-分組共用匯入匯出批次p5)

### 2026-12-27 · Claude（47）（1 則）

- 排程工作（P5）：端點 135 到 144、`jobs.schedule` 權限、驗收 41。
  📍 [排程工作](#135144-排程工作p5)

### 2026-12-27 · Claude（46）（1 則）

- 兩階段驗證（P5）：信箱驗證碼端點 117、118、120、`[smtp]` 設定、畫面上的 QR 碼、驗收 38.12 到 38.14。
  📍 [兩階段驗證](#114121-兩階段驗證p5)

### 2026-12-27 · Claude（45）（1 則）

- 外部登入（P5）：OIDC、LDAP、反向代理，端點 122 到 127、`[security]` 與 `[auth]` 的設定、金鑰檔與 `export-key`、驗收 39。
  📍 [外部登入](#122127-外部登入p5)

### 2026-12-27 · Claude（44）（1 則）

- 兩階段驗證（P5）：驗證器 App 與備用碼、端點 114 到 116、119、121、待驗證 cookie、`[auth] require_mfa`、驗收 38。
  📍 [兩階段驗證](#114121-兩階段驗證p5)

### 2026-12-27 · Claude（43）（1 則）

- 幾何檢視（P4）：前端解析 EWKB 並用 SVG 畫圖，不加端點；資料分頁的幾何欄位放寬每格上限；驗收 35.1 到 35.10。
  📍 [幾何檢視](#幾何檢視p4)

### 2026-12-27 · Claude（42）（1 則）

- 檔案空間（P5）：每個帳號一塊，備份併進來；端點 153 到 158、185 與驗收 43。
  📍 [檔案空間](#153158185-檔案空間p5)

### 2026-12-26 · Claude（41）（1 則）

- 伺服器分組、標籤、顏色、共用、匯入匯出、批次（P5）：端點 128 到 134、連線時執行的語句、驗收 40.1 到 40.12。
  📍 [分組、共用、匯入匯出、批次](#128134-分組共用匯入匯出批次p5)

### 2026-12-26 · Claude（40）（1 則）

- 多人帳號與角色權限（P5）：帳號、角色、權限檢查、端點 106 到 113、驗收 37.1 到 37.13；登入改用帳號加密碼。
  📍 [帳號與角色](#106113-帳號與角色p5)

### 2026-12-26 · Claude（39）（3 則）

- 物件對話框逐欄對照 pgAdmin 官方文件，補進階欄位與新操作；SQL 定義輸出這些屬性。
  📍 [預覽物件操作語句](#50-預覽物件操作語句p2)
- 備份、還原、匯入、匯出補齊選項；新增驗收條件 23.9 到 23.12、26.10 到 26.15。
  📍 [以背景程序備份](#60-以背景程序備份p3)
- 純文字還原改用受限模式的 psql，擋掉檔案裡的主機指令。
  📍 [以背景程序還原](#65-以背景程序還原p3)

### 2026-12-26 · Claude（38）（1 則）

- 對照 pgAdmin 補做 P1 到 P3 漏掉的功能；新增端點 178 到 184、物件操作、連線參數、SSH 通道與驗收條件 49。
  📍 [物件統計、複寫狀態、語句樣板、計算列數、通知](#178182-物件統計複寫狀態語句樣板計算列數通知p1p3-補做)

### 2026-12-26 · Claude（37）（1 則）

- P4 介面改版：功能分類、圖示、資料庫地圖、結構頁與流向圖；新增端點 175 到 177 與驗收條件 48。
  📍 [總覽、數量、資料表結構](#175177-總覽數量資料表結構p4)

### 2026-12-14 · Claude（36）（1 則）

- P4 預存程序除錯器：用 pldebugger 的直接與間接模式，兩條專屬連線，參數以文字綁定再轉型；新增端點 95 到 99、174 與驗收條件 34。
  📍 [預存程序除錯器](#9599-預存程序除錯器p4)

### 2026-12-12 · Claude（35）（1 則）

- P4 網頁版 psql 終端機：真的 psql 跑在虛擬終端，逐行檢查反斜線指令，預設關閉；新增端點 90 到 94、設定 `[terminal]` 與驗收條件 33。
  📍 [網頁版 psql 終端機](#9094-網頁版-psql-終端機p4)

### 2026-12-11 · Claude（34）（1 則）

- P4 結構比對：比對兩個 schema 並產生同步腳本，只產生不執行；新增端點 89 與驗收條件 32。
  📍 [結構比對](#89-結構比對p4)

### 2026-12-11 · Claude（33）（1 則）

- P3 SSH 遠端設定檔管理：SSH 設定與加密儲存、主機金鑰確認、只用 SFTP 讀寫存取規則檔與參數檔、套用失敗自動還原；新增端點 81 到 88 與驗收條件 31。
  📍 [SSH 遠端設定檔管理](#8188-ssh-遠端設定檔管理p3)

### 2026-12-11 · Claude（32）（1 則）

- P4 ERD 關聯圖：由既有 schema 產生可拖曳的關聯圖並匯出 SVG，設計新表與關聯後產生並執行建立語句；新增端點 78 到 80 與驗收條件 30。
  📍 [讀取關聯圖資料](#78-讀取關聯圖資料p4)

### 2026-12-11 · Claude（31）（1 則）

- P3 伺服器層操作：伺服器狀態、重載設定、建立還原點、暫停與恢復重播、變更連線角色密碼；新增端點 73 到 77 與驗收條件 29。
  📍 [伺服器層操作](#7377-伺服器層操作p3)

### 2026-12-11 · Claude（30）（1 則）

- P3 即時監控：連線數、交易率、快取命中率圖表，session、鎖定、預備交易清單，取消與終止 session，伺服器日誌；新增端點 69 到 72 與驗收條件 28。
  📍 [監控統計快照](#69-監控統計快照p3)

### 2026-12-11 · Claude（29）（1 則）

- P3 伺服器參數管理：列出參數並標出重載即生效或需重啟，以 ALTER SYSTEM 修改或恢復預設後重載；新增端點 66 到 68 與驗收條件 27。
  📍 [列出伺服器參數](#66-列出伺服器參數p3)

### 2026-12-11 · Claude（28）（1 則）

- P3 備份與還原：偵測官方工具、單一資料庫或物件、全域物件、整台伺服器的備份，備份檔上傳下載，還原到指定資料庫；新增端點 59 到 65 與驗收條件 26。
  📍 [偵測備份還原工具](#59-偵測備份還原工具p3)

### 2026-12-11 · Claude（27）（1 則）

- P3 背景程序監看：維護操作、資料匯入匯出改用專用連線並登記成背景程序，可看伺服器輸出與終止；新增端點 54 到 58 與驗收條件 25。
  📍 [以背景程序執行維護操作](#54-以背景程序執行維護操作p3)

### 2026-12-11 · Claude（26）（1 則）

- P2 權限管理：建立與修改角色、成員關係、批次授權與撤銷、預設權限、擁有物件的轉移與清除；新增驗收條件 24。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（25）（1 則）

- P2 資料匯入與匯出：資料表層級的 CSV 與文字格式匯入匯出，可選欄位、分隔符號、編碼、錯誤處理；新增端點 52、53 與驗收條件 23。
  📍 [匯出資料表](#52-匯出資料表p2)

### 2026-12-10 · Claude（24）（1 則）

- P2 維護與物件操作：VACUUM、ANALYZE、REINDEX、CLUSTER、TRUNCATE、重設統計；新增驗收條件 22。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（23）（1 則）

- P2 全文檢索類物件：設定、字典、解析器、樣板的檢視與操作；新增驗收條件 21。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（22）（1 則）

- P2 外部資料類物件：外部資料包裝器、外部伺服器、使用者對應、外部資料表的檢視與操作，含匯入外部 schema；新增驗收條件 20。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（21）（1 則）

- P2 安全與複寫類物件：原則、列層級安全、發布、訂閱的檢視與操作；沿用端點 49 到 51，新增驗收條件 19。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（20）（1 則）

- P2 程式類物件：程序、觸發函式、觸發器、事件觸發器、程序語言的檢視與操作；沿用端點 49 到 51，新增驗收條件 18。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（19）（1 則）

- P2 結構類物件：序列、型別、Domain、擴充套件、具體化檢視、分割表、約束、規則、表空間、定序、轉型、擴充統計的檢視與操作；新增端點 49 到 51 與驗收條件 17。
  📍 [列出結構類物件](#49-列出結構類物件p2)

### 2026-12-10 · Claude（18）（1 則）

- P2 查詢工具進階：補全、執行計畫、查詢歷史、常用語句與快捷鍵、格式化、通知、結果圖表；新增端點 45 到 48 與驗收條件 16。
  📍 [補全清單](#45-補全清單p2)

### 2026-12-10 · Claude（17）（1 則）

- P1 建立精靈：資料表、索引、schema 的建立表單，預覽後由伺服器重新產生語句執行，新增端點 43、44 與驗收條件 15。
  📍 [預覽建立語句](#43-預覽建立語句p1)

### 2026-12-10 · Claude（16）（1 則）

- P1 資料表瀏覽與編輯：瀏覽、過濾排序、批次儲存與衝突偵測、查詢結果直接編輯，新增端點 40 到 42 與驗收條件 14。
  📍 [瀏覽資料表資料](#40-瀏覽資料表資料p1)

### 2026-12-10 · Claude（15）（1 則）

- 精靈在同機模式可直接把規則行加入規則檔；執行結果檢查監聽位址，未重啟時明確提醒。
  📍 [使用者與網段精靈](#使用者與網段精靈)

### 2026-12-10 · Claude（14）（1 則）

- P1 存取規則安全套用接上 API：讀檔判斷同機、預覽差異、套用與還原，新增稽核事件與驗收條件 13。
  📍 [讀取規則檔](#36-讀取規則檔p1)

### 2026-12-10 · Claude（13）（1 則）

- 新增發行流程：四個平台執行檔、Docker 映像檔、雜湊值。
  📍 [發行](#發行)

### 2026-12-10 · Claude（12）（2 則）

- 精靈驗證回到規格：密碼上限 128 字元，所有權限組合都要選 schema。
  📍 [使用者與網段精靈](#使用者與網段精靈)
- 介面基礎補上指令面板的內容與搜尋範圍、主題在瀏覽器的暫存。
  📍 [互動規則](#互動規則)

### 2026-12-10 · Claude（11）（1 則）

- 精靈補上驗證細則、名稱含雙引號時的警告與執行方式；相依表加上 SCRAM 驗證碼套件。
  📍 [使用者與網段精靈](#使用者與網段精靈)

### 2026-12-10 · Claude（10）（1 則）

- 存取規則檢視補上錯誤規則的處理與引號名稱的已知限制。
  📍 [存取規則檢視](#存取規則檢視)

### 2026-12-10 · Claude（9）（1 則）

- 缺少存取規則的診斷：建議規則中大寫或含空白的名稱加雙引號，加密連線才建議 hostssl，並提醒伺服器看到的來源位址可能經過 NAT 轉換。
  📍 [開啟連線與連線診斷](#開啟連線與連線診斷)

### 2026-12-10 · Claude（8）（3 則）

- 新增端點 35 列出 tab，重新整理頁面後接回還開著的 tab。
  📍 [35 列出 tab](#35-列出-tab)
- 編輯器橋接補上打包方式、配色來源與錯誤位置標示。
  📍 [編輯器橋接](#編輯器橋接)
- CodeMirror 在內容安全政策下實測相容，交易狀態探測實測正確，兩項高風險移除或降級。
  📍 [風險評估](#風險評估)

### 2026-12-10 · Claude（7）（1 則）

- 介面規則補上視覺識別與狀態表示；Sunny 提供品牌色票，改為薰衣草紫主色。
  📍 [介面規則](#介面規則)

### 2026-12-10 · Claude（6）（2 則）

- 函式的 `signature` 改為含參數名稱的清單；同型別不同名稱的多載才分得開，也能直接貼進呼叫語句。
  📍 [18 列出 schema 內的物件](#18-列出-schema-內的物件)
- 資料表定義補上 serial 還原、分割子表、獨立索引的輸出規則。
  📍 [20 取得 SQL 定義](#20-取得-sql-定義)

### 2026-12-10 · Claude（5）（2 則）

- 連線設定的回應多回傳兩張憑證的內容，編輯時才能原樣帶回；私鑰與密碼仍不回傳。端點 8、9 的回應同樣多這兩欄。
  📍 [7 列出連線設定](#7-列出連線設定)
- 背景查詢的連線池改為自製，不用 `deadpool-postgres`；原因記在 D29。
  📍 [相依套件](#-相依套件)

### 2026-12-10 · Claude（4）（2 則）

- 稽核事件新增「重設管理員」；相依套件補上 `libc` 與前端的兩個橋接套件。
  📍 [audit_log](#audit_log)
- 內容安全政策與 Trunk 首頁實測相容，風險表只剩 CodeMirror 未實測。
  📍 [風險評估](#風險評估)

### 2026-12-10 · Claude（3）（2 則）

- 兩項待決事項定案：catalog 查詢來源與版本差異、步數驗收的 5 個任務。
  📍 [待決事項](#-待決事項)
- 物件搜尋不列系統 schema 內的物件；系統函式上千個，會蓋掉使用者的物件。
  📍 [22 搜尋物件](#22-搜尋物件)

### 2026-12-10 · Claude（2）（1 則）

- 結果表格定案為固定尺寸、列重複使用、超過高度上限改比例對應；逐格響應式更新實測每次 36 毫秒，不可改回。
  📍 [結果表格](#結果表格)

### 2026-12-10 · Claude（1 則）

- 套用流程在寫入後、還原後各加一步「確認伺服器讀到的內容」；容器掛載目錄同步有延遲，少這步會檢查到舊檔。
  📍 [存取規則安全套用](#存取規則安全套用)

### 2026-12-09 · Claude（3 則）

- 初版，範圍為 Phase 0 與 P0；P1 之後各階段開工前另補。
  📍 [基本資訊](#-基本資訊)
- 規則檔寫入由「寫暫存檔再改名」改為原地覆寫；改名會讓容器掛載的檔案短暫消失，不可改回。
  📍 [存取規則安全套用](#存取規則安全套用)
- 驗收由自動測試改為人工逐列操作；專案規則已定為不寫自動測試。
  📍 [驗收條件確認](#-驗收條件確認)
