#!/usr/bin/env python3
"""Verify zh/en i18n key parity and reject duplicate keys in desktop and site."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PAIRS: tuple[tuple[str, Path, Path], ...] = (
    (
        "desktop",
        Path("apps/desktop/src/i18n/zh.ts"),
        Path("apps/desktop/src/i18n/en.ts"),
    ),
    (
        "site",
        Path("apps/site/src/i18n/zh.ts"),
        Path("apps/site/src/i18n/en.ts"),
    ),
)

KEY_RE = re.compile(r'^\s{2}(?:"([^"]+)"|\'([^\']+)\'|([A-Za-z0-9_.$:-]+))\s*:')
_TOKEN_RE = re.compile(
    r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`(?:\\.|[^`\\])*`|//[^\n]*|/\*[\s\S]*?\*/'
)


def _strip_comments(text: str) -> str:
    def repl(match: re.Match[str]) -> str:
        token = match.group(0)
        if token.startswith("//"):
            return ""
        if token.startswith("/*"):
            return "\n" * token.count("\n")
        return token

    return _TOKEN_RE.sub(repl, text)


def extract_keys(path: Path) -> list[str]:
    keys: list[str] = []
    cleaned = _strip_comments(path.read_text(encoding="utf-8"))
    for line in cleaned.splitlines():
        match = KEY_RE.match(line)
        if match:
            keys.append(match.group(1) or match.group(2) or match.group(3))
    return keys


def find_duplicates(keys: list[str]) -> list[str]:
    seen: set[str] = set()
    dups: set[str] = set()
    for key in keys:
        if key in seen:
            dups.add(key)
        seen.add(key)
    return sorted(dups)


def check_pair(name: str, zh_path: Path, en_path: Path) -> tuple[list[str], int]:
    errors: list[str] = []
    if not zh_path.is_file():
        return [f"[{name}] missing file: {zh_path}"], 0
    if not en_path.is_file():
        return [f"[{name}] missing file: {en_path}"], 0

    zh_keys = extract_keys(zh_path)
    en_keys = extract_keys(en_path)
    if not zh_keys:
        errors.append(f"[{name}] no keys extracted from {zh_path.name}")
    if not en_keys:
        errors.append(f"[{name}] no keys extracted from {en_path.name}")

    zh_dups = find_duplicates(zh_keys)
    en_dups = find_duplicates(en_keys)
    zh_set, en_set = set(zh_keys), set(en_keys)

    if zh_dups:
        errors.append(f"[{name}] duplicate keys in {zh_path.name}: {', '.join(zh_dups)}")
    if en_dups:
        errors.append(f"[{name}] duplicate keys in {en_path.name}: {', '.join(en_dups)}")

    missing_in_en = sorted(zh_set - en_set)
    missing_in_zh = sorted(en_set - zh_set)
    if missing_in_en:
        errors.append(
            f"[{name}] keys missing in {en_path.name} ({len(missing_in_en)}): {', '.join(missing_in_en)}"
        )
    if missing_in_zh:
        errors.append(
            f"[{name}] keys missing in {zh_path.name} ({len(missing_in_zh)}): {', '.join(missing_in_zh)}"
        )
    return errors, len(zh_set)


def check_repo(root: Path = ROOT) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    summary: list[str] = []
    for name, zh_rel, en_rel in PAIRS:
        zh_path, en_path = root / zh_rel, root / en_rel
        pair_errors, count = check_pair(name, zh_path, en_path)
        errors.extend(pair_errors)
        if not pair_errors:
            summary.append(f"{name}: {count} keys")
    return errors, summary


def main(argv: list[str] | None = None) -> int:
    root = Path(argv[0]) if argv else ROOT
    errors, summary = check_repo(root)
    if errors:
        for err in errors:
            print(f"ERROR {err}", file=sys.stderr)
        return 1
    print(f"i18n parity ok ({', '.join(summary)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
