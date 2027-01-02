import datetime as dt
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "check_security_advisories.py"
SPEC = importlib.util.spec_from_file_location("check_security_advisories", SCRIPT)
MOD = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
sys.modules[SPEC.name] = MOD
SPEC.loader.exec_module(MOD)


class SecurityAdvisoriesTest(unittest.TestCase):
    def test_cvss3_base_score_vectors(self):
        self.assertEqual(
            MOD.cvss3_base_score("CVSS:3.1/AV:L/AC:L/PR:L/UI:N/S:U/C:N/I:N/A:H"),
            5.5,
        )
        self.assertEqual(
            MOD.cvss3_base_score("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:H"),
            7.5,
        )
        self.assertEqual(
            MOD.cvss3_base_score("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"),
            9.8,
        )
        self.assertEqual(
            MOD.cvss3_base_score("CVSS:3.0/AV:N/AC:L/PR:L/UI:N/S:C/C:H/I:H/A:H"),
            9.9,
        )
        scope_changed = "/AV:N/AC:L/PR:N/UI:R/S:C/C:H/I:H/A:H"
        self.assertEqual(MOD.cvss3_base_score("CVSS:3.0" + scope_changed), 9.6)
        self.assertEqual(MOD.cvss3_base_score("CVSS:3.1" + scope_changed), 9.7)
        self.assertIsNone(MOD.cvss3_base_score(None))
        self.assertIsNone(MOD.cvss3_base_score("invalid"))

    def test_allowlist_validation_and_expiry(self):
        today = dt.date(2027, 1, 2)
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "allow.json"
            p.write_text(
                json.dumps(
                    {
                        "entries": [
                            {
                                "id": "RUSTSEC-2027-0001",
                                "ecosystem": "cargo",
                                "reason": "Upstream fix pending",
                                "expires": "2027-02-01",
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            loaded = MOD.load_allowlist(p, today=today)
            self.assertIn("RUSTSEC-2027-0001", loaded["cargo"])
            entry = loaded["cargo"]["RUSTSEC-2027-0001"]
            p.write_text(json.dumps({"entries": [entry, entry]}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate"):
                MOD.load_allowlist(p, today=today)

            p.write_text(
                json.dumps(
                    {
                        "entries": [
                            {
                                "id": "RUSTSEC-2026-0001",
                                "ecosystem": "cargo",
                                "reason": "Stale exception",
                                "expires": "2026-12-31",
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "expired"):
                MOD.load_allowlist(p, today=today)

            p.write_text(json.dumps({"entries": [{"id": "X", "ecosystem": "pip"}]}), encoding="utf-8")
            with self.assertRaises(ValueError):
                MOD.load_allowlist(p, today=today)

    def test_cargo_gate_blocks_high_critical_and_unrated(self):
        report = {
            "vulnerabilities": {
                "list": [
                    {
                        "advisory": {
                            "id": "RUSTSEC-MED",
                            "cvss": "CVSS:3.1/AV:L/AC:L/PR:L/UI:N/S:U/C:N/I:N/A:H",
                        },
                        "package": {"name": "zbus", "version": "5.19.0"},
                    },
                    {
                        "advisory": {
                            "id": "RUSTSEC-HIGH",
                            "cvss": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:H",
                        },
                        "package": {"name": "foo", "version": "1.0.0"},
                    },
                    {
                        "advisory": {"id": "RUSTSEC-UNRATED", "cvss": None},
                        "package": {"name": "bar", "version": "2.0.0"},
                    },
                ]
            }
        }
        blocking, ignored, non_blocking = MOD.eval_cargo(report, {})
        self.assertEqual(len(blocking), 2)
        self.assertEqual(len(ignored), 0)
        self.assertEqual(len(non_blocking), 1)

        blocking, ignored, non_blocking = MOD.eval_cargo(
            report,
            {
                "RUSTSEC-HIGH": {"expires": "2027-02-01"},
                "RUSTSEC-UNRATED": {"expires": "2027-02-01"},
            },
        )
        self.assertEqual(len(blocking), 0)
        self.assertEqual(len(ignored), 2)
        self.assertEqual(len(non_blocking), 1)

    def test_pnpm_gate_blocks_high_critical_only(self):
        report = {
            "advisories": {
                "100": {
                    "id": 100,
                    "github_advisory_id": "GHSA-low",
                    "severity": "low",
                    "module_name": "a",
                },
                "200": {
                    "id": 200,
                    "github_advisory_id": "GHSA-high",
                    "cves": ["CVE-2027-1234"],
                    "severity": "high",
                    "module_name": "b",
                },
                "300": {
                    "id": 300,
                    "github_advisory_id": "GHSA-crit",
                    "severity": "critical",
                    "module_name": "c",
                },
            }
        }
        blocking, ignored, non_blocking = MOD.eval_pnpm(report, {})
        self.assertEqual(len(blocking), 2)
        self.assertEqual(len(non_blocking), 1)

        blocking, ignored, _ = MOD.eval_pnpm(
            report,
            {
                "CVE-2027-1234": {"expires": "2027-02-01"},
                "GHSA-crit": {"expires": "2027-02-01"},
            },
        )
        self.assertEqual(len(blocking), 0)
        self.assertEqual(len(ignored), 2)

    def test_go_gate_blocks_reachable_findings_only(self):
        config = json.dumps({
            "config": {"protocol_version": "v1.0.0", "scan_level": "symbol", "scan_mode": "source"}
        })
        unreachable = json.dumps(
            {"finding": {"osv": "GO-2027-0002", "trace": [{"module": "example.test", "package": "example.test/p"}]}}
        )
        raw = "\n".join(
            [
                config,
                json.dumps({"osv": {"id": "GO-2027-0001", "summary": "Sample issue"}}),
                json.dumps({"finding": {"osv": "GO-2027-0001", "trace": [{"function": "F"}]}}),
                unreachable,
            ]
        )
        blocking, ignored, _ = MOD.eval_go(raw, {})
        self.assertEqual(len(blocking), 1)
        self.assertIn("GO-2027-0001", blocking[0])

        blocking, ignored, _ = MOD.eval_go(raw, {"GO-2027-0001": {"expires": "2027-02-01"}})
        self.assertEqual(len(blocking), 0)
        self.assertEqual(len(ignored), 1)

        blocking, ignored, _ = MOD.eval_go(config + "\n" + unreachable, {})
        self.assertEqual(blocking, [])
        self.assertEqual(ignored, [])
        with self.assertRaisesRegex(ValueError, "source/symbol scan"):
            MOD.eval_go(unreachable, {})

    def test_scanner_errors_and_incomplete_reports_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            allowlist = Path(tmp) / "allow.json"
            allowlist.write_text('{"entries":[]}', encoding="utf-8")
            report = Path(tmp) / "report.json"
            cases = (
                ("cargo", 2, {"vulnerabilities": {"list": []}}, 1),
                ("cargo", 1, {"vulnerabilities": {"list": []}}, 1),
                ("pnpm", 1, {"metadata": {}}, 1),
                ("pnpm", 0, {"advisories": {"1": None}}, 1),
                ("pnpm", 0, {"advisories": {"1": {"severity": "unknown"}}}, 1),
                ("pnpm", 1, {"advisories": {"1": {"severity": "high"}}}, 1),
                ("pnpm", 1, {"advisories": {"1": {"severity": "low"}}}, 0),
                ("pnpm", 0, {"advisories": {}}, 0),
            )
            for ecosystem, status, data, expected in cases:
                with self.subTest(ecosystem=ecosystem, status=status, data=data):
                    report.write_text(json.dumps(data), encoding="utf-8")
                    with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                        result = MOD.main([
                            ecosystem, "--allowlist", str(allowlist), "--input", str(report),
                            "--scanner-status", str(status),
                        ])
                    self.assertEqual(result, expected)


if __name__ == "__main__":
    unittest.main()
