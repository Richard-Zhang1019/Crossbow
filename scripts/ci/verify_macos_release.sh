#!/usr/bin/env bash
# Verify what users actually install, then stage exactly the checked bytes.
set -euo pipefail
TAG="${VERSION:?VERSION required}"
APP=target/release/bundle/macos/Crossbow.app
ARCHIVE=target/release/bundle/macos/Crossbow.app.tar.gz
SIGNATURE="$ARCHIVE.sig"
DMG="target/release/bundle/dmg/Crossbow_${TAG#v}_aarch64.dmg"

# stapler validate 连 Apple GK 票据服务，runner 出口瞬时抖动会让其失败
# （NSURLError -1005 / exit 68）。重试助手共享自 lib_retry.sh（Refs #102 #104 #108）
. "$(dirname "${BASH_SOURCE[0]}")/lib_retry.sh"
staple_validate() { staple_retry validate "$1"; }

# $2 非空 = 副本（DMG 挂载/解包）：跳过 stapler validate——副本的 staple
# 与主 app 逐字节相同（release_checks.py 已做全量内容比对），重复联网校验
# 只放大 Apple GK 瞬时故障的失败面（Refs #104）
check_signed_app() {
  python3 scripts/ci/release_checks.py app "$1" --tag "$TAG"
  codesign --verify --deep --strict --verbose=2 "$1"
  if [ -z "${2:-}" ]; then
    staple_validate "$1"
  fi
  spctl --assess --type execute --verbose=2 "$1"
  [ "$(lipo -archs "$1/Contents/MacOS/crossbow-desktop")" = arm64 ]
}
check_signed_app "$APP"
codesign --verify --strict --verbose=2 "$DMG"
staple_validate "$DMG"

MOUNT=$(mktemp -d)
UNPACK=$(mktemp -d)
cleanup() {
  hdiutil detach "$MOUNT" -quiet || true
  rmdir "$MOUNT" || true
  rm -rf "$UNPACK"
}
trap cleanup EXIT
hdiutil attach "$DMG" -mountpoint "$MOUNT" -readonly -nobrowse -quiet
check_signed_app "$MOUNT/Crossbow.app" skip-staple
# Match the updater against the app INSIDE the DMG, not just the build folder.
python3 scripts/ci/release_checks.py archive "$MOUNT/Crossbow.app" --tag "$TAG" \
  --archive "$ARCHIVE" --signature "$SIGNATURE"
# The updater must independently retain its signature and launch after extraction.
tar -xzf "$ARCHIVE" -C "$UNPACK"
check_signed_app "$UNPACK/Crossbow.app" skip-staple
python3 scripts/ci/smoke_macos.py "$MOUNT/Crossbow.app"
python3 scripts/ci/smoke_macos.py "$UNPACK/Crossbow.app"

rm -rf dist-macos
mkdir -p dist-macos
cp "$DMG" "$ARCHIVE" "$SIGNATURE" dist-macos/
