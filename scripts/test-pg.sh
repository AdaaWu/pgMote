#!/usr/bin/env bash
# 用 Docker 起一台 PostgreSQL，跑需要真實伺服器的測試
set -euo pipefail

image="${PGMOTE_TEST_IMAGE:-postgres:18}"
name="pgmote-test-$$"
port="${PGMOTE_TEST_PORT:-55432}"
password="$(openssl rand -hex 16)"
dir="$(mktemp -d)"
chmod 755 "$dir"

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$dir"
}
trap cleanup EXIT

cat > "$dir/pg_hba.conf" <<HBA
local all all trust
host all all all scram-sha-256
HBA
chmod 644 "$dir/pg_hba.conf"

docker run -d --name "$name" \
  -e POSTGRES_PASSWORD="$password" \
  -p "127.0.0.1:$port:5432" \
  -v "$dir:/etc/pgmote" \
  "$image" -c hba_file=/etc/pgmote/pg_hba.conf >/dev/null

for _ in $(seq 1 60); do
  if docker exec "$name" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 1
done
[ "${ready:-0}" = 1 ] || { echo "PostgreSQL 沒有在時限內啟動" >&2; docker logs "$name" >&2; exit 1; }
# 初始化期間伺服器會重啟一次，等第二次就緒
sleep 2
docker exec "$name" pg_isready -U postgres -h 127.0.0.1 >/dev/null

export PGMOTE_TEST_HBA_FILE="$dir/pg_hba.conf"
export PGMOTE_TEST_PG_URL="postgres://postgres:$password@127.0.0.1:$port/postgres"
cargo test -p pgmote-ops --test hba_apply_pg -- --nocapture
