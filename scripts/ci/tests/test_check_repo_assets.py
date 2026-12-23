import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_repo_assets


class CheckRepoAssetsTests(unittest.TestCase):
    def test_detects_disallowed_design_files_and_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "docs" / "designs" / "2026-12-23-demo" / "v01"
            target.mkdir(parents=True)
            (target / "preview.png").write_bytes(b"png")

            self.assertEqual(
                check_repo_assets.find_disallowed_design_files(base=root),
                ["docs/designs/2026-12-23-demo/v01/preview.png"],
            )

            with mock.patch.object(
                check_repo_assets,
                "find_disallowed_design_files",
                return_value=["docs/designs/demo.png"],
            ), mock.patch.object(
                check_repo_assets,
                "find_oversized_files",
                return_value=[],
            ), mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}):
                with redirect_stdout(StringIO()) as output:
                    self.assertEqual(check_repo_assets.main([]), 1)
            self.assertIn("::error file=docs/designs/demo.png", output.getvalue())

    def test_detects_oversized_files_skips_ignored_and_warns_unless_strict(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "assets").mkdir()
            (root / "node_modules" / "pkg").mkdir(parents=True)
            (root / "target").mkdir()
            (root / "apps" / "ios" / "Frameworks").mkdir(parents=True)
            (root / "apps" / "ios" / ".build").mkdir(parents=True)

            big_payload = b"x" * (check_repo_assets.MAX_ASSET_BYTES + 1)
            (root / "assets" / "large.png").write_bytes(big_payload)
            (root / "assets" / "ok.png").write_bytes(
                b"x" * check_repo_assets.MAX_ASSET_BYTES
            )
            (root / "Cargo.lock").write_bytes(big_payload)
            (root / "pnpm-lock.yaml").write_bytes(big_payload)
            (root / "node_modules" / "pkg" / "huge.bin").write_bytes(big_payload)
            (root / "target" / "huge.bin").write_bytes(big_payload)
            (root / "apps" / "ios" / "Frameworks" / "core.bin").write_bytes(big_payload)
            (root / "apps" / "ios" / ".build" / "out.bin").write_bytes(big_payload)

            self.assertEqual(
                check_repo_assets.find_oversized_files(base=root),
                [("assets/large.png", check_repo_assets.MAX_ASSET_BYTES + 1)],
            )

        with mock.patch.object(
            check_repo_assets,
            "find_disallowed_design_files",
            return_value=[],
        ), mock.patch.object(
            check_repo_assets,
            "find_oversized_files",
            return_value=[("assets/large.png", 600 * 1024)],
        ), mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}):
            with redirect_stdout(StringIO()) as output:
                self.assertEqual(check_repo_assets.main([]), 0)
                self.assertEqual(check_repo_assets.main(["--strict"]), 1)
        self.assertIn("::warning file=assets/large.png", output.getvalue())

    def test_repository_passes(self):
        self.assertEqual(check_repo_assets.find_disallowed_design_files(), [])
        self.assertEqual(check_repo_assets.find_oversized_files(), [])
        self.assertEqual(check_repo_assets.main([]), 0)


if __name__ == "__main__":
    unittest.main()
