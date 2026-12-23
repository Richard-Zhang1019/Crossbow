#!/usr/bin/env python3
"""Archive, export, and optionally upload an iOS App Store / TestFlight build.

Secrets are read from the environment and never written into the repository.
Missing secrets fail closed and list the GitHub Actions secret names to set.
"""
from __future__ import annotations

import argparse
import base64
import os
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
IOS_DIR = ROOT / 'apps' / 'ios'
APP_BUNDLE_ID = 'com.richard.crossbow.ios'
TUNNEL_BUNDLE_ID = 'com.richard.crossbow.ios.PacketTunnel'
APP_GROUP = 'group.com.richard.crossbow.ios'
ARCHIVE_SECRETS = (
    'APPLE_TEAM_ID',
    'IOS_DISTRIBUTION_CERTIFICATE',
    'IOS_APPSTORE_PROFILE',
    'IOS_TUNNEL_APPSTORE_PROFILE',
)
UPLOAD_SECRETS = (
    'APP_STORE_CONNECT_API_KEY_ID',
    'APP_STORE_CONNECT_ISSUER_ID',
    'APP_STORE_CONNECT_API_KEY',
)
OPTIONAL_SECRETS = ('IOS_DISTRIBUTION_CERTIFICATE_PASSWORD',)
VERSION_RE = re.compile(r'^\d+\.\d+\.\d+$')
BUILD_RE = re.compile(r'^[1-9]\d*$')
DESTINATIONS = ('archive', 'testflight', 'appstore')


class DistributeError(Exception):
    pass


def env_value(name, environ=None):
    source = os.environ if environ is None else environ
    return (source.get(name) or '').strip()


def required_secrets(mode):
    if mode == 'archive':
        return ARCHIVE_SECRETS
    if mode == 'upload':
        return ARCHIVE_SECRETS + UPLOAD_SECRETS
    raise DistributeError(f'Unknown preflight mode: {mode}')


def missing_secrets(mode, environ=None):
    return [name for name in required_secrets(mode) if not env_value(name, environ)]


def fail_missing_secrets(mode, environ=None, stream=None):
    missing = missing_secrets(mode, environ)
    if not missing:
        return
    out = sys.stderr if stream is None else stream
    print('iOS distribution secrets are incomplete.', file=out)
    print('Configure these GitHub Actions secrets:', file=out)
    for name in required_secrets(mode):
        mark = 'MISSING' if name in missing else 'set'
        print(f'  {name}: {mark}', file=out)
    if mode == 'archive':
        print(
            'Optional secret: IOS_DISTRIBUTION_CERTIFICATE_PASSWORD '
            '(leave unset when the .p12 has an empty password).',
            file=out,
        )
    else:
        print(
            'Upload also needs the App Store Connect API key secrets listed above. '
            'Optional: IOS_DISTRIBUTION_CERTIFICATE_PASSWORD.',
            file=out,
        )
    for name in missing:
        print(f'::error::Missing iOS distribution secret: {name}', file=out)
    raise DistributeError('Missing required secrets: ' + ', '.join(missing))


def decode_secret_bytes(value, label):
    raw = value.strip()
    if not raw:
        raise DistributeError(f'{label} is empty')
    if 'BEGIN ' in raw:
        return raw.encode('utf-8')
    compact = re.sub(r'\s+', '', raw)
    try:
        return base64.b64decode(compact, validate=True)
    except Exception as error:
        raise DistributeError(f'{label} is not valid base64 or PEM') from error


def decode_mobileprovision(data):
    if data.lstrip().startswith(b'<?xml') or data.lstrip().startswith(b'<plist'):
        return plistlib.loads(data)
    if sys.platform == 'darwin':
        with tempfile.NamedTemporaryFile(suffix='.mobileprovision') as handle:
            handle.write(data)
            handle.flush()
            decoded = subprocess.run(
                ['security', 'cms', '-D', '-i', handle.name],
                check=True, capture_output=True,
            )
            return plistlib.loads(decoded.stdout)
    decoded = subprocess.run(
        ['openssl', 'smime', '-inform', 'der', '-verify', '-noverify'],
        input=data, capture_output=True,
    )
    if decoded.returncode != 0 or not decoded.stdout:
        raise DistributeError('Unable to decode provisioning profile')
    return plistlib.loads(decoded.stdout)


def profile_bundle_id(profile):
    entitlements = profile.get('Entitlements') or {}
    identifier = entitlements.get('application-identifier') or ''
    team = (profile.get('TeamIdentifier') or [''])[0]
    prefix = team + '.'
    if identifier.startswith(prefix):
        return identifier[len(prefix):]
    parts = identifier.split('.', 1)
    return parts[1] if len(parts) == 2 else identifier


