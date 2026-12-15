#!/usr/bin/env python3
"""M07 log-hygiene check for agent, MCP and desktop activity/error records.

Project source text, geometry vertex literals and stack traces must never be
shown in user-facing chat activity or error text. The Rust activity layer
sanitizes messages; this validator is the release/CI assertion.

Usage:
  python3 scripts/log_hygiene.py <records.jsonl>
  python3 scripts/log_hygiene.py --scan-text "<message>"

Each JSONL record may contain any nested strings; only user-facing fields
(`text`, `message`, `error`, `activity`, `label`, `detail`, `diagnostics`) are
checked. Exit code 1 lists every violation.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

STACK_MARKERS = (
    "traceback (most recent call last):",
    'file "',
    "panicked at",
    "thread '",
    "error[e",
    "at async ",
    "at object.",
)

NUMBER_PATTERN = re.compile(r"-?\d+(?:\.\d+)?")


def violations(text: str) -> list[str]:
    problems: list[str] = []
    lowered = text.lower()
    for marker in STACK_MARKERS:
        if marker in lowered:
            problems.append(f"stack trace marker: {marker!r}")
            break
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith(("def ", "class ", "function ", "const ", "let ", "var ", "import ", "from ", "return ")):
            problems.append(f"source text line: {stripped[:60]!r}")
            break
    if "[" in text and "," in text and len(NUMBER_PATTERN.findall(text)) >= 6:
        problems.append("geometry vertex literal")
    if any(marker in text for marker in ("cad.emit(", "cad.vector(")):
        problems.append("project script source")
    return problems


def scan_value(value, path: str, out: list[str]) -> None:
    if isinstance(value, str):
        for problem in violations(value):
            out.append(f"{path}: {problem}")
    elif isinstance(value, dict):
        for key, child in value.items():
            if key in {"text", "message", "error", "activity", "label", "detail", "diagnostics"} or isinstance(child, (dict, list)):
                scan_value(child, f"{path}.{key}" if path else key, out)
    elif isinstance(value, list):
        for index, child in enumerate(value):
            scan_value(child, f"{path}[{index}]", out)


def main() -> int:
    if len(sys.argv) == 3 and sys.argv[1] == "--scan-text":
        problems = violations(sys.argv[2])
        if problems:
            for problem in problems:
                print(problem, file=sys.stderr)
            return 1
        print("log hygiene ok")
        return 0
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    path = Path(sys.argv[1])
    failures: list[str] = []
    count = 0
    for number, line in enumerate(path.read_text().splitlines(), start=1):
        if not line.strip():
            continue
        record = json.loads(line)
        count += 1
        scan_value(record, f"line {number}", failures)
    if failures:
        print("Log hygiene violations:", file=sys.stderr)
        for failure in failures:
            print(f"- {failure}", file=sys.stderr)
        return 1
    print(json.dumps({"records": count, "violations": 0, "status": "ok"}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
