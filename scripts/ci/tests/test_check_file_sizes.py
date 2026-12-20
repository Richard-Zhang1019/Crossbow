import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_file_sizes


class CheckFileSizesTests(unittest.TestCase):
    def test_detects_oversized_files_and_skips_build_dirs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "apps" / "src").mkdir(parents=True)
            (root / "apps" / "node_modules" / "pkg").mkdir(parents=True)
            (root / "crates" / "target").mkdir(parents=True)

            (root / "apps" / "src" / "big.rs").write_text("fn a() {}\n" * 801, encoding="utf-8")
            (root / "apps" / "src" / "ok.rs").write_text("fn a() {}\n" * 800, encoding="utf-8")
            (root / "apps" / "src" / "big.tsx").write_text("export const x = 1;\n" * 501, encoding="utf-8")
            (root / "apps" / "src" / "big.css").write_text(".a { color: red; }\n" * 601, encoding="utf-8")
            (root / "apps" / "node_modules" / "pkg" / "huge.tsx").write_text("x\n" * 999, encoding="utf-8")
            (root / "crates" / "target" / "huge.rs").write_text("x\n" * 999, encoding="utf-8")

            findings = check_file_sizes.find_oversized(base=root)
            self.assertEqual(
                findings,
                [
                    ("apps/src/big.rs", 801, 800),
                    ("apps/src/big.css", 601, 600),
                    ("apps/src/big.tsx", 501, 500),
                ],
            )

    def test_main_warns_without_failing_unless_strict(self):
        with mock.patch.object(
            check_file_sizes,
            "find_oversized",
            return_value=[("apps/demo.rs", 900, 800)],
        ):
            with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "false"}):
                self.assertEqual(check_file_sizes.main([]), 0)
                self.assertEqual(check_file_sizes.main(["--strict"]), 1)

    def test_main_emits_github_actions_warning_annotation(self):
        with mock.patch.object(
            check_file_sizes,
            "find_oversized",
            return_value=[("apps/demo.rs", 900, 800)],
        ):
            with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}):
                with redirect_stdout(StringIO()) as output:
                    self.assertEqual(check_file_sizes.main([]), 0)
        self.assertIn(
            "::warning file=apps/demo.rs,title=File size soft limit::"
            "apps/demo.rs has 900 lines (soft limit: 800)",
            output.getvalue(),
        )


if __name__ == "__main__":
    unittest.main()
