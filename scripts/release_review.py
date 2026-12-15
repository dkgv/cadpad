#!/usr/bin/env python3
"""M08 release-review check.

Attaches signed artifact evidence, benchmark results, known exclusions and
named owners to a release review and independently rechecks the existing
release hold. Blocks on missing evidence, a failed offline signed U12 run, an
untested rollback, or any data-loss / silent-reference-change / stale-export
flags.

Usage:
  python3 scripts/release_review.py --check release-review.json
  python3 scripts/release_review.py --check release-review.json --verify-files
  python3 scripts/release_review.py --write-template release-review.json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHA256 = re.compile(r"^[0-9a-f]{64}$")
REQUIRED_GATES = [
    "no_data_loss",
    "no_silent_reference_change",
    "no_stale_export",
    "release_hold_rechecked",
]


def template() -> dict:
    return {
        "schema": "cadpad-release-review/1",
        "version": "",
        "tag": "",
        "revision": "",
        "platform": "",
        "owner": "",
        "artifacts": [
            {
                "path": "Cadpad-<version>-macos-arm64.dmg",
                "sha256": "",
                "signed": True,
                "notarized": False,
                "owner": "",
            }
        ],
        "signed_offline_run": {
            "name": "U12 offline signed run",
            "status": "",
            "signed": False,
            "offline": True,
            "controls_only": True,
            "revision": "",
            "owner": "",
            "evidence": "",
        },
        "rollback_test": {
            "status": "",
            "generation_disabled_readable": False,
            "source_readable": False,
            "last_valid_preserved": False,
            "owner": "",
            "evidence": "",
        },
        "benchmarks": {
            "record": "scripts/benchmarks/native-baseline.json",
            "sha256": "",
            "budgets_met": {},
            "owner": "",
        },
        "known_exclusions": [],
        "owners": {},
        "gates": {
            "no_data_loss": False,
            "no_silent_reference_change": False,
            "no_stale_export": False,
            "release_hold_rechecked": False,
        },
    }


def check(review: dict) -> list[str]:
    problems: list[str] = []
    if review.get("schema") != "cadpad-release-review/1":
        problems.append("unsupported schema")
    for key in ("version", "tag", "revision", "platform", "owner"):
        if not isinstance(review.get(key), str) or not review.get(key, "").strip():
            problems.append(f"missing {key}")
    artifacts = review.get("artifacts")
    if not isinstance(artifacts, list) or not artifacts:
        problems.append("artifacts must list at least one signed artifact")
    else:
        for index, artifact in enumerate(artifacts):
            digest = artifact.get("sha256", "")
            if not isinstance(digest, str) or not SHA256.match(digest):
                problems.append(f"artifacts[{index}].sha256 must be a 64-hex checksum")
            if not artifact.get("signed"):
                problems.append(f"artifacts[{index}] is not signed")
            if not artifact.get("owner"):
                problems.append(f"artifacts[{index}] has no named owner")
    offline = review.get("signed_offline_run", {})
    if offline.get("status") != "passed":
        problems.append("signed_offline_run.status must be passed")
    for key in ("signed", "offline", "controls_only"):
        if offline.get(key) is not True:
            problems.append(f"signed_offline_run.{key} must be true")
    for key in ("revision", "owner", "evidence"):
        if not offline.get(key):
            problems.append(f"signed_offline_run.{key} is required")
    rollback = review.get("rollback_test", {})
    if rollback.get("status") != "passed":
        problems.append("rollback_test.status must be passed")
    for key in ("generation_disabled_readable", "source_readable", "last_valid_preserved"):
        if rollback.get(key) is not True:
            problems.append(f"rollback_test.{key} must be true")
    for key in ("owner", "evidence"):
        if not rollback.get(key):
            problems.append(f"rollback_test.{key} is required")
    benchmarks = review.get("benchmarks", {})
    if not benchmarks.get("record") or not benchmarks.get("owner"):
        problems.append("benchmarks.record and benchmarks.owner are required")
    digest = benchmarks.get("sha256", "")
    if not isinstance(digest, str) or not SHA256.match(digest):
        problems.append("benchmarks.sha256 must be a 64-hex checksum")
    budgets = benchmarks.get("budgets_met", {})
    if not isinstance(budgets, dict) or not budgets:
        problems.append("benchmarks.budgets_met must record budget outcomes")
    elif any(value is not True for value in budgets.values()):
        problems.append("benchmarks.budgets_met has an unmet budget")
    exclusions = review.get("known_exclusions")
    if not isinstance(exclusions, list) or not exclusions:
        problems.append("known_exclusions must list known exclusions")
    owners = review.get("owners")
    if not isinstance(owners, dict) or not owners:
        problems.append("owners must name an owner for each area")
    gates = review.get("gates", {})
    for gate in REQUIRED_GATES:
        if gates.get(gate) is not True:
            problems.append(f"release gate {gate} must be true")
    return problems


def verify_record_digest(review: dict, root: Path = ROOT) -> list[str]:
    """Honest-checksum check: recompute the digest of the cited benchmark record."""
    benchmarks = review.get("benchmarks", {})
    record = benchmarks.get("record")
    digest = benchmarks.get("sha256", "")
    if not isinstance(record, str) or not record:
        return ["benchmarks.record is required to verify the record digest"]
    path = Path(record)
    if not path.is_absolute():
        path = root / path
    if not path.is_file():
        return [f"benchmark record not found: {record}"]
    actual = hashlib.sha256(path.read_bytes()).hexdigest()
    if actual != digest:
        return [
            f"benchmarks.sha256 does not match {record}: recorded {digest}, actual {actual}"
        ]
    return []


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", type=Path)
    parser.add_argument("--write-template", type=Path)
    parser.add_argument(
        "--verify-files",
        action="store_true",
        help="recompute the digest of benchmarks.record instead of trusting the recorded value",
    )
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root for relative record paths")
    args = parser.parse_args()
    if args.write_template:
        args.write_template.write_text(json.dumps(template(), indent=2, sort_keys=True) + "\n")
        print(f"wrote {args.write_template}")
        return 0
    if not args.check:
        parser.print_help()
        return 2
    review = json.loads(args.check.read_text())
    problems = check(review)
    if args.verify_files:
        problems.extend(verify_record_digest(review, args.root))
    if problems:
        print("Release review blocked:", file=sys.stderr)
        for problem in problems:
            print(f"- {problem}", file=sys.stderr)
        return 1
    print(json.dumps({"schema": review["schema"], "version": review["version"], "status": "ready-for-review"}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
