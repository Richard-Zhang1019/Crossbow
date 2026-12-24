import base64
import io
import os
import stat
from datetime import datetime, timedelta, timezone
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest
import zipfile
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
        self.assertNotIn('projectRoot:', generated)
        self.assertNotIn('CODE_SIGN_STYLE: Automatic', generated)

    def test_generate_project_passes_project_root(self):
        source = (ROOT / 'apps/ios/project.yml').read_text(encoding='utf-8')
        signing = {
            'team_id': TEAM,
            'app_profile': {'name': 'App Profile'},
            'tunnel_profile': {'name': 'Tunnel Profile'},
        }
        recorded = []

        def fake_run(command, **kwargs):
            recorded.append(command)
            return subprocess.CompletedProcess(command, 0)

        with tempfile.TemporaryDirectory() as directory:
            spec = Path(directory) / 'project.yml'
            with patch.object(distribute, 'run', side_effect=fake_run):
                distribute.generate_project(Path(directory), signing)
            self.assertTrue(spec.is_file())
            generated = spec.read_text(encoding='utf-8')
            self.assertNotIn('projectRoot:', generated)
            self.assertIn('CODE_SIGN_STYLE: Manual', generated)
            self.assertEqual(len(recorded), 1)
            command = recorded[0]
            self.assertEqual(command[0:2], ['xcodegen', 'generate'])
            self.assertIn('--project-root', command)
            self.assertEqual(command[command.index('--project-root') + 1], str(distribute.IOS_DIR))
            self.assertEqual(command[command.index('--project') + 1], str(distribute.IOS_DIR))
            self.assertEqual(command[command.index('--spec') + 1], str(spec))
        self.assertNotIn('projectRoot:', source)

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
        self.assertIn('runs-on: macos-latest', text)
        self.assertNotIn('runs-on: macos-15', text)
        self.assertIn('CROSSBOW_APPLE_TARGETS: ios', text)
        self.assertIn('Xcode 26+', text)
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


def _write_signed_style_ipa(path):
    with zipfile.ZipFile(path, 'w') as archive:
        executable = zipfile.ZipInfo('Payload/Crossbow.app/Crossbow')
        executable.create_system = 3
        executable.external_attr = (stat.S_IFREG | 0o755) << 16
        archive.writestr(executable, b'#!/bin/sh\necho crossbow\n')
        link = zipfile.ZipInfo('Payload/Crossbow.app/Frameworks/Current')
        link.create_system = 3
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        archive.writestr(link, 'A')
        nested = zipfile.ZipInfo('Payload/Crossbow.app/PlugIns/PacketTunnel.appex/PacketTunnel')
        nested.create_system = 3
        nested.external_attr = (stat.S_IFREG | 0o755) << 16
        archive.writestr(nested, b'tunnel')


