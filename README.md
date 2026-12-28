<img src="crates/frontend/assets/logo.svg" alt="pgMote 標誌" width="88">

# pgMote

單一執行檔的 PostgreSQL 網頁管理工具，目標是取代 pgAdmin 4。

## 重點

- 一個執行檔就能跑，前端已內嵌；預設只監聽本機 `127.0.0.1:8432`。
- 主要功能在 PostgreSQL 14 與 18 實測過；部分功能只用模擬環境測過，見[實測範圍](#實測範圍)。
- 第一次啟動會在終端機印出一次性設定碼，用它設定管理員（帳號 `admin`）的密碼。
- 連線密碼加密存在資料目錄，資料金鑰由每個帳號的密碼各自包裝一份。

## 實測範圍

- **PostgreSQL 14 與 18**：連線、物件、查詢、資料編輯、匯入匯出、權限、存取規則、備份還原、監控、排程、除錯器。15 到 17 沒有逐項測。
- **接真的程式測過**：pgAgent 4.2、pg_timetable 7.1、nginx 反向代理、OpenSSH。
- **只用模擬環境測過，畫面標「實驗性」**：EDB Postgres Advanced Server 與 PGD、PostGIS 幾何檢視、雲端託管資料庫。
- **只用模擬服務測過**：AI 助手、OIDC 與 LDAP 登入、信箱驗證碼。
- **Windows 版**：自動建置並確認能啟動，沒有在實機上操作過。

## 安裝

四種方式擇一，裝完都執行同一個設定精靈。

1. **安裝腳本**（macOS Apple Silicon、Linux）：不用裝 Rust，會核對雜湊值，裝到 `~/.local/bin`。

```sh
curl -fsSL https://raw.githubusercontent.com/AdaaWu/pgMote/main/scripts/install.sh | sh
```

2. **cargo**：需要最新的 Rust stable 與 C 編譯器，會在你的電腦上編譯，約 4 到 6 分鐘；裝好的執行檔約 35 到 40 MB，發行頁的是 14 到 18 MB。

```sh
cargo install pgmote
```

3. **直接下載執行檔**：見[下載](#下載)。
4. **Docker**：見 [Docker](#docker)。

## 設定精靈

```sh
pgmote setup
```

依序設定三件事，直接按 Enter 就用預設值：

1. 管理員密碼（12 字元以上）。
2. 第一條 PostgreSQL 連線，當場測試，連不上會說明原因。
3. 開機自動執行（macOS、Linux），同意後立刻在背景啟動。

完成後瀏覽器開 `http://127.0.0.1:8432`，用帳號 `admin` 登入。之後再執行一次可以加連線，不會動到已設定的管理員。

- 開關自動執行：`pgmote autostart on`、`off`、`status`。關閉只停止程式，資料不動。
- 更新版本後，或移動執行檔後，先 `off` 再 `on` 才會換成新的。
- Windows 不支援開機自動執行，精靈會跳過這一步。
- macOS 不讓背景程式讀取「文件」「桌面」「下載項目」，執行檔要放在其他資料夾。
- 不用精靈也可以：直接執行 `pgmote`，在瀏覽器輸入終端機顯示的設定碼。

全部指令看 `pgmote --help`。

## 下載

到 GitHub Releases 下載對應平台的檔案，並用同頁的 `SHA256SUMS` 核對：

- Linux x86_64：`pgmote-linux-x86_64`
- Linux arm64：`pgmote-linux-arm64`
- macOS Apple Silicon：`pgmote-macos-arm64`
- Windows x86_64：`pgmote-windows-x86_64.exe`

```sh
sha256sum -c SHA256SUMS --ignore-missing
mkdir -p ~/.local/bin
install -m 755 pgmote-linux-x86_64 ~/.local/bin/pgmote
~/.local/bin/pgmote setup
```

macOS 版沒有經過 Apple 公證，從瀏覽器下載的檔案核對雜湊值後，先解除隔離標記才能執行：

```sh
xattr -d com.apple.quarantine pgmote-macos-arm64
```

## Docker

先跑一次精靈，再啟動；開機自動執行由 Docker 的重啟設定負責：

```sh
docker run -it --rm -v pgmote-data:/home/nonroot ghcr.io/adaawu/pgmote:<版本> setup
docker run -d --name pgmote --restart unless-stopped -p 127.0.0.1:8432:8432 \
  -v pgmote-data:/home/nonroot ghcr.io/adaawu/pgmote:<版本>
```

容器內對外監聽，因此預設啟用自簽憑證的 HTTPS，網址改用 `https://`。

資料庫在同一台電腦上時，精靈的「主機」不能填 `localhost`，Docker Desktop 填 `host.docker.internal`。

映像檔已附 PostgreSQL 19 的 `pg_dump`、`pg_dumpall`、`pg_restore`、`psql`，備份、還原與終端機不用另外裝工具。

## 設定

設定檔是資料目錄下的 `pgmote.toml`，也可用環境變數 `PGMOTE_CONFIG` 指定路徑。

- 資料目錄：macOS 為 `~/Library/Application Support/pgmote`，Linux 為 `~/.local/share/pgmote`，Windows 為 `%APPDATA%\pgmote`；可用 `PGMOTE_DATA_DIR` 改。
- `bind`：監聽位址，預設 `127.0.0.1:8432`。監聽非本機位址時必須啟用 TLS。
- `trusted_proxies`：前面的反向代理的位址，見[放在反向代理後面](#放在反向代理後面)。
- `[tls] mode`：`off`、`self_signed`（首次啟動自動產生自簽憑證）或 `files`（搭配 `cert_file`、`key_file`）。
- `[tools] bin_dir`：備份還原用的 `pg_dump`、`pg_restore`、`psql` 所在目錄；空白時自動偵測。還原要 14.25、15.20、16.16、17.12、18.7 以上或 19，更舊的有安全漏洞，pgMote 不使用。
- `[files] quota`：每個帳號的檔案空間上限，預設 `50GiB`。
- `[auth] require_mfa`：設為 `true` 時每個帳號都要啟用兩階段驗證，預設 `false`。

### 放在反向代理後面

用網域名稱與正式憑證開放給多人時，讓代理處理 HTTPS，pgMote 只監聽本機。

1. `pgmote.toml` 填網域與代理的位址，重新啟動：

```toml
allowed_hosts = ["pgmote.example.com"]
trusted_proxies = ["127.0.0.1"]      # 代理連過來的位址或網段
```

2. nginx 的設定：

```nginx
server {
    listen 80;
    server_name pgmote.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name pgmote.example.com;
    ssl_certificate     /etc/nginx/pgmote.crt;
    ssl_certificate_key /etc/nginx/pgmote.key;

    client_max_body_size 1g;                # 和 import_body_limit 一致，預設的 1 MB 會擋掉匯入
    proxy_request_buffering off;            # 上傳與下載直接轉送，不先存在代理
    proxy_buffering off;
    proxy_read_timeout 1h;                  # 查詢執行超過這個時間會被代理切斷

    location / {
        proxy_pass http://127.0.0.1:8432;
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;   # 要含埠號，pgMote 會和網頁的來源比對
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

- `trusted_proxies` 只填代理本身。沒填時，稽核紀錄的來源都是代理的位址，有人猜錯密碼會讓所有人一起被鎖定。
- 代理在另一台主機或容器時，pgMote 要對外監聽，因此要開 TLS：`[tls] mode` 設 `self_signed`，`proxy_pass` 改成 `https://`。
- 其他代理要做到同樣的事：保留原本的 `Host`、帶上述兩個轉送標頭、放寬上傳大小與等待時間。
- 要用獨立的網域或埠號，不支援放在子路徑下。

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
    proxy_set_header X-Remote-User $remote_user;
    proxy_set_header X-Pgmote-Proxy-Secret "密碼檔的內容";
    # 其餘照「放在反向代理後面」的 location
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
- ERD 關聯圖、結構比對（產生同步腳本）、網頁版 psql 終端機、預存程序除錯器、幾何資料檢視（實驗性）
- 用文字描述產生 SQL、執行計畫建議、安全與效能報告（AI，要自己的 Anthropic 金鑰）
- 排程工作：pgAgent 與 pg_timetable
- 雲端資料庫：Amazon RDS、Azure、Google Cloud SQL、pgEdge Starfleet
- 多人帳號與角色、兩階段驗證、公司帳號登入（OIDC、LDAP、反向代理）、連線分組與共用、每個帳號自己的檔案空間
- EDB 專屬物件、排程器、PGD 節點（實驗性，變更只產生語句）
- 介面語言：繁體中文、English、简体中文

完整進度見 `docs/STATUS.md`，資安設計見 `docs/SECURITY.md`。

## 從原始碼建置

```sh
cd crates/frontend && trunk build --release && cd ../..
cargo build --release -p pgmote
```

需要 Rust stable、`wasm32-unknown-unknown` 目標與 trunk。前端要先建，正式版後端沒有前端時會停止建置。

發布到 crates.io：`scripts/publish.sh` 只檢查，加 `--upload` 才上傳。

## 授權

MIT，全文見 `LICENSE`。用到的第三方套件與授權列在發行頁的 `pgmote-third-party-notices.txt`，映像檔裡放在 `/usr/share/doc`。
