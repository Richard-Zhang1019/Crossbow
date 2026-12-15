#!/usr/bin/env python3
"""Enforce the #422 unwrap budgets in desktop startup and command code."""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "apps/desktop/src-tauri/src"
LIMITS = {
    "lib.rs": 0,
    "app_state.rs": 0,
    "engine/flow.rs": 4,
    "tray/wiring.rs": 4,
    "lifecycle/exit_flow.rs": 4,
}
# Whole trees scanned with a default limit of 0 (relative to ROOT).
SCAN_DIRS = (
    "apps/desktop/src-tauri/src/commands",
    "apps/desktop/src-tauri/src/notifications",
    "apps/service/src",
    "crates/crossbow-core/src",
)
# Phase-in allowlist for pre-existing production unwraps found when the scan
# widened (#755). Each entry must only go down; new code must handle errors.
LEGACY_LIMITS = {
    "apps/desktop/src-tauri/src/notifications/mod.rs": 4,
    "apps/desktop/src-tauri/src/notifications/notifications_linux.rs": 3,
    "apps/service/src/linux.rs": 2,
    "crates/crossbow-core/src/store.rs": 3,
}
# Phase-in allowlist for pre-existing production .expect(; entries must only go
# down. #755 cleared the last one.
LEGACY_EXPECT_LIMITS = {}
UNWRAP = re.compile(r"\.\s*unwrap\s*\(\s*\)")
EXPECT = re.compile(r"\.\s*expect\s*\(")
LOCK_UNWRAP = re.compile(
    r"\.\s*(?:lock|read|write)\s*\(\s*\)\s*" + UNWRAP.pattern
)
# #[cfg(test)] / #[cfg(all(test, unix))] followed by a mod, fn or impl block.
TEST_ITEM = re.compile(
    r"#\s*\[\s*cfg\s*\((?:(?!not\s*\()[^\]])*?\btest\b[^\]]*\]\s*"
    r"(?:#\s*\[[^\]]*\]\s*)*"
    r"(?:pub(?:\s*\([^)]*\))?\s+)?"
    r"(?:mod\s+\w+|(?:async\s+|unsafe\s+|const\s+)*fn\s+\w+|impl\b)[^{};]*\{"
)
# External test-only module declaration: `#[cfg(test)] mod foo;` or
# `#[cfg(test)] #[path = "foo_tests.rs"] mod tests;`.
EXTERNAL_TEST_MOD = re.compile(
    r"#\s*\[\s*cfg\s*\((?:(?!not\s*\()[^\]])*?\btest\b[^\]]*\]\s*"
    r"((?:#\s*\[[^\]]*\]\s*)*)"
    r"(?:pub(?:\s*\([^)]*\))?\s+)?"
    r"mod\s+(\w+)\s*;"
)
PATH_ATTR = re.compile(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]')
BRACE = re.compile(r"[{}]")
BLOCK_COMMENT = re.compile(r"/\*|\*/")
NON_CODE = re.compile(
    r'//[^\n]*|/\*|\br(?P<hashes>#{0,255})".*?"(?P=hashes)'
    r'|"(?:\\.|[^"\\])*"'
    r"|'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^'\\\n])'",
    re.DOTALL,
)


def code_only(source: str) -> str:
    """Mask comments and literals so they cannot create matches or fake braces."""
    parts = []
    offset = 0
    while match := NON_CODE.search(source, offset):
        parts.append(source[offset:match.start()])
        offset = match.end()
        if match.group() == "/*":
            depth = 1
            for marker in BLOCK_COMMENT.finditer(source, offset):
                depth += 1 if marker.group() == "/*" else -1
                if depth == 0:
                    offset = marker.end()
                    break
            else:
                offset = len(source)
        parts.append(" ")
    parts.append(source[offset:])
    return "".join(parts)


def non_test_code(source: str) -> str:
    code = code_only(source)
    parts = []
    offset = 0
    while match := TEST_ITEM.search(code, offset):
        depth = 1
        for brace in BRACE.finditer(code, match.end()):
            depth += 1 if brace.group() == "{" else -1
            if depth == 0:
                parts.append(code[offset:match.start()])
                parts.append(" ")
                offset = brace.end()
                break
        else:
            # Leave malformed modules visible to the scanner and compiler.
            break
    parts.append(code[offset:])
    return "".join(parts)


def violations(source: str, limit: int, expect_limit: int = 0) -> list[str]:
    code = non_test_code(source)
    findings = []
    if LOCK_UNWRAP.search(code):
        findings.append("存在 lock()/read()/write().unwrap()（毒锁必须显式处理）")
    count = len(UNWRAP.findall(code))
    if count > limit:
        findings.append(f"非测试 unwrap {count} 超上限 {limit}")
    expects = len(EXPECT.findall(code))
    if expects > expect_limit:
        findings.append(f"非测试 .expect( {expects} 超上限 {expect_limit}")
    return findings


def strip_comments(source: str) -> str:
    """Remove // and /* */ comments while preserving string literals."""
    parts = []
    offset = 0
    while match := NON_CODE.search(source, offset):
        parts.append(source[offset:match.start()])
        offset = match.end()
        token = match.group()
        if token.startswith("//"):
            parts.append(" ")
        elif token == "/*":
            depth = 1
            for marker in BLOCK_COMMENT.finditer(source, offset):
                depth += 1 if marker.group() == "/*" else -1
                if depth == 0:
                    offset = marker.end()
                    break
            else:
                offset = len(source)
            parts.append(" ")
        else:
            parts.append(token)
    parts.append(source[offset:])
    return "".join(parts)


def external_test_modules(directory: Path) -> set[Path]:
    """Return file/dir paths declared via `#[cfg(test)] mod foo;` or `#[path = "..."]`."""
    excluded: set[Path] = set()
    for path in directory.rglob("*.rs"):
        code = strip_comments(path.read_text(encoding="utf-8"))
        for match in EXTERNAL_TEST_MOD.finditer(code):
            path_match = PATH_ATTR.search(match.group(1))
            if path_match:
                excluded.add((path.parent / path_match.group(1)).resolve())
                continue
            if path.name not in ("mod.rs", "lib.rs"):
                continue
            name = match.group(2)
            excluded.add((path.parent / f"{name}.rs").resolve())
            excluded.add((path.parent / name).resolve())
    return excluded


def is_excluded_test_module(path: Path, excluded: set[Path]) -> bool:
    resolved = path.resolve()
    return resolved in excluded or any(parent in excluded for parent in resolved.parents)


def budgets() -> dict[Path, int]:
    limits = {SRC / name: limit for name, limit in LIMITS.items()}
    for directory in SCAN_DIRS:
        base = ROOT / directory
        excluded = external_test_modules(base)
        for path in base.rglob("*.rs"):
            if is_excluded_test_module(path, excluded):
                continue
            limits[path] = LEGACY_LIMITS.get(path.relative_to(ROOT).as_posix(), 0)
    return limits


def main() -> int:
    failures = [
        f"{path.relative_to(ROOT).as_posix()}: {finding}"
        for path, limit in sorted(budgets().items())
        for finding in violations(
            path.read_text(encoding="utf-8"),
            limit,
            LEGACY_EXPECT_LIMITS.get(path.relative_to(ROOT).as_posix(), 0),
        )
    ]
    if failures:
        for failure in failures:
            print(f"FAIL {failure}", file=sys.stderr)
        return 1
    print("unwrap guard ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
