#!/usr/bin/env bash
# Build the latest origin/main desktop app on macOS and install it to /Applications.
# Usage: ./scripts/dev/build-install-main.sh
# Reuses a cached worktree (node_modules/sidecars/target are shared from the main
# checkout) so subsequent runs stay fast. Never touches the main working tree.
set -euo pipefail

APP_DIR="${CROSSBOW_APP_DIR:-/Applications}"
APP_NAME="Crossbow.app"
BUNDLE_ID="com.richard.crossbow"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || die "this script only supports macOS"
[ -d "$APP_DIR" ] || die "app dir not found: $APP_DIR"

say "fetching origin/main"
git fetch origin main --quiet
COMMIT="$(git rev-parse origin/main)"
VERSION="$(python3 - <<'PY'
import json
print(json.load(open('apps/desktop/src-tauri/tauri.conf.json'))['version'])
PY
)"

CACHE_ROOT="${XDG_CACHE_HOME:-$HOME/Library/Caches}/Crossbow"
BUILD_DIR="$CACHE_ROOT/main-build"
LOCK_DIR="$CACHE_ROOT/main-build.lock"
mkdir -p "$CACHE_ROOT"

if ! mkdir "$LOCK_DIR" 2>/dev/null; then
  die "another build is running (remove $LOCK_DIR if it is stale)"
fi
cleanup() { rmdir "$LOCK_DIR" 2>/dev/null || true; }
trap cleanup EXIT

if [ -e "$BUILD_DIR/.git" ]; then
  say "updating cached worktree"
  git -C "$BUILD_DIR" reset --hard "$COMMIT" --quiet
elif [ -d "$BUILD_DIR" ]; then
  die "$BUILD_DIR exists but is not a git worktree; move it away first"
else
  say "creating cached worktree"
  git worktree add --detach "$BUILD_DIR" "$COMMIT"
fi

# Reuse the main checkout's dependencies and sidecar binary to avoid reinstalling.
link_shared() {
  local src="$1" dst="$2"
  if [ -L "$dst" ]; then
    ln -sfn "$src" "$dst"
  elif [ ! -e "$dst" ]; then
    ln -sfn "$src" "$dst"
  fi
}
[ -d "$ROOT/node_modules" ] || die "missing node_modules; run: pnpm install"
[ -d "$ROOT/apps/desktop/node_modules" ] || die "missing apps/desktop/node_modules; run: pnpm install"
link_shared "$ROOT/node_modules" "$BUILD_DIR/node_modules"
link_shared "$ROOT/apps/desktop/node_modules" "$BUILD_DIR/apps/desktop/node_modules"

SIDECAR="$ROOT/apps/desktop/src-tauri/binaries/mihomo-aarch64-apple-darwin"
if [ ! -f "$SIDECAR" ]; then
  say "sidecar missing; downloading pinned mihomo"
  python3 "$ROOT/scripts/ci/download_sidecar.py" aarch64-apple-darwin
fi
link_shared "$ROOT/apps/desktop/src-tauri/binaries" "$BUILD_DIR/apps/desktop/src-tauri/binaries"

# Share the cargo target dir for incremental builds. Remove this symlink to get
# a fully isolated build directory instead.
if [ ! -e "$BUILD_DIR/target" ]; then
  link_shared "$ROOT/target" "$BUILD_DIR/target"
fi

BUILT="$BUILD_DIR/target/release/bundle/macos/$APP_NAME"
STAMP="$CACHE_ROOT/main-build.commit"
if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$COMMIT" ] && [ -d "$BUILT" ]; then
  say "reusing cached build for ${COMMIT:0:8}"
else
  say "building Crossbow $VERSION from ${COMMIT:0:8} (this can take a few minutes)"
  (cd "$BUILD_DIR/apps/desktop" && \
    npm run tauri build -- --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}')
  [ -d "$BUILT" ] || die "build succeeded but app bundle is missing: $BUILT"
  printf '%s\n' "$COMMIT" > "$STAMP"
fi

# Quit a running installed copy. Refuse to force-kill: that can leave the system
# proxy pointed at a dead core.
if pgrep -f "$APP_DIR/$APP_NAME/Contents/MacOS/crossbow-desktop" >/dev/null 2>&1; then
  say "quitting running Crossbow"
  osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
  for attempt in 1 2 3; do
    for _ in $(seq 1 20); do
      pgrep -f "$APP_DIR/$APP_NAME/Contents/MacOS/crossbow-desktop" >/dev/null 2>&1 || break
      sleep 0.5
    done
    pgrep -f "$APP_DIR/$APP_NAME/Contents/MacOS/crossbow-desktop" >/dev/null 2>&1 || break
    say "Crossbow did not exit yet (attempt $attempt/3)"
    osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
  done
  if pgrep -f "$APP_DIR/$APP_NAME/Contents/MacOS/crossbow-desktop" >/dev/null 2>&1; then
    die "Crossbow is still running; quit it from the menu bar (Cmd+Q) and rerun"
  fi
fi

BACKUP=""
if [ -d "$APP_DIR/$APP_NAME" ]; then
  BACKUP="/tmp/$APP_NAME.bak-$(date +%Y%m%d-%H%M%S)"
  say "backing up current app -> $BACKUP"
  ditto "$APP_DIR/$APP_NAME" "$BACKUP"
fi

say "installing -> $APP_DIR/$APP_NAME"
rm -rf "$APP_DIR/$APP_NAME"
ditto "$BUILT" "$APP_DIR/$APP_NAME"
chown -R "$(id -un):$(id -gn)" "$APP_DIR/$APP_NAME"
xattr -dr com.apple.quarantine "$APP_DIR/$APP_NAME" 2>/dev/null || true

if [ "${CROSSBOW_NO_LAUNCH:-0}" = "1" ]; then
  say "skipping launch (CROSSBOW_NO_LAUNCH=1)"
else
  say "launching"
  open -a "$APP_DIR/$APP_NAME"
fi

printf '\n'
say "done: Crossbow $VERSION ($COMMIT)"
[ -n "$BACKUP" ] && printf 'rollback:  rm -rf %q && ditto %q %q\n' "$APP_DIR/$APP_NAME" "$BACKUP" "$APP_DIR/$APP_NAME"
