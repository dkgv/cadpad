"""Mounting faces for the requirements ``mount_fit`` primitive.

A part's mounting faces are its planar faces with the openings that cut into
them: round holes and slots (stadiums), through or blind. They are read from
the triangle mesh of the shape, so a BRep built in code and a bare STL import
go through the same deterministic steps:

1. weld the mesh, take triangle normals;
2. grow planar regions over shared edges (normal and plane distance within
   tolerance), in triangle order;
3. chain each region's boundary edges into loops, project them to the face's
   2D frame; the loop enclosing the most area is the outline, the others are
   openings;
4. fit each opening as a circle, else as a slot; anything else (square
   pockets, ragged loops) is not an opening.

Coordinates are in each face's own frame ``(u, v, n)``, ``u x v = n``, ``n``
the outward normal: the Rust solver seats faces against each other and needs
nothing about where the part sits in its model. Output is sorted and rounded
so the same geometry always gives the same report.
"""
from __future__ import annotations

import math
from collections import deque

import numpy as np

MAX_FACES = 12
MAX_OPENINGS = 48
NORMAL_COS = math.cos(math.radians(0.5))
MIN_RADIUS_MM = 0.4


def _round(value, digits=6):
    return float(round(float(value), digits)) + 0.0


def _facet_triangles(shape):
    """Triangles of a shape whose faces are all flat triangles (an STL import:
    one face per facet), read straight from the vertices; ``None`` otherwise.

    Meshing such a shape face by face costs seconds per thousand facets and
    yields the same triangles.
    """
    from OCP.BRep import BRep_Tool
    from OCP.BRepAdaptor import BRepAdaptor_Surface
    from OCP.BRepTools import BRepTools, BRepTools_WireExplorer
    from OCP.GeomAbs import GeomAbs_Plane
    from OCP.TopAbs import TopAbs_FACE, TopAbs_REVERSED, TopAbs_WIRE
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS

    points = []
    explorer = TopExp_Explorer(shape.wrapped, TopAbs_FACE)
    while explorer.More():
        face = TopoDS.Face_s(explorer.Current())
        explorer.Next()
        wires = TopExp_Explorer(face, TopAbs_WIRE)
        wires.Next()
        if wires.More() or BRepAdaptor_Surface(face, False).GetType() != GeomAbs_Plane:
            return None  # a hole in the face, or a curved one: mesh it
        corners = []
        walk = BRepTools_WireExplorer(BRepTools.OuterWire_s(face), face)
        while walk.More():
            p = BRep_Tool.Pnt_s(walk.CurrentVertex())
            corners.append((p.X(), p.Y(), p.Z()))
            walk.Next()
        if len(corners) != 3:
            return None
        if face.Orientation() == TopAbs_REVERSED:
            corners.reverse()
        points.extend(corners)
    if not points:
        return None
    points = np.array(points, dtype=float)
    return points, np.arange(len(points), dtype=np.int64).reshape(-1, 3)


def _mesh(shape):
    """Welded vertices (n, 3) and triangles (m, 3) of a cadquery shape."""
    bb = shape.BoundingBox()
    diag = max(math.sqrt(bb.xlen ** 2 + bb.ylen ** 2 + bb.zlen ** 2), 1e-6)
    facets = _facet_triangles(shape)
    if facets is not None:
        points, tris = facets
    else:
        tolerance = min(max(diag * 2e-4, 0.005), 0.1)
        vertices, triangles = shape.tessellate(tolerance, 0.1)
        if not vertices or not triangles:
            return np.zeros((0, 3)), np.zeros((0, 3), dtype=np.int64), diag
        points = np.array([(v.x, v.y, v.z) for v in vertices], dtype=float)
        tris = np.array(triangles, dtype=np.int64)
    # Faces are meshed independently; weld coincident vertices so regions and
    # loops can cross face borders (an STL is one face per facet).
    grid = max(diag * 1e-7, 1e-7)
    keys = np.round(points / grid).astype(np.int64)
    _, first, inverse = np.unique(keys, axis=0, return_index=True, return_inverse=True)
    inverse = inverse.reshape(-1)
    welded = points[first]
    tris = inverse[tris]
    keep = (tris[:, 0] != tris[:, 1]) & (tris[:, 1] != tris[:, 2]) & (tris[:, 0] != tris[:, 2])
    return welded, tris[keep], diag


