#!/bin/bash
# Remove Crossbow's macOS TUN privileged core copies safely (#983).
set -euo pipefail

APP_ROOT="/Library/Application Support/Crossbow"
CORE_DIR="$APP_ROOT/core"
LEGACY_DIRS=(
  "$HOME/Library/Application Support/com.richard.crossbow/tun-binaries"
  "$HOME/Library/Application Support/com.crossbow.app/tun-binaries"
)

say() { printf '%s\n' "$*"; }
fail() { printf '卸载中止：%s\n' "$*" >&2; exit 1; }

[[ "$(uname -s)" == "Darwin" ]] || fail "此脚本仅适用于 macOS"

is_tun_binary() {
  local binary="$1" root
  case "$binary" in
    "$CORE_DIR"/*/mihomo|"$CORE_DIR"/*/sing-box) return 0 ;;
  esac
  for root in "${LEGACY_DIRS[@]}"; do
    case "$binary" in
      "$root"/*/mihomo|"$root"/*/sing-box) return 0 ;;
    esac
  done
  return 1
}

stop_running_tun_cores() {
  local pid binary
  while read -r pid binary; do
    [[ "$pid" =~ ^[0-9]+$ ]] || continue
    if is_tun_binary "$binary"; then
      say "停止 Crossbow TUN 内核 PID $pid ($binary)"
      sudo /bin/kill -TERM "$pid" || true
    fi
  done < <(/bin/ps -axo pid=,comm=)
}

say "Crossbow macOS TUN 授权副本清理"
[ ! -L "$APP_ROOT" ] || fail "$APP_ROOT 是符号链接，已中止"
[ ! -L "$CORE_DIR" ] || fail "$CORE_DIR 是符号链接，已中止"

stop_running_tun_cores

if [ -e "$CORE_DIR" ]; then
  if [ "$(/usr/bin/stat -f '%HT:%u' -- "$CORE_DIR")" != "Directory:0" ]; then
    fail "$CORE_DIR 属主异常（非 root），已中止"
  fi
  sudo /bin/rm -rf -- "$CORE_DIR"
  say "已删除 $CORE_DIR"
fi

if [ -d "$APP_ROOT" ]; then
  sudo /bin/rmdir -- "$APP_ROOT" 2>/dev/null || true
fi

for legacy in "${LEGACY_DIRS[@]}"; do
  [ -e "$legacy" ] || continue
  if [ -L "$legacy" ] || [ ! -d "$legacy" ]; then
    say "跳过异常路径 $legacy"
    continue
  fi
  /bin/rm -rf -- "$legacy"
  say "已删除遗留用户目录副本 $legacy"
done

say "清理完成。"