def validate_profile(profile, bundle_id, team_id, now=None):
    now = now or datetime.now(timezone.utc).replace(tzinfo=None)
    entitlements = profile.get('Entitlements') or {}
    if profile.get('ExpirationDate') and profile['ExpirationDate'] <= now:
        raise DistributeError(f'{bundle_id} provisioning profile expired')
    teams = profile.get('TeamIdentifier') or []
    if team_id not in teams:
        raise DistributeError(f'{bundle_id} provisioning profile team mismatch')
    if profile_bundle_id(profile) != bundle_id:
        raise DistributeError(f'{bundle_id} provisioning profile bundle mismatch')
    if entitlements.get('get-task-allow') is True:
        raise DistributeError(f'{bundle_id} profile is a development profile')
    if profile.get('ProvisionedDevices'):
        raise DistributeError(f'{bundle_id} profile is not an App Store profile')
    if APP_GROUP not in entitlements.get('com.apple.security.application-groups', []):
        raise DistributeError(f'{bundle_id} profile is missing the App Group')
    network = entitlements.get('com.apple.developer.networking.networkextension', [])
    if 'packet-tunnel-provider' not in network:
        raise DistributeError(f'{bundle_id} profile is missing Packet Tunnel')
    name = profile.get('Name')
    uuid = profile.get('UUID')
    if not name or not uuid:
        raise DistributeError(f'{bundle_id} profile is missing Name or UUID')
    return {'name': name, 'uuid': uuid, 'bundle_id': bundle_id}


def export_options(team_id, app_profile_name, tunnel_profile_name, method='app-store-connect'):
    return {
        'method': method,
        'destination': 'export',
        'signingStyle': 'manual',
        'teamID': team_id,
        'uploadSymbols': True,
        'provisioningProfiles': {
            APP_BUNDLE_ID: app_profile_name,
            TUNNEL_BUNDLE_ID: tunnel_profile_name,
        },
    }


def marketing_version_from_project(project_yml=None):
    text = (project_yml or (IOS_DIR / 'project.yml')).read_text(encoding='utf-8')
    match = re.search(r'MARKETING_VERSION:\s*"([^"]+)"', text)
    if not match:
        raise DistributeError('MARKETING_VERSION missing from apps/ios/project.yml')
    return match.group(1)


def resolve_versions(marketing_version=None, build_number=None, environ=None):
    version = (marketing_version or env_value('CROSSBOW_IOS_MARKETING_VERSION', environ)
               or marketing_version_from_project())
    if version.startswith('v'):
        version = version[1:]
    if not VERSION_RE.fullmatch(version):
        raise DistributeError(f'Invalid marketing version: {version}')
    build = (build_number or env_value('CROSSBOW_IOS_BUILD_NUMBER', environ)
             or env_value('GITHUB_RUN_NUMBER', environ))
    if not build:
        raise DistributeError(
            'Set --build-number, CROSSBOW_IOS_BUILD_NUMBER, or GITHUB_RUN_NUMBER'
        )
    if not BUILD_RE.fullmatch(str(build)):
        raise DistributeError(f'Invalid build number: {build}')
    return version, str(build)


def distribution_project_yml(source_text, team_id, app_profile_name, tunnel_profile_name):
    text = source_text.replace('CODE_SIGN_STYLE: Automatic', 'CODE_SIGN_STYLE: Manual')
    text = text.replace('DEVELOPMENT_TEAM: ""', f'DEVELOPMENT_TEAM: "{team_id}"')
    if 'CODE_SIGN_IDENTITY:' not in text:
        text = text.replace(
            'CODE_SIGN_STYLE: Manual',
            'CODE_SIGN_STYLE: Manual\n    CODE_SIGN_IDENTITY: "Apple Distribution"',
            1,
        )
    text = _insert_target_setting(
        text, 'Crossbow', f'        PROVISIONING_PROFILE_SPECIFIER: "{app_profile_name}"'
    )
    text = _insert_target_setting(
        text, 'PacketTunnel',
        f'        PROVISIONING_PROFILE_SPECIFIER: "{tunnel_profile_name}"',
    )
    return text


def _insert_target_setting(text, target, line):
    pattern = rf'(targets:\n(?:.*\n)*?  {re.escape(target)}:\n(?:.*\n)*?    settings:\n      base:\n)'
    match = re.search(pattern, text)
    if not match:
        raise DistributeError(f'Unable to locate {target} settings in project.yml')
    insert_at = match.end()
    return text[:insert_at] + line + '\n' + text[insert_at:]


