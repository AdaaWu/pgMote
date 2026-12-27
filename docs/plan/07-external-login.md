# 07 外部登入整合（P5）

## 重點

- 四種外部登入：OIDC（OAuth 2.0 的登入標準，涵蓋 Google、Azure AD、Keycloak 等）、LDAP、反向代理登入、Kerberos。
- 外部帳號第一次登入時自動建立（可關），角色用設定檔的預設角色或群組對應。
- 外部帳號沒有 pgMote 密碼，解不開每人一份的 DEK，所以開啟任何外部登入時，DEK 改由資料目錄的金鑰檔提供。
- 新增相依套件：`jsonwebtoken`（驗 ID token）、`ldap3`（LDAP）；HTTP 用計劃 04 的 `hyper-rustls`。
- 🔴 最大風險：反向代理登入的標頭被偽造；只接受來自 `trusted_proxies` 位址的請求，其他來源帶這個標頭直接拒絕。

## 開工前要下載的東西

- Rust 套件：`jsonwebtoken`、`ldap3`（`default-features = false`，features：`tls-rustls`）。
- Docker 映像：`dexidp/dex`（OIDC 測試）、`bitnami/openldap`（LDAP 測試）、`nginx:alpine`（代理登入測試）。
- Kerberos 原生支援（第 9 步）需要系統的 GSSAPI 函式庫與 `libgssapi` 套件，會影響發行檔的平台相容性；先做代理方式，原生方式等 Sunny 同意再做。

## 決策（D62）

- **決定**：
  - 設定檔 `[auth] sources = ["local"]`，可加 `oidc`、`ldap`、`proxy`；各自一個子段落。祕密（client secret、bind 密碼）從檔案讀。
  - 開了 local 以外的來源時，啟動檢查要求 `[security] key_source = "file"`：DEK 存在資料目錄的 `dek.key`（權限 0600）；切換時用目前登入的管理員把 DEK 寫出。
  - OIDC 用授權碼流程加 PKCE、state、nonce；ID token 驗簽章、iss、aud、exp、nonce。
  - LDAP 先用服務帳號搜尋使用者 DN 再用使用者密碼綁定；只允許 `ldaps://` 或 StartTLS，本機位址例外。
  - 代理登入讀設定的標頭（預設 `X-Remote-User`），只信任 `trusted_proxies` 列的來源位址。
  - Kerberos 先用代理方式（Apache 或 nginx 做 SPNEGO 後帶標頭），文件附設定範例；原生 SPNEGO 列為第 9 步，用 cargo feature 預設關閉。
  - 外部帳號與本地帳號用 `source` 區分，同名不互相合併。
- **原因**：pgAdmin 支援這四種；金鑰檔是外部帳號能使用已存密碼的唯一方式。
- **代價**：金鑰檔模式下，拿到資料目錄就能解開已存密碼（和 pgAdmin 的伺服器模式相同）；啟動檢查與文件要明確寫出。

## 端點（122–127）

- 122 GET `/api/auth/providers` → `{ items: [{ id: "local" | "oidc" | "ldap" | "proxy", label }] }`；登入頁用，不需登入
- 123 GET `/api/auth/oidc/start` → 302 到身分提供者；設定一個短效、HttpOnly、SameSite=Lax 的 cookie 存 state、nonce、PKCE verifier
- 124 GET `/api/auth/oidc/callback?code=&state=` → 302 到 `/`；驗證後建立登入狀態
- 125 POST `/api/auth/ldap` → 同一般登入；Body `{ username, password }`
- 126 GET `/api/auth/proxy` → 302 到 `/`；讀代理標頭建立登入狀態
- 127 POST `/api/auth/test` → `{ ok, username, display_name, role }`；管理員測試 LDAP 帳號對應；Body `{ source: "ldap", username, password }`
- 錯誤：403 來源沒開或代理位址不被信任；401 帳號密碼錯或 token 驗證失敗（計入節流）；409 自動建立關閉且帳號不存在

## 驗收條件（39）

