# 06 兩階段驗證（P5）

## 重點

- 兩種方式：驗證器 App 的一次性密碼（TOTP）、寄到信箱的驗證碼；另有 10 組一次性備用碼。
- 管理員可在設定檔要求所有帳號都要啟用；未啟用的帳號登入後只能先完成設定。
- 登入流程變兩段：密碼正確後拿到「待驗證」狀態，送出驗證碼才變成完整登入。
- 新增相依套件：`hmac`、`sha1`（算 TOTP）；QR 碼與寄信自己實作。
- 🔴 最大風險：待驗證狀態被當成完整登入；guard 要把它當成未登入，只放行兩個驗證端點。

## 做法調整（2026-12-27）

- 通過密碼、還沒輸入驗證碼的人用另一個 10 分鐘的 cookie，不建立登入狀態，其他端點自然都是未登入。
- 要求啟用但還沒設定的帳號，比照「先改密碼」的做法：登入後只放行設定、改密碼與登出。
- 密碼正確時不清失敗次數，驗證碼也通過才清；每次待驗證最多試 5 次。
- 備用碼改成 16 個字元，只存 sha256：亂數夠長，不需要慢雜湊。
- 開始設定與移除都要再輸入密碼；管理員重設別人時一併登出對方；`reset-admin` 會清掉 admin 的兩階段驗證。
- 開發模式的自動登入遇到有啟用的帳號時不生效。
- QR 碼在前端產生，密鑰不多傳一份圖；寄信只需要登入與送一封純文字信，沿用既有的加密連線，兩者都不加套件。
- 收信測試改用 `scripts/smtp-mock.py`，不用下載映像。

## 開工前要下載的東西

- Rust 套件：`hmac`、`sha1`、`qrcode`（`default-features = false`）、`lettre`（`default-features = false`，features：`smtp-transport`、`tokio1`、`tokio1-rustls-tls`、`builder`）。
- Docker 映像：`axllent/mailpit`（收信測試，SMTP 埠 1025、網頁 8025）。

## 決策（D61）

- **決定**：
  - TOTP 用 RFC 6238（SHA-1、30 秒、6 位、前後各容許 1 個時間窗），同一時間窗的碼只能用一次；密鑰用 DEK 加密存放。
  - 信箱驗證碼 6 位、10 分鐘有效、最多試 5 次，寄信要設定檔 `[smtp]`。
  - 備用碼 10 組，只存 argon2 雜湊，用過即失效。
  - QR 碼由伺服器算出黑白矩陣，前端畫成 SVG（不用 data URL，符合內容安全政策）。
  - 設定檔 `[auth] require_mfa = false`；管理員可在帳號頁重設某人的兩階段驗證。
  - 外部登入（計劃 07）的 OIDC 帳號預設不套用本地兩階段驗證，LDAP 與代理登入照常套用。
- **原因**：TOTP 是 pgAdmin 與業界通行的方式；信箱給沒有驗證器 App 的人。
- **代價**：寄信要另外架 SMTP；伺服器時間不準會導致 TOTP 失敗。

## 端點（114–121）

- 114 GET `/api/me/mfa` → `{ totp, email, email_address, recovery_left, required, smtp_ready }`
- 115 POST `/api/me/mfa/totp` → `{ secret, uri, qr: { size, modules: [bool] } }`；開始設定，還沒生效
- 116 POST `/api/me/mfa/totp/verify` → `{ recovery_codes: [..] | null }`；Body `{ code }`；第一個啟用的方式才回備用碼
- 117 POST `/api/me/mfa/email` → `{}`；Body `{ email }`；寄驗證碼
- 118 POST `/api/me/mfa/email/verify` → 同 116
- 119 DELETE `/api/me/mfa/{method}` → `{}`；Body `{ password }`；method 為 totp、email；require_mfa 時不能刪掉最後一個方式
- 120 POST `/api/auth/mfa/send` → `{}`；待驗證狀態下要求寄登入驗證碼
- 121 POST `/api/auth/mfa` → `{}`；Body `{ method: "totp" | "email" | "recovery", code }`；成功後換成完整登入（換新的識別碼）
- 既有端點變更：
  - 登入成功但需要兩階段時回 200，`/api/auth/state` 的 state 為 `mfa_required`，附 `methods`
  - require_mfa 且帳號沒設定：state 為 `mfa_setup_required`，只能呼叫 114 到 118 與登出
  - 帳號端點 108 加 `reset_mfa: bool`
- 錯誤：401 驗證碼錯（計入登入失敗節流）；409 已啟用；422 SMTP 沒設定、信箱格式錯；429 節流

## 驗收條件（38）

