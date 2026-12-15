#!/usr/bin/env python3
"""Independently reimport a native export with OCP and compare properties.

Usage: .venv/bin/python scripts/check_native_export.py [worker]
This is a development verifier only; the app never imports Python.
"""
from __future__ import annotations

import json
import math
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from OCP.BRep import BRep_Tool
from OCP.BRepAdaptor import BRepAdaptor_Surface
from OCP.BRepBndLib import BRepBndLib
from OCP.BRepCheck import BRepCheck_Analyzer
from OCP.BRepGProp import BRepGProp
from OCP.Bnd import Bnd_Box
from OCP.GProp import GProp_GProps
from OCP.GeomAbs import GeomAbs_Cylinder
from OCP.IFSelect import IFSelect_RetDone
from OCP.STEPControl import STEPControl_Reader
from OCP.TopAbs import TopAbs_FACE
from OCP.TopExp import TopExp_Explorer
from OCP.TopoDS import TopoDS


def worker() -> Path:
    if len(sys.argv) > 1:
        return Path(sys.argv[1]).resolve()
    output = subprocess.run(
        ["cargo", "run", "-q", "-p", "cadpad-native-kernel", "--bin", "cadpad-native-worker-path"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    return Path(output)


def plan() -> dict:
    return {
        "plan_version": 1, "kernel": "occt-7.8.1", "units": "mm",
        "document_digest": "export-check", "parameters": {},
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
            "references": [],
        }, {
            "id": "part:bracket", "name": "bracket", "density_kg_m3": 2700.0,
            "color": None,
            "features": [
                {"id": "feat:bracket", "kind": "extrude", "operation": "add",
                 "params": {"profile": {"kind": "rectangle", "size": [30, 20], "holes": [
                     {"kind": "circle", "diameter": 8},
                     {"kind": "slot", "length": 8, "width": 4, "center": [10, 0]},
                 ]}, "height": 5},
                 "suppressed": False, "version": 1},
            ],
            "references": [],
        }],
        "occurrences": [
            {"id": "occ:plate", "name": "plate", "part": "part:plate",
             "position": [0, 0, 0], "rotation": [0, 0, 0],
             "visible": True, "color": None},
            {"id": "occ:bracket", "name": "bracket", "part": "part:bracket",
             "position": [150, 0, 0], "rotation": [0, 0, 0],
             "visible": True, "color": None},
        ],
        "outputs": [],
    }


def main() -> None:
    executable = worker()
    with tempfile.TemporaryDirectory(prefix="cadpad-export-") as temporary:
        cache = Path(temporary) / "cache"
        cache.mkdir()
        requests = [
            {"jsonrpc": "2.0", "id": 1, "protocol_version": 1,
             "worker_generation": "export", "revision": "r1", "method": "build",
             "params": {"plan": plan(), "generate_mesh": True}},
            {"jsonrpc": "2.0", "id": 2, "protocol_version": 1,
             "worker_generation": "export", "revision": "r1", "method": "export",
             "params": {"format": "STEP"}},
            {"jsonrpc": "2.0", "id": 3, "protocol_version": 1,
             "worker_generation": "export", "revision": "r1", "method": "export",
             "params": {"format": "STL"}},
        ]
        process = subprocess.run(
            [str(executable), "--cache", str(cache), "--generation", "export"],
            input="".join(json.dumps(item) + "\n" for item in requests),
            capture_output=True, text=True, timeout=120,
        )
        if process.returncode:
            raise SystemExit(process.stderr[-16384:])
        replies = [json.loads(line) for line in process.stdout.splitlines() if line.strip()]
        if "result" not in replies[0]:
            raise SystemExit(json.dumps(replies[0], indent=2))
        published = replies[0]["result"]["parts"][0]
        published_volume = sum(part["volume"] for part in replies[0]["result"]["parts"])

        reader = STEPControl_Reader()
        status = reader.ReadFile(str(cache / replies[1]["result"]["handle"]))
        if status != IFSelect_RetDone:
            raise SystemExit(f"STEP reader failed: {status}")
        if reader.TransferRoots() == 0:
            raise SystemExit("STEP has no transferable roots")
        shape = reader.OneShape()
        assert BRepCheck_Analyzer(shape).IsValid()
        props = GProp_GProps()
        BRepGProp.VolumeProperties_s(shape, props)
        slot_area = 8 * 4 - 16 + math.pi * 4
        bracket_area = 30 * 20 - math.pi * 16 - slot_area
        expected = (100 * 60 * 5 - math.pi * 25 * 5) + bracket_area * 5
        assert abs(props.Mass() - expected) < 1e-5 * expected, (props.Mass(), expected)
        box = Bnd_Box()
        BRepBndLib.AddOptimal_s(shape, box, False, False)
        xmin, ymin, zmin, xmax, ymax, zmax = box.Get()
        assert abs(xmin + 15) < 1e-6 or abs(xmin) < 1e-6, (xmin, ymin, zmin)
        assert abs(xmax - 165) < 1e-6 and abs(ymax - 60) < 1e-6 and abs(zmax - 5) < 1e-6
        radii = []
        explorer = TopExp_Explorer(shape, TopAbs_FACE)
        while explorer.More():
            face = TopoDS.Face_s(explorer.Current())
            surface = BRepAdaptor_Surface(face)
            if surface.GetType() == GeomAbs_Cylinder:
                radii.append(surface.Cylinder().Radius())
            explorer.Next()
        assert len(radii) >= 2, radii
        assert any(abs(radius - 5) < 1e-6 for radius in radii), radii
        assert any(abs(radius - 4) < 1e-6 for radius in radii), radii

        stl = (cache / replies[2]["result"]["handle"]).read_bytes()
        count, = struct.unpack_from("<I", stl, 80)
        assert len(stl) == 84 + count * 50 and count > 0
        volume = 0.0
        for index in range(count):
            values = struct.unpack_from("<12f", stl, 84 + index * 50)
            a, b, c = values[3:6], values[6:9], values[9:12]
            volume += (
                a[0] * (b[1] * c[2] - b[2] * c[1])
                - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
            ) / 6.0
        assert abs(abs(volume) - expected) < 2e-3 * expected, (abs(volume), expected)
        assert abs(published_volume - expected) < 1e-6 * expected
    print(json.dumps({
        "step_volume_mm3": props.Mass(),
        "stl_volume_mm3": abs(volume),
        "hole_radii_mm": sorted(set(round(radius, 6) for radius in radii)),
        "triangles": count,
        "status": "ok",
    }, indent=2))


if __name__ == "__main__":
    main()