def _frame(normal):
    axes = np.eye(3)
    pick = int(np.argmin(np.abs(axes @ normal)))
    u = axes[pick] - normal * float(axes[pick] @ normal)
    u /= np.linalg.norm(u)
    v = np.cross(normal, u)
    return u, v


def _direction_word(normal):
    for index, axis in enumerate("xyz"):
        if abs(normal[index]) > 0.999:
            sign = "+" if normal[index] > 0 else "-"
            word = {"+z": "top", "-z": "bottom", "+x": "+x", "-x": "-x", "+y": "+y", "-y": "-y"}[sign + axis]
            return word
    return "angled"


def _regions(points, tris, plane_tol):
    """Connected coplanar triangle sets, as index arrays, in seed order."""
    a, b, c = points[tris[:, 0]], points[tris[:, 1]], points[tris[:, 2]]
    raw = np.cross(b - a, c - a)
    area2 = np.linalg.norm(raw, axis=1)
    valid = area2 > 1e-12
    normals = np.zeros_like(raw)
    normals[valid] = raw[valid] / area2[valid, None]
    edges = {}
    for t, (i, j, k) in enumerate(tris.tolist()):
        if not valid[t]:
            continue
        for x, y in ((i, j), (j, k), (k, i)):
            edges.setdefault((x, y) if x < y else (y, x), []).append(t)
    seen = np.zeros(len(tris), dtype=bool)
    seen[~valid] = True
    regions = []
    for seed in range(len(tris)):
        if seen[seed]:
            continue
        n0, p0 = normals[seed], a[seed]
        members, queue = [], deque([seed])
        seen[seed] = True
        while queue:
            t = queue.popleft()
            members.append(t)
            i, j, k = tris[t]
            for x, y in ((i, j), (j, k), (k, i)):
                for other in edges.get((x, y) if x < y else (y, x), ()):
                    if seen[other] or float(normals[other] @ n0) < NORMAL_COS:
                        continue
                    if max(abs(float((points[v] - p0) @ n0)) for v in tris[other]) > plane_tol:
                        continue
                    seen[other] = True
                    queue.append(other)
        regions.append((np.array(members, dtype=np.int64), area2[members].sum() / 2.0))
    return regions, normals


def _planes(points, tris, normals, regions, plane_tol):
    """Regions grouped by the plane they lie in (same normal and offset),
    connected or not, in seed order. Single-triangle slivers are dropped."""
    groups = []  # (normal, offset, [(members, area)])
    for members, area in regions:
        if len(members) < 2:
            continue
        n = normals[members].mean(axis=0)
        length = np.linalg.norm(n)
        if length <= 0:
            continue
        n = n / length
        offset = float(points[tris[members]].reshape(-1, 3).mean(axis=0) @ n)
        for gn, go, items in groups:
            if float(gn @ n) >= NORMAL_COS and abs(go - offset) <= plane_tol:
                items.append((members, area))
                break
        else:
            groups.append((n, offset, [(members, area)]))
    return [items for _, _, items in groups]


def _loops(tris):
    """Boundary loops of a triangle set, as vertex index lists."""
    directed = set()
    for i, j, k in tris.tolist():
        directed.update(((i, j), (j, k), (k, i)))
    boundary = sorted((x, y) for x, y in directed if (y, x) not in directed)
    following = {}
    for x, y in boundary:
        following.setdefault(x, []).append(y)
    loops, used = [], set()
    for start, nxt in boundary:
        if (start, nxt) in used:
            continue
        loop, x, y = [start], start, nxt
        while True:
            used.add((x, y))
            if y == start:
                break
            loop.append(y)
            candidates = [z for z in following.get(y, ()) if (y, z) not in used]
            if not candidates or len(loop) > len(boundary):
                loop = None
                break
            x, y = y, candidates[0]
        if loop and len(loop) >= 3:
            loops.append(loop)
    return loops


def _shoelace(pts):
    x, y = pts[:, 0], pts[:, 1]
    return 0.5 * float(np.dot(x, np.roll(y, -1)) - np.dot(y, np.roll(x, -1)))