- 38.1 啟用 TOTP（用 `oathtool --totp -b <secret>` 算碼）→ 拿到 10 組備用碼；下次登入要驗證碼
- 38.2 待驗證狀態呼叫 `/api/links` → 401
- 38.3 同一組 TOTP 碼用第二次 → 401
- 38.4 用備用碼登入 → 成功，recovery_left 減 1；同一組再用 → 401
- 38.5 信箱驗證碼（mailpit 收信）→ 能啟用、能登入；11 分鐘後的碼 → 401
- 38.6 連錯 5 次 → 進入節流
- 38.7 require_mfa 開啟，沒設定的帳號登入 → 只能做設定
- 38.8 管理員重設 dev 的兩階段驗證 → dev 下次登入只要密碼
- 38.9 資料庫檔裡找不到 TOTP 密鑰明文與備用碼明文

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`（登入流程圖加兩段式、端點、Config 加 `[auth]` 與 `[smtp]`、驗收）、`docs/DECISIONS.md`、`docs/SECURITY.md`、`crates/shared/src/lib.rs`
- 型別：`MfaStatus`、`TotpSetup`、`QrMatrix`、`MfaCode`、`MfaEmail`、`MfaVerified`、`MfaLogin`、`MfaRemove`；`AuthStage` 加 `MfaRequired`、`MfaSetupRequired`；`UserUpdate` 加 `reset_mfa`。
- 驗收：clippy 通過。
- 提交：`docs(sd) 兩階段驗證的設計與共用型別`

### 第 2 步：TOTP 與備用碼

- 改動：`crates/server/Cargo.toml`、新檔 `crates/server/src/mfa/totp.rs`、`crates/server/src/mfa/mod.rs`、`crates/server/src/storage.rs`（遷移：`user_mfa` 表，方式、密鑰密文、信箱、最後使用的時間窗；`recovery_codes` 表）、`docs/DECISIONS.md`（套件原因）
- 做法：TOTP 產生與驗證、base32 編碼（自己寫，約 30 行）、`otpauth://` URI、QR 矩陣；備用碼產生（10 組 10 字元）與 argon2 雜湊。
- 驗收：clippy 通過；回報附上一組固定密鑰在固定時間的碼，與 `oathtool --totp -b <密鑰> --now "<同一時間>"` 一致。
- 提交：`feat(server) TOTP 與備用碼`

### 第 3 步：寄信

- 改動：`crates/server/Cargo.toml`、`crates/server/src/config.rs`（`[smtp]` host、port、username、password_file、from、tls：`starttls`／`tls`／`none`；none 只允許本機位址）、新檔 `crates/server/src/mfa/mail.rs`
- 做法：一個寄驗證碼函式；SMTP 密碼從檔案讀，不放在設定檔本體。
- 驗收：clippy 通過；啟動 mailpit 後用暫時的程式碼寄一封，mailpit 網頁看得到（暫時程式碼刪掉）。
- 提交：`feat(server) 寄送驗證碼信件`

### 第 4 步：🔒 兩段式登入

- 改動：`crates/server/src/auth.rs`、`crates/server/src/guard.rs`、`crates/server/src/config.rs`（`[auth] require_mfa`）
- 做法：登入狀態多一個階段欄位；待驗證與待設定的狀態只放行規格列出的端點，其他回 401 或 403；121 成功後換識別碼；驗證碼錯誤計入既有節流。
- 驗收：clippy 通過；38.2、38.6 用 API 腳本驗。
- 提交：`feat(server) 兩段式登入`

### 第 5 步：端點 114 到 121

- 改動：新檔 `crates/server/src/mfa/api.rs`、`crates/server/src/lib.rs`、`crates/server/src/users.rs`（reset_mfa）
- 做法：照規格；啟用、移除、重設、備用碼使用都記稽核。
- 驗收：clippy 通過；38.1、38.3、38.4、38.5、38.8、38.9 用 API 腳本與 mailpit 驗。
- 提交：`feat(server) 兩階段驗證端點`

### 第 6 步：前端

- 改動：`crates/frontend/src/pages/auth.rs`、新檔 `crates/frontend/src/pages/mfa.rs`、`crates/frontend/src/pages/shell.rs`、`crates/frontend/src/pages/users.rs`、`crates/frontend/style.css`
- 做法：登入頁第二段（選方式、輸入碼、寄信按鈕、改用備用碼）；頂列加「安全設定」對話框（QR 碼 SVG、手動輸入密鑰、驗證、備用碼顯示一次並提醒保存、信箱設定、移除）；待設定狀態只顯示這個對話框；帳號頁加「重設兩階段驗證」。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 兩階段驗證介面`

### 第 7 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器跑 38.1、38.4、38.5、38.7，用手機驗證器 App 掃 QR 碼的部分請 Sunny 做一次，其餘用 oathtool。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄兩階段驗證驗收`
