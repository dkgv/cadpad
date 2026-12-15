#!/usr/bin/env python3
"""K06/K07 procedural authoring benchmark harness (development only).

The harness runs identical prompts across three arms on frozen fixtures:

  * native_patch     - parameter patch or ordinary typed native operations
  * native_generator - tier-3 internal generator authoring
  * legacy_cadquery  - legacy Python/CadQuery source authoring

It uses a deterministic offline mock provider (no network, no credentials) by
default. Mock results validate the corpus, schema, budgets and diff-ownership
checks. Replacing ``MockProvider`` with a real agent/MCP provider is the only
change needed for a measured run; see README.md for the methodology.

Usage:
  python3 scripts/procedural-eval/run.py --results /tmp/procedural-results.jsonl
  python3 scripts/procedural-eval/score.py /tmp/procedural-results.jsonl
"""
from __future__ import annotations

import argparse
import copy
import fnmatch
import json
import math
import platform
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_CASES = Path(__file__).resolve().parent / "cases.jsonl"
DEFAULT_FOLLOWUPS = Path(__file__).resolve().parent / "followups.jsonl"
DEFAULT_FIXTURES = ROOT / "fixtures" / "procedural"
DEFAULT_BUDGETS = [
    {"name": "tight", "max_turns": 2, "max_tokens": 4000},
    {"name": "standard", "max_turns": 6, "max_tokens": 16000},
]
ARMS = ["native_patch", "native_generator", "legacy_cadquery"]

# Deterministic scripted provider behavior for mock runs. Each entry is the
# mock provider's reply for one arm: first-pass geometry success, repair count,
# edit preservation, and a short response used for output-token estimation.
MOCK_SCRIPT = {
    "rotor_blade_count_7_to_9": {
        "native_patch": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "native_generator": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": False},
    },
    "rotor_bore_change": {
        "native_patch": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "native_generator": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
    },
    "threaded_shaft_custom_thread": {
        "native_generator": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 2, "geometry_ok": True, "preserve": False},
    },
    "two_instances_make_independent": {
        "native_patch": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "native_generator": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": False},
    },
    "step_import_keyway": {
        "native_patch": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "native_generator": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
    },
    "damaged_stl_repair": {
        "native_patch": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
    },
    "failed_reference_repair": {
        "native_patch": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
        "native_generator": {"first_pass": False, "repairs": 2, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 2, "geometry_ok": True, "preserve": False},
    },
    "rotor_twisted_blades": {
        "native_generator": {"first_pass": True, "repairs": 0, "geometry_ok": True, "preserve": True},
        "legacy_cadquery": {"first_pass": False, "repairs": 1, "geometry_ok": True, "preserve": True},
    },
}