def _classify(pts, tol):
    """Circle or slot fitted to a closed 2D loop, else None."""
    if len(pts) < 6:
        return None
    x, y = pts[:, 0], pts[:, 1]
    matrix = np.column_stack([x, y, np.ones_like(x)])
    rhs = -(x * x + y * y)
    try:
        (d, e, f), *_ = np.linalg.lstsq(matrix, rhs, rcond=None)
    except np.linalg.LinAlgError:
        return None
    cx, cy = -d / 2.0, -e / 2.0
    r2 = cx * cx + cy * cy - f
    if r2 > 0:
        r = math.sqrt(r2)
        deviation = float(np.max(np.abs(np.hypot(x - cx, y - cy) - r)))
        if r >= MIN_RADIUS_MM and deviation <= max(0.02 * r, tol):
            return dict(kind="circle", c=[cx, cy], r=r)
    # Slot: principal axis, width across it, ends as semicircles.
    centre = pts.mean(axis=0)
    _, _, vt = np.linalg.svd(pts - centre, full_matrices=False)
    major, minor = vt[0], vt[1]
    if major[0] < 0 or (abs(major[0]) < 1e-12 and major[1] < 0):
        major = -major
    minor = np.array([-major[1], major[0]])
    t = (pts - centre) @ major
    s = (pts - centre) @ minor
    r = (float(s.max()) - float(s.min())) / 2.0
    mid = (float(s.max()) + float(s.min())) / 2.0
    lo, hi = float(t.min()) + r, float(t.max()) - r
    if r < MIN_RADIUS_MM or hi - lo < 0.1 * r:
        return None
    p = centre + major * lo + minor * mid
    q = centre + major * hi + minor * mid
    seg = q - p
    along = np.clip(((pts - p) @ seg) / float(seg @ seg), 0.0, 1.0)
    nearest = p + along[:, None] * seg
    deviation = float(np.max(np.abs(np.linalg.norm(pts - nearest, axis=1) - r)))
    if deviation > max(0.03 * r, tol):
        return None
    return dict(kind="slot", p=[float(p[0]), float(p[1])], q=[float(q[0]), float(q[1])], r=r)


def _rdp(pts, tol):
    if len(pts) <= 2:
        return pts
    start, end = pts[0], pts[-1]
    seg = end - start
    seg_len = float(np.linalg.norm(seg))
    if seg_len <= 1e-12:
        dists = np.linalg.norm(pts - start, axis=1)
    else:
        rel = pts - start
        dists = np.abs(rel[:, 0] * seg[1] - rel[:, 1] * seg[0]) / seg_len
    idx = int(np.argmax(dists))
    if dists[idx] <= tol:
        return pts[[0, -1]]
    left = _rdp(pts[: idx + 1], tol)
    right = _rdp(pts[idx:], tol)
    return np.vstack([left[:-1], right])


def _simplify_polygon(pts, tol, max_pts=24):
    if len(pts) <= 4:
        return pts
    # Split at the farthest pair so closed-loop RDP is rotationally consistent.
    far = int(np.argmax(np.linalg.norm(pts - pts[0], axis=1)))
    if far == 0 or far == len(pts) - 1:
        far = len(pts) // 2
    first = _rdp(pts[: far + 1], tol)
    second = _rdp(np.vstack([pts[far:], pts[:1]]), tol)
    out = np.vstack([first[:-1], second[:-1]])
    if len(out) > max_pts:
        step = len(out) / max_pts
        out = out[[int(i * step) for i in range(max_pts)]]
    return out


def _polygon_opening(pts, tol):
    """Generic 2D polygon opening for any non-circular/non-stadium loop."""
    if len(pts) < 3:
        return None
    w = float(pts[:, 0].max() - pts[:, 0].min())
    h = float(pts[:, 1].max() - pts[:, 1].min())
    if min(w, h) < 2.0 * MIN_RADIUS_MM or abs(_shoelace(pts)) < (2.0 * MIN_RADIUS_MM) ** 2 * 0.5:
        return None
    simplified = _simplify_polygon(pts, max(tol, 0.02))
    if len(simplified) < 3:
        return None
    return dict(kind="polygon", pts=[[float(p[0]), float(p[1])] for p in simplified])


