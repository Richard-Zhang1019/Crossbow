#!/usr/bin/env python3
"""Gate CI security audits on unignored High/Critical advisories (#992).

Supports:
  * validate-allowlist  -- validate `.github/security-audit-ignore.json` schema & expiry
  * cargo               -- evaluate `cargo audit --json` (blocks CVSS >= 7.0 or unrated)
  * pnpm                -- evaluate `pnpm audit --prod --json` (blocks high/critical)
  * go                  -- evaluate `govulncheck -json` (blocks reachable findings)

Temporary exceptions belong in `.github/security-audit-ignore.json` with a reason and
ISO expiration date (`YYYY-MM-DD`). Expired entries fail CI immediately.
"""
from __future__ import annotations

import argparse
from datetime import date
import json
import math
from pathlib import Path
import re
import sys

VALID_ECOSYSTEMS = {"cargo", "pnpm", "go"}
HIGH_CVSS_THRESHOLD = 7.0

_AV = {"N": 0.85, "A": 0.62, "L": 0.55, "P": 0.2}
_AC = {"L": 0.77, "H": 0.44}
_PR_U = {"N": 0.85, "L": 0.62, "H": 0.27}
_PR_C = {"N": 0.85, "L": 0.68, "H": 0.5}
_UI = {"N": 0.85, "R": 0.62}
_CIA = {"N": 0.0, "L": 0.22, "H": 0.56}
_CVSS3_RE = re.compile(r"^CVSS:(3\.[01])/(.+)$")


def _roundup(value: float) -> float:
    int_input = int(round(value * 100000))
    if int_input % 10000 == 0:
        return int_input / 100000.0
    return (math.floor(int_input / 10000) + 1) / 10.0


def cvss3_base_score(vector: str | None) -> float | None:
    """Compute FIRST CVSS v3.0 / v3.1 base score rounded up to 1 decimal place."""
    if not vector or not isinstance(vector, str):
        return None
    match = _CVSS3_RE.match(vector.strip())
    if not match:
        return None
    metrics: dict[str, str] = {}
    for part in match.group(2).split("/"):
        if ":" not in part:
            return None
        key, val = part.split(":", 1)
        if key in metrics:
            return None
        metrics[key] = val
    required = ("AV", "AC", "PR", "UI", "S", "C", "I", "A")
    if any(k not in metrics for k in required):
        return None
    try:
        scope = metrics["S"]
        if scope not in ("U", "C"):
            return None
        pr_map = _PR_C if scope == "C" else _PR_U
        iss = 1.0 - (
            (1.0 - _CIA[metrics["C"]])
            * (1.0 - _CIA[metrics["I"]])
            * (1.0 - _CIA[metrics["A"]])
        )
        if scope == "U":
            impact = 6.42 * iss
        elif match.group(1) == "3.1":
            impact = 7.52 * (iss - 0.029) - 3.25 * ((iss * 0.9731 - 0.02) ** 13)
        else:
            impact = 7.52 * (iss - 0.029) - 3.25 * ((iss - 0.02) ** 15)
        if impact <= 0:
            return 0.0
        exploitability = (
            8.22
            * _AV[metrics["AV"]]
            * _AC[metrics["AC"]]
            * pr_map[metrics["PR"]]
            * _UI[metrics["UI"]]
        )
        raw = impact + exploitability if scope == "U" else 1.08 * (impact + exploitability)
        return _roundup(min(raw, 10.0))
    except KeyError:
        return None


def load_allowlist(path: str | Path, today: date | None = None) -> dict[str, dict[str, dict]]:
    """Validate and load `.github/security-audit-ignore.json`."""
    current = today or date.today()
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("entries"), list):
        raise ValueError("Allowlist must be a JSON object with an 'entries' array")
    by_eco: dict[str, dict[str, dict]] = {eco: {} for eco in VALID_ECOSYSTEMS}
    errors: list[str] = []
    for idx, entry in enumerate(data["entries"]):
        if not isinstance(entry, dict):
            errors.append(f"entries[{idx}] must be an object")
            continue
        adv_id = entry.get("id")
        eco = entry.get("ecosystem")
        reason = entry.get("reason")
        expires_raw = entry.get("expires")
        if not isinstance(adv_id, str) or not adv_id.strip():
            errors.append(f"entries[{idx}].id must be a non-empty string")
            continue
        if not isinstance(eco, str) or eco not in VALID_ECOSYSTEMS:
            errors.append(f"entries[{idx}].ecosystem must be one of {sorted(VALID_ECOSYSTEMS)}")
            continue
        if not isinstance(reason, str) or not reason.strip():
            errors.append(f"entries[{idx}].reason must be a non-empty string")
            continue
        if not isinstance(expires_raw, str) or not re.fullmatch(r"\d{4}-\d{2}-\d{2}", expires_raw):
            errors.append(f"entries[{idx}].expires must be YYYY-MM-DD")
            continue
        try:
            expires = date.fromisoformat(expires_raw)
        except ValueError:
            errors.append(f"entries[{idx}].expires is not a valid calendar date: {expires_raw}")
            continue
        if expires < current:
            errors.append(
                f"entries[{idx}] ({eco}:{adv_id}) expired on {expires_raw} (today {current.isoformat()})"
            )
            continue
        if adv_id.strip() in by_eco[eco]:
            errors.append(f"entries[{idx}] has a duplicate advisory ID for {eco}")
            continue
        by_eco[eco][adv_id.strip()] = entry
    if errors:
        raise ValueError("Invalid security audit allowlist:\n  - " + "\n  - ".join(errors))
    return by_eco


