from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_core_assets as assets

REPO = Path(__file__).resolve().parents[3]
FILES = [assets.DOWNLOAD_RS, assets.SINGBOX_RS, assets.SIDECAR_PY]


class CoreAssetPins(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for rel in FILES:
            target = self.root / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(REPO / rel, target)

    def edit(self, rel, old, new, count=1):
        path = self.root / rel
        text = path.read_text(encoding='utf-8')
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, count), encoding='utf-8')

    def assert_fails(self, fragment):
        with self.assertRaises(ValueError) as caught:
            assets.check(self.root)
        self.assertIn(fragment, str(caught.exception))

    def test_repository_pins_are_consistent(self):
        assets.check(REPO)
        data = assets.load(REPO)
        self.assertEqual(len(data['entries']), 12)

    def test_unchanged_copy_passes(self):
        assets.check(self.root)

    def test_sidecar_version_drift_fails(self):
        self.edit(assets.SIDECAR_PY, "VERSION = 'v1.19.32'", "VERSION = 'v1.19.33'")
        self.assert_fails('download_sidecar.py VERSION v1.19.33 != CORE_VERSION v1.19.32')

    def test_sidecar_digest_drift_fails(self):
        self.edit(assets.SIDECAR_PY, "'3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652'",
                  "'" + '0' * 64 + "'")
        self.assert_fails('download_sidecar.py digest differs from ASSET_SHA256: mihomo-darwin-arm64')

    def test_core_version_bump_without_table_update_fails(self):
        self.edit(assets.DOWNLOAD_RS, 'CORE_VERSION: &str = "v1.19.32"', 'CORE_VERSION: &str = "v1.19.33"')
        with self.assertRaises(ValueError) as caught:
            assets.check(self.root)
        message = str(caught.exception)
        self.assertIn('missing ASSET_SHA256 entry: mihomo-darwin-arm64-v1.19.33.gz', message)
        self.assertIn('stale or unexpected ASSET_SHA256 entry', message)
        self.assertIn('download_sidecar.py VERSION', message)

    def test_singbox_version_bump_without_table_update_fails(self):
        self.edit(assets.SINGBOX_RS, 'SINGBOX_VERSION: &str = "1.14.2"', 'SINGBOX_VERSION: &str = "1.14.3"')
        self.assert_fails('missing ASSET_SHA256 entry: sing-box-1.14.3-darwin-arm64.tar.gz')

    def test_removed_entry_fails(self):
        self.edit(assets.DOWNLOAD_RS,
                  '        "mihomo-linux-arm64-v1.19.32.gz",\n'
                  '        "9dd862e28b46ff7d775f169cceebc28deccaa0a9e804237d421cd2571e0caba0",',
                  '        "mihomo-linux-arm64-v1.19.32.gz",\n        "",')
        self.assert_fails('mihomo-linux-arm64-v1.19.32.gz: digest must be 64 lowercase hex chars')

    def test_malformed_and_uppercase_digest_fails(self):
        self.edit(assets.DOWNLOAD_RS, 'b7de9fc46af2ca985ecfb302a6362170e04ff2023dee1e82addc54133e669bc9',
                  'B7DE9FC46AF2CA985ECFB302A6362170E04FF2023DEE1E82ADDC54133E669BC9')
        self.assert_fails('digest must be 64 lowercase hex chars')

    def test_duplicate_digest_fails(self):
        self.edit(assets.DOWNLOAD_RS, '3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652',
                  'b7de9fc46af2ca985ecfb302a6362170e04ff2023dee1e82addc54133e669bc9')
        self.assert_fails('same digest for different assets')

    def test_release_tag_comment_drift_fails(self):
        self.edit(assets.DOWNLOAD_RS, 'releases/tag/v1.19.32', 'releases/tag/v1.19.31')
        self.assert_fails('release-tag comments')

    def test_unparseable_table_entry_fails(self):
        self.edit(assets.DOWNLOAD_RS, '    // https://github.com/SagerNet/sing-box/releases/tag/v1.14.2\n',
                  '    // https://github.com/SagerNet/sing-box/releases/tag/v1.14.2\n    ("only-one-field"),\n')
        with self.assertRaises(ValueError) as caught:
            assets.check(self.root)
        self.assertIn('cannot parse', str(caught.exception))

    def test_online_mismatch_and_missing_digest_fail(self):
        data = assets.load(self.root)
        table = {name: digest for name, digest, _ in data['entries']}

        def honest(repo, tag):
            return {name: digest for name, digest in table.items()}

        assets.check_online(self.root, fetch=honest, sleep=lambda _: None)

        def tampered(repo, tag):
            published = honest(repo, tag)
            published['mihomo-linux-amd64-v1.19.32.gz'] = '1' * 64
            del published['sing-box-1.14.2-windows-arm64.zip']
            return published

        with self.assertRaises(ValueError) as caught:
            assets.check_online(self.root, fetch=tampered, sleep=lambda _: None)
        message = str(caught.exception)
        self.assertIn('mihomo-linux-amd64-v1.19.32.gz: pinned', message)
        self.assertIn('sing-box-1.14.2-windows-arm64.zip: no published digest', message)

    def honest_upstream(self):
        data = assets.load(REPO)
        table = {name: digest for name, digest, _ in data['entries']}
        return lambda repo, tag: dict(table)

    def test_wrong_non_sidecar_digest_passes_offline_but_fails_online(self):
        # 9 of the 12 pins (3 mihomo + all sing-box) are not mirrored in download_sidecar.py.
        for name, old in [
            ('mihomo-darwin-amd64-v1.19.32.gz', 'b7de9fc46af2ca985ecfb302a6362170e04ff2023dee1e82addc54133e669bc9'),
            ('sing-box-1.14.2-linux-amd64.tar.gz', 'a684484d7477d1437282ee411f4d131d0340aaad60a7868841ebd5d87dd8a0c6'),
        ]:
            with self.subTest(name=name):
                self.setUp()
                self.edit(assets.DOWNLOAD_RS, old, 'a' * 64)
                assets.check(self.root)
                with self.assertRaises(ValueError) as caught:
                    assets.check_online(self.root, fetch=self.honest_upstream(), sleep=lambda _: None)
                self.assertIn(f'{name}: pinned {"a" * 64} != published {old}', str(caught.exception))

    def test_online_fetch_failure_fails_after_retries_and_is_not_reported_as_mismatch(self):
        calls = []

        def broken(repo, tag):
            calls.append((repo, tag))
            raise OSError('boom')

        with self.assertRaises(assets.OnlineCheckError) as caught:
            assets.check_online(self.root, fetch=broken, sleep=lambda _: None)
        self.assertEqual(len(calls), assets.FETCH_ATTEMPTS)
        self.assertIn('cannot fetch release metadata', str(caught.exception))
        self.assertNotIn('pinned', str(caught.exception))

    def test_online_fetch_recovers_from_transient_error(self):
        honest = self.honest_upstream()
        state = {'n': 0}

        def flaky(repo, tag):
            state['n'] += 1
            if state['n'] == 1:
                raise OSError('transient')
            return honest(repo, tag)

        assets.check_online(self.root, fetch=flaky, sleep=lambda _: None)

    def test_missing_sidecar_target_fails(self):
        self.edit(assets.SIDECAR_PY, "    'aarch64-apple-darwin': ('mihomo-darwin-arm64-v1.19.32.gz',\n"
                  "        '3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652'),\n", '')
        self.assert_fails('download_sidecar.py ASSETS targets')

    def test_sidecar_target_pointing_at_wrong_asset_fails(self):
        self.edit(assets.SIDECAR_PY, "('mihomo-darwin-arm64-v1.19.32.gz',\n        '3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652')",
                  "('mihomo-darwin-amd64-v1.19.32.gz',\n        'b7de9fc46af2ca985ecfb302a6362170e04ff2023dee1e82addc54133e669bc9')")
        self.assert_fails('aarch64-apple-darwin asset mihomo-darwin-amd64-v1.19.32.gz must be mihomo-darwin-arm64-v1.19.32.gz')

    def test_entry_under_the_wrong_release_tag_comment_fails(self):
        self.edit(assets.DOWNLOAD_RS, '    // https://github.com/SagerNet/sing-box/releases/tag/v1.14.2\n',
                  '    // https://github.com/SagerNet/sing-box/releases/tag/v1.14.2\n'
                  '    // https://github.com/MetaCubeX/mihomo/releases/tag/v1.19.32\n')
        self.assert_fails("sing-box-1.14.2-darwin-amd64.tar.gz: listed under release-tag comment 'v1.19.32'")

    def test_online_check_is_a_required_step_of_pipeline_check(self):
        workflow = (REPO / '.github/workflows/build.yml').read_text(encoding='utf-8')
        job = workflow[workflow.index('\n  pipeline-check:'):]
        step = job[job.index('- name: Core asset digests'):job.index('check_core_assets.py --online')]
        self.assertNotIn('continue-on-error', step)
        self.assertNotIn('- name:', step[1:])


if __name__ == '__main__':
    unittest.main()