def _hull_indices(pts):
    """2D convex hull vertex indices (Andrew's monotone chain) in CCW order."""
    order = sorted(range(len(pts)), key=lambda i: (float(pts[i, 0]), float(pts[i, 1])))
    if len(order) <= 2:
        return order

    def cross2(o, a, b):
        return float((pts[a, 0] - pts[o, 0]) * (pts[b, 1] - pts[o, 1])
                     - (pts[a, 1] - pts[o, 1]) * (pts[b, 0] - pts[o, 0]))

    lower = []
    for i in order:
        while len(lower) >= 2 and cross2(lower[-2], lower[-1], i) <= 0:
            lower.pop()
        lower.append(i)
    upper = []
    for i in reversed(order):
        while len(upper) >= 2 and cross2(upper[-2], upper[-1], i) <= 0:
            upper.pop()
        upper.append(i)
    return lower[:-1] + upper[:-1]


def _boundary_concavities(pts, tol):
    """Open-ended pockets/slots on the outer boundary, closed by their hull chord."""
    n = len(pts)
    if n < 6:
        return []
    hull = _hull_indices(pts)
    if len(hull) < 3:
        return []
    # Ensure hull order follows the loop orientation.
    if _shoelace(pts) < 0:
        pts = pts[::-1]
        hull = _hull_indices(pts)
    face_span = max(float(pts[:, 0].max() - pts[:, 0].min()), float(pts[:, 1].max() - pts[:, 1].min()))
    outline = abs(_shoelace(pts))
    out = []
    for k in range(len(hull)):
        a, b = hull[k], hull[(k + 1) % len(hull)]
        arc = []
        idx = a
        while True:
            arc.append(idx)
            if idx == b or len(arc) > n:
                break
            idx = (idx + 1) % n
        if len(arc) < 4 or len(arc) > n // 2 + 2:
            continue
        chord = pts[b] - pts[a]
        clen = float(np.linalg.norm(chord))
        if clen <= 1e-12:
            continue
        unit = chord / clen
        rel = pts[arc] - pts[a]
        dists = np.abs(rel[:, 0] * unit[1] - rel[:, 1] * unit[0])
        # Split into contiguous runs strictly inside the hull edge so collinear
        # edge vertices (or multiple notches along one straight edge) are trimmed.
        i = 0
        while i < len(arc):
            if dists[i] <= tol:
                i += 1
                continue
            start = max(i - 1, 0)
            j = i
            while j < len(arc) and dists[j] > tol:
                j += 1
            end = min(j, len(arc) - 1)
            i = j + 1
            pocket = pts[arc[start : end + 1]]
            if len(pocket) < 4:
                continue
            mouth = float(np.linalg.norm(pocket[-1] - pocket[0]))
            depth = float(np.max(dists[start : end + 1]))
            area = abs(_shoelace(pocket))
            if mouth < 2.0 * MIN_RADIUS_MM or mouth > 0.4 * face_span:
                continue
            if depth < 2.0 * MIN_RADIUS_MM or area > 0.4 * outline:
                continue
            opened = _polygon_opening(pocket, tol)
            if opened is not None:
                out.append(opened)
    return out


def _opening_key(o):
    if o["kind"] == "circle":
        return (o["c"][0], o["c"][1], o["r"])
    if o["kind"] == "slot":
        return ((o["p"][0] + o["q"][0]) / 2, (o["p"][1] + o["q"][1]) / 2, o["r"])
    pts = o["pts"]
    return (sum(p[0] for p in pts) / len(pts), sum(p[1] for p in pts) / len(pts), float(len(pts)))


def _rounded(o):
    if o["kind"] == "circle":
        return dict(kind="circle", c=[_round(v) for v in o["c"]], r=_round(o["r"]))
    if o["kind"] == "slot":
        return dict(kind="slot", p=[_round(v) for v in o["p"]], q=[_round(v) for v in o["q"]], r=_round(o["r"]))
    return dict(kind="polygon", pts=[[_round(v) for v in p] for p in o["pts"]])


