"""Exercise failure control flow without Apple credentials or launching the app."""
import contextlib
import io
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_unwraps
import smoke_macos

NOTARY_SCRIPT = Path(__file__).resolve().parents[1] / 'notarize_macos.sh'
SIGN_SCRIPT = (
    Path(__file__).resolve().parents[3]
    / 'apps/desktop/src-tauri/windows/sign_windows.ps1'
)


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
    def test_signs_from_cert_store_without_cli_password_and_cleans_up(self):
        script = SIGN_SCRIPT.read_text(encoding='utf-8')
        self.assertNotRegex(script, r'(?:^|\s)/p(?:\s|$)')
        self.assertIn('Import-PfxCertificate', script)
        self.assertIn('ConvertTo-SecureString', script)
        self.assertIn('/sha1 $thumbprint', script)
        self.assertIn('$existingThumbprints', script)
        self.assertIn('} finally {', script)
        self.assertIn(
            r'Remove-Item -Path "Cert:\CurrentUser\My\$($cert.Thumbprint)"', script)
        self.assertIn('https://timestamp.digicert.com', script)
        self.assertIn('http://timestamp.digicert.com', script)


if __name__ == '__main__':
    unittest.main()
