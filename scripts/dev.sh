#!/usr/bin/env bash
# 一鍵開發環境：資料庫、建置、啟動伺服器，第一次自動完成設定
#   scripts/dev.sh          開發模式，打開網頁自動登入
#   scripts/dev.sh --login  照正式流程輸入密碼，用來測登入頁
# 管理員密碼存在 ~/pgmote-dev-admin.txt，用 pbcopy < ~/pgmote-dev-admin.txt 複製
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
url="http://127.0.0.1:8432"
admin_file="${PGMOTE_ADMIN_FILE:-$HOME/pgmote-dev-admin.txt}"
log="$(mktemp -t pgmote-dev)"

step() { printf '\n▶ %s\n' "$1"; }
fail() { printf '✗ %s\n' "$1" >&2; exit 1; }

step "確認 Docker"
if ! docker info >/dev/null 2>&1; then
  [ "$(uname)" = Darwin ] || fail "Docker 沒有在執行，請先啟動 Docker"
  echo "Docker Desktop 沒開，正在打開…"
  open -a Docker
  for _ in $(seq 1 90); do docker info >/dev/null 2>&1 && break; sleep 2; done
  docker info >/dev/null 2>&1 || fail "Docker 沒有在 3 分鐘內啟動"
fi

step "啟動開發用資料庫"
for spec in "pgmote-dev postgres:18 55432" "pgmote-dev14 postgres:14 55414"; do
  read -r name image port <<<"$spec"
  if docker inspect "$name" >/dev/null 2>&1; then
    docker start "$name" >/dev/null
  else
    echo "建立 $name（$image）"
    docker run -d --name "$name" -e POSTGRES_PASSWORD="$(openssl rand -hex 16)" \
      -p "127.0.0.1:$port:5432" "$image" >/dev/null
  fi
  for _ in $(seq 1 60); do docker exec "$name" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1 && break; sleep 1; done
  docker exec "$name" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1 || fail "$name 沒有在時限內就緒"
  echo "✓ $name 在埠 $port"
done

step "建置"
if lsof -nP -iTCP:8432 -sTCP:LISTEN >/dev/null 2>&1; then
  fail "埠 8432 已被占用，請先關掉正在執行的 pgMote"
fi
dist="$root/crates/frontend/dist/index.html"
if [ ! -f "$dist" ] || [ -n "$(find "$root/crates/frontend" "$root/crates/shared" -newer "$dist" -type f \
    -not -path '*/dist/*' -print -quit)" ]; then
  echo "前端有變更，重新建置（約 2 分鐘）"
  (cd "$root/crates/frontend" && trunk build --release >/dev/null 2>&1) || fail "前端建置失敗，請執行 cd crates/frontend && trunk build --release 看錯誤"
fi
cargo build -q -p pgmote-server --manifest-path "$root/Cargo.toml" || fail "伺服器建置失敗"

step "啟動 pgMote"
[ "${1:-}" = --login ] || export PGMOTE_DEV_PASSWORD_FILE="$admin_file"
PGMOTE_CONFIG="$root/scripts/dev.toml" "$root/target/debug/pgmote" >"$log" 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null; rm -f "$log"' EXIT
for _ in $(seq 1 30); do grep -q "監聽於" "$log" && break; sleep 0.5; done
grep -q "監聽於" "$log" || { cat "$log" >&2; fail "伺服器沒有啟動"; }

if grep -q "設定碼" "$log"; then
  step "首次設定：管理員密碼與兩條連線"
  python3 -I - "$log" "$admin_file" "$url" <<'PY'
import http.cookiejar, json, os, re, subprocess, sys, urllib.request
log, admin_file, base = sys.argv[1:]
code = re.search(r"[A-Z0-9]{4}(?:-[A-Z0-9]{4}){7}", open(log).read()).group(0)
password = "pgMote-" + os.urandom(9).hex()
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

def call(path, body):
    req = urllib.request.Request(base + path, json.dumps(body).encode(), method="POST",
                                 headers={"Origin": base, "Content-Type": "application/json"})
    with opener.open(req) as res:
        return res.status

def db_password(container):
    env = subprocess.check_output(["docker", "inspect", container, "--format",
                                   "{{range .Config.Env}}{{println .}}{{end}}"], text=True)
    return next(l.split("=", 1)[1] for l in env.splitlines() if l.startswith("POSTGRES_PASSWORD="))

call("/api/auth/setup", {"setup_code": code, "password": password})
fd = os.open(admin_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
os.write(fd, (password + "\n").encode())
os.close(fd)
for name, port, container in [("PG18 本機", 55432, "pgmote-dev"), ("PG14 本機", 55414, "pgmote-dev14")]:
    call("/api/connections", {
        "name": name, "host": "127.0.0.1", "port": port, "database": "postgres", "username": "postgres",
        "password_mode": "stored", "password": db_password(container), "passfile_path": None,
        "ssl_mode": "disable", "ssl_root_cert": None, "ssl_client_cert": None, "ssl_client_key": None,
    })
print("✓ 管理員密碼已存到", admin_file)
print("✓ 已建立連線：PG18 本機、PG14 本機")
PY
fi

cat <<EOF

✅ pgMote 開發環境就緒：$url
   ① 打開網址，開發模式會自動登入
   ② 左側點「PG18 本機」開始用
   需要登入時：帳號 admin，密碼用 pbcopy < $admin_file 複製
   按 Ctrl+C 關閉伺服器（資料庫容器保留）
EOF
[ -f "$admin_file" ] || echo "   ⚠️ 找不到 $admin_file：把你設定的管理員密碼存進這個檔（權限 600）才能自動登入"
wait "$server"