def _part_boxes(points, tris, grid_n=6):
    """Coarse 3D AABB decomposition of a part's mesh for interference checks."""
    if not len(tris):
        return []
    bmin = points.min(axis=0)
    bmax = points.max(axis=0)
    span = np.maximum(bmax - bmin, 1e-3)
    cell = span / grid_n
    a, b, c = points[tris[:, 0]], points[tris[:, 1]], points[tris[:, 2]]
    samples = np.concatenate([a, b, c, (a + b + c) / 3.0, (a + b) / 2.0, (b + c) / 2.0, (c + a) / 2.0], axis=0)
    idx = np.clip(np.floor((samples - bmin) / cell).astype(np.int64), 0, grid_n - 1)
    occ = np.zeros((grid_n, grid_n, grid_n), dtype=bool)
    occ[idx[:, 0], idx[:, 1], idx[:, 2]] = True
    boxes = []
    # Merge contiguous occupied cells along X to keep the box list compact.
    for iy in range(grid_n):
        for iz in range(grid_n):
            ix = 0
            while ix < grid_n:
                if not occ[ix, iy, iz]:
                    ix += 1
                    continue
                end = ix + 1
                while end < grid_n and occ[end, iy, iz]:
                    end += 1
                lo = bmin + np.array([ix, iy, iz]) * cell
                hi = bmin + np.array([end, iy + 1, iz + 1]) * cell
                boxes.append(dict(min=[_round(v, 3) for v in lo], max=[_round(v, 3) for v in hi]))
                ix = end
    return boxes


def part_faces(shape, name, *, include_boxes=False):
    """Mounting faces of one placed part."""
    points, tris, diag = _mesh(shape)
    if not len(tris):
        return ([], []) if include_boxes else []
    plane_tol = max(diag * 2e-5, 1e-3)
    fit_tol = max(diag * 2e-4, 0.02)
    regions, normals = _regions(points, tris, plane_tol)
    faces = []
    for group in _planes(points, tris, normals, regions, plane_tol):
        weights = np.concatenate([
            np.linalg.norm(np.cross(points[tris[m, 1]] - points[tris[m, 0]],
                                    points[tris[m, 2]] - points[tris[m, 0]]), axis=1)
            for m, _ in group])
        members_all = np.concatenate([m for m, _ in group])
        normal = (normals[members_all] * weights[:, None]).sum(axis=0)
        length = np.linalg.norm(normal)
        if length <= 0:
            continue
        normal /= length
        u, v = _frame(normal)
        origin = points[tris[members_all]].reshape(-1, 3).mean(axis=0)
        openings = []
        # Each piece has its own outline; their openings share one frame, so a
        # land split by a groove or relief still seats as one mounting face.
        for members, _ in group:
            loops = []
            for loop in _loops(tris[members]):
                rel = points[loop] - origin
                pts = np.column_stack([rel @ u, rel @ v])
                loops.append((abs(_shoelace(pts)), pts))
            if not loops:
                continue
            loops.sort(key=lambda item: -item[0])
            outline = loops[0][0]
            for enclosed, pts in loops[1:]:
                if enclosed > 0.8 * outline:
                    continue
                fitted = _classify(pts, fit_tol) or _polygon_opening(pts, fit_tol)
                if fitted is not None:
                    openings.append(fitted)
            openings.extend(_boundary_concavities(loops[0][1], fit_tol))
        if not openings:
            continue
        openings.sort(key=_opening_key)
        faces.append(dict(
            label=f"{name} {_direction_word(normal)} face",
            normal=[_round(c) for c in normal],
            u=[_round(c) for c in u],
            origin=[_round(c) for c in origin],
            area=_round(sum(area for _, area in group), 3),
            openings=[_rounded(o) for o in openings[:MAX_OPENINGS]],
        ))
    faces.sort(key=lambda f: (-len(f["openings"]), -f["area"], f["normal"], f["origin"]))
    faces = faces[:MAX_FACES]
    if include_boxes:
        return faces, _part_boxes(points, tris)
    return faces


def mount_features(placed):
    """``placed``: [(name, shape)] -> {"faces": [...], "boxes": [...]} over all parts, sorted."""
    faces = []
    boxes = []
    for name, shape in placed:
        part_f, part_b = part_faces(shape, name, include_boxes=True)
        faces.extend(part_f)
        boxes.extend(part_b)
    faces.sort(key=lambda f: (-len(f["openings"]), -f["area"], f["label"], f["normal"], f["origin"]))
    return dict(faces=faces[:MAX_FACES], boxes=boxes)
