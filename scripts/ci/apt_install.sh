#!/usr/bin/env bash
# 统一清理 runner 预装第三方 apt 源并带退避重试安装依赖。
# v0.15.10 release-linux 因 packages.microsoft.com 403 连续失败（Refs #825）。
set -euo pipefail

SOURCES_DIR="${CROSSBOW_APT_SOURCES_DIR:-/etc/apt/sources.list.d}"
APT_CMD="${CROSSBOW_APT_CMD:-apt-get}"
APT_RETRY_BASE_DELAY="${CROSSBOW_APT_RETRY_BASE_DELAY:-10}"

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <package> [<package> ...]" >&2
  exit 2
fi

# 单测通过 CROSSBOW_APT_CMD 指向桩脚本，不能也不需要 sudo；
# 真实 CI 的 ubuntu runner 以非 root 运行，统一在这里补 sudo。
run_privileged() {
  if [ -n "${CROSSBOW_APT_CMD:-}" ] || [ "$(id -u)" -eq 0 ]; then
    "$@"
  else
    sudo "$@"
  fi
}

# Ubuntu 24.04 的 deb822 布局只保留 ubuntu.sources；旧布局仅清理微软源，
# 避免破坏 runner 上自定义的非微软 .list。find 无匹配时仍返回 0。
if [ -d "$SOURCES_DIR" ]; then
  if [ -f "$SOURCES_DIR/ubuntu.sources" ]; then
    run_privileged find "$SOURCES_DIR" -maxdepth 1 \
      \( -type f -o -type l \) ! -name 'ubuntu.sources' -delete
  else
    run_privileged find "$SOURCES_DIR" -maxdepth 1 \
      \( -type f -o -type l \) \
      \( -name 'microsoft*.list' -o -name 'microsoft*.sources' \) -delete
  fi
fi

APT_OPTS=(-o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30 -o Acquire::Retries=3)
for attempt in 1 2 3; do
  if run_privileged "$APT_CMD" "${APT_OPTS[@]}" update &&
    run_privileged "$APT_CMD" "${APT_OPTS[@]}" install -y "$@"; then
    exit 0
  fi
  echo "apt install failed (attempt $attempt/3)" >&2
  if [ "$attempt" -lt 3 ] && [ "$APT_RETRY_BASE_DELAY" -gt 0 ]; then
    sleep $((attempt * APT_RETRY_BASE_DELAY))
  fi
done
exit 1
