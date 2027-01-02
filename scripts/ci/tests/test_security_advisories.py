import datetime as dt
import importlib.util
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
            MOD.cvss3_base_score("CVSS:3.1/AV:N/AC:L/PR:L/UI:N/S:C/C:H/I:H/A:H"),
            9.9,
        )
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
        raw = "\n".join(
            [
                json.dumps({"osv": {"id": "GO-2027-0001", "summary": "Sample issue"}}),
                json.dumps({"finding": {"osv": "GO-2027-0001", "trace": []}}),
                json.dumps({"finding": {"osv": "GO-2027-0001", "trace": [{"function": "F"}]}}),
            ]
        )
        blocking, ignored, _ = MOD.eval_go(raw, {})
        self.assertEqual(len(blocking), 1)
        self.assertIn("GO-2027-0001", blocking[0])

        blocking, ignored, _ = MOD.eval_go(raw, {"GO-2027-0001": {"expires": "2027-02-01"}})
        self.assertEqual(len(blocking), 0)
        self.assertEqual(len(ignored), 1)

        empty_raw = json.dumps({"osv": {"id": "GO-2027-0002", "summary": "Unreachable"}})
        blocking, ignored, _ = MOD.eval_go(empty_raw, {})
        self.assertEqual(blocking, [])


if __name__ == "__main__":
    unittest.main()
