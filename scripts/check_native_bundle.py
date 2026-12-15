#!/usr/bin/env python3
"""Probe a relocatable OCCT worker without Python, Homebrew or network.

Usage: python3 scripts/check_native_bundle.py <resources-or-worker>
Creates a temporary cache, builds a parametric plate through the private
protocol, inspects exact properties and exports STEP, then reports every linked
library path that would break relocation or reintroduce an external runtime.
"""
from __future__ import annotations

import json
import math
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def run(command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def find_worker(target: Path) -> tuple[Path, Path]:
    target = target.resolve()
    if target.is_file() and target.name == "cadpad-native-worker":
        return target, target.parent / "occt"
    for relative in ("worker/native/cadpad-native-worker", "cadpad-native-worker", "native/cadpad-native-worker"):
        worker = target / relative
        if worker.is_file():
            for libraries in (worker.parent / "occt", worker.parent / "native" / "occt"):
                if libraries.is_dir():
                    return worker, libraries
    candidates = sorted(target.glob("**/cadpad-native-worker"))
    for worker in candidates:
        if (worker.parent / "occt").is_dir():
            return worker, worker.parent / "occt"
    raise SystemExit(f"No native worker and occt directory found under {target}")


def linked(command: list[str], path: Path) -> list[str]:
    text = subprocess.run(command + [str(path)], check=True, capture_output=True, text=True).stdout
    values = []
    for line in text.splitlines()[1:]:
        line = line.strip()
        if not line:
            continue
        values.append(line.split(" (")[0])
    return values


def plan() -> dict:
    return {
        "plan_version": 1,
        "kernel": "occt-7.8.1",
        "units": "mm",
        "document_digest": "bundle",
        "parameters": {"width": {"value": 100.0, "unit": "mm"}},
        "parts": [{
            "id": "part:plate", "name": "plate", "density_kg_m3": 2700.0,
            "color": None,
            "features": [
                {"id": "feat:base", "kind": "box", "operation": "add",
                 "params": {"size": [100, 60, 5], "at": [0, 0, 0], "anchor": "corner"},
                 "suppressed": False, "version": 1},
                {"id": "feat:hole", "kind": "hole", "operation": "cut",
                 "params": {"diameter": 10, "at": [20, 20, 0], "through": True, "axis": "z"},
                 "suppressed": False, "version": 1},
            ],
            "references": [
                {"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"},
                {"id": "ref:wall", "feature": "feat:hole", "role": "wall", "expected": "one"},
            ],
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate",
                         "position": [0, 0, 0], "rotation": [0, 0, 0],
                         "visible": True, "color": None}],
        "outputs": [],
    }


def main() -> None:
    target = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug")
    worker, libraries = find_worker(target)
    failures = []
    for path in [worker, *sorted(libraries.glob("*.dylib"))]:
        for dependency in linked(["otool", "-L"], path):
            if dependency.startswith("@loader_path") or dependency.startswith("@rpath"):
                continue
            if dependency.startswith("/usr/lib/") or dependency.startswith("/System/"):
                continue
            failures.append(f"{path.name} -> {dependency}")
    for path in [worker, *libraries.glob("*.dylib")]:
        text = subprocess.run(["strings", "-a", str(path)], capture_output=True, text=True).stdout
        for marker in ("/.venv/", "/DLC/OCP", "site-packages/OCP", "Homebrew", "/opt/homebrew"):
            if marker in text:
                failures.append(f"{path.name} embeds {marker}")
    if failures:
        raise SystemExit("Unrelocatable native runtime:\n" + "\n".join(failures))

    with tempfile.TemporaryDirectory(prefix="cadpad-native-bundle-") as temporary:
        cache = Path(temporary) / "cache"
        cache.mkdir()
        requests = [
            {"jsonrpc": "2.0", "id": 1, "protocol_version": 1,
             "worker_generation": "bundle", "revision": "bundle-r1",
             "method": "build", "params": {"plan": plan(), "generate_mesh": True}},
            {"jsonrpc": "2.0", "id": 2, "protocol_version": 1,
             "worker_generation": "bundle", "revision": "bundle-r1",
             "method": "export", "params": {"format": "STEP", "pose_version": 0}},
            {"jsonrpc": "2.0", "id": 3, "protocol_version": 1,
             "worker_generation": "bundle", "revision": "bundle-r1",
             "method": "inspect", "params": {"entities": [
                 {"revision": "bundle-r1", "instance_id": "plate",
                  "entity_id": "face:2"}]}},
        ]
        environment = {"PATH": "/usr/bin:/bin", "TMPDIR": temporary, "LANG": "en_US.UTF-8"}
        # Keep a live worker so the process tree can be inspected while geometry
        # runs. N08 requires zero Python children or interpreter launches.
        live = subprocess.Popen(
            [str(worker), "--cache", str(cache), "--generation", "bundle"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, env=environment,
        )
        try:
            for request in requests:
                live.stdin.write(json.dumps(request) + "\n")
                live.stdin.flush()
                line = live.stdout.readline()
                if not line:
                    raise SystemExit(live.stderr.read()[-16384:] if live.stderr else "worker exited")
                reply = json.loads(line)
                if "result" not in reply:
                    raise SystemExit(json.dumps(reply))
                if request["id"] == 1:
                    self_row = subprocess.run(
                        ["ps", "-o", "pid=,comm=,command=", "-p", str(live.pid)],
                        capture_output=True, text=True, check=False,
                    ).stdout
                    children = subprocess.run(
                        ["pgrep", "-P", str(live.pid)],
                        capture_output=True, text=True, check=False,
                    ).stdout
                    if children.strip():
                        child_rows = subprocess.run(
                            ["ps", "-o", "pid=,comm=,command=", "-p", ",".join(children.split())],
                            capture_output=True, text=True, check=False,
                        ).stdout
                    else:
                        child_rows = ""
                    for row in (self_row + child_rows).splitlines():
                        lowered = row.lower()
                        if "python" in lowered or (
                            "cadpad-worker" in lowered and "native" not in lowered
                        ):
                            raise SystemExit(f"Native worker process tree launched Python: {row}")
                    part = reply["result"]["parts"][0]
                    expected = 100 * 60 * 5 - math.pi * 25 * 5
                    assert abs(part["volume"] - expected) < 1e-6 * expected, part["volume"]
                    assert part["face_count"] == 7 and part["edge_count"] == 15
                    assert part["resolved_references"]["ref:top"] == ["face:2"]
                    assert part["mesh"]["format"] == "cadpad-mesh-v2"
                    for descriptor in part["mesh"]["buffers"].values():
                        published = cache / descriptor["handle"]
                        assert published.is_file() and published.stat().st_size == descriptor["bytes"]
                elif request["id"] == 2:
                    step = cache / reply["result"]["handle"]
                    assert step.read_bytes().startswith(b"ISO-10303-21;")
                elif request["id"] == 3:
                    assert reply["result"]["entities"][0]["surface_type"] in ("PLANE", "CYLINDER")
        finally:
            live.stdin.close()
            live.wait(timeout=30)

        # A killed worker leaves no state; a fresh process rebuilds the same
        # revision and exports it from the same cache.
        killed = subprocess.Popen(
            [str(worker), "--cache", str(cache), "--generation", "restart"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, env=environment,
        )
        killed.stdin.write(json.dumps({
            "jsonrpc": "2.0", "id": 9, "protocol_version": 1,
            "worker_generation": "restart", "revision": "bundle-r1",
            "method": "build", "params": {"plan": plan(), "generate_mesh": False},
        }) + "\n")
        killed.stdin.flush()
        assert json.loads(killed.stdout.readline())["result"]["parts"][0]["volume"] > 0
        killed.kill()
        killed.wait(timeout=10)
        restarted = subprocess.run(
            [str(worker), "--cache", str(cache), "--generation", "restart"],
            input="".join(json.dumps({
                "jsonrpc": "2.0", "id": index, "protocol_version": 1,
                "worker_generation": "restart", "revision": "bundle-r1",
                "method": method, "params": params,
            }) + "\n" for index, method, params in (
                (10, "build", {"plan": plan(), "generate_mesh": False}),
                (11, "export", {"format": "STL"}),
                (12, "validate", {}),
            )),
            capture_output=True, text=True, env=environment, timeout=120,
        )
        assert restarted.returncode == 0, restarted.stderr[-8192:]
        restarted_replies = [json.loads(line) for line in restarted.stdout.splitlines() if line.strip()]
        assert all("result" in reply for reply in restarted_replies), restarted_replies
        stl = (cache / restarted_replies[1]["result"]["handle"]).read_bytes()
        assert len(stl) > 84
        assert restarted_replies[2]["result"]["valid"] is True
    print(json.dumps({
        "platform": platform.machine(),
        "worker": str(worker),
        "libraries": len(list(libraries.glob("*.dylib"))),
        "python_runtime": False,
        "external_libraries": 0,
        "status": "ok",
    }, indent=2))


if __name__ == "__main__":
    main()
