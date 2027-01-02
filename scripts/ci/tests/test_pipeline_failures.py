"""Exercise failure control flow without Apple credentials or launching the app."""
import contextlib
import io
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_unwraps
import download_sidecar
import run_real_core_tests
import smoke_macos

NOTARY_SCRIPT = Path(__file__).resolve().parents[1] / 'notarize_macos.sh'
SIGN_SCRIPT = (
    Path(__file__).resolve().parents[3]
    / 'apps/desktop/src-tauri/windows/sign_windows.ps1'
)
SMOKE_SIGN_SCRIPT = Path(__file__).resolve().parents[1] / 'smoke_windows_sign.ps1'
SECURITY_AUDIT_WORKFLOW = (
    Path(__file__).resolve().parents[3]
    / '.github/workflows/security-audit.yml'
)
RELEASE_WORKFLOW = (
    Path(__file__).resolve().parents[3]
    / '.github/workflows/release.yml'
)
BUILD_WORKFLOW = (
    Path(__file__).resolve().parents[3]
    / '.github/workflows/build.yml'
)
LINUX_E2E_WORKFLOW = (
    Path(__file__).resolve().parents[3]
    / '.github/workflows/linux-e2e.yml'
)
IOS_CI_WORKFLOW = (
    Path(__file__).resolve().parents[3]
    / '.github/workflows/ios-ci.yml'
)
APT_INSTALL_SCRIPT = Path(__file__).resolve().parents[1] / 'apt_install.sh'


