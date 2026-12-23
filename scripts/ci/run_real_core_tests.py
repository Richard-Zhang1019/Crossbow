"""Run ignored real-mihomo tests against the pinned CI sidecar.

Default `cargo test` leaves these cases ignored. This entry point requires the
downloaded sidecar, prints its version, and fails if the binary is missing or a
selected test does not actually execute.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SIDECAR_DIR = ROOT / "apps/desktop/src-tauri/binaries"
PINNED_VERSION = "v1.19.32"
# real_privileged needs a macOS root-to-user handover and is left ignored in
# default CI; it still fails rather than passing if invoked without both bins.
DESKTOP_FILTERS = ("real_core", "real_handoff")
SERVICE_FILTER = "real_mihomo_reads_providers"
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
RESULT_RE = re.compile(
    r"test result: \w+\. (?P<passed>\d+) passed; (?P<failed>\d+) failed;"
)


def sidecar_path(target: str) -> Path:
    suffix = ".exe" if target.endswith("windows-msvc") else ""
    return SIDECAR_DIR / f"mihomo-{target}{suffix}"


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text)


def summarize_results(output: str) -> tuple[int, int, int]:
    """Return passed, failed, and result-line counts across cargo test targets."""
    passed = failed = results = 0
    for match in RESULT_RE.finditer(strip_ansi(output)):
        results += 1
        passed += int(match.group("passed"))
        failed += int(match.group("failed"))
    return passed, failed, results


def require_matching_tests_passed(output: str, label: str) -> None:
    passed, failed, results = summarize_results(output)
    if results == 0:
        raise SystemExit(f"{label}: cargo produced no test result")
    if failed:
        raise SystemExit(f"{label}: {failed} test(s) failed")
    if passed == 0:
        raise SystemExit(f"{label}: filter matched no tests")


def cargo_test(args: list[str], env: dict[str, str], label: str) -> str:
    result = subprocess.run(
        args,
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    sys.stdout.write(result.stdout)
    sys.stderr.write(result.stderr)
    combined = f"{result.stdout}\n{result.stderr}"
    if result.returncode != 0:
        raise SystemExit(f"{label} failed with exit {result.returncode}")
    require_matching_tests_passed(combined, label)
    return combined


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: run_real_core_tests.py <target-triple>")
    target = sys.argv[1]
    binary = sidecar_path(target)
    if not binary.is_file():
        raise SystemExit(f"pinned mihomo sidecar missing: {binary}")

    version = subprocess.run(
        [str(binary), "-v"],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )
    version_text = f"{version.stdout}{version.stderr}".strip()
    print(f"Pinned sidecar: {binary}", flush=True)
    print(version_text, flush=True)
    if version.returncode != 0 or PINNED_VERSION not in version_text:
        raise SystemExit(
            f"sidecar version check failed (want {PINNED_VERSION}): {version_text}"
        )

    env = os.environ.copy()
    env["CROSSBOW_CORE_BIN"] = str(binary.resolve())
    env["CROSSBOW_ROOT_CORE_BIN"] = str(binary.resolve())

    desktop_base = [
        "cargo",
        "test",
        "--locked",
        "--lib",
        "--manifest-path",
        "apps/desktop/src-tauri/Cargo.toml",
        "--",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    for name in DESKTOP_FILTERS:
        cargo_test([*desktop_base, name], env, f"desktop --ignored {name}")

    if target.endswith("windows-msvc"):
        cargo_test(
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "crossbow-service",
                "--bin",
                "crossbow-service",
                SERVICE_FILTER,
                "--",
                "--ignored",
                "--nocapture",
            ],
            env,
            f"service --ignored {SERVICE_FILTER}",
        )


if __name__ == "__main__":
    main()
