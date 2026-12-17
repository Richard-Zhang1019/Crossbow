from __future__ import annotations

import re
import unittest
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
LINK = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
FENCE = re.compile(r"```.*?```", re.S)
INLINE_CODE = re.compile(r"`[^`\n]+`")
DESIGN_PATH = re.compile(r"docs/designs/[A-Za-z0-9_./-]+")


def broken_links(root: Path) -> list[str]:
    errors = []
    paths = sorted(list(root.glob("README*.md")) + list((root / "docs").rglob("*.md")))
    for path in paths:
        text = INLINE_CODE.sub("", FENCE.sub("", path.read_text(encoding="utf-8")))
        for match in LINK.finditer(text):
            target = match.group(1).strip().strip("<>").split()[0]
            if target.startswith(("http://", "https://", "#", "mailto:", "/")):
                continue
            target = urllib.parse.unquote(target.split("#", 1)[0])
            if not target:
                continue
            if not (path.parent / target).exists():
                errors.append(f"{path.relative_to(root)}: {match.group(1)}")
    return errors


IGNORED_DIRS = {".git", "node_modules", "target", "dist"}


def missing_design_paths(root: Path) -> list[str]:
    errors = []
    for path in sorted(root.rglob("*.md")):
        if any(part in IGNORED_DIRS for part in path.parts):
            continue
        for match in DESIGN_PATH.finditer(path.read_text(encoding="utf-8")):
            candidate = match.group(0).rstrip(".")
            if not (root / candidate).exists():
                errors.append(f"{path.relative_to(root)}: {candidate}")
    return errors


class DocsLinksTest(unittest.TestCase):
    def test_markdown_relative_links_exist(self) -> None:
        self.assertEqual(broken_links(ROOT), [])

    def test_design_archive_paths_in_inline_code_exist(self) -> None:
        self.assertEqual(missing_design_paths(ROOT), [])

    def test_broken_link_is_reported(self) -> None:
        import tempfile

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "docs").mkdir()
            (root / "README.md").write_text(
                "[missing](docs/nope.md)\n`[ignored](docs/inline.md)`\n```md\n[ignored](docs/fence.md)\n```\n",
                encoding="utf-8",
            )
            self.assertEqual(broken_links(root), ["README.md: docs/nope.md"])


if __name__ == "__main__":
    unittest.main()
