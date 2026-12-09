#!/usr/bin/env bash
# 檢查發行檔體積是否在上限內
set -euo pipefail

binary="${1:-target/release/pgmote}"
limit_mb="${2:-30}"

size_bytes=$(wc -c < "$binary")
limit_bytes=$((limit_mb * 1024 * 1024))
echo "發行檔 ${size_bytes} bytes，上限 ${limit_bytes} bytes"

if [ "$size_bytes" -gt "$limit_bytes" ]; then
  echo "超過上限 ${limit_mb} MB" >&2
  exit 1
fi
