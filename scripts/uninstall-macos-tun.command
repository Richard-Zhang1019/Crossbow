#!/bin/bash
# Remove Crossbow's macOS TUN privileged core copies safely (#983).
set -euo pipefail

APP_ROOT="/Library/Application Support/Crossbow"
CORE_DIR="$APP_ROOT/core"
USER_UID="$(/usr/bin/id -u)"
USER_DIR="$CORE_DIR/$USER_UID"
LEGACY_DIRS=(
  "$HOME/Library/Application Support/com.richard.crossbow/tun-binaries"
  "$HOME/Library/Application Support/com.crossbow.app/tun-binaries"
)

say() { printf '%s\n' "$*"; }
fail() { printf '卸载中止：%s\n' "$*" >&2; exit 1; }

[[ "$(uname -s)" == "Darwin" ]] || fail "此脚本仅适用于 macOS"
[[ "$USER_UID" -ne 0 ]] || fail "请以需要撤销授权的普通用户运行；脚本会单独申请管理员授权"

is_tun_binary() {
  local binary="$1" root
  case "$binary" in
    "$USER_DIR"/*/mihomo|"$USER_DIR"/*/sing-box) return 0 ;;
  esac
  for root in "${LEGACY_DIRS[@]}"; do
    case "$binary" in
      "$root"/*/mihomo|"$root"/*/sing-box) return 0 ;;
    esac
  done
  return 1
}

ensure_no_running_tun_core() {
  local pid binary process_list
  process_list="$(/bin/ps -axo pid=,comm=)"
  while read -r pid binary; do
    [[ "$pid" =~ ^[0-9]+$ ]] || continue
    if is_tun_binary "$binary"; then
      fail "当前账号的 TUN 内核（PID $pid）仍在运行。请关闭 TUN 并完全退出 Crossbow；如无法退出，请先运行 recover-tun-network.command"
    fi
  done <<< "$process_list"
}

say "Crossbow macOS TUN 授权副本清理"
[ ! -L "$APP_ROOT" ] || fail "$APP_ROOT 是符号链接，已中止"
[ ! -L "$CORE_DIR" ] || fail "$CORE_DIR 是符号链接，已中止"
[ ! -L "$USER_DIR" ] || fail "$USER_DIR 是符号链接，已中止"

ensure_no_running_tun_core

for dir in "$APP_ROOT" "$CORE_DIR"; do
  [ ! -e "$dir" ] || [ "$(/usr/bin/stat -f '%HT:%u:%Lp' -- "$dir")" = "Directory:0:755" ] ||
    fail "$dir 属主或权限异常，已中止"
done
if [ -e "$USER_DIR" ]; then
  [ "$(/usr/bin/stat -f '%HT:%u:%Lp' -- "$USER_DIR")" = "Directory:0:700" ] ||
    fail "$USER_DIR 属主或权限异常，已中止"
  sudo /bin/rm -rf -- "$USER_DIR"
  say "已删除 $USER_DIR"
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
