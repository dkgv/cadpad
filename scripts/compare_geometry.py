#!/usr/bin/env python3
"""Compare two outputs of crates/core/examples/platform_geometry.rs.

Names, IDs and structure must be equal. Numbers may differ by 1e-9
of the largest number beside them, or absolutely. Hashes that differ are counted, because they depend on last digits.
"""
import json
import re
import sys

HASH = re.compile(r"[0-9a-f]{64}(\.bin)?")
TOLERANCE = 1e-9


def size(value):
    """The largest number in nested lists."""
    if isinstance(value, list):
        return max(map(size, value), default=0)
    return abs(value) if isinstance(value, (int, float)) else 0


def walk(a, b, path, report, scale=1.0):
    if isinstance(a, dict) and isinstance(b, dict) and a.keys() == b.keys():
        for key in a:
            walk(a[key], b[key], f"{path}.{key}", report)
    elif isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        for index, pair in enumerate(zip(a, b)):
            walk(*pair, f"{path}[{index}]", report, max(scale, size(a)))
    elif isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        if a != b:
            error = abs(a - b) / max(scale, abs(a), abs(b))
            report["numbers"].append((error, path))
    elif isinstance(a, str) and isinstance(b, str) and HASH.fullmatch(a) and HASH.fullmatch(b):
        if a != b:
            report["hashes"].append(path)
    elif a != b:
        report["structure"].append((path, str(a)[:80], str(b)[:80]))


def load(name):
    with open(name, encoding="utf-8") as file:
        return {row["model"]: row for row in map(json.loads, filter(str.strip, file))}


left, right = load(sys.argv[1]), load(sys.argv[2])
failed = left.keys() != right.keys()
exact = 0
for model in sorted(left.keys() & right.keys()):
    report = {"numbers": [], "hashes": [], "structure": []}
    walk(left[model], right[model], "", report)
    if not any(report.values()):
        exact += 1
        continue
    worst = max(report["numbers"], default=(0, ""))
    bad = bool(report["structure"]) or worst[0] > TOLERANCE
    failed |= bad
    kinds = sorted({re.sub(r"\[\d+\]", "[]", path) for path in report["hashes"]})
    print(f"{'DIFFERENT' if bad else 'last digits'} {model}: {len(report['numbers'])} numbers, "
          f"worst {worst[0]:.1e} at {worst[1]}; hashes {kinds}; structure {report['structure'][:3]}")
print(f"{exact} of {len(left)} models identical to the last digit; "
      f"{sum(row['ok'] for row in left.values())} of them build")
sys.exit(failed)
