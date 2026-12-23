import base64
import io
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'scripts/ios'))
import distribute

TEAM = 'M8H9MSJT3S'
WORKFLOW = ROOT / '.github/workflows/ios-release.yml'
IOS_CI = ROOT / '.github/workflows/ios-ci.yml'


def profile_plist(bundle_id, *, development=False, devices=False, expired=False, group=True, tunnel=True):
    entitlements = {
        'application-identifier': f'{TEAM}.{bundle_id}',
        'get-task-allow': development,
        'com.apple.security.application-groups': [distribute.APP_GROUP] if group else [],
        'com.apple.developer.networking.networkextension': (
            ['packet-tunnel-provider'] if tunnel else []
        ),
    }
    profile = {
        'Name': f'Crossbow {bundle_id} App Store',
        'UUID': f'UUID-{bundle_id}',
        'TeamIdentifier': [TEAM],
        'ExpirationDate': datetime.now(timezone.utc).replace(tzinfo=None) + (
            timedelta(days=-1) if expired else timedelta(days=30)
        ),
        'Entitlements': entitlements,
    }
    if devices or development:
        profile['ProvisionedDevices'] = ['device-udid']
    return profile


def complete_env(**overrides):
    env = {
        'APPLE_TEAM_ID': TEAM,
        'IOS_DISTRIBUTION_CERTIFICATE': base64.b64encode(b'fake-p12').decode('ascii'),
        'IOS_APPSTORE_PROFILE': base64.b64encode(b'fake-app-profile').decode('ascii'),
        'IOS_TUNNEL_APPSTORE_PROFILE': base64.b64encode(b'fake-tunnel-profile').decode('ascii'),
        'APP_STORE_CONNECT_API_KEY_ID': 'KEY123',
        'APP_STORE_CONNECT_ISSUER_ID': 'issuer-id',
        'APP_STORE_CONNECT_API_KEY': '-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----\n',
        'GITHUB_RUN_NUMBER': '17',
    }
    env.update(overrides)
    return env


class PreflightTests(unittest.TestCase):
    def test_archive_preflight_lists_missing_secret_names(self):
        stderr = io.StringIO()
        with self.assertRaises(distribute.DistributeError) as raised:
            distribute.fail_missing_secrets('archive', {}, stream=stderr)
        message = stderr.getvalue()
        for name in distribute.ARCHIVE_SECRETS:
            self.assertIn(name, message)
            self.assertIn(f'Missing iOS distribution secret: {name}', message)
        self.assertNotIn('APP_STORE_CONNECT_API_KEY', message)
        self.assertIn('IOS_DISTRIBUTION_CERTIFICATE', str(raised.exception))

    def test_upload_preflight_requires_app_store_connect_key(self):
        env = complete_env(
            APP_STORE_CONNECT_API_KEY_ID='',
            APP_STORE_CONNECT_ISSUER_ID='',
            APP_STORE_CONNECT_API_KEY='',
        )
        missing = distribute.missing_secrets('upload', env)
        self.assertEqual(missing, list(distribute.UPLOAD_SECRETS))
        self.assertEqual(distribute.missing_secrets('archive', env), [])

    def test_certificate_password_is_optional(self):
        env = complete_env()
        env.pop('IOS_DISTRIBUTION_CERTIFICATE_PASSWORD', None)
        distribute.fail_missing_secrets('upload', env)

    def test_cli_preflight_fails_closed_without_secrets(self):
        result = subprocess.run(
            [sys.executable, str(ROOT / 'scripts/ios/distribute.py'), 'preflight', '--mode', 'upload'],
            capture_output=True, text=True,
            env={k: v for k, v in os.environ.items() if k not in distribute.ARCHIVE_SECRETS + distribute.UPLOAD_SECRETS},
        )
        self.assertNotEqual(result.returncode, 0)
        for name in distribute.ARCHIVE_SECRETS + distribute.UPLOAD_SECRETS:
            self.assertIn(name, result.stderr)

    def test_preflight_accepts_complete_archive_secrets(self):
        env = complete_env()
        with patch.dict(os.environ, env, clear=False):
            distribute.preflight('archive', environ=env)