- 39.1 只開 local 時 122 只有 local；外部端點都 403
- 39.2 開 OIDC 但 key_source 不是 file → 啟動失敗並說明
- 39.3 dex 登入 → 自動建立帳號、角色是預設角色；第二次登入用同一個帳號
- 39.4 竄改 callback 的 state、重放舊的 code、用別的 client 的 token → 都 401
- 39.5 LDAP 正確密碼 → 登入；群組對應到管理員角色的人拿到管理員
- 39.6 LDAP 錯誤密碼 5 次 → 節流
- 39.7 從 nginx 帶標頭 → 登入；直接連 pgMote 帶同樣標頭 → 403
- 39.8 外部帳號登入後開已存密碼的共用或自己的連線 → 能解開密碼
- 39.9 LDAP 帳號啟用 TOTP → 登入要驗證碼；OIDC 帳號預設不要
- 39.10 停用外部帳號 → 下次登入 403

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`（登入流程圖、端點、Config 的 `[auth]`、`[auth.oidc]`、`[auth.ldap]`、`[auth.proxy]`、`[security]`、驗收）、`docs/DECISIONS.md`、`docs/SECURITY.md`、`crates/shared/src/lib.rs`
- 型別：`AuthProvider`、`LdapLogin`、`AuthTest`、`AuthTestResult`。
- 驗收：clippy 通過。
- 提交：`docs(sd) 外部登入的設計與共用型別`

### 第 2 步：🔒 金鑰檔模式

- 改動：`crates/server/src/config.rs`、`crates/server/src/crypto.rs`、`crates/server/src/auth.rs`、`crates/server/src/main.rs`
- 做法：`key_source = "password" | "file"`；file 模式啟動時讀 `dek.key`（權限不對就收緊並警告），不存在則拒絕啟動並提示執行 `pgmote export-key`（新指令：要求輸入 admin 密碼，解開 DEK 寫出金鑰檔）；啟動檢查 sources 與 key_source 的組合。
- 驗收：clippy 通過；39.2；在複製的資料目錄跑 export-key 後用 file 模式啟動，舊連線密碼可用。
- 提交：`feat(server) DEK 可改由金鑰檔提供`

### 第 3 步：外部帳號共用邏輯

- 改動：新檔 `crates/server/src/external.rs`、`crates/server/src/storage.rs`（users 加 `external_id`，`source` 加 oidc、ldap、proxy）
- 做法：`login_external(source, external_id, username, display_name, groups)`：找帳號、依設定自動建立、群組對應角色（設定檔 `role_map = { "群組名" = 角色 id }`）、停用則拒絕、建立登入狀態並記稽核。
- 驗收：clippy 通過。
- 提交：`feat(server) 外部帳號的建立與對應`

### 第 4 步：🔒 OIDC

- 改動：`crates/server/Cargo.toml`、新檔 `crates/server/src/oidc.rs`、`crates/server/src/lib.rs`、`docs/DECISIONS.md`（套件原因）
- 做法：啟動時抓 discovery 文件與 JWKS（JWKS 每小時更新、找不到 kid 時重抓一次）；123 與 124 照決策；callback 完成後刪暫存 cookie。
- 驗收：clippy 通過；起 dex（設定檔放 `docker/test/dex/config.yaml`，靜態使用者兩個），39.3、39.4。
- 提交：`feat(server) OIDC 登入`

### 第 5 步：🔒 LDAP

- 改動：`crates/server/Cargo.toml`、新檔 `crates/server/src/ldap.rs`、`crates/server/src/lib.rs`
- 做法：照決策；使用者輸入放進搜尋條件前依 RFC 4515 跳脫；群組從 `memberOf` 或設定的群組搜尋取得；連線逾時 10 秒。
- 驗收：clippy 通過；起 openldap（測試資料放 `docker/test/ldap/seed.ldif`），39.5、39.6；使用者名稱填 `*)(uid=*` → 401。
- 提交：`feat(server) LDAP 登入`

### 第 6 步：🔒 代理登入

- 改動：新檔 `crates/server/src/proxy_auth.rs`、`crates/server/src/guard.rs`、`crates/server/src/lib.rs`
- 做法：guard 在任何請求看到設定的標頭但來源不在 trusted_proxies 時直接 403；126 讀標頭建立登入狀態。nginx 範例設定放 `docker/test/proxy/nginx.conf`。
- 驗收：clippy 通過；39.7。
- 提交：`feat(server) 反向代理登入`

### 第 7 步：端點 122、127 與前端

- 改動：`crates/server/src/auth.rs`、`crates/frontend/src/pages/auth.rs`、`crates/frontend/src/pages/users.rs`、`crates/frontend/style.css`
- 做法：登入頁依 122 顯示「用 OIDC 登入」按鈕、LDAP 帳號密碼表單、「用代理登入」連結；帳號頁顯示來源、外部帳號不能重設密碼；帳號頁加「測試 LDAP 對應」。
- 驗收：trunk build 與 clippy 通過；39.1。
- 提交：`feat(frontend) 外部登入介面`

### 第 8 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/SECURITY.md`、`docs/FEATURES.md`、`docs/STATUS.md`、`README.md`（外部登入與 Kerberos 代理設定範例）
- 做法：39.1 到 39.10 用瀏覽器與 API 跑。
- 驗收：每條證據；清單在「目前進度」註明原生 Kerberos 的狀態。
- 提交：`docs(plan) 記錄外部登入驗收`

### 第 9 步：原生 Kerberos（等 Sunny 同意）

- 改動：`crates/server/Cargo.toml`（feature `kerberos`，預設關閉）、新檔 `crates/server/src/kerberos.rs`、`.github/workflows/release.yml`（只在 Linux 另出一個含 kerberos 的發行檔）
- 做法：`Authorization: Negotiate` 的 SPNEGO 驗證，keytab 路徑由設定檔指定；成功後走第 3 步的共用邏輯。
- 驗收：用公開的 KDC 映像（開工時再選定並列入下載清單）建測試領域，`curl --negotiate` 登入成功；沒開 feature 的建置不受影響。
- 提交：`feat(server) 原生 Kerberos 登入`
