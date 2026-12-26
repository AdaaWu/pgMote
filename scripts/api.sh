#!/usr/bin/env bash
# 開發驗收用：帶登入 cookie 與同源標頭呼叫 pgMote API
#   PGMOTE_PW=… scripts/api.sh login    （帳號預設 admin，用 PGMOTE_USER 換人，PGMOTE_JAR 分開存登入狀態）
#   scripts/api.sh GET /api/links
#   scripts/api.sh POST /api/links '{"connection_id":1}'
# 最後一行印出 HTTP 狀態碼
set -euo pipefail
base="${PGMOTE_URL:-http://127.0.0.1:8432}"
jar="${PGMOTE_JAR:-${TMPDIR:-/tmp}/pgmote-dev.cookies}"

if [ "${1:-}" = login ]; then
  : "${PGMOTE_PW:?先設定 PGMOTE_PW 為帳號的密碼}"
  body=$(python3 -c 'import json,os;print(json.dumps({"username":os.environ.get("PGMOTE_USER","admin"),"password":os.environ["PGMOTE_PW"]}))')
  curl -sS -c "$jar" -H "Origin: $base" -H 'Content-Type: application/json' \
    --data-binary "$body" -w '\n%{http_code}\n' "$base/api/auth/login"
  exit
fi

[ $# -ge 2 ] || { echo "用法：scripts/api.sh METHOD PATH [JSON]" >&2; exit 2; }
method=$1
path=$2
body=${3:-}
args=(-sS -b "$jar" -c "$jar" -X "$method" -H "Origin: $base" -w '\n%{http_code}\n')
if [ -n "$body" ]; then
  args+=(-H 'Content-Type: application/json' --data-binary "$body")
fi
curl "${args[@]}" "$base$path"
