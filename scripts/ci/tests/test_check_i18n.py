import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_i18n


class CheckI18nTest(unittest.TestCase):
    def _write_pair(self, root: Path, subdir: str, zh: str, en: str) -> None:
        target = root / subdir
        target.mkdir(parents=True, exist_ok=True)
        (target / "zh.ts").write_text(zh, encoding="utf-8")
        (target / "en.ts").write_text(en, encoding="utf-8")

    def test_passes_when_keys_match(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            content = 'export const dict = {\n  "a.b": "1",\n  foo: "2",\n};\n'
            self._write_pair(root, "apps/desktop/src/i18n", content, content)
            self._write_pair(root, "apps/site/src/i18n", content, content)
            errors, summary = check_i18n.check_repo(root)
            self.assertEqual(errors, [])
            self.assertEqual(summary, ["desktop: 2 keys", "site: 2 keys"])

    def test_reports_missing_key_in_en_and_zh(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._write_pair(
                root,
                "apps/desktop/src/i18n",
                'export const zh = {\n  "a": "1",\n  "only.zh": "2",\n};\n',
                'export const en = {\n  "a": "1",\n  "only.en": "3",\n};\n',
            )
            self._write_pair(
                root,
                "apps/site/src/i18n",
                'export default {\n  "s.1": "1",\n};\n',
                'export default {\n  "s.1": "1",\n};\n',
            )
            errors, _ = check_i18n.check_repo(root)
            self.assertTrue(any("missing in en.ts" in e and "only.zh" in e for e in errors))
            self.assertTrue(any("missing in zh.ts" in e and "only.en" in e for e in errors))

    def test_reports_duplicate_key(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._write_pair(
                root,
                "apps/desktop/src/i18n",
                'export const zh = {\n  "a": "1",\n};\n',
                'export const en = {\n  "a": "1",\n};\n',
            )
            self._write_pair(
                root,
                "apps/site/src/i18n",
                'export default {\n  "dup": "1",\n  "dup": "2",\n};\n',
                'export default {\n  "dup": "1",\n};\n',
            )
            errors, _ = check_i18n.check_repo(root)
            self.assertTrue(any("duplicate keys in zh.ts" in e and "dup" in e for e in errors))

    def test_fails_when_no_keys_extracted(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._write_pair(
                root,
                "apps/desktop/src/i18n",
                "export const zh = {};\n",
                "export const en = {\n    'four.space': 'ignored',\n};\n",
            )
            self._write_pair(
                root,
                "apps/site/src/i18n",
                'export default {\n  "s.1": "1",\n};\n',
                'export default {\n  "s.1": "1",\n};\n',
            )
            errors, _ = check_i18n.check_repo(root)
            self.assertTrue(any("no keys extracted from zh.ts" in e for e in errors))
            self.assertTrue(any("no keys extracted from en.ts" in e for e in errors))

    def test_ignores_comments_and_preserves_comment_like_strings(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            zh = (
                "export const zh = {\n"
                "  /*\n"
                '  fakeBlock: "ignored",\n'
                "  */\n"
                '  // fakeLine: "ignored",\n'
                '  "docs.url": "https://example.test/*path*/",\n'
                "};\n"
            )
            en = (
                "export const en = {\n"
                '  "docs.url": "https://example.test/*path*/",\n'
                "};\n"
            )
            self._write_pair(root, "apps/desktop/src/i18n", zh, en)
            self._write_pair(
                root,
                "apps/site/src/i18n",
                'export default {\n  "s.1": "1",\n};\n',
                'export default {\n  "s.1": "1",\n};\n',
            )
            errors, summary = check_i18n.check_repo(root)
            self.assertEqual(errors, [])
            self.assertEqual(summary, ["desktop: 1 keys", "site: 1 keys"])


if __name__ == "__main__":
    unittest.main()
