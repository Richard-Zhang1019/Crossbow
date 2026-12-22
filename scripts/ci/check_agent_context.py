#!/usr/bin/env python3
"""Keep agent-facing instructions small and linked to real files.

This is deliberately a size/link check, not a prose linter: the point is to
prevent rules that can be encoded in scripts/types/tests from returning to the
root context. Product/spec documents are reference material and are not
covered by the tiny root-instruction budget.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LIMITS = {
    "AGENTS.md": 2048,
    "docs/internal/COORDINATION.md": 2048,
    "docs/VERIFICATION.md": 6000,
    "docs/QUALITY.md": 12000,
}
REQUIRED_LINKS = {
    "AGENTS.md": (
        "docs/NOTIFICATIONS.md",
        "docs/QUALITY.md",
        "docs/RELEASE.md",
    ),
}
REQUIRED_TEXT = {
    "AGENTS.md": ("scripts/coordination.py", "pnpm verify:desktop"),
    "docs/internal/COORDINATION.md": ("scripts/coordination.py",),
}
LINK = re.compile(r"\[[^\]]+\]\(([^)]+)\)")


def _relative_target(source: Path, target: str) -> Path | None:
    target = target.strip()
    if not target or target.startswith(("#", "http://", "https://", "mailto:")):
        return None
    target = target.split("#", 1)[0]
    return (source.parent / target).resolve()


def check(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    docs: dict[str, str] = {}
    for name, limit in LIMITS.items():
        path = root / name
        if not path.is_file():
            errors.append(f"{name}: missing")
            continue
        text = path.read_text(encoding="utf-8")
        docs[name] = text
        size = len(text.encode("utf-8"))
        if size > limit:
            errors.append(f"{name}: {size} bytes > {limit}")
        for target in REQUIRED_LINKS.get(name, ()):
            if f"]({target})" not in text:
                errors.append(f"{name}: missing required link {target}")
        for needle in REQUIRED_TEXT.get(name, ()):
            if needle not in text:
                errors.append(f"{name}: missing required reference {needle}")

    for name, text in docs.items():
        source = root / name
        for match in LINK.finditer(text):
            target = _relative_target(source, match.group(1))
            if target is not None and not target.exists():
                errors.append(f"{name}: broken link {match.group(1)}")
    return errors


def main() -> int:
    errors = check()
    if errors:
        print("agent-context check failed:", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1
    print("agent-context check passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