class ReviewBlockingTests(unittest.TestCase):
    def test_zipfile_extractall_drops_mode_and_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ipa = root / 'Crossbow.ipa'
            _write_signed_style_ipa(ipa)
            extracted = root / 'extractall'
            extracted.mkdir()
            with zipfile.ZipFile(ipa) as archive:
                archive.extractall(extracted)
            binary = extracted / 'Payload/Crossbow.app/Crossbow'
            link = extracted / 'Payload/Crossbow.app/Frameworks/Current'
            self.assertEqual(binary.stat().st_mode & 0o777, 0o644)
            self.assertFalse(link.is_symlink())
            self.assertTrue(link.is_file())

    def test_extract_ipa_keeps_executable_bit_and_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ipa = root / 'Crossbow.ipa'
            _write_signed_style_ipa(ipa)
            extracted = root / 'preserved'
            distribute.extract_ipa(ipa, extracted)
            binary = extracted / 'Payload/Crossbow.app/Crossbow'
            tunnel = extracted / 'Payload/Crossbow.app/PlugIns/PacketTunnel.appex/PacketTunnel'
            link = extracted / 'Payload/Crossbow.app/Frameworks/Current'
            self.assertEqual(binary.stat().st_mode & 0o111, 0o111)
            self.assertEqual(tunnel.stat().st_mode & 0o111, 0o111)
            self.assertTrue(link.is_symlink())
            self.assertEqual(os.readlink(link), 'A')

    def test_extract_ipa_uses_ditto_on_macos(self):
        recorded = []

        def fake_run(command, **kwargs):
            recorded.append(command)
            Path(command[-1]).mkdir(parents=True, exist_ok=True)
            return subprocess.CompletedProcess(command, 0)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ipa = root / 'Crossbow.ipa'
            _write_signed_style_ipa(ipa)
            destination = root / 'ditto-out'
            with patch.object(distribute.sys, 'platform', 'darwin'):
                with patch.object(distribute, 'run', side_effect=fake_run):
                    distribute.extract_ipa(ipa, destination)
        self.assertEqual(recorded, [['ditto', '-xk', str(ipa), str(destination)]])

    def test_upload_does_not_touch_home_appstoreconnect_key(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory) / 'home'
            work = Path(directory) / 'work'
            work.mkdir()
            existing = home / '.appstoreconnect' / 'private_keys' / 'AuthKey_KEY123.p8'
            existing.parent.mkdir(parents=True)
            existing.write_text('original-developer-key\n', encoding='utf-8')
            ipa = Path(directory) / 'Crossbow.ipa'
            ipa.write_bytes(b'ipa')
            recorded = {}

            def fake_run(command, **kwargs):
                recorded['command'] = command
                recorded['env'] = kwargs.get('env')
                return subprocess.CompletedProcess(command, 0)

            env = complete_env()
            with patch.object(distribute.Path, 'home', return_value=home):
                with patch.object(distribute, 'run', side_effect=fake_run):
                    distribute.upload_ipa(ipa, work, env)
            self.assertEqual(existing.read_text(encoding='utf-8'), 'original-developer-key\n')
            self.assertTrue(existing.is_file())
            key_dir = Path(recorded['env']['API_PRIVATE_KEYS_DIR'])
            self.assertEqual(key_dir, (work / 'private_keys').resolve())
            self.assertTrue((key_dir / 'AuthKey_KEY123.p8').is_file())
            self.assertNotEqual(key_dir, existing.parent)
            self.assertEqual(recorded['command'][0:3], ['xcrun', 'altool', '--upload-app'])

    def test_prepare_signing_preserves_and_restores_keychain_search_list(self):
        previous = [
            '/Users/dev/Library/Keychains/login.keychain-db',
            '/Library/Keychains/System.keychain',
        ]
        commands = []

        def fake_run(command, **kwargs):
            commands.append(list(command))
            return subprocess.CompletedProcess(command, 0)

        def fake_list():
            commands.append(['security', 'list-keychains', '-d', 'user'])
            return list(previous)

        restored = []

        def fake_restore(paths):
            restored.append(None if paths is None else list(paths))

        profiles = {
            'IOS_APPSTORE_PROFILE': profile_plist(distribute.APP_BUNDLE_ID),
            'IOS_TUNNEL_APPSTORE_PROFILE': profile_plist(distribute.TUNNEL_BUNDLE_ID),
        }

        def fake_decode(data):
            if data == b'fake-app-profile':
                return profiles['IOS_APPSTORE_PROFILE']
            if data == b'fake-tunnel-profile':
                return profiles['IOS_TUNNEL_APPSTORE_PROFILE']
            raise AssertionError(data)

        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory) / 'home'
            work = Path(directory) / 'work'
            work.mkdir()
            env = complete_env()
            with patch.object(distribute.Path, 'home', return_value=home):
                with patch.object(distribute, 'decode_mobileprovision', side_effect=fake_decode):
                    with patch.object(distribute, 'run', side_effect=fake_run):
                        with patch.object(distribute, 'list_user_keychains', side_effect=fake_list):
                            with patch.object(distribute, 'restore_user_keychains', side_effect=fake_restore):
                                with patch.object(distribute.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)):
                                    state = distribute.prepare_signing(work, env)
                                    search = [
                                        command for command in commands
                                        if command[:4] == ['security', 'list-keychains', '-d', 'user']
                                        and '-s' in command
                                    ]
                                    self.assertEqual(len(search), 1)
                                    self.assertEqual(search[0][5], str(state['keychain']))
                                    self.assertEqual(search[0][6:], previous)
                                    self.assertNotIn('login.keychain', search[0])
                                    self.assertEqual(state['previous_keychains'], previous)
                                    distribute.cleanup_signing(state)
            self.assertEqual(restored, [previous])
            for path in state['installed_profiles']:
                self.assertFalse(Path(path).exists())

    def test_prepare_signing_restores_keychains_when_setup_fails(self):
        previous = ['/Users/dev/Library/Keychains/login.keychain-db']
        restored = []

        def fake_run(command, **kwargs):
            if command[:5] == ['security', 'list-keychains', '-d', 'user', '-s']:
                raise distribute.DistributeError('forced keychain search failure')
            return subprocess.CompletedProcess(command, 0)

        def fake_decode(data):
            if data == b'fake-app-profile':
                return profile_plist(distribute.APP_BUNDLE_ID)
            return profile_plist(distribute.TUNNEL_BUNDLE_ID)

        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory) / 'home'
            work = Path(directory) / 'work'
            work.mkdir()
            with patch.object(distribute.Path, 'home', return_value=home):
                with patch.object(distribute, 'decode_mobileprovision', side_effect=fake_decode):
                    with patch.object(distribute, 'run', side_effect=fake_run):
                        with patch.object(distribute, 'list_user_keychains', return_value=previous):
                            with patch.object(
                                distribute, 'restore_user_keychains',
                                side_effect=lambda paths: restored.append(list(paths) if paths is not None else None),
                            ):
                                with patch.object(
                                    distribute.subprocess, 'run',
                                    return_value=subprocess.CompletedProcess([], 0),
                                ):
                                    with self.assertRaises(distribute.DistributeError):
                                        distribute.prepare_signing(work, complete_env())
        self.assertEqual(restored, [previous])

    def test_parse_keychain_list_strips_quotes(self):
        output = (
            '    "/Users/dev/Library/Keychains/login.keychain-db"\n'
            '    "/Library/Keychains/System.keychain"\n'
        )
        self.assertEqual(
            distribute.parse_keychain_list(output),
            [
                '/Users/dev/Library/Keychains/login.keychain-db',
                '/Library/Keychains/System.keychain',
            ],
        )


if __name__ == '__main__':
    unittest.main()