def _read_text(input_arg: str) -> str:
    if input_arg == "-":
        return sys.stdin.read()
    return Path(input_arg).read_text(encoding="utf-8")


def _append_summary(summary_path: str | None, lines: list[str]) -> None:
    if not summary_path or not lines:
        return
    with Path(summary_path).open("a", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")


def eval_cargo(data: dict, allow: dict[str, dict]) -> tuple[list[str], list[str], list[str]]:
    if not isinstance(data, dict) or not isinstance(data.get("vulnerabilities"), dict):
        raise ValueError("Invalid cargo audit JSON: missing 'vulnerabilities'")
    vulns = data["vulnerabilities"].get("list")
    if not isinstance(vulns, list):
        raise ValueError("Invalid cargo audit JSON: 'vulnerabilities.list' must be a list")
    blocking, ignored, non_blocking = [], [], []
    for item in vulns:
        if not isinstance(item, dict):
            raise ValueError("Invalid cargo audit advisory entry")
        adv = item.get("advisory", {})
        pkg = item.get("package", {})
        if not isinstance(adv, dict) or not isinstance(pkg, dict):
            raise ValueError("Invalid cargo audit advisory or package")
        adv_id = adv.get("id")
        if not isinstance(adv_id, str) or not adv_id:
            raise ValueError("Invalid cargo audit advisory ID")
        score = cvss3_base_score(adv.get("cvss"))
        label = f"{adv_id} {pkg.get('name', '?')} {pkg.get('version', '?')} (CVSS {score if score is not None else 'unrated'})"
        if score is not None and score < HIGH_CVSS_THRESHOLD:
            non_blocking.append(label)
        elif adv_id in allow:
            ignored.append(f"{label} [allowlisted until {allow[adv_id]['expires']}]")
        else:
            blocking.append(label)
    return blocking, ignored, non_blocking


def eval_pnpm(data: dict, allow: dict[str, dict]) -> tuple[list[str], list[str], list[str]]:
    if not isinstance(data, dict) or not isinstance(data.get("advisories"), dict):
        raise ValueError("Invalid pnpm audit JSON: missing 'advisories' object")
    blocking, ignored, non_blocking = [], [], []
    for key, adv in data["advisories"].items():
        if not isinstance(adv, dict):
            raise ValueError("Invalid pnpm audit advisory entry")
        severity = str(adv.get("severity", "")).lower()
        if severity not in ("info", "low", "moderate", "high", "critical"):
            raise ValueError("Invalid pnpm audit severity")
        cves = adv.get("cves") or []
        if not isinstance(cves, list):
            raise ValueError("Invalid pnpm audit CVE list")
        candidates = [
            str(x)
            for x in (adv.get("github_advisory_id"), *cves, adv.get("id"), key)
            if x
        ]
        matched = next((c for c in candidates if c in allow), None)
        label = f"{candidates[0] if candidates else key} {adv.get('module_name', '?')} ({severity})"
        if severity not in ("high", "critical"):
            non_blocking.append(label)
        elif matched:
            ignored.append(f"{label} [allowlisted until {allow[matched]['expires']}]")
        else:
            blocking.append(label)
    return blocking, ignored, non_blocking


def eval_go(raw: str, allow: dict[str, dict]) -> tuple[list[str], list[str], list[str]]:
    decoder = json.JSONDecoder()
    pos = 0
    length = len(raw)
    found_ids: set[str] = set()
    osv_meta: dict[str, dict] = {}
    seen_config = False
    while pos < length:
        while pos < length and raw[pos].isspace():
            pos += 1
        if pos >= length:
            break
        obj, next_pos = decoder.raw_decode(raw, pos)
        pos = next_pos
        if not isinstance(obj, dict):
            raise ValueError("Invalid govulncheck JSON message")
        if not seen_config:
            config = obj.get("config")
            if (
                not isinstance(config, dict)
                or not config.get("protocol_version")
                or config.get("scan_level") != "symbol"
                or config.get("scan_mode") != "source"
            ):
                raise ValueError("Expected a govulncheck source/symbol scan")
            seen_config = True
        if isinstance(obj.get("osv"), dict) and obj["osv"].get("id"):
            osv_meta[str(obj["osv"]["id"])] = obj["osv"]
        if "finding" in obj:
            finding = obj["finding"]
            trace = finding.get("trace") if isinstance(finding, dict) else None
            if (
                not isinstance(trace, list) or not trace
                or not isinstance(trace[0], dict) or not finding.get("osv")
            ):
                raise ValueError("Invalid govulncheck finding")
            # Module/package findings also have a nonempty trace, but no vulnerable symbol.
            if trace[0].get("function"):
                found_ids.add(str(finding["osv"]))
    if not seen_config:
        raise ValueError("Empty govulncheck report")
    blocking, ignored, non_blocking = [], [], []
    for vuln_id in sorted(found_ids):
        summary = osv_meta.get(vuln_id, {}).get("summary", "")
        label = f"{vuln_id} {summary}".strip()
        if vuln_id in allow:
            ignored.append(f"{label} [allowlisted until {allow[vuln_id]['expires']}]")
        else:
            blocking.append(label)
    return blocking, ignored, non_blocking


def _report(
    eco: str,
    blocking: list[str],
    ignored: list[str],
    non_blocking: list[str],
    summary_path: str | None,
) -> int:
    lines = [f"### {eco} audit"]
    if blocking:
        print(f"::error::{eco} audit found {len(blocking)} blocking vulnerabilities:")
        lines.append(f"- Blocking ({len(blocking)}):")
        for item in blocking:
            item = " ".join(item.splitlines())
            print(f"  BLOCKING: {item}")
            lines.append(f"  - `{item}`")
    if ignored:
        print(f"{eco} audit allowlisted ({len(ignored)}):")
        lines.append(f"- Allowlisted ({len(ignored)}):")
        for item in ignored:
            item = " ".join(item.splitlines())
            print(f"  IGNORED: {item}")
            lines.append(f"  - `{item}`")
    if non_blocking:
        print(f"{eco} audit non-blocking (< High) ({len(non_blocking)}):")
        lines.append(f"- Non-blocking < High ({len(non_blocking)}):")
        for item in non_blocking:
            item = " ".join(item.splitlines())
            print(f"  INFO: {item}")
            lines.append(f"  - `{item}`")
    if not blocking and not ignored and not non_blocking:
        print(f"{eco} audit: clean")
        lines.append("- Clean")
    _append_summary(summary_path, lines)
    return 1 if blocking else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_val = sub.add_parser("validate-allowlist")
    p_val.add_argument("--allowlist", required=True)

    for eco in ("cargo", "pnpm", "go"):
        p_eco = sub.add_parser(eco)
        p_eco.add_argument("--input", required=True, help="JSON report file or '-' for stdin")
        p_eco.add_argument("--allowlist", required=True)
        p_eco.add_argument("--summary", default=None)
        if eco in ("cargo", "pnpm"):
            p_eco.add_argument("--scanner-status", type=int, default=0)

    args = parser.parse_args(argv)
    try:
        allowlists = load_allowlist(args.allowlist)
        if args.cmd == "validate-allowlist":
            total = sum(len(v) for v in allowlists.values())
            print(f"Allowlist valid ({total} active exception(s))")
            return 0
        if getattr(args, "scanner_status", 0) not in (0, 1):
            raise ValueError(f"{args.cmd} audit failed (exit {args.scanner_status}); see scanner output")
        raw = _read_text(args.input)
        if not raw.strip():
            raise ValueError(f"Empty {args.cmd} audit report")
        if args.cmd == "cargo":
            blocking, ignored, non_blocking = eval_cargo(json.loads(raw), allowlists["cargo"])
        elif args.cmd == "pnpm":
            blocking, ignored, non_blocking = eval_pnpm(json.loads(raw), allowlists["pnpm"])
        else:
            blocking, ignored, non_blocking = eval_go(raw, allowlists["go"])
        if getattr(args, "scanner_status", 0) == 1 and not (blocking or ignored or non_blocking):
            raise ValueError(f"{args.cmd} audit exited 1 without a valid finding; see scanner output")
        return _report(args.cmd, blocking, ignored, non_blocking, args.summary)
    except (ValueError, OSError) as error:
        message = " ".join(str(error).splitlines())
        print(f"::error::{message}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
