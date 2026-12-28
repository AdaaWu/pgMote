#!/usr/bin/env bash
# 發布到 crates.io
#   scripts/publish.sh           只檢查：建前端、產生授權聲明、打包並從套件編譯一次
#   scripts/publish.sh --upload  檢查後上傳，要先執行 cargo login；上傳過的版本不能修改
set -euo pipefail
cd "$(dirname "$0")/.."

packages=(-p pgmote-shared -p pgmote-core -p pgmote-ops -p pgmote)

if [ -n "$(git status --porcelain)" ]; then
  echo "✗ 工作區還有沒提交的變更" >&2
  exit 1
fi

(cd crates/frontend && trunk build --release)
python3 scripts/notices.py crates/server/THIRD-PARTY-NOTICES.txt

# 前端與授權聲明不進版本庫，cargo 會當成沒提交的變更
cargo publish "${packages[@]}" --locked --allow-dirty --dry-run
if [ "${1:-}" = --upload ]; then
  cargo publish "${packages[@]}" --locked --allow-dirty --no-verify
else
  echo "✓ 檢查通過。要上傳請執行 scripts/publish.sh --upload"
fi
