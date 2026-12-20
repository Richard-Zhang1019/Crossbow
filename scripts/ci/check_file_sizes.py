#!/usr/bin/env python3
"""Warn when Rust, TSX, or CSS source files exceed the #852 soft line limits."""

import argparse
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCAN_ROOTS = ("apps", "crates")
SKIP_DIRS = {
    ".astro",
    ".git",
    "build",
    "dist",
    "gen",
    "node_modules",
    "target",
}
SOFT_LIMITS: dict[str, int] = {
    ".rs": 800,
    ".tsx": 500,
    ".css": 600,
}


def find_oversized(
    base: Path = ROOT,
    scan_roots: tuple[str, ...] = SCAN_ROOTS,
    limits: dict[str, int] | None = None,
) -> list[tuple[str, int, int]]:
    active_limits = SOFT_LIMITS if limits is None else limits
    findings: list[tuple[str, int, int]] = []
    for rel_root in scan_roots:
        start = base / rel_root
        if not start.exists():
            continue
        for dirpath, dirnames, filenames in os.walk(start):
            dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
            for name in sorted(filenames):
                path = Path(dirpath) / name
                limit = active_limits.get(path.suffix)
                if limit is None:
                    continue
                line_count = len(path.read_text(encoding="utf-8").splitlines())
                if line_count > limit:
                    findings.append(
                        (path.relative_to(base).as_posix(), line_count, limit)
                    )
    findings.sort(key=lambda item: (-item[1], item[0]))
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Report Rust/TSX/CSS files above the #852 soft line limits."
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit non-zero if any file exceeds its soft limit.",
    )
    args = parser.parse_args(argv)

    findings = find_oversized()
    if not findings:
        print("file size check ok (all scanned files within soft limits)")
        return 0

    in_actions = os.environ.get("GITHUB_ACTIONS", "").lower() == "true"
    for rel_path, count, limit in findings:
        msg = f"{rel_path} has {count} lines (soft limit: {limit})"
        if in_actions:
            print(f"::warning file={rel_path},title=File size soft limit::{msg}")
        else:
            print(f"WARN {msg}")
    print(
        f"file size soft-limit summary: {len(findings)} file(s) over threshold "
        f"(Rust>{SOFT_LIMITS['.rs']}, TSX>{SOFT_LIMITS['.tsx']}, CSS>{SOFT_LIMITS['.css']})"
    )
    return 1 if args.strict else 0


if __name__ == "__main__":
    sys.exit(main())
