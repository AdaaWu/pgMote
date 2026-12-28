#!/bin/sh
# 下載 pgMote 執行檔、核對雜湊值並安裝，不需要 Rust
#   curl -fsSL https://raw.githubusercontent.com/AdaaWu/pgMote/main/scripts/install.sh | sh
# PGMOTE_VERSION 指定版本，例如 v0.2.0；PGMOTE_BIN_DIR 指定安裝目錄，預設 ~/.local/bin
set -eu

# 依系統語言選中文或英文
say() {
  case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in
    zh*) printf '%s\n' "$1" ;;
    *) printf '%s\n' "$2" ;;
  esac
}

fail() {
  say "✗ $1" "✗ $2" >&2
  exit 1
}

hash_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

main() {
  case "$(uname -s) $(uname -m)" in
    "Darwin arm64") file=pgmote-macos-arm64 ;;
    "Linux x86_64") file=pgmote-linux-x86_64 ;;
    "Linux aarch64" | "Linux arm64") file=pgmote-linux-arm64 ;;
    *)
      fail "沒有 $(uname -s) $(uname -m) 的執行檔，請改用 cargo install pgmote" \
        "There's no build for $(uname -s) $(uname -m). Use cargo install pgmote instead."
      ;;
  esac

  releases=https://github.com/AdaaWu/pgMote/releases
  if [ -n "${PGMOTE_VERSION:-}" ]; then
    from="$releases/download/$PGMOTE_VERSION"
  else
    from="$releases/latest/download"
  fi
  bin="${PGMOTE_BIN_DIR:-$HOME/.local/bin}"

  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  say "下載 $file" "Downloading $file"
  for name in "$file" SHA256SUMS; do
    curl -fsSL --proto '=https' --retry 3 -o "$work/$name" "$from/$name" ||
      fail "下載失敗：$from/$name" "Download failed: $from/$name"
  done

  expected="$(awk -v file="$file" '$2 == file || $2 == "*" file { print $1 }' "$work/SHA256SUMS")"
  if [ -z "$expected" ] || [ "$expected" != "$(hash_of "$work/$file")" ]; then
    fail "雜湊值不符，沒有安裝" "The checksum doesn't match, so nothing was installed."
  fi

  chmod 755 "$work/$file"
  version="$("$work/$file" --version)" ||
    fail "執行檔在這個系統上跑不起來，請改用 cargo install pgmote" \
      "This build doesn't run on your system. Use cargo install pgmote instead."
  mkdir -p "$bin"
  mv "$work/$file" "$bin/pgmote"
  say "✓ 已安裝 $version 到 $bin/pgmote" "✓ Installed $version to $bin/pgmote"

  case ":$PATH:" in
    *":$bin:"*) next="pgmote setup" ;;
    *)
      say "$bin 不在 PATH 裡，請把它加進 shell 的設定檔" "$bin isn't in your PATH. Add it to your shell profile."
      next="$bin/pgmote setup"
      ;;
  esac
  say "下一步：執行 $next" "Next: run $next"
}

main
