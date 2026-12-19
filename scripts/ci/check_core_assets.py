#!/usr/bin/env python3
"""Keep pinned core versions and SHA-256 tables consistent (#849).

Offline (default, runs in `release_checks.py source`):
  * apps/desktop/src-tauri/src/engine/download.rs  CORE_VERSION + ASSET_SHA256
  * crates/crossbow-core/src/singbox_convert.rs    SINGBOX_VERSION
  * scripts/ci/download_sidecar.py                 VERSION + ASSETS
must agree: every table entry belongs to the pinned versions, every supported
platform has exactly one entry, and the CI sidecar table equals the runtime one.

`--online` additionally compares every digest with the one GitHub publishes for
the release asset (advisory; needs network).
"""
import argparse
import json
import os
from pathlib import Path
import re
import sys
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
DOWNLOAD_RS = 'apps/desktop/src-tauri/src/engine/download.rs'
SINGBOX_RS = 'crates/crossbow-core/src/singbox_convert.rs'
SIDECAR_PY = 'scripts/ci/download_sidecar.py'
MIHOMO_REPO = 'MetaCubeX/mihomo'
SINGBOX_REPO = 'SagerNet/sing-box'
PLATFORMS = [(os_, arch) for os_ in ('darwin', 'linux', 'windows') for arch in ('amd64', 'arm64')]
HEX64 = re.compile(r'[0-9a-f]{64}')
ENTRY = re.compile(r'\(\s*"([^"]+)"\s*,\s*"([^"]*)"\s*,?\s*\)')


def read(root, rel):
    return (root / rel).read_text(encoding='utf-8')


def find_one(pattern, text, what):
    match = re.search(pattern, text)
    if match is None:
        raise ValueError(f'Cannot find {what}')
    return match.group(1)


def rust_table(text):
    start = text.find('ASSET_SHA256')
    block_start = text.find('&[', text.find('=', start))
    block_end = text.find('\n];', block_start)
    if start < 0 or block_start < 0 or block_end < 0:
        raise ValueError('Cannot find ASSET_SHA256 table in engine/download.rs')
    block = text[block_start + 2:block_end]
    entries = ENTRY.findall(block)
    leftover = ENTRY.sub('', block)
    leftover = re.sub(r'//[^\n]*', '', leftover)
    if leftover.replace(',', '').strip():
        raise ValueError('ASSET_SHA256 has entries this check cannot parse')
    tags = set(re.findall(r'releases/tag/(\S+)', block))
    return entries, tags


def expected_assets(core_version, singbox_version):
    """asset name -> (repo, release tag)."""
    expected = {}
    for os_, arch in PLATFORMS:
        ext = 'zip' if os_ == 'windows' else 'gz'
        expected[f'mihomo-{os_}-{arch}-{core_version}.{ext}'] = (MIHOMO_REPO, core_version)
        ext = 'zip' if os_ == 'windows' else 'tar.gz'
        expected[f'sing-box-{singbox_version}-{os_}-{arch}.{ext}'] = (SINGBOX_REPO, f'v{singbox_version}')
    return expected


def load(root=ROOT):
    download = read(root, DOWNLOAD_RS)
    core_version = find_one(r'CORE_VERSION: &str = "([^"]+)"', download, 'CORE_VERSION')
    singbox_version = find_one(r'SINGBOX_VERSION: &str = "([^"]+)"', read(root, SINGBOX_RS), 'SINGBOX_VERSION')
    entries, tags = rust_table(download)
    sidecar = read(root, SIDECAR_PY)
    sidecar_version = find_one(r"VERSION = '([^']+)'", sidecar, 'download_sidecar.py VERSION')
    sidecar_assets = re.findall(r"\(\s*'([^']+)'\s*,\s*'([^']*)'\s*\)", sidecar)
    return {
        'core_version': core_version,
        'singbox_version': singbox_version,
        'entries': entries,
        'tags': tags,
        'sidecar_version': sidecar_version,
        'sidecar_assets': sidecar_assets,
    }


def problems(data):
    found = []
    core_version, singbox_version = data['core_version'], data['singbox_version']
    table = {}
    for name, digest in data['entries']:
        if name in table:
            found.append(f'duplicate ASSET_SHA256 entry: {name}')
        table[name] = digest
        if not HEX64.fullmatch(digest):
            found.append(f'{name}: digest must be 64 lowercase hex chars')
    digests = [d for _, d in data['entries'] if HEX64.fullmatch(d)]
    if len(set(digests)) != len(digests):
        found.append('ASSET_SHA256 contains the same digest for different assets')

    expected = expected_assets(core_version, singbox_version)
    for name in sorted(expected.keys() - table.keys()):
        found.append(f'missing ASSET_SHA256 entry: {name}')
    for name in sorted(table.keys() - expected.keys()):
        found.append(f'stale or unexpected ASSET_SHA256 entry (not {core_version} / {singbox_version}): {name}')

    want_tags = {core_version, f'v{singbox_version}'}
    if data['tags'] != want_tags:
        found.append(f"ASSET_SHA256 release-tag comments {sorted(data['tags'])} must be {sorted(want_tags)}")

    if data['sidecar_version'] != core_version:
        found.append(f"download_sidecar.py VERSION {data['sidecar_version']} != CORE_VERSION {core_version}")
    for name, digest in data['sidecar_assets']:
        if name not in table:
            found.append(f'download_sidecar.py asset not in ASSET_SHA256: {name}')
        elif table[name] != digest:
            found.append(f'download_sidecar.py digest differs from ASSET_SHA256: {name}')
    if not data['sidecar_assets']:
        found.append('download_sidecar.py ASSETS is empty')
    return found


def check(root=ROOT):
    found = problems(load(root))
    if found:
        raise ValueError('Core asset pin check failed:\n  - ' + '\n  - '.join(found))


def fetch_release_digests(repo, tag):
    request = urllib.request.Request(
        f'https://api.github.com/repos/{repo}/releases/tags/{tag}',
        headers={'Accept': 'application/vnd.github+json'})
    token = os.environ.get('GITHUB_TOKEN') or os.environ.get('GH_TOKEN')
    if token:
        request.add_unredirected_header('Authorization', f'Bearer {token}')
    with urllib.request.urlopen(request, timeout=30) as response:
        release = json.load(response)
    return {asset['name']: (asset.get('digest') or '').removeprefix('sha256:')
            for asset in release.get('assets', [])}


def check_online(root=ROOT, fetch=fetch_release_digests):
    data = load(root)
    expected = expected_assets(data['core_version'], data['singbox_version'])
    published = {}
    found = []
    for name, digest in data['entries']:
        repo, tag = expected.get(name, (None, None))
        if repo is None:
            continue
        if (repo, tag) not in published:
            published[(repo, tag)] = fetch(repo, tag)
        upstream = published[(repo, tag)].get(name)
        if not upstream:
            found.append(f'{name}: no published digest in {repo}@{tag}')
        elif upstream != digest:
            found.append(f'{name}: pinned {digest} != published {upstream}')
    if found:
        raise ValueError('Core asset online check failed:\n  - ' + '\n  - '.join(found))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--online', action='store_true', help='compare digests with GitHub release metadata')
    args = parser.parse_args(argv)
    try:
        check()
        if args.online:
            check_online()
    except (ValueError, OSError) as error:
        print(error, file=sys.stderr)
        return 1
    print('Core asset pins consistent' + (' (online verified)' if args.online else ''))
    return 0


if __name__ == '__main__':
    sys.exit(main())
