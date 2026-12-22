from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from check_agent_context import check


class AgentContextCheckTest(unittest.TestCase):
    def test_repository_passes(self) -> None:
        self.assertEqual(check(Path(__file__).resolve().parents[3]), [])

    def test_rejects_oversized_root_instructions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs" / "internal").mkdir(parents=True)
            (root / "AGENTS.md").write_text(
                "scripts/coordination.py pnpm verify:desktop "
                "[x](docs/QUALITY.md) [y](docs/RELEASE.md) [z](docs/NOTIFICATIONS.md) "
                + "x" * 3000,
                encoding="utf-8",
            )
            (root / "docs" / "internal" / "COORDINATION.md").write_text(
                "scripts/coordination.py [h](../VERIFICATION.md)", encoding="utf-8"
            )
            for name in ("QUALITY", "RELEASE", "NOTIFICATIONS", "VERIFICATION"):
                (root / "docs" / f"{name}.md").write_text("", encoding="utf-8")
            errors = check(root)
            self.assertTrue(any("AGENTS.md:" in e and "bytes >" in e for e in errors))

    def test_rejects_broken_link(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs" / "internal").mkdir(parents=True)
            (root / "AGENTS.md").write_text(
                "scripts/coordination.py pnpm verify:desktop "
                "[x](docs/QUALITY.md) [y](docs/RELEASE.md) [z](docs/NOTIFICATIONS.md)",
                encoding="utf-8",
            )
            (root / "docs" / "internal" / "COORDINATION.md").write_text(
                "scripts/coordination.py", encoding="utf-8"
            )
            for name in ("QUALITY", "RELEASE", "NOTIFICATIONS"):
                (root / "docs" / f"{name}.md").write_text("", encoding="utf-8")
            (root / "docs" / "VERIFICATION.md").write_text(
                "[missing](NOT-THERE.md)", encoding="utf-8"
            )
            errors = check(root)
            self.assertTrue(any("broken link" in e for e in errors))


if __name__ == "__main__":
    unittest.main()
