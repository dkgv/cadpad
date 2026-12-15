#!/usr/bin/env python3
"""M03 native performance harness.

Runs `cargo run --release -p cadpad-core --example native_benchmark`, records
cold/warm p50 and p95 timings and checks the published scope budgets. The
measurement record carries platform, revision, command and methodology so two
runs can be compared with `--compare baseline.json`.

The example measures the worker and the harness process, not the signed app:
it keeps `platform.app_checksum: null` for a worker-only run. Never record such
a run as a signed-app number (M03/M08).

Usage:
  python3 scripts/benchmark_native.py --out /tmp/native-run.json
  python3 scripts/benchmark_native.py --compare scripts/benchmarks/native-baseline.json
"""
from __future__ import annotations

import argparse
import datetime
import json
import platform
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_COMMAND = [
    "cargo",
    "run",
    "--quiet",
    "--release",
    "-p",
    "cadpad-core",
    "--example",
    "native_benchmark",
]
STAGES = [
    "cold_open_build",
    "repeat_open_build",
    "parameter_edit_rebuild",
    "undo_rebuild",
    "native_thumbnail",
    "step_and_stl_export",
]
METHODOLOGY = (
    "Five iterations of the deterministic native plate through the real OCCT "
    "worker: cold open+build, repeat open+build in a warm worker, parameter "
    "edit+rebuild, undo rebuild, native thumbnail and STEP+STL export. p50/p95 "
    "are nearest-rank percentiles in milliseconds. Budgets are A07 scope "
    "budgets (cold p95 < 8000 ms, other stages < 2000 ms, export < 5000 ms, "
    "volume relative error < 1e-6). Display deflection is not measured here; "
    "see the native bench document for cache growth, RSS and idle CPU."
)


def git_revision() -> str:
    result = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    return result.stdout.strip() if result.returncode == 0 else "unknown"


def parse_report(stdout: str) -> dict:
    start = stdout.find("{")
    if start < 0:
        raise SystemExit("native_benchmark printed no JSON report")
    return json.loads(stdout[start:])


def measure(command: list[str]) -> dict:
    result = subprocess.run(
        command,
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise SystemExit(result.stderr[-8192:] or "native benchmark failed")
    report = parse_report(result.stdout)
    # Keep the example's own platform keys (`os`, `arch` and an honest
    # `app_checksum`, which is null for a worker-only, unsigned run) and add the
    # machine details of the wrapper process.
    report_platform = dict(report.get("platform") or {})
    report_platform.update(
        {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        }
    )
    report.update(
        {
            "schema": "cadpad-native-bench/1",
            "category": "measurement",
            "recorded_at_utc": datetime.datetime.now(datetime.UTC).strftime(
                "%Y-%m-%dT%H:%M:%SZ"
            ),
            "revision": git_revision(),
            "platform": report_platform,
            "command": " ".join(command),
            "methodology": METHODOLOGY,
        }
    )
    return report


def compare(baseline: dict, current: dict, regression_ratio: float = 1.5) -> list[str]:
    problems: list[str] = []
    budgets = current.get("budgets_met", {})
    for name, met in budgets.items():
        if not met:
            problems.append(f"budget not met: {name}")
    for stage in STAGES:
        before = baseline.get(stage, {}).get("p95_ms")
        after = current.get(stage, {}).get("p95_ms")
        if before and after and after > before * regression_ratio:
            problems.append(
                f"{stage} p95 regressed {after:.2f} ms > {before:.2f} ms * {regression_ratio}"
            )
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--compare", type=Path)
    parser.add_argument("--regression-ratio", type=float, default=1.5)
    parser.add_argument("--command", nargs=argparse.REMAINDER, default=DEFAULT_COMMAND)
    args = parser.parse_args()
    current = measure(args.command or DEFAULT_COMMAND)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(current, indent=2, sort_keys=True) + "\n")
    problems: list[str] = []
    if args.compare:
        baseline = json.loads(args.compare.read_text())
        problems = compare(baseline, current, args.regression_ratio)
    print(json.dumps(current, indent=2, sort_keys=True))
    if problems:
        print("Performance check failed:", file=sys.stderr)
        for problem in problems:
            print(f"- {problem}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
