#!/bin/bash
set -euo pipefail
repo_dir="$(cd "$(dirname "$0")/../.." && pwd)"
core_dir="$repo_dir/apps/ios/TunnelCore"
output_dir="$repo_dir/apps/ios/Frameworks"
export GOTOOLCHAIN="${GOTOOLCHAIN:-local}"
export PATH="$(go env GOPATH)/bin:$PATH"
cd "$core_dir"
gomobile_version="$(go list -m -f '{{.Version}}' github.com/sagernet/gomobile)"
sing_box_version="$(go list -m -f '{{.Version}}' github.com/sagernet/sing-box)"
go install github.com/sagernet/gomobile/cmd/gomobile@"$gomobile_version"
go install github.com/sagernet/gomobile/cmd/gobind@"$gomobile_version"
mkdir -p "$output_dir"
gomobile bind -v -target="${CROSSBOW_APPLE_TARGETS:-ios,iossimulator}" \
  -iosversion=17.0 -o "$output_dir/Tunnelcore.xcframework" \
  -trimpath -ldflags="-s -w -X github.com/sagernet/sing-box/constant.Version=${sing_box_version#v}" \
  -tags=with_gvisor,with_quic,with_utls,with_clash_api,with_low_memory .
