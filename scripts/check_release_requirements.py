#!/usr/bin/env python3
"""M04 release requirements check: shipped runtime versus build tools.

Validates the manifest and, with `--resources <dir>`, checks a staged native
resource tree for forbidden Python/Node runtime dependencies.

Usage:
  python3 scripts/check_release_requirements.py
  python3 scripts/check_release_requirements.py --resources target/release/resources --native-only
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_MANIFEST = Path(__file__).resolve().parent / "release-requirements" / "manifest.json"
FORBIDDEN_NAMES = ("python", "python3", "node", "node_modules", "npm", "npx", ".venv", "site-packages")


def validate_manifest(manifest: dict) -> list[str]:
    problems: list[str] = []
    if manifest.get("schema") != "cadpad-release-requirements/1":
        problems.append("unsupported manifest schema")
    shipped = manifest.get("shipped_runtime", [])
    if not shipped:
        problems.append("shipped_runtime must not be empty")
    for entry in shipped:
        if entry.get("requires_python") or entry.get("requires_node"):
            problems.append(f"shipped runtime {entry.get('path')} requires Python or Node")
    requirements = manifest.get("native_offline_requirements", {})
    for key in ("python_runtime", "node_runtime", "network"):
        if requirements.get(key) is not False:
            problems.append(f"native_offline_requirements.{key} must be false")
    build_tools = {tool.get("name", "").split(" ")[0] for tool in manifest.get("build_tools", [])}
    for tool in ("cargo", "uv", "cmake", "ninja", "clang"):
        if tool not in build_tools:
            problems.append(f"build_tools missing {tool}")
    return problems


def check_resources(root: Path, manifest: dict, native_only: bool) -> list[str]:
    problems: list[str] = []
    root = root.resolve(strict=True)
    for entry in manifest.get("shipped_runtime", []):
        relative = entry["path"]
        path = root / relative
        if not path.exists():
            problems.append(f"missing shipped runtime entry: {relative}")
        if entry.get("requires_python") or entry.get("requires_node"):
            problems.append(f"shipped runtime entry {relative} requires Python or Node")
    if native_only:
        for path in root.rglob("*"):
            name = path.name.lower()
            if name in FORBIDDEN_NAMES:
                problems.append(f"native-only resources contain forbidden runtime: {path.relative_to(root)}")
            if path.is_file() and name.endswith((".pyc", ".py")):
                problems.append(f"native-only resources contain Python file: {path.relative_to(root)}")
            if path.is_file() and name.endswith((".js", ".mjs")) and "node_modules" in path.parts:
                problems.append(f"native-only resources contain Node package: {path.relative_to(root)}")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--resources", type=Path)
    parser.add_argument("--native-only", action="store_true")
    args = parser.parse_args()
    manifest = json.loads(args.manifest.read_text())
    problems = validate_manifest(manifest)
    if args.resources:
        problems.extend(check_resources(args.resources, manifest, args.native_only))
    if problems:
        print("Release requirements check failed:", file=sys.stderr)
        for problem in problems:
            print(f"- {problem}", file=sys.stderr)
        return 1
    print(json.dumps({
        "schema": manifest["schema"],
        "shipped_runtime_entries": len(manifest.get("shipped_runtime", [])),
        "build_tools": len(manifest.get("build_tools", [])),
        "native_offline_requirements": manifest.get("native_offline_requirements"),
        "status": "ok",
    }, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