class ProfileAndExportTests(unittest.TestCase):
    def test_app_store_profiles_are_accepted(self):
        app = distribute.validate_profile(profile_plist(distribute.APP_BUNDLE_ID), distribute.APP_BUNDLE_ID, TEAM)
        tunnel = distribute.validate_profile(
            profile_plist(distribute.TUNNEL_BUNDLE_ID), distribute.TUNNEL_BUNDLE_ID, TEAM)
        self.assertEqual(app['name'], f'Crossbow {distribute.APP_BUNDLE_ID} App Store')
        self.assertEqual(tunnel['bundle_id'], distribute.TUNNEL_BUNDLE_ID)

    def test_development_or_incomplete_profiles_are_rejected(self):
        cases = [
            profile_plist(distribute.APP_BUNDLE_ID, development=True),
            profile_plist(distribute.APP_BUNDLE_ID, devices=True),
            profile_plist(distribute.APP_BUNDLE_ID, expired=True),
            profile_plist(distribute.APP_BUNDLE_ID, group=False),
            profile_plist(distribute.APP_BUNDLE_ID, tunnel=False),
            profile_plist(distribute.TUNNEL_BUNDLE_ID),
        ]
        for profile in cases:
            with self.subTest(profile=profile['Name'], devices=profile.get('ProvisionedDevices')):
                with self.assertRaises(distribute.DistributeError):
                    distribute.validate_profile(profile, distribute.APP_BUNDLE_ID, TEAM)

    def test_export_options_pin_manual_app_store_profiles(self):
        options = distribute.export_options(TEAM, 'App Profile', 'Tunnel Profile')
        self.assertEqual(options['method'], 'app-store-connect')
        self.assertEqual(options['signingStyle'], 'manual')
        self.assertEqual(options['teamID'], TEAM)
        self.assertEqual(
            options['provisioningProfiles'][distribute.APP_BUNDLE_ID], 'App Profile')
        self.assertEqual(
            options['provisioningProfiles'][distribute.TUNNEL_BUNDLE_ID], 'Tunnel Profile')
        encoded = plistlib.dumps(options)
        self.assertIn(b'app-store-connect', encoded)

    def test_distribution_project_uses_manual_profiles(self):
        source = (ROOT / 'apps/ios/project.yml').read_text(encoding='utf-8')
        generated = distribute.distribution_project_yml(source, TEAM, 'App Profile', 'Tunnel Profile')
        self.assertIn('CODE_SIGN_STYLE: Manual', generated)
        self.assertIn(f'DEVELOPMENT_TEAM: "{TEAM}"', generated)
        self.assertIn('CODE_SIGN_IDENTITY: "Apple Distribution"', generated)
        self.assertIn('PROVISIONING_PROFILE_SPECIFIER: "App Profile"', generated)
        self.assertIn('PROVISIONING_PROFILE_SPECIFIER: "Tunnel Profile"', generated)
        self.assertIn(f'projectRoot: {distribute.IOS_DIR}', generated)
        self.assertNotIn('CODE_SIGN_STYLE: Automatic', generated)

    def test_xml_profile_can_be_decoded_without_macos_tools(self):
        payload = plistlib.dumps(profile_plist(distribute.APP_BUNDLE_ID))
        decoded = distribute.decode_mobileprovision(payload)
        self.assertEqual(decoded['TeamIdentifier'], [TEAM])

    def test_pem_api_key_is_accepted_without_base64(self):
        pem = '-----BEGIN PRIVATE KEY-----\nABCD\n-----END PRIVATE KEY-----'
        self.assertIn(b'BEGIN PRIVATE KEY', distribute.decode_secret_bytes(pem, 'key'))


class WorkflowContractTests(unittest.TestCase):
    def test_release_workflow_fails_closed_and_lists_secret_names(self):
        text = WORKFLOW.read_text(encoding='utf-8')
        self.assertIn('workflow_dispatch', text)
        self.assertNotIn('pull_request:', text)
        self.assertIn('scripts/ios/distribute.py preflight', text)
        self.assertIn('scripts/ios/build-core.sh', text)
        for name in distribute.ARCHIVE_SECRETS + distribute.UPLOAD_SECRETS:
            self.assertIn(name, text)
            self.assertIn(f'secrets.{name}', text)
        self.assertIn('IOS_DISTRIBUTION_CERTIFICATE_PASSWORD', text)
        self.assertNotIn('BEGIN PRIVATE KEY', text)
        self.assertNotIn('BEGIN CERTIFICATE', text)

    def test_pr_ios_ci_runs_script_tests_without_signing_secrets(self):
        text = IOS_CI.read_text(encoding='utf-8')
        self.assertIn('scripts/ios/tests', text)
        self.assertIn('python3 -m unittest discover -s scripts/ios/tests', text)
        self.assertNotIn('secrets.IOS_DISTRIBUTION_CERTIFICATE', text)
        self.assertNotIn('secrets.APP_STORE_CONNECT_API_KEY', text)
        self.assertIn('env -u APPLE_TEAM_ID', text)

    def test_distribute_all_on_linux_fails_before_signing(self):
        env = complete_env()
        result = subprocess.run(
            [
                sys.executable, str(ROOT / 'scripts/ios/distribute.py'),
                'all', '--destination', 'testflight', '--build-number', '3',
            ],
            capture_output=True, text=True, env={**os.environ, **env},
        )
        if sys.platform == 'darwin':
            self.skipTest('macOS would continue into signing')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('require macOS with Xcode', result.stderr)

    def test_secrets_are_not_written_into_the_repository(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            key_path = distribute.write_api_key(work, complete_env())
            self.assertTrue(key_path.is_file())
            self.assertEqual(oct(key_path.stat().st_mode & 0o777), '0o600')
            self.assertFalse(str(key_path).startswith(str(ROOT)))
            tracked = subprocess.run(
                ['git', 'ls-files', 'apps/ios', 'scripts/ios', '.github/workflows'],
                cwd=ROOT, capture_output=True, text=True, check=True,
            ).stdout
            self.assertNotIn('AuthKey_', tracked)
            self.assertNotIn('.p12', tracked)
            self.assertNotIn('.mobileprovision', tracked)


if __name__ == '__main__':
    unittest.main()
