#!/usr/bin/env python3
"""Aggregate procedural-eval JSONL results by arm, budget and case.

Requires the `cadproc/1` record schema documented in README.md. Reports median
and range across repeats, never a single run, plus first-pass accuracy, final
geometry, edit preservation, tokens, latency and repair count.
"""
from __future__ import annotations

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path

REQUIRED = {
    "schema",
    "run_id",
    "backend",
    "case_id",
    "arm",
    "budget",
    "repeat",
    "first_pass",
    "final_geometry",
    "edit_preservation",
    "tokens",
    "latency_ms",
    "repair_count",
    "outcome",
}


def range_text(values: list[float]) -> dict:
    if not values:
        return {"median": None, "min": None, "max": None, "n": 0}
    return {
        "median": round(statistics.median(values), 3),
        "min": round(min(values), 3),
        "max": round(max(values), 3),
        "n": len(values),
    }


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    path = Path(sys.argv[1])
    groups: dict[tuple[str, str], list[dict]] = defaultdict(list)
    records = 0
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        missing = REQUIRED - set(row)
        if missing:
            raise SystemExit(f"{row.get('run_id', '?')}: missing {sorted(missing)}")
        if row["schema"] != "cadproc/1":
            raise SystemExit(f"unsupported schema {row['schema']}")
        groups[(row["arm"], row["budget"])].append(row)
        records += 1
    report = {"schema": "cadproc-score/1", "records": records, "groups": []}
    for (arm, budget), rows in sorted(groups.items()):
        evaluated = [row for row in rows if row["outcome"] != "not_applicable"]
        report["groups"].append(
            {
                "arm": arm,
                "budget": budget,
                "runs": len(rows),
                "first_pass_accuracy": round(
                    sum(1 for row in evaluated if row["first_pass"]["success"])
                    / max(1, len(evaluated)),
                    4,
                ),
                "final_geometry_pass": round(
                    sum(1 for row in evaluated if row["final_geometry"]["ok"])
                    / max(1, len(evaluated)),
                    4,
                ),
                "edit_preservation_pass": round(
                    sum(1 for row in evaluated if row["edit_preservation"]["ok"])
                    / max(1, len(evaluated)),
                    4,
                ),
                "tokens_total": range_text([row["tokens"]["total"] for row in rows]),
                "latency_ms": range_text([row["latency_ms"] for row in rows]),
                "repair_count": range_text([row["repair_count"] for row in rows]),
                "budget_exhausted": sum(
                    1 for row in rows if row["outcome"] == "budget_exhausted"
                ),
                "manual_review_required": sum(
                    1 for row in rows if row["manual_review_required"]
                ),
            }
        )
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
