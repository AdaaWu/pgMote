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
- `[tools] bin_dir`：備份還原用的 `pg_dump`、`pg_restore`、`psql` 所在目錄；空白時自動偵測。還原要 14.25、15.20、16.16、17.12、18.7 以上或 19，更舊的有安全漏洞，pgMote 不使用。
- `[files] quota`：每個帳號的檔案空間上限，預設 `50GiB`。
- `[auth] require_mfa`：設為 `true` 時每個帳號都要啟用兩階段驗證，預設 `false`。

### 把設定存到 PostgreSQL

帳號、連線、偏好、歷史與稽核預設存在資料目錄的 `pgmote.db`。容器部署或想集中備份時，可以改存到 PostgreSQL：

1. 準備一個專用的角色與空的資料庫，編碼要是 UTF8。能改這個資料庫的人等於 pgMote 的管理員，不要和業務資料共用帳號。
2. 設定檔加上：

```toml
[storage]
host = "db.example.com"              # 也可填 / 開頭的 socket 目錄
port = 5432
database = "pgmote"
username = "pgmote"
password_file = "/etc/pgmote/store-secret"
# ca_file = "/etc/pgmote/ca.pem"     # 伺服器用自己簽的憑證時填根憑證
# tls = "off"                        # 只有本機位址可以關掉加密
```

3. 已經有資料時，停掉 pgMote 後執行 `pgmote copy-store`，再啟動。確認可以登入後，把舊的 `pgmote.db` 移到別的地方保存。

- 同一個資料庫同時只能給一個 pgMote 用，中間不要放交易模式的連線池。
- 這個資料庫斷線時 pgMote 會停止服務，恢復後自動接回。
- 檔案空間、備份檔、憑證與金鑰檔仍在資料目錄，容器還是要掛載它。

### 用信箱收驗證碼

填了郵件伺服器後，兩階段驗證會多出「信箱驗證碼」。沒填時仍可用驗證器 App。

```toml
[smtp]
host = "smtp.example.com"
security = "starttls"                # starttls、tls 或 none；none 只能連本機，且不能填帳密
# port = 587                         # 省略時 starttls 用 587、tls 用 465、none 用 25
username = "pgmote@example.com"      # 不用登入時省略帳號與密碼檔
password_file = "/etc/pgmote/smtp-secret"
from = "pgmote@example.com"
```

### 用公司帳號登入

支援 OIDC（Google、Microsoft Entra ID、Keycloak 等）、LDAP（含 Active Directory）與反向代理。第一次登入自動建立帳號，角色由群組決定。

1. 已經有資料時先執行 `pgmote export-key`，輸入管理員密碼。它把資料金鑰寫成資料目錄下的 `dek.key`；全新安裝會自動產生。
2. 在 `pgmote.toml` 加上下面的設定，重新啟動。
3. LDAP 可以在「帳號與角色」頁按「測試 LDAP 對應」，先查一個人會拿到什麼角色。

> `dek.key` 能解開所有已存的連線密碼。請限制誰能讀資料目錄與它的備份。

```toml
allowed_hosts = ["pgmote.example.com"]   # 用網域名稱連進來時要填

[security]
key_source = "file"

[auth]
sources = ["local", "oidc"]          # 可用 local、oidc、ldap、proxy
default_role = "member"              # 沒有對應到群組時的角色；不填就不能登入
# require_approval = true            # 第一次登入先停用，等管理員啟用

[[auth.role_map]]                    # 由上往下比對，第一個符合的生效
group = "dba"                        # LDAP 要填群組的完整 DN
role = "admin"                       # admin、developer、member 或自訂角色的名稱

[auth.oidc]
issuer = "https://login.example.com/realms/main"
client_id = "pgmote"
client_secret_file = "/etc/pgmote/oidc-secret"
public_url = "https://pgmote.example.com"   # 轉回網址是它加上 /api/auth/oidc/callback
# allowed_domains = ["example.com"]         # 發行者是 Google 時必填

[auth.ldap]
url = "ldaps://ldap.example.com"
bind_dn = "cn=pgmote,ou=services,dc=example,dc=com"
bind_password_file = "/etc/pgmote/ldap-secret"
base_dn = "ou=people,dc=example,dc=com"
user_filter = "(uid={username})"     # Active Directory 用 (sAMAccountName={username})
username_attribute = "uid"           # Active Directory 用 sAMAccountName
```

Kerberos 由反向代理驗證，pgMote 只讀代理放進標頭的帳號。以 nginx 搭配 `auth_gss` 模組為例，密碼檔用 `openssl rand -hex 32` 產生：

```toml
[auth]
sources = ["proxy"]
default_role = "member"

[auth.proxy]
trusted_proxies = ["127.0.0.1"]
secret_file = "/etc/pgmote/proxy-secret"
user_header = "X-Remote-User"
```

```nginx
location / {
    auth_gss on;
    auth_gss_keytab /etc/nginx/http.keytab;
    proxy_set_header Host $host;
    proxy_set_header X-Remote-User $remote_user;
    proxy_set_header X-Pgmote-Proxy-Secret "密碼檔的內容";
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_pass http://127.0.0.1:8432;
}
```

用到的名稱與群組標頭都要由代理覆寫，使用者自己帶的才不會通過。

## 功能

- 連線管理、Connection Doctor（連不上時逐步診斷並給出存取規則）
- 物件瀏覽與建立、修改、刪除（32 種物件），SQL 定義可重放
- SQL 工作區：補全、執行計畫、歷史、常用語句、格式化、圖表
- 資料表瀏覽與編輯、匯入匯出、權限管理、維護
- 存取規則（pg_hba）檢視與安全套用，同機或經 SSH
- 背景程序、備份還原、伺服器參數、即時監控、伺服器層操作
- ERD 關聯圖、結構比對（產生同步腳本）
- 多人帳號與角色、公司帳號登入（OIDC、LDAP、反向代理）、連線分組與共用、每個帳號自己的檔案空間

完整進度見 `docs/STATUS.md`，資安設計見 `docs/SECURITY.md`。

## 從原始碼建置

```sh
cd crates/frontend && trunk build --release && cd ../..
cargo build --release -p pgmote-server
```

需要 Rust stable、`wasm32-unknown-unknown` 目標與 trunk。

## 授權

MIT
