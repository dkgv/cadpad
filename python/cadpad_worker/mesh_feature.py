"""Add a CadQuery feature solid to an edited STL, or cut it from the STL.

The script builds only the feature, in the STL's coordinates (mm). It runs the
way a builder does: in this worker (which the host sandboxes like any builder
worker), in a fresh namespace, from a scratch working directory. The feature is
tessellated, welded and joined to the mesh with manifold3d, and the result is
written only when it is one watertight component that actually differs.
"""
from __future__ import annotations

import math
import os
import tempfile
import traceback

import numpy as np

from .errors import DomainError
from . import mesh_merge

SCRIPT_LIMIT = 64 * 1024
TOLERANCE_MM = 0.02
ANGULAR_TOLERANCE = 0.1
WELD_MM = 1e-5
NO_CHANGE_MM3 = 1e-6
REGION_GROW_MM = 0.1
FILENAME = "<python_mesh_step>"


def _run_script(script, mesh_bounds):
    import cadquery as cq

    namespace = {"__name__": "__main__", "__file__": FILENAME, "cq": cq, "math": math, "mesh_bounds": mesh_bounds}
    old_cwd = os.getcwd()
    try:
        with tempfile.TemporaryDirectory(prefix="cadpad-feature-") as scratch:
            os.chdir(scratch)
            try:
                exec(compile(script, FILENAME, "exec"), namespace)
            finally:
                os.chdir(old_cwd)
    except DomainError:
        raise
    except SyntaxError as error:
        raise DomainError("INVALID_REQUEST", f"The feature script has a syntax error on line {error.lineno}: {error.msg}") from error
    except Exception as error:
        line = None
        for frame in traceback.extract_tb(error.__traceback__):
            if frame.filename == FILENAME:
                line = frame.lineno
        where = f" on line {line}" if line else ""
        raise DomainError("BUILD_FAILED", f"The feature script failed{where}: {type(error).__name__}: {error}") from error
    if "result" not in namespace:
        raise DomainError("INVALID_REQUEST", "The feature script must assign the feature solid to `result` (a cq.Workplane or cq.Shape)")
    return cq, namespace["result"]


def _solids(cq, result):
    if isinstance(result, cq.Workplane):
        shapes = [item for item in result.vals() if isinstance(item, cq.Shape)]
    elif isinstance(result, cq.Shape):
        shapes = [result]
    else:
        raise DomainError("INVALID_REQUEST", f"`result` must be a cq.Workplane or cq.Shape solid, not {type(result).__name__}")
    if not shapes:
        raise DomainError("INVALID_REQUEST", "`result` holds no shape; build the feature as a solid")
    solids = [solid for shape in shapes for solid in shape.Solids()]
    if not solids:
        raise DomainError("INVALID_REQUEST", "`result` holds no solid (only wires, faces or shells); build the feature as a closed solid")
    for solid in solids:
        if not solid.isValid():
            raise DomainError("INVALID_REQUEST", "The feature is not a valid solid")
        if not solid.Volume() > 1e-9:
            raise DomainError("INVALID_REQUEST", "The feature has no volume")
    return solids


def _feature_manifold(m3, solid):
    vertices, triangles = solid.tessellate(TOLERANCE_MM, ANGULAR_TOLERANCE)
    points = np.array([[v.x, v.y, v.z] for v in vertices], dtype=np.float64)
    tris = np.asarray(triangles, dtype=np.int64).reshape(-1, 3)
    if not len(points) or not len(tris):
        raise DomainError("BUILD_FAILED", "The feature could not be tessellated")
    # Faces are meshed one by one; weld the shared boundary vertices.
    _, first, inverse = np.unique(np.round(points / WELD_MM).astype(np.int64), axis=0, return_index=True, return_inverse=True)
    verts = points[first]
    tris = np.asarray(inverse).reshape(-1)[tris]
    tris = tris[(tris[:, 0] != tris[:, 1]) & (tris[:, 1] != tris[:, 2]) & (tris[:, 0] != tris[:, 2])]
    try:
        return mesh_merge.to_manifold(m3, verts, tris, "The feature")
    except DomainError as error:
        raise DomainError("BUILD_FAILED", "The feature's surface is not a closed manifold once tessellated; build it as one valid solid") from error


def _bounds(manifold):
    box = manifold.bounding_box()
    return np.array(box[:3], dtype=np.float64), np.array(box[3:], dtype=np.float64)


def python_mesh_step(params):
    mesh_path, out_path, script, mode = (params.get(key) for key in ("mesh_path", "out_path", "script", "mode"))
    if not isinstance(mesh_path, str) or not isinstance(out_path, str):
        raise DomainError("INVALID_REQUEST", "mesh_path and out_path are required")
    if mode not in ("add", "cut"):
        raise DomainError("INVALID_REQUEST", "mode must be add or cut")
    if not isinstance(script, str) or not script.strip():
        raise DomainError("INVALID_REQUEST", "script is required")
    if len(script.encode("utf-8")) > SCRIPT_LIMIT:
        raise DomainError("INVALID_REQUEST", "script exceeds 64 KiB")
    m3 = mesh_merge._manifold_module()
    mesh = mesh_merge.read_stl(mesh_path)
    current = mesh_merge.to_manifold(m3, mesh.verts, mesh.tris, "The open STL")
    low, high = _bounds(current)
    mesh_bounds = (tuple(float(x) for x in low), tuple(float(x) for x in high))

    cq, result = _run_script(script, mesh_bounds)
    solids = _solids(cq, result)
    feature = None
    for solid in solids:
        part = _feature_manifold(m3, solid)
        feature = part if feature is None else feature + part
    feature_volume = float(feature.volume())
    if not feature_volume > 1e-9:
        raise DomainError("INVALID_REQUEST", "The feature has no volume")
    feature_low, feature_high = _bounds(feature)

    combined = current + feature if mode == "add" else current - feature
    volume_before, genus_before = float(current.volume()), mesh_merge._genus(current)
    untouched = DomainError("UNSUPPORTED_EDIT", "The feature does not touch the mesh")
    if combined.is_empty() or not mesh_merge._status_ok(m3, combined):
        raise DomainError("UNSUPPORTED_EDIT", "The operation leaves no valid solid; the feature must overlap the mesh and leave it whole")
    volume_after = float(combined.volume())
    if abs(volume_after - volume_before) < NO_CHANGE_MM3:
        raise untouched
    components = len(combined.decompose())
    if components != 1:
        if mode == "add":
            raise untouched
        raise DomainError("UNSUPPORTED_EDIT", f"The cut would split the mesh into {components} separate pieces; the result must be one solid")
    verts, tris = mesh_merge.extract(combined)
    tris, removed = mesh_merge.remove_degenerate(verts, tris)
    if not mesh_merge.watertight(tris, len(verts)):
        raise DomainError("UNSUPPORTED_EDIT", "The result is not a watertight mesh")
    mesh_merge.write_stl(out_path, verts[tris])

    region_low = np.maximum(low, feature_low) - REGION_GROW_MM
    region_high = np.minimum(high, feature_high) + REGION_GROW_MM
    return {
        "mode": mode,
        "volume_before": volume_before,
        "volume_after": volume_after,
        "volume_change": volume_after - volume_before,
        "feature_volume": feature_volume,
        "genus_before": genus_before,
        "genus_after": mesh_merge._genus(combined),
        "components": components,
        "facets": int(len(tris)),
        "degenerate_removed": int(removed),
        "feature_bounds": [feature_low.tolist(), feature_high.tolist()],
        "changed_bounds": [region_low.tolist(), region_high.tolist()],
    }