class NotaryFailures(unittest.TestCase):
    def run_notary(self, response, status=0):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            mock = root / 'xcrun'
            mock.write_text('''#!/usr/bin/env bash
printf '%s\\n' "$1 $2" >> "$CALL_LOG"
if [ "$1 $2" = 'notarytool submit' ]; then
  printf '%s' "$NOTARY_RESPONSE"
  exit "$NOTARY_STATUS"
elif [ "$1 $2" = 'notarytool log' ]; then
  echo '{"issues":[{"message":"fixture rejection"}]}'
fi
''')
            mock.chmod(0o755)
            calls = root / 'calls'
            result = subprocess.run(['bash', str(NOTARY_SCRIPT), 'fixture.dmg'], cwd=root,
                capture_output=True, text=True, env=dict(os.environ,
                    PATH=str(root) + os.pathsep + os.environ['PATH'],
                    APPLE_ID='fixture', APPLE_PASSWORD='fixture', APPLE_TEAM_ID='fixture',
                    CALL_LOG=str(calls), NOTARY_RESPONSE=response, NOTARY_STATUS=str(status)))
            return result, calls.read_text()

    def test_accepted_submission_staples_and_validates(self):
        result, calls = self.run_notary('{"id":"fixture-id","status":"Accepted"}')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('stapler staple', calls)
        self.assertIn('stapler validate', calls)

    def test_rejected_submission_collects_log_and_never_staples(self):
        result, calls = self.run_notary('{"id":"fixture-id","status":"Invalid"}')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('notarytool log', calls)
        self.assertIn('fixture rejection', result.stdout)
        self.assertNotIn('stapler', calls)

    def test_auth_failure_without_json_never_staples(self):
        result, calls = self.run_notary('', 1)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('notarytool log', calls)
        self.assertNotIn('stapler', calls)

    def test_timeout_collects_log_and_never_staples(self):
        result, calls = self.run_notary('{"id":"fixture-id","status":"In Progress"}', 1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('notarytool log', calls)
        self.assertNotIn('stapler', calls)


class StartupFailures(unittest.TestCase):
    def test_refuses_developer_machine(self):
        with patch.dict(os.environ, {'RUNNER_ENVIRONMENT': ''}):
            with self.assertRaisesRegex(RuntimeError, 'disposable'):
                smoke_macos.main()

    def run_smoke(self, exit_code, fatal=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = root / 'Crossbow.app'
            (app / 'Contents').mkdir(parents=True)
            (app / 'Contents/Info.plist').write_bytes(plistlib.dumps({'CFBundleExecutable': 'fixture'}))
            process = MagicMock()
            process.poll.return_value = exit_code
            process.returncode = exit_code
            def launch(*args, **kwargs):
                if fatal:
                    kwargs['stderr']  # Both streams are redirected into one log.
                    kwargs['stdout'].write('crossbow fatal: fixture startup failure\n')
                    kwargs['stdout'].flush()
                return process
            with contextlib.ExitStack() as stack:
                stack.enter_context(patch.object(sys, 'platform', 'darwin'))
                stack.enter_context(patch.object(sys, 'argv', ['smoke', str(app)]))
                stack.enter_context(patch.dict(os.environ, {'RUNNER_ENVIRONMENT': 'github-hosted'}))
                stack.enter_context(patch.object(smoke_macos.subprocess, 'Popen', side_effect=launch))
                stack.enter_context(patch.object(smoke_macos.time, 'sleep'))
                stack.enter_context(patch.object(smoke_macos.os, 'killpg'))
                stack.enter_context(patch.object(smoke_macos.Path, 'home', return_value=root))
                stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
                old = Path.cwd()
                os.chdir(root)
                try:
                    smoke_macos.main()
                finally:
                    os.chdir(old)
            process.wait.assert_called_once()

    def test_immediate_failure_and_clean_exit_are_both_rejected(self):
        for code in [0, -6, 7]:
            with self.subTest(code=code), self.assertRaisesRegex(RuntimeError, 'exited during startup'):
                self.run_smoke(code)

    def test_fatal_dialog_is_not_a_successful_start(self):
        with self.assertRaisesRegex(RuntimeError, 'fatal startup error'):
            self.run_smoke(None, fatal=True)

    def test_surviving_process_is_stopped(self):
        self.run_smoke(None)


class UnwrapGuardTest(unittest.TestCase):
    def test_guard_passes_on_current_tree(self):
        result = subprocess.run(
            [sys.executable, check_unwraps.__file__],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr or result.stdout)

    def test_multiline_poisoned_lock_is_rejected_below_budget(self):
        source = """fn start() {
            state
                .lock() // shared state
                .unwrap ();
        }"""
        self.assertEqual(len(check_unwraps.violations(source, 4)), 1)

    def test_production_code_after_tests_is_still_checked(self):
        source = """
            #[cfg(test)]
            mod tests { fn test() { result.unwrap(); } }
            fn startup() { result.unwrap(); }
        """
        self.assertEqual(len(check_unwraps.violations(source, 0)), 1)

    def test_expect_and_rwlock_unwrap_are_rejected(self):
        self.assertEqual(
            len(check_unwraps.violations("fn f() { x.expect(\"boom\"); }", 4)), 1)
        self.assertEqual(
            len(check_unwraps.violations("fn f() { x.read().unwrap(); }", 4)), 1)
        self.assertEqual(
            len(check_unwraps.violations("fn f() { x.write().unwrap(); }", 4)), 1)
        self.assertEqual(
            check_unwraps.violations("fn f() { x.expect(\"ok\"); }", 0, 1), [])

    def test_cfg_test_variants_are_excluded(self):
        source = """
            #[cfg(all(test, unix))]
            mod tests { fn t() { a.unwrap(); b.expect("x"); } }
            #[cfg(test)]
            fn helper() { a.unwrap(); }
            #[cfg(test)]
            #[allow(dead_code)]
            fn helper2() { a.write().unwrap(); }
            #[cfg(test)]
            impl Foo { fn t() { a.unwrap(); } }
        """
        self.assertEqual(check_unwraps.violations(source, 0), [])

    def test_inline_cfg_test_block_is_ignored(self):
        source = """
        fn flush() {
            #[cfg(test)]
            {
                let x = lock.lock().unwrap();
            }
        }
        """
        self.assertEqual(check_unwraps.violations(source, 0), [])

    def test_cfg_not_test_is_still_checked(self):
        source = """
            #[cfg(not(test))]
            fn real() { a.unwrap(); }
        """
        self.assertEqual(len(check_unwraps.violations(source, 0)), 1)

    def test_scan_covers_service_core_and_notifications(self):
        names = {str(p.relative_to(check_unwraps.ROOT)) for p in check_unwraps.budgets()}
        for expected in (
            "apps/service/src/linux.rs",
            "crates/crossbow-core/src/store.rs",
            "apps/desktop/src-tauri/src/notifications/mod.rs",
        ):
            self.assertIn(expected, names)

    def test_external_cfg_test_module_is_excluded(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            (base / "mod.rs").write_text(
                "pub mod real;\n#[cfg(test)]\nmod threading;\n#[cfg(not(test))]\nmod prod;\n",
                encoding="utf-8",
            )
            (base / "threading.rs").write_text("fn f() { x.expect(\"ok\"); }", encoding="utf-8")
            (base / "prod.rs").write_text("fn f() { x.unwrap(); }", encoding="utf-8")
            excluded = check_unwraps.external_test_modules(base)
            self.assertTrue(check_unwraps.is_excluded_test_module(base / "threading.rs", excluded))
            self.assertFalse(check_unwraps.is_excluded_test_module(base / "prod.rs", excluded))

    def test_external_cfg_test_module_path_attr_is_excluded(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            (base / "engine").mkdir()
            (base / "engine" / "manager.rs").write_text(
                '#[cfg(test)]\n#[path = "nested/manager_tests.rs"]\nmod tests;\n',
                encoding="utf-8",
            )
            (base / "engine" / "nested").mkdir()
            (base / "engine" / "nested" / "manager_tests.rs").write_text(
                "fn f() { x.unwrap(); }", encoding="utf-8"
            )
            (base / "engine" / "prod.rs").write_text("fn f() { x.unwrap(); }", encoding="utf-8")
            excluded = check_unwraps.external_test_modules(base)
            self.assertTrue(
                check_unwraps.is_excluded_test_module(
                    base / "engine" / "nested" / "manager_tests.rs", excluded
                )
            )
            self.assertFalse(
                check_unwraps.is_excluded_test_module(base / "engine" / "prod.rs", excluded)
            )

    def test_commented_external_test_module_is_not_excluded(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            (base / "lib.rs").write_text(
                '// #[cfg(test)] #[path = "prod.rs"] mod tests;\n', encoding="utf-8"
            )
            (base / "prod.rs").write_text("fn f() { x.unwrap(); }", encoding="utf-8")
            excluded = check_unwraps.external_test_modules(base)
            self.assertFalse(check_unwraps.is_excluded_test_module(base / "prod.rs", excluded))

    def test_ignores_test_code_and_literals(self):
        source = """
            /* outer /* .unwrap() */ comment */
            const EXAMPLE: &str = r#".lock().unwrap()"#;
            #[cfg(test)]
            mod tests {
                fn test() {
                    let closing = '}';
                    result.unwrap();
                }
            }
        """
        self.assertEqual(check_unwraps.violations(source, 0), [])


class WindowsSigningScriptTest(unittest.TestCase):
    def test_store_signing_precedes_pfx_fallback_and_cleans_up(self):
        script = SIGN_SCRIPT.read_text(encoding='utf-8')
        self.assertIn('Import-PfxCertificate', script)
        self.assertIn('ConvertTo-SecureString', script)
        self.assertIn('/sha1 $thumbprint', script)
        self.assertIn('$existingThumbprints', script)
        self.assertIn('} finally {', script)
        self.assertIn('$cert.HasPrivateKey', script)
        self.assertIn('Remove-Item -Path $certPath -DeleteKey -Force', script)
        self.assertIn('Remove-Item -Path $certPath -Force', script)
        self.assertNotIn('https://timestamp.digicert.com', script)
        self.assertIn('http://timestamp.digicert.com', script)
        self.assertIn('http://timestamp.sectigo.com', script)
        self.assertIn('WINDOWS_SIGN_PFX_PASSWORD not set while WINDOWS_SIGN_PFX_PATH is configured', script)
        self.assertIn('certificate-store signing failed', script)
        self.assertIn('PFX fallback', script)
        secure = script.index('/sha1 $thumbprint')
        fallback = script.index('/p $pfxPass $target')
        self.assertLess(secure, fallback)

        first_try = script.index('try {')
        first_catch = script.index('} catch {', first_try)
        enum_idx = script.index('Get-ChildItem Cert:\\CurrentUser\\My')
        self.assertLess(first_try, enum_idx)
        self.assertLess(enum_idx, first_catch)

        finally_section = script[script.index('} finally {'):]
        self.assertIn('try {', finally_section)
        self.assertIn('Remove-Item -Path $certPath -DeleteKey -Force', finally_section)
        self.assertIn('} catch {', finally_section)
        self.assertIn('Remove-Item -Path $certPath -Force', finally_section)
        self.assertTrue(script.rstrip().endswith('exit 0'))

        release_workflow = RELEASE_WORKFLOW.read_text(encoding='utf-8')
        self.assertIn('Verify Authenticode signing on temporary copy', release_workflow)
        self.assertIn('Get-AuthenticodeSignature', release_workflow)
        self.assertIn('pnpm tauri build --verbose', release_workflow)

        smoke = SMOKE_SIGN_SCRIPT.read_text(encoding='utf-8')
        self.assertIn('-DeleteKey', smoke)
        self.assertIn('$_.HasPrivateKey', smoke)
        self.assertIn('$global:LASTEXITCODE = 0', smoke)
        self.assertNotRegex(smoke, r'\|\s*Remove-Item\s+-Force')


class SecurityAuditWorkflowTest(unittest.TestCase):
    @staticmethod
    def _extract_graph_probe_script() -> str:
        lines = SECURITY_AUDIT_WORKFLOW.read_text(encoding='utf-8').splitlines()
        in_step = False
        in_run = False
        run_indent = None
        collected = []
        for line in lines:
            if '- name: Check dependency graph' in line:
                in_step = True
                continue
            if not in_step:
                continue
            if not in_run:
                stripped = line.lstrip()
                if stripped.startswith('run: |'):
                    in_run = True
                    run_indent = len(line) - len(stripped)
                continue
            if not line.strip():
                collected.append('')
                continue
            indent = len(line) - len(line.lstrip())
            if indent <= run_indent:
                break
            collected.append(line[run_indent + 2:])
        return '\n'.join(collected) + '\n'

    def test_security_audit_probe_fails_closed_on_unexpected_errors(self):
        probe_script = self._extract_graph_probe_script()
        self.assertTrue(probe_script.strip())
        self.assertIn('${GITHUB_REPOSITORY}', probe_script)
        self.assertNotIn('>/dev/null 2>&1', probe_script)

        cases = [
            (0, '', 0, False),
            (1, 'gh: Dependency graph is not enabled on this repository (HTTP 403)', 1, True),
            (1, 'gh: API rate limit exceeded (HTTP 403)', 1, True),
            (1, 'gh: Bad Gateway (HTTP 502)', 1, True),
        ]
        for gh_exit, gh_stderr, expected_exit, expect_error in cases:
            with self.subTest(gh_exit=gh_exit, gh_stderr=gh_stderr):
                with tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    gh_bin = root / 'gh'
                    gh_bin.write_text(
                        f'#!/usr/bin/env bash\n'
                        f'printf "%s\\n" {json.dumps(gh_stderr)} >&2\n'
                        f'exit {gh_exit}\n',
                        encoding='utf-8',
                    )
                    gh_bin.chmod(0o755)
                    gh_out = root / 'github_output.txt'
                    gh_sum = root / 'github_summary.txt'
                    gh_out.write_text('', encoding='utf-8')
                    gh_sum.write_text('', encoding='utf-8')
                    env = {
                        **os.environ,
                        'PATH': f'{root}:{os.environ["PATH"]}',
                        'GITHUB_REPOSITORY': 'owner/repo',
                        'BASE_SHA': '11111111',
                        'HEAD_SHA': '22222222',
                        'GITHUB_OUTPUT': str(gh_out),
                        'GITHUB_STEP_SUMMARY': str(gh_sum),
                    }
                    res = subprocess.run(
                        ['bash', '-euo', 'pipefail', '-c', probe_script],
                        env=env,
                        text=True,
                        capture_output=True,
                    )
                    self.assertEqual(res.returncode, expected_exit, msg=res.stdout + res.stderr)
                    if expect_error:
                        self.assertIn('::error::', res.stdout)
                        self.assertIn('Dependency review failed', gh_sum.read_text(encoding='utf-8'))

    def test_security_audit_workflow_is_blocking(self):
        audit_text = SECURITY_AUDIT_WORKFLOW.read_text(encoding='utf-8')
        self.assertNotIn('continue-on-error: true', audit_text)
        self.assertIn('check_security_advisories.py validate-allowlist', audit_text)
        self.assertIn('check_security_advisories.py cargo', audit_text)
        self.assertIn('check_security_advisories.py pnpm', audit_text)
        self.assertIn('check_security_advisories.py" go', audit_text)

    def test_workflows_pin_all_remote_actions_to_full_sha(self):
        workflows = sorted((Path(__file__).resolve().parents[3] / '.github/workflows').glob('*.yml'))
        self.assertGreaterEqual(len(workflows), 8)
        unpinned = []
        for wf in workflows:
            for lineno, line in enumerate(wf.read_text(encoding='utf-8').splitlines(), 1):
                match = re.search(r'uses:\s+([^\s#]+)', line)
                if not match:
                    continue
                ref = match.group(1)
                if ref.startswith('./'):
                    continue
                if not re.fullmatch(r'[^@]+@[0-9a-f]{40}', ref):
                    unpinned.append(f'{wf.name}:{lineno}:{ref}')
        self.assertEqual(unpinned, [])

    def test_release_workflow_requires_updater_key_password(self):
        release_text = RELEASE_WORKFLOW.read_text(encoding='utf-8')
        self.assertNotIn('TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ""', release_text)
        self.assertIn("'TAURI_SIGNING_PRIVATE_KEY_PASSWORD'", release_text)
        self.assertGreaterEqual(
            release_text.count('TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}'),
            3,
        )

    def test_site_deploy_scopes_write_permissions_to_deploy_job(self):
        wf = (Path(__file__).resolve().parents[3] / '.github/workflows/site-deploy.yml').read_text(encoding='utf-8')
        top_part, jobs_part = wf.split('\njobs:\n', 1)
        top_perms = top_part.split('\npermissions:\n', 1)[1].split('\nconcurrency:\n', 1)[0]
        self.assertIn('contents: read', top_perms)
        self.assertNotIn('pages: write', top_perms)
        self.assertNotIn('id-token: write', top_perms)
        self.assertNotIn('actions: write', top_perms)
        self.assertIn('pages: write', jobs_part)
        self.assertIn('id-token: write', jobs_part)
        self.assertIn('actions: write', jobs_part)


class AptInstallScriptTest(unittest.TestCase):
    """Clean runner third-party apt sources, then retry update/install."""

    @staticmethod
    def _stub(root, body):
        stub = root / 'apt-get-stub'
        stub.write_text(f'#!/usr/bin/env bash\n{body}', encoding='utf-8')
        stub.chmod(0o755)
        return stub

    def run_installer(self, root, stub, *packages):
        env = dict(
            os.environ,
            CROSSBOW_APT_SOURCES_DIR=str(root / 'sources.list.d'),
            CROSSBOW_APT_CMD=str(stub),
            CROSSBOW_APT_RETRY_BASE_DELAY='0',
            APT_LOG=str(root / 'apt.log'),
            APT_COUNTER=str(root / 'apt.counter'),
        )
        result = subprocess.run(
            ['bash', str(APT_INSTALL_SCRIPT), *packages],
            capture_output=True,
            text=True,
            env=env,
        )
        log = root / 'apt.log'
        return result, log.read_text(encoding='utf-8') if log.exists() else ''

    def test_deb822_layout_keeps_ubuntu_sources_and_retries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sources = root / 'sources.list.d'
            sources.mkdir()
            (sources / 'ubuntu.sources').write_text('Types: deb\n', encoding='utf-8')
            (sources / 'microsoft-prod.list').write_text('deb fixture\n', encoding='utf-8')
            (sources / 'azure-cli.sources').write_text('Types: deb\n', encoding='utf-8')
            (root / 'vendor.list').write_text('deb fixture\n', encoding='utf-8')
            (sources / 'vendor.list').symlink_to(root / 'vendor.list')
            stub = self._stub(root, '''
printf '%s\n' "$*" >> "$APT_LOG"
count=0
if [ -f "$APT_COUNTER" ]; then count=$(cat "$APT_COUNTER"); fi
count=$((count + 1))
printf '%s\n' "$count" > "$APT_COUNTER"
[ "$count" -ne 1 ]
''')
            result, log = self.run_installer(root, stub, 'pkg1', 'pkg2')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                sorted(path.name for path in sources.iterdir()),
                ['ubuntu.sources'],
            )
            lines = log.splitlines()
            self.assertEqual(sum(line.endswith(' update') for line in lines), 2)
            self.assertEqual(
                sum(line.endswith(' install -y pkg1 pkg2') for line in lines), 1)
            self.assertTrue(all('-o Acquire::Retries=3' in line for line in lines))
            self.assertIn('attempt 1/3', result.stderr)

    def test_legacy_layout_removes_only_microsoft_sources_and_fails_after_retries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sources = root / 'sources.list.d'
            sources.mkdir()
            (sources / 'custom.list').write_text('deb fixture\n', encoding='utf-8')
            (sources / 'microsoft-prod.list').write_text('deb fixture\n', encoding='utf-8')
            (sources / 'microsoft-edge.sources').write_text('Types: deb\n', encoding='utf-8')
            stub = self._stub(root, '''
printf '%s\n' "$*" >> "$APT_LOG"
exit 1
''')
            result, log = self.run_installer(root, stub, 'pkg1')
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(
                [path.name for path in sources.iterdir()],
                ['custom.list'],
            )
            self.assertEqual(log.count(' update'), 3)
            self.assertNotIn(' install ', log)
            self.assertIn('attempt 3/3', result.stderr)

    def test_missing_package_argument_is_rejected_before_apt(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'sources.list.d').mkdir()
            stub = self._stub(root, '''
printf '%s\n' "$*" >> "$APT_LOG"
exit 0
''')
            result, log = self.run_installer(root, stub)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('usage:', result.stderr)
            self.assertEqual(log, '')

    def test_ios_release_workflow_fails_closed_without_secrets(self):
        workflow = (
            Path(__file__).resolve().parents[3]
            / '.github/workflows/ios-release.yml'
        )
        text = workflow.read_text(encoding='utf-8')
        self.assertIn('workflow_dispatch', text)
        self.assertNotIn('pull_request:', text)
        self.assertIn('scripts/ios/distribute.py preflight', text)
        self.assertIn('runs-on: macos-latest', text)
        self.assertNotIn('runs-on: macos-15', text)
        self.assertIn('CROSSBOW_APPLE_TARGETS: ios', text)
        self.assertIn('Xcode 26+', text)
        for name in (
            'APPLE_TEAM_ID',
            'IOS_DISTRIBUTION_CERTIFICATE',
            'IOS_APPSTORE_PROFILE',
            'IOS_TUNNEL_APPSTORE_PROFILE',
            'APP_STORE_CONNECT_API_KEY_ID',
            'APP_STORE_CONNECT_ISSUER_ID',
            'APP_STORE_CONNECT_API_KEY',
        ):
            self.assertIn(f'secrets.{name}', text)
        self.assertNotIn('BEGIN PRIVATE KEY', text)

    def test_linux_workflows_use_the_shared_installer(self):
        for workflow in (RELEASE_WORKFLOW, BUILD_WORKFLOW, LINUX_E2E_WORKFLOW):
            with self.subTest(workflow=workflow.name):
                text = workflow.read_text(encoding='utf-8')
                self.assertIn('scripts/ci/apt_install.sh', text)
                self.assertNotIn('sudo apt-get', text)

    def test_build_workflow_runs_pinned_real_core_tests(self):
        text = BUILD_WORKFLOW.read_text(encoding='utf-8')
        self.assertGreaterEqual(text.count('scripts/ci/run_real_core_tests.py'), 2)
        self.assertIn('python3 scripts/ci/run_real_core_tests.py x86_64-unknown-linux-gnu', text)
        self.assertIn('python scripts/ci/run_real_core_tests.py ${{ matrix.target }}', text)

    def test_real_core_runner_fails_when_sidecar_is_missing(self):
        script = Path(__file__).resolve().parents[1] / 'run_real_core_tests.py'
        result = subprocess.run(
            [sys.executable, str(script), 'missing-target-triple'],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('pinned mihomo sidecar missing', result.stderr + result.stdout)

    def test_service_runner_accepts_passed_bin_tests_after_empty_lib_target(self):
        output = '''
     Running unittests src\\lib.rs (crossbow_service.exe)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running unittests src\\main.rs (crossbow_service.exe)

running 1 test
test core_process::tests::real_mihomo_reads_providers_and_removes_invalid_mmdb ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 25 filtered out; finished in 0.14s
'''
        run_real_core_tests.require_matching_tests_passed(
            output, 'service --ignored real_mihomo_reads_providers'
        )

    def test_service_runner_fails_when_filter_matches_no_tests(self):
        output = '''
running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
'''
        with self.assertRaises(SystemExit) as raised:
            run_real_core_tests.require_matching_tests_passed(
                output, 'service --ignored real_mihomo_reads_providers'
            )
        self.assertIn('filter matched no tests', str(raised.exception))

    def test_real_core_runner_uses_sidecar_pinned_version(self):
        self.assertEqual(run_real_core_tests.PINNED_VERSION, download_sidecar.VERSION)
        text = (Path(__file__).resolve().parents[1] / 'run_real_core_tests.py').read_text(
            encoding='utf-8'
        )
        self.assertNotIn('env["CROSSBOW_ROOT_CORE_BIN"]', text)

    def test_real_core_runner_fails_when_passed_count_below_minimum(self):
        output = '''
running 2 tests
test a ... ok
test b ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.12s
'''
        with self.assertRaises(SystemExit) as raised:
            run_real_core_tests.require_matching_tests_passed(
                output, 'desktop --ignored real_core', min_passed=9
            )
        self.assertIn('expected at least 9 passed, got 2', str(raised.exception))


class WorkflowEfficiencyGuardsTest(unittest.TestCase):
    EXPECTED_RUST_CACHE_SHARED_KEY = 'rust-v2'
    EXPECTED_RELEASE_PROFILE_LINES = (
        'lto = "thin"',
        'strip = true',
    )

    @staticmethod
    def _rust_cache_blocks(workflow: Path):
        lines = workflow.read_text(encoding='utf-8').splitlines()
        blocks = []
        for idx, line in enumerate(lines):
            if 'uses: Swatinem/rust-cache@' not in line:
                continue
            step_indent = len(line) - len(line.lstrip())
            body = []
            for follow in lines[idx + 1:]:
                if not follow.strip():
                    continue
                if len(follow) - len(follow.lstrip()) <= step_indent:
                    break
                body.append(follow.strip())
            blocks.append('\n'.join(body))
        return blocks

    def test_rust_cache_uses_shared_key_and_readonly_outside_main(self):
        for workflow, expect_readonly in (
            (BUILD_WORKFLOW, False),
            (RELEASE_WORKFLOW, True),
            (LINUX_E2E_WORKFLOW, True),
        ):
            with self.subTest(workflow=workflow.name):
                blocks = self._rust_cache_blocks(workflow)
                self.assertTrue(blocks, f'no rust-cache step found in {workflow.name}')
                for block in blocks:
                    self.assertIn(f'shared-key: {self.EXPECTED_RUST_CACHE_SHARED_KEY}', block)
                    if expect_readonly:
                        self.assertIn('save-if: "false"', block)
                    else:
                        self.assertIn('save-if:', block)

        build_text = BUILD_WORKFLOW.read_text(encoding='utf-8')
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/main' }}", build_text)
        self.assertEqual(
            build_text.count("save-if: ${{ github.ref == 'refs/heads/main' }}"),
            2,
        )
        self.assertEqual(build_text.count('save-if: "false"'), 2)

        # rust-cache 把 CARGO_* 编进 key；三份 Linux 工作流统一不限流 CARGO_BUILD_JOBS。
        for workflow in (BUILD_WORKFLOW, RELEASE_WORKFLOW, LINUX_E2E_WORKFLOW):
            with self.subTest(cargo_jobs=workflow.name):
                self.assertNotIn(
                    'CARGO_BUILD_JOBS',
                    workflow.read_text(encoding='utf-8'),
                )

    def test_windows_runner_pinned_and_no_double_service_compile(self):
        release_text = RELEASE_WORKFLOW.read_text(encoding='utf-8')
        self.assertIn('runs-on: windows-2022', release_text)
        self.assertNotIn('runs-on: windows-latest', release_text)

        for workflow in (BUILD_WORKFLOW, RELEASE_WORKFLOW):
            with self.subTest(workflow=workflow.name):
                text = workflow.read_text(encoding='utf-8')
                self.assertNotIn('cargo build --locked --release -p crossbow-service --target x86_64-pc-windows-msvc', text)
                self.assertIn('Copy-Item target/release/crossbow-service.exe apps/desktop/src-tauri/binaries/crossbow-service-x86_64-pc-windows-msvc.exe', text)

    def test_ios_ci_merges_macos_jobs_and_warms_main_cache(self):
        text = IOS_CI_WORKFLOW.read_text(encoding='utf-8')
        self.assertEqual(text.count('runs-on: macos-15'), 1)
        self.assertIn('swift test --package-path apps/ios', text)
        self.assertIn('go test -tags "$tags" ./...', text)
        self.assertIn('id: swift-test', text)
        self.assertIn('id: go-test', text)
        self.assertEqual(text.count('continue-on-error: true'), 2)
        self.assertIn('Fail if Swift or Go tests failed', text)
        self.assertIn("if: steps.swift-test.outcome == 'failure' || steps.go-test.outcome == 'failure'", text)
        self.assertIn('push:', text)
        self.assertIn('branches: [main]', text)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", text)

    def test_release_pipeline_runs_macos_in_parallel_and_publishes_on_ubuntu(self):
        release_text = RELEASE_WORKFLOW.read_text(encoding='utf-8')
        macos_block = release_text.split('  release-macos:\n', 1)[1].split('\n  publish:\n', 1)[0]
        publish_block = release_text.split('\n  publish:\n', 1)[1]

        self.assertIn('needs: [preflight, checks, security-audit]', macos_block)
        self.assertNotIn('release-windows', macos_block)
        self.assertNotIn('release-linux', macos_block)
        self.assertIn('contents: read', macos_block)
        self.assertNotIn('contents: write', macos_block)
        self.assertIn('macos-release-${{ env.VERSION }}', macos_block)

        self.assertIn('runs-on: ubuntu-latest', publish_block)
        self.assertIn('needs: [preflight, release-windows, release-linux, release-macos]', publish_block)
        self.assertIn('contents: write', publish_block)
        self.assertIn('scripts/ci/release_checks.py manifest', publish_block)
        self.assertIn('gh release create "$VERSION" dist-release/*', publish_block)

        verify_macos = (Path(__file__).resolve().parents[1] / 'verify_macos_release.sh').read_text(encoding='utf-8')
        self.assertIn('scripts/ci/release_checks.py archive', verify_macos)
        self.assertIn('dist-macos/', verify_macos)
        self.assertNotIn('latest.json', verify_macos)

    def test_build_workflow_decouples_frontend_and_uses_shared_scenario_runner(self):
        build_text = BUILD_WORKFLOW.read_text(encoding='utf-8')
        frontend_block = build_text.split('  frontend:\n', 1)[1].split('\n  linux-foundation:\n', 1)[0]
        linux_block = build_text.split('\n  linux-foundation:\n', 1)[1].split('\n  pipeline-check:\n', 1)[0]

        self.assertIn("if: needs.changes.outputs.frontend == 'true'", frontend_block)
        self.assertNotIn("needs.changes.outputs.rust != 'true'", frontend_block)
        self.assertIn('pnpm --filter @crossbow/site exec astro check', frontend_block)
        self.assertIn('node scripts/ci/run_desktop_scenarios.mjs', frontend_block)
        self.assertNotIn('scripts/dev/verify-', build_text)
        self.assertNotIn('Biome check', linux_block)
        self.assertNotIn('Astro check', linux_block)
        self.assertNotIn('Reproducible desktop scenarios', linux_block)
        self.assertIn("if: env.BUILD_LINUX_ARCHIVE == 'true'", linux_block)

    def test_desktop_scenario_runner_discovers_all_desktop_scripts(self):
        runner = Path(__file__).resolve().parents[1] / 'run_desktop_scenarios.mjs'
        result = subprocess.run(
            ['node', str(runner), '--list'],
            cwd=Path(__file__).resolve().parents[3],
            capture_output=True,
            text=True,
            check=True,
        )
        listed = [line.strip() for line in result.stdout.splitlines() if line.strip()]
        dev_dir = Path(__file__).resolve().parents[3] / 'scripts/dev'
        expected = sorted(
            f'scripts/dev/{p.name}'
            for p in dev_dir.glob('verify-*.mjs')
            if p.name != 'verify-lib.mjs' and not p.name.startswith('verify-site-')
        )
        self.assertEqual(listed[0], 'scripts/dev/verify-scenarios.mjs')
        self.assertEqual(sorted(listed), expected)
        self.assertGreaterEqual(len(listed), 1)

    def test_release_profile_and_workflow_tools_and_filters(self):
        root = Path(__file__).resolve().parents[3]
        cargo_text = (root / 'Cargo.toml').read_text(encoding='utf-8')
        cargo_before_profile, release_profile = cargo_text.split('\n[profile.release]\n', 1)
        self.assertIn(self.EXPECTED_RUST_CACHE_SHARED_KEY, cargo_before_profile)
        self.assertIn('shared-key', cargo_before_profile)
        profile_lines = []
        for raw_line in release_profile.splitlines():
            line = raw_line.strip()
            if not line or line.startswith('#'):
                continue
            if line.startswith('['):
                break
            profile_lines.append(line)
        self.assertEqual(
            tuple(profile_lines),
            self.EXPECTED_RELEASE_PROFILE_LINES,
            'If [profile.release] changed, bump EXPECTED_RUST_CACHE_SHARED_KEY and all workflow shared-keys.',
        )

        build_text = BUILD_WORKFLOW.read_text(encoding='utf-8')
        push_paths = build_text.split('  pull_request:', 1)[0]
        self.assertNotIn("- 'scripts/**'", push_paths)
        self.assertIn("'!scripts/ci/tests/**'", push_paths)
        rust_filter = build_text.split('            rust:\n', 1)[1].split('            frontend:\n', 1)[0]
        self.assertNotIn("- 'scripts/ci/**'", rust_filter)
        self.assertIn("'scripts/ci/build_desktop.py'", rust_filter)
        self.assertIn("'scripts/ci/package_linux.py'", rust_filter)
        for expected in (
            'apps/desktop/tauri.ci.conf.json',
            'apps/desktop/public/**',
            'pnpm-workspace.yaml',
            'scripts/ci/run_node_tests.mjs',
            'scripts/ci/run_desktop_scenarios.mjs',
            'actionlint_1.7.7_linux_amd64.tar.gz',
            '023070a287cd8cccd71515fedc843f1985bf96c436b7effaecce67290e7e0757',
        ):
            self.assertIn(expected, build_text)
        self.assertNotIn('go install github.com/rhysd/actionlint', build_text)
        self.assertNotIn('msi/*.msi', build_text)
        build_job = build_text.split('\n  build:\n', 1)[1]
        self.assertNotIn('run_node_tests.mjs', build_job)

        audit_text = SECURITY_AUDIT_WORKFLOW.read_text(encoding='utf-8')
        dep_review = audit_text.split('  dependency-review:\n', 1)[1].split('\n  audits:\n', 1)[0]
        self.assertIn('timeout-minutes: 10', dep_review)
        self.assertNotIn('cargo install cargo-audit', audit_text)
        self.assertIn('cargo-audit-x86_64-unknown-linux-musl-v0.23.0.tgz', audit_text)
        self.assertIn('4f01c74ed84b2dffd0b1d37012a62cdf2a92c96e25bdf8eec7fcc0d4d3eb7811', audit_text)
        self.assertIn('govulncheck@v1.11.0', audit_text)
        self.assertNotIn('govulncheck@latest', audit_text)
        self.assertIn('scripts/ios/build-core.sh', audit_text)
        self.assertIn('GOOS=darwin GOARCH=arm64 CGO_ENABLED=0 govulncheck -tags "$tags" -json ./...', audit_text)
        self.assertIn('if [ "$status" -ne 0 ]; then', audit_text)
        self.assertIn('echo "::remove-matcher owner=go::"', audit_text)

        trigger = audit_text.split('  schedule:', 1)[0]
        self.assertIn('apps/ios/TunnelCore/**', trigger)
        self.assertIn('scripts/ios/build-core.sh', trigger)
        self.assertIn('  workflow_call:\n', audit_text)
        self.assertIn('ref: ${{ inputs.ref || github.sha }}', audit_text)
        self.assertIn('persist-credentials: false', audit_text)
        self.assertEqual(audit_text.count('--scanner-status "$status"'), 2)

        site_deploy = (root / '.github/workflows/site-deploy.yml').read_text(encoding='utf-8')
        for expected in ('"pnpm-lock.yaml"', '"pnpm-workspace.yaml"', '"package.json"', 'timeout-minutes: 15'):
            self.assertIn(expected, site_deploy)

    def test_release_gates_each_platform_on_audit_of_tag_commit(self):
        release_text = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        audit = release_text.split("\n  security-audit:\n", 1)[1].split("\n  # Windows", 1)[0]
        self.assertIn("needs: preflight", audit)
        self.assertIn("uses: ./.github/workflows/security-audit.yml", audit)
        self.assertIn("ref: ${{ needs.preflight.outputs.commit }}", audit)
        for platform in ("windows", "linux", "macos"):
            self.assertRegex(
                release_text,
                rf"\n  release-{platform}:\n(?:    name: .*\n)?    needs: \[preflight, checks, security-audit\]\n",
            )


if __name__ == '__main__':
    unittest.main()