def load_jsonl(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def owner_matches(owner: str, patterns: list[str]) -> bool:
    return any(fnmatch.fnmatchcase(owner, pattern) for pattern in patterns)


def diff_owners(before: dict, after: dict) -> list[str]:
    """Return the logical owners whose records changed between two documents."""
    owners: set[str] = set()
    before_parameters = before.get("parameters", {})
    after_parameters = after.get("parameters", {})
    for name in set(before_parameters) | set(after_parameters):
        if before_parameters.get(name) != after_parameters.get(name):
            owners.add(f"parameter:{name}")
    before_parts = {part["id"]: part for part in before.get("parts", [])}
    after_parts = {part["id"]: part for part in after.get("parts", [])}
    def part_record(part):
        if not part:
            return None
        return {key: value for key, value in part.items() if key not in {"features", "references"}}

    for part_id in set(before_parts) | set(after_parts):
        if part_record(before_parts.get(part_id)) != part_record(after_parts.get(part_id)):
            owners.add(f"part:{part_id}")
        if before_parts.get(part_id) != after_parts.get(part_id):
            before_features = {
                feature["id"]: feature
                for feature in before_parts.get(part_id, {}).get("features", [])
            }
            after_features = {
                feature["id"]: feature
                for feature in after_parts.get(part_id, {}).get("features", [])
            }
            for feature_id in set(before_features) | set(after_features):
                if before_features.get(feature_id) != after_features.get(feature_id):
                    owners.add(f"feature:{part_id}/{feature_id}")
            before_references = {
                reference.get("id"): reference
                for reference in before_parts.get(part_id, {}).get("references", [])
            }
            after_references = {
                reference.get("id"): reference
                for reference in after_parts.get(part_id, {}).get("references", [])
            }
            for reference_id in set(before_references) | set(after_references):
                if before_references.get(reference_id) != after_references.get(reference_id):
                    owners.add(f"reference:{part_id}/{reference_id}")
    before_occurrences = {
        occurrence["id"]: occurrence for occurrence in before.get("occurrences", [])
    }
    after_occurrences = {
        occurrence["id"]: occurrence for occurrence in after.get("occurrences", [])
    }
    for occurrence_id in set(before_occurrences) | set(after_occurrences):
        if before_occurrences.get(occurrence_id) != after_occurrences.get(occurrence_id):
            owners.add(f"occurrence:{occurrence_id}")
    before_generators = before.get("generators", {})
    after_generators = after.get("generators", {})
    for name in set(before_generators) | set(after_generators):
        if before_generators.get(name) != after_generators.get(name):
            owners.add(f"generator:{name}")
    return sorted(owners)


def apply_mock_native_patch(case: dict, document: dict) -> dict:
    """Apply the native-patch mock edit to a document for diff ownership checks."""
    after = copy.deepcopy(document)
    case_id = case["id"]
    if case_id == "rotor_blade_count_7_to_9":
        after["parameters"]["blade_count"]["value"] = 9
    elif case_id == "rotor_bore_change":
        after["parameters"]["bore"]["value"] = 10
    elif case_id == "two_instances_make_independent":
        spacer = copy.deepcopy(after["parts"][0])
        spacer["id"] = "part:spacer_right"
        spacer["name"] = "spacer right"
        after["parts"].append(spacer)
        for occurrence in after["occurrences"]:
            if occurrence["id"] == "occ:right":
                occurrence["part"] = "part:spacer_right"
                occurrence["name"] = "right independent"
    elif case_id == "step_import_keyway":
        for part in after["parts"]:
            if part["features"]:
                part["features"].append(
                    {
                        "id": "feat:keyway",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {"diameter": 6, "at": [20, 20], "through": True},
                    }
                )
                break
    elif case_id == "damaged_stl_repair":
        # Mesh edits live beside the document, not in the cadpad JSON.
        pass
    elif case_id == "failed_reference_repair":
        part = after["parts"][0]
        references = part.setdefault("references", [])
        if any(ref.get("role") == "wall" for ref in references):
            # Repair by removing the reference whose role no longer resolves.
            references[:] = [ref for ref in references if ref.get("role") != "wall"]
        elif not any(ref.get("id") == "ref:bore_wall" for ref in references):
            # A fixture without references models the repair as re-adding the
            # correct reference; the allowed owner is the reference record.
            references.append(
                {
                    "id": "ref:bore_wall",
                    "feature": "feat:bore",
                    "role": "wall",
                    "expected": "one",
                }
            )
    else:
        return after
    return after


def ownership_violations(owners: list[str], case: dict) -> tuple[list[str], list[str]]:
    """Split changed logical owners into unintended and forbidden changes.

    `allowed_owners` names what may change; `must_not_change` names owners that
    must stay identical even when a broader allowed pattern would match them.
    """
    allowed = case.get("allowed_owners", [])
    forbidden_patterns = case.get("must_not_change", [])
    unexpected = [owner for owner in owners if not owner_matches(owner, allowed)]
    forbidden = [owner for owner in owners if owner_matches(owner, forbidden_patterns)]
    return unexpected, forbidden


def mock_provider(case: dict, arm: str, budget: dict, repeat: int) -> dict:
    """Deterministic mock provider response (no network, no credentials)."""
    script = MOCK_SCRIPT.get(case["id"], {}).get(arm)
    if script is None:
        return {
            "supported": False,
            "first_pass": False,
            "repairs": 0,
            "geometry_ok": False,
            "preserve": False,
            "output": f"arm {arm} not applicable for {case['id']}",
        }
    return {
        "supported": True,
        "first_pass": script["first_pass"],
        "repairs": script["repairs"],
        "geometry_ok": script["geometry_ok"],
        "preserve": script["preserve"],
        "output": json.dumps({"arm": arm, "case": case["id"], "repeat": repeat, "budget": budget["name"]}),
    }


def evaluate_case(
    case: dict,
    arm: str,
    budget: dict,
    repeat: int,
    fixtures: Path,
) -> dict:
    started = time.perf_counter()
    fixture_path = fixtures / case["fixture"]
    document = None
    if fixture_path.suffix == ".cadpad" and fixture_path.is_file():
        document = json.loads(fixture_path.read_text())
    context = json.dumps(document, sort_keys=True) if document is not None else fixture_path.name
    request_text = f"{case['prompt']}\n{context}"
    mock = mock_provider(case, arm, budget, repeat)
    input_tokens = math.ceil(len(request_text) / 4)
    output_tokens = math.ceil(len(mock["output"]) / 4)
    total_tokens = input_tokens + output_tokens
    outcome = "ok"
    first_pass = bool(mock["first_pass"])
    repairs = int(mock["repairs"])
    geometry_ok = bool(mock["geometry_ok"])
    preserve_ok = bool(mock["preserve"])
    unexpected: list[str] = []
    forbidden: list[str] = []
    manual_review = not mock["supported"] or case.get("expected_metric", {}).get("kind") == "manual_review"

    if total_tokens > budget["max_tokens"] or repairs + 1 > budget["max_turns"]:
        outcome = "budget_exhausted"
        first_pass = False
    else:
        if arm == "native_patch" and document is not None and mock["supported"]:
            after = apply_mock_native_patch(case, document)
            owners = diff_owners(document, after)
            unexpected, forbidden = ownership_violations(owners, case)
            preserve_ok = preserve_ok and not unexpected and not forbidden
        elif not mock["supported"]:
            outcome = "not_applicable"

    elapsed_ms = (time.perf_counter() - started) * 1000.0
    return {
        "schema": "cadproc/1",
        "run_id": f"{case['id']}|{arm}|{budget['name']}|{repeat}",
        "backend": "mock",
        "case_id": case["id"],
        "fixture": case["fixture"],
        "arm": arm,
        "budget": budget["name"],
        "repeat": repeat,
        "first_pass": {"success": first_pass, "attempts": repairs + 1, "repairs": repairs},
        "final_geometry": {"ok": geometry_ok},
        "edit_preservation": {
            "ok": preserve_ok,
            "unexpected_changes": unexpected,
            "forbidden_changes": forbidden,
        },
        "tokens": {"input": input_tokens, "output": output_tokens, "total": total_tokens},
        "latency_ms": round(elapsed_ms, 3),
        "repair_count": repairs,
        "outcome": outcome,
        "manual_review_required": manual_review,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--results", required=True, type=Path)
    parser.add_argument("--cases", type=Path, default=DEFAULT_CASES)
    parser.add_argument("--fixtures", type=Path, default=DEFAULT_FIXTURES)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--backend", choices=["mock"], default="mock")
    args = parser.parse_args()
    cases = load_jsonl(args.cases)
    if not cases:
        raise SystemExit("no cases found")
    # The follow-up corpus must stay parseable; K07 tests assert its fields.
    load_jsonl(DEFAULT_FOLLOWUPS)
    results = []
    for case in cases:
        for arm in case["arms"]:
            if arm not in ARMS:
                raise SystemExit(f"unknown arm {arm}")
            for budget in DEFAULT_BUDGETS:
                for repeat in range(args.repeats):
                    results.append(
                        evaluate_case(case, arm, budget, repeat, args.fixtures)
                    )
    args.results.parent.mkdir(parents=True, exist_ok=True)
    with args.results.open("w") as stream:
        for row in results:
            stream.write(json.dumps(row, sort_keys=True) + "\n")
    summary = {
        "schema": "cadproc/1",
        "backend": args.backend,
        "records": len(results),
        "cases": len(cases),
        "platform": platform.platform(),
        "python": platform.python_version(),
        "results": str(args.results),
    }
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
