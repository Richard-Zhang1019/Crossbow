#!/usr/bin/env python3
"""Guard against committed design archives and oversized repository files (#861)."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DISALLOWED_DESIGN_DIR = "docs/designs"
MAX_ASSET_BYTES = 512 * 1024
SKIP_DIRS = {
    ".astro",
    ".build",
    ".git",
    "Frameworks",
    "binaries",
    "build",
    "dist",
    "gen",
    "node_modules",
    "target",
}
IGNORED_FILES = {
    "Cargo.lock",
    "pnpm-lock.yaml",
}


def find_disallowed_design_files(base: Path = ROOT) -> list[str]:
    designs_dir = base / DISALLOWED_DESIGN_DIR
    if not designs_dir.exists():
        return []
    found: list[str] = []
    for dirpath, dirnames, filenames in os.walk(designs_dir):
        dirnames.sort()
        for name in sorted(filenames):
            path = Path(dirpath) / name
            found.append(path.relative_to(base).as_posix())
    return found


def find_oversized_files(
    base: Path = ROOT,
    max_bytes: int = MAX_ASSET_BYTES,
) -> list[tuple[str, int]]:
    findings: list[tuple[str, int]] = []
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for name in sorted(filenames):
            if name in IGNORED_FILES:
                continue
            path = Path(dirpath) / name
            if not path.is_file() or path.is_symlink():
                continue
            size = path.stat().st_size
            if size > max_bytes:
                findings.append((path.relative_to(base).as_posix(), size))
    findings.sort(key=lambda item: (-item[1], item[0]))
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Fail on files under docs/designs/ and warn on files over 512 KiB."
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit non-zero if any oversized file is found.",
    )
    args = parser.parse_args(argv)

    in_actions = os.environ.get("GITHUB_ACTIONS", "").lower() == "true"
    disallowed = find_disallowed_design_files()
    oversized = find_oversized_files()

    for rel_path in disallowed:
        msg = (
            f"{rel_path} is inside {DISALLOWED_DESIGN_DIR}/; "
            "design drafts must not be committed to the repository (#861)"
        )
        if in_actions:
            print(f"::error file={rel_path},title=Disallowed design draft::{msg}")
        else:
            print(f"ERROR {msg}")

    for rel_path, size in oversized:
        kib = size / 1024
        limit_kib = MAX_ASSET_BYTES / 1024
        msg = f"{rel_path} is {kib:.1f} KiB (limit: {limit_kib:.0f} KiB)"
        if in_actions:
            print(f"::warning file={rel_path},title=Large repository file::{msg}")
        else:
            print(f"WARN {msg}")

    if disallowed:
        print(
            f"repo asset check failed: {len(disallowed)} disallowed file(s) "
            f"under {DISALLOWED_DESIGN_DIR}/"
        )
        return 1

    if oversized:
        print(
            f"repo asset warning summary: {len(oversized)} file(s) over "
            f"{MAX_ASSET_BYTES // 1024} KiB"
        )
        return 1 if args.strict else 0

    print("repo asset check ok (no docs/designs files, no oversized files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