def run(command, **kwargs):
    result = subprocess.run(command, **kwargs)
    if result.returncode:
        raise DistributeError(f'Command failed ({result.returncode}): {command[0]}')
    return result


def parse_keychain_list(output):
    paths = []
    for line in (output or '').splitlines():
        item = line.strip()
        if not item:
            continue
        if len(item) >= 2 and item[0] == item[-1] == '"':
            item = item[1:-1]
        paths.append(item)
    return paths


def list_user_keychains():
    result = subprocess.run(
        ['security', 'list-keychains', '-d', 'user'],
        check=False, capture_output=True, text=True,
    )
    if result.returncode:
        raise DistributeError('Unable to read the user keychain search list')
    return parse_keychain_list(result.stdout)


def restore_user_keychains(previous):
    if previous is None:
        return
    subprocess.run(
        ['security', 'list-keychains', '-d', 'user', '-s', *previous],
        check=False,
    )


def write_private(path, data, mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    os.chmod(path, mode)


def prepare_signing(work, environ=None):
    team_id = env_value('APPLE_TEAM_ID', environ)
    cert = decode_secret_bytes(
        env_value('IOS_DISTRIBUTION_CERTIFICATE', environ),
        'IOS_DISTRIBUTION_CERTIFICATE',
    )
    password = env_value('IOS_DISTRIBUTION_CERTIFICATE_PASSWORD', environ)
    app_profile = validate_profile(
        decode_mobileprovision(decode_secret_bytes(
            env_value('IOS_APPSTORE_PROFILE', environ), 'IOS_APPSTORE_PROFILE')),
        APP_BUNDLE_ID, team_id,
    )
    tunnel_profile = validate_profile(
        decode_mobileprovision(decode_secret_bytes(
            env_value('IOS_TUNNEL_APPSTORE_PROFILE', environ),
            'IOS_TUNNEL_APPSTORE_PROFILE')),
        TUNNEL_BUNDLE_ID, team_id,
    )
    cert_path = work / 'distribution.p12'
    write_private(cert_path, cert)
    profiles_dir = Path.home() / 'Library/MobileDevice/Provisioning Profiles'
    profiles_dir.mkdir(parents=True, exist_ok=True)
    installed = []
    keychain = work / 'crossbow-ios.keychain-db'
    state = {
        'team_id': team_id,
        'app_profile': app_profile,
        'tunnel_profile': tunnel_profile,
        'keychain': keychain,
        'installed_profiles': installed,
        'cert_path': cert_path,
        'previous_keychains': None,
    }
    try:
        for secret_name, info in (
            ('IOS_APPSTORE_PROFILE', app_profile),
            ('IOS_TUNNEL_APPSTORE_PROFILE', tunnel_profile),
        ):
            destination = profiles_dir / f"{info['uuid']}.mobileprovision"
            write_private(
                destination,
                decode_secret_bytes(env_value(secret_name, environ), secret_name),
                0o644,
            )
            installed.append(destination)
        keychain_password = base64.b64encode(os.urandom(18)).decode('ascii')
        run(['security', 'create-keychain', '-p', keychain_password, str(keychain)])
        run(['security', 'set-keychain-settings', '-lut', '21600', str(keychain)])
        run(['security', 'unlock-keychain', '-p', keychain_password, str(keychain)])
        run([
            'security', 'import', str(cert_path), '-k', str(keychain),
            '-P', password, '-T', '/usr/bin/codesign', '-T', '/usr/bin/security',
        ])
        run([
            'security', 'set-key-partition-list', '-S', 'apple-tool:,apple:,codesign:',
            '-s', '-k', keychain_password, str(keychain),
        ])
        previous = list_user_keychains()
        state['previous_keychains'] = previous
        search = [str(keychain)]
        for item in previous:
            if item not in search:
                search.append(item)
        run(['security', 'list-keychains', '-d', 'user', '-s', *search])
        return state
    except Exception:
        cleanup_signing(state)
        raise


def cleanup_signing(state):
    if not state:
        return
    try:
        for path in state.get('installed_profiles', []):
            Path(path).unlink(missing_ok=True)
        cert_path = state.get('cert_path')
        if cert_path:
            Path(cert_path).unlink(missing_ok=True)
        keychain = state.get('keychain')
        if keychain and Path(keychain).exists():
            subprocess.run(['security', 'delete-keychain', str(keychain)], check=False)
    finally:
        restore_user_keychains(state.get('previous_keychains'))


def generate_project(work, signing):
    source = (IOS_DIR / 'project.yml').read_text(encoding='utf-8')
    spec = work / 'project.yml'
    spec.write_text(
        distribution_project_yml(
            source,
            signing['team_id'],
            signing['app_profile']['name'],
            signing['tunnel_profile']['name'],
        ),
        encoding='utf-8',
    )
    run([
        'xcodegen', 'generate',
        '--spec', str(spec),
        '--project', str(IOS_DIR),
        '--project-root', str(IOS_DIR),
    ])


def archive_and_export(work, signing, version, build, method):
    framework = IOS_DIR / 'Frameworks/Tunnelcore.xcframework'
    if not framework.is_dir():
        raise DistributeError('Missing Tunnelcore.xcframework; run scripts/ios/build-core.sh first.')
    archive_path = work / 'Crossbow.xcarchive'
    export_dir = work / 'export'
    options_path = work / 'ExportOptions.plist'
    options_path.write_bytes(plistlib.dumps(export_options(
        signing['team_id'],
        signing['app_profile']['name'],
        signing['tunnel_profile']['name'],
        method=method,
    )))
    generate_project(work, signing)
    run([
        'xcodebuild', '-project', str(IOS_DIR / 'Crossbow.xcodeproj'),
        '-scheme', 'Crossbow', '-configuration', 'Release',
        '-destination', 'generic/platform=iOS',
        '-archivePath', str(archive_path),
        f'DEVELOPMENT_TEAM={signing["team_id"]}',
        'CODE_SIGN_STYLE=Manual',
        'CODE_SIGN_IDENTITY=Apple Distribution',
        f'MARKETING_VERSION={version}',
        f'CURRENT_PROJECT_VERSION={build}',
        'archive',
    ])
    run([
        'xcodebuild', '-exportArchive',
        '-archivePath', str(archive_path),
        '-exportPath', str(export_dir),
        '-exportOptionsPlist', str(options_path),
    ])
    ipas = list(export_dir.glob('*.ipa'))
    if len(ipas) != 1:
        raise DistributeError('Export did not produce exactly one IPA')
    verify_ipa(ipas[0])
    return ipas[0]


def _ipa_member_path(destination, name):
    path = Path(name)
    if path.is_absolute() or '..' in path.parts:
        raise DistributeError(f'IPA contains an unsafe path: {name}')
    return Path(destination) / path


def extract_ipa_preserving_metadata(ipa, destination):
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(ipa) as archive:
        for info in archive.infolist():
            target = _ipa_member_path(destination, info.filename)
            mode = (info.external_attr >> 16) & 0xFFFF
            if info.is_dir() or info.filename.endswith('/'):
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            if stat.S_ISLNK(mode):
                if target.exists() or target.is_symlink():
                    target.unlink()
                os.symlink(archive.read(info).decode('utf-8'), target)
                continue
            with archive.open(info) as source, open(target, 'wb') as handle:
                shutil.copyfileobj(source, handle)
            if mode:
                os.chmod(target, mode & 0o777)


def extract_ipa(ipa, destination):
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    if sys.platform == 'darwin':
        run(['ditto', '-xk', str(ipa), str(destination)])
        return
    extract_ipa_preserving_metadata(ipa, destination)


def verify_ipa(ipa):
    with zipfile.ZipFile(ipa) as archive:
        names = archive.namelist()
    if not any(name.startswith('Payload/Crossbow.app/') for name in names):
        raise DistributeError('IPA is missing Payload/Crossbow.app')
    if not any('PacketTunnel.appex' in name for name in names):
        raise DistributeError('IPA is missing PacketTunnel.appex')
    extract_root = Path(tempfile.mkdtemp(prefix='crossbow-ipa-'))
    try:
        extract_ipa(ipa, extract_root)
        app = extract_root / 'Payload/Crossbow.app'
        command = [sys.executable, str(ROOT / 'scripts/ios/check-bundle.py'), str(app), '--signed']
        if sys.platform == 'darwin':
            command.append('--distribution')
        run(command)
    finally:
        shutil.rmtree(extract_root, ignore_errors=True)


def write_api_key(work, environ=None):
    key_id = env_value('APP_STORE_CONNECT_API_KEY_ID', environ)
    key_bytes = decode_secret_bytes(
        env_value('APP_STORE_CONNECT_API_KEY', environ),
        'APP_STORE_CONNECT_API_KEY',
    )
    key_dir = work / 'private_keys'
    key_path = key_dir / f'AuthKey_{key_id}.p8'
    write_private(key_path, key_bytes)
    return key_path


def upload_ipa(ipa, work, environ=None):
    fail_missing_secrets('upload', environ)
    key_path = write_api_key(work, environ)
    key_id = env_value('APP_STORE_CONNECT_API_KEY_ID', environ)
    env = dict(os.environ if environ is None else {**os.environ, **environ})
    env['API_PRIVATE_KEYS_DIR'] = str(key_path.parent.resolve())
    command = [
        'xcrun', 'altool', '--upload-app',
        '--type', 'ios',
        '--file', str(ipa),
        '--apiKey', key_id,
        '--apiIssuer', env_value('APP_STORE_CONNECT_ISSUER_ID', environ),
    ]
    run(command, env=env)


def destination_mode(destination):
    if destination not in DESTINATIONS:
        raise DistributeError(f'Unknown destination: {destination}')
    return 'archive' if destination == 'archive' else 'upload'


def preflight(mode, marketing_version=None, build_number=None, environ=None):
    fail_missing_secrets(mode, environ)
    resolve_versions(marketing_version, build_number, environ)
    print(f'iOS {mode} preflight passed')


def distribute(destination, marketing_version=None, build_number=None, method='app-store-connect'):
    if sys.platform != 'darwin':
        raise DistributeError('iOS archive, export, and upload require macOS with Xcode')
    mode = destination_mode(destination)
    fail_missing_secrets(mode)
    version, build = resolve_versions(marketing_version, build_number)
    work = Path(tempfile.mkdtemp(prefix='crossbow-ios-distribute-'))
    signing = None
    try:
        signing = prepare_signing(work)
        ipa = archive_and_export(work, signing, version, build, method)
        output_dir = IOS_DIR / '.build' / 'distribution'
        output_dir.mkdir(parents=True, exist_ok=True)
        staged = output_dir / f'Crossbow_{version}_{build}.ipa'
        shutil.copy2(ipa, staged)
        print(f'Exported {staged}')
        if destination != 'archive':
            upload_ipa(staged, work)
            print(f'Uploaded {staged.name} to App Store Connect for {destination}')
            if destination == 'appstore':
                print(
                    'The build is in App Store Connect. Submitting it for App Store '
                    'review still requires metadata, compliance, and review in Connect.'
                )
        return staged
    finally:
        cleanup_signing(signing)
        shutil.rmtree(work, ignore_errors=True)


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    pre = sub.add_parser('preflight', help='Fail if required secrets are missing')
    pre.add_argument('--mode', choices=('archive', 'upload'), required=True)
    pre.add_argument('--marketing-version')
    pre.add_argument('--build-number')
    archive = sub.add_parser('archive', help='Archive and export a signed IPA')
    archive.add_argument('--marketing-version')
    archive.add_argument('--build-number')
    archive.add_argument('--method', default='app-store-connect')
    upload = sub.add_parser('upload', help='Upload an existing IPA')
    upload.add_argument('--ipa', type=Path, required=True)
    all_cmd = sub.add_parser('all', help='Archive, export, and maybe upload')
    all_cmd.add_argument('--destination', choices=DESTINATIONS, required=True)
    all_cmd.add_argument('--marketing-version')
    all_cmd.add_argument('--build-number')
    all_cmd.add_argument('--method', default='app-store-connect')
    sub.add_parser('secret-names', help='Print required GitHub secret names')
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == 'secret-names':
            print('archive:')
            for name in ARCHIVE_SECRETS:
                print(f'  {name}')
            print('upload:')
            for name in ARCHIVE_SECRETS + UPLOAD_SECRETS:
                print(f'  {name}')
            print('optional:')
            for name in OPTIONAL_SECRETS:
                print(f'  {name}')
            return 0
        if args.command == 'preflight':
            preflight(args.mode, args.marketing_version, args.build_number)
            return 0
        if args.command == 'archive':
            distribute('archive', args.marketing_version, args.build_number, args.method)
            return 0
        if args.command == 'upload':
            if sys.platform != 'darwin':
                raise DistributeError('iOS upload requires macOS with Xcode')
            work = Path(tempfile.mkdtemp(prefix='crossbow-ios-upload-'))
            try:
                upload_ipa(args.ipa, work)
            finally:
                shutil.rmtree(work, ignore_errors=True)
            return 0
        if args.command == 'all':
            distribute(
                args.destination, args.marketing_version, args.build_number, args.method)
            return 0
        raise DistributeError(f'Unknown command: {args.command}')
    except DistributeError as error:
        print(f'distribute: {error}', file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as error:
        print(f'distribute: command failed: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
