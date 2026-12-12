"""Three-way reconcile of a mesh-edited STL against a new builder export.

base   = the builder export the user edits were made on
ours   = base plus the user's mesh edits
theirs = a newer builder export (possibly translated)

Two exports of the same builder give identical triangles where geometry did not
change, so changed regions are found by exact triangle matching. Changed regions
are replaced in ours with the builder's geometry only when no user edit overlaps
them, or when theirs reproduces that edit. Everything is numpy plus manifold3d.
"""
from __future__ import annotations

import os
import time
import uuid

import numpy as np

from .errors import DomainError

QUANT_MM = 1e-4
MIN_ALIGN_FRACTION = 0.3
OVERLAP_MM = 0.01
OUTSIDE_SHRINK_MM = 0.05
INSIDE_SHRINK_MM = 0.3
OUTSIDE_TOLERANCE_MM = 1e-3
SIMPLIFY_MM = 1e-4
_SHIFTS = (0.0, 0.25, 0.5, 0.75)
_STL_RECORD = np.dtype([("n", "<f4", 3), ("v", "<f4", (3, 3)), ("a", "<u2")])


# --------------------------------------------------------------------------- io

class Mesh:
    def __init__(self, verts, tris):
        self.verts = np.ascontiguousarray(verts, dtype=np.float64)
        self.tris = np.ascontiguousarray(tris, dtype=np.int64)

    def corners(self, offset=None):
        verts = self.verts if offset is None else self.verts + offset
        return verts[self.tris]


def read_stl(path):
    with open(path, "rb") as handle:
        raw = handle.read()
    if len(raw) < 84:
        raise DomainError("INVALID_REQUEST", f"{path} is not a binary STL")
    count = int(np.frombuffer(raw, dtype="<u4", count=1, offset=80)[0])
    if len(raw) != 84 + 50 * count:
        raise DomainError("INVALID_REQUEST", f"{path} is not a binary STL")
    if count == 0:
        raise DomainError("INVALID_REQUEST", f"{path} contains no triangles")
    record = np.frombuffer(raw, dtype=_STL_RECORD, count=count, offset=84)
    flat = record["v"].reshape(-1, 3) + np.float32(0.0)  # fold -0.0 into 0.0
    verts, inverse = np.unique(flat, axis=0, return_inverse=True)
    return Mesh(verts, np.asarray(inverse).reshape(-1, 3))


def write_stl(path, corners):
    corners = np.asarray(corners, dtype=np.float32)
    normal = np.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0])
    length = np.linalg.norm(normal, axis=1, keepdims=True)
    normal = np.divide(normal, length, out=np.zeros_like(normal), where=length > 0)
    record = np.zeros(len(corners), dtype=_STL_RECORD)
    record["n"] = normal
    record["v"] = corners
    header = b"cadpad reconcile".ljust(80, b" ")
    temp = f"{path}.{uuid.uuid4().hex}.tmp"
    with open(temp, "wb") as handle:
        handle.write(header)
        handle.write(np.uint32(len(corners)).tobytes())
        handle.write(record.tobytes())
    os.replace(temp, path)


# ------------------------------------------------------------------- alignment

def _mix(q):
    with np.errstate(over="ignore"):
        q = q.astype(np.uint64)
        h = (q[:, 0] * np.uint64(0x9E3779B97F4A7C15)
             + q[:, 1] * np.uint64(0xC2B2AE3D27D4EB4F)
             + q[:, 2] * np.uint64(0x165667B19E3779F9))
        h ^= h >> np.uint64(29)
        h *= np.uint64(0xBF58476D1CE4E5B9)
        h ^= h >> np.uint64(32)
    return h


class VertexIndex:
    """Vertex lookup tolerant of float noise: four shifted quantisation grids
    guarantee a common cell for any noise below an eighth of a cell."""

    def __init__(self, verts):
        self.grids = []
        for shift in _SHIFTS:
            keys = _mix(np.floor(verts / QUANT_MM + shift).astype(np.int64))
            order = np.argsort(keys, kind="stable")
            self.grids.append((keys[order], order))

    def lookup(self, points):
        found = np.full(len(points), -1, dtype=np.int64)
        for shift, (sorted_keys, order) in zip(_SHIFTS, self.grids):
            keys = _mix(np.floor(points / QUANT_MM + shift).astype(np.int64))
            pos = np.minimum(np.searchsorted(sorted_keys, keys), len(sorted_keys) - 1)
            hit = (sorted_keys[pos] == keys) & (found < 0)
            found[hit] = order[pos[hit]]
        return found


def _tri_keys(ids):
    return _mix(np.sort(ids, axis=1).astype(np.int64))


def _areas(mesh):
    corners = mesh.corners()
    return 0.5 * np.linalg.norm(np.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0]), axis=1)


def _score(base, base_keys, index, theirs, offset):
    """Map theirs vertices into the base id space and return the matched share.

    The share is matched surface area over the smaller mesh's total area, so a
    change that adds many small triangles (a threaded hole in a plain block)
    does not hide an exact match of everything else."""
    ids = index.lookup(theirs.verts + offset)
    fresh = len(base.verts) + np.arange(len(ids))
    mapped = np.where(ids >= 0, ids, fresh)
    keys = _tri_keys(mapped[theirs.tris])
    areas = _areas(theirs)
    total = min(float(areas.sum()), float(_areas(base).sum()))
    matched = float(areas[np.isin(keys, base_keys)].sum())
    return (matched / total if total > 0 else 0.0), mapped, keys


def _snap(offset):
    for decimals in range(5):
        rounded = np.round(offset, decimals)
        if np.abs(rounded - offset).max() < 1e-4:
            return rounded
    return offset


def align(base, theirs):
    base_keys = _tri_keys(base.tris)
    index = VertexIndex(base.verts)
    bb, tb = base.verts, theirs.verts
    candidates = [np.zeros(3), bb.min(0) - tb.min(0), bb.max(0) - tb.max(0),
                  (bb.min(0) + bb.max(0)) / 2 - (tb.min(0) + tb.max(0)) / 2, bb.mean(0) - tb.mean(0)]
    best = None
    seen = set()
    for candidate in candidates:
        marker = tuple(np.round(candidate, 5))
        if marker in seen:
            continue
        seen.add(marker)
        fraction = _score(base, base_keys, index, theirs, candidate)[0]
        if best is None or fraction > best[0] + 1e-12:
            best = (fraction, candidate)
    fraction, offset = best
    if fraction >= MIN_ALIGN_FRACTION:
        # Refine from matched vertices, then snap to a nice value.
        ids = index.lookup(tb + offset)
        hit = ids >= 0
        if hit.any():
            offset = offset + np.median(bb[ids[hit]] - (tb[hit] + offset), axis=0)
        offset = _snap(offset)
    fraction, mapped, keys = _score(base, base_keys, index, theirs, offset)
    return offset, fraction, mapped, keys, base_keys


# ------------------------------------------------------------------ components

def _components(count, a, b):
    labels = np.arange(count)
    if len(a) == 0:
        return labels
    while True:
        low = np.minimum(labels[a], labels[b])
        new = labels.copy()
        np.minimum.at(new, a, low)
        np.minimum.at(new, b, low)
        new = new[new]
        if np.array_equal(new, labels):
            return labels
        labels = new


def _overlap_edges(lo, hi):
    rows, cols = [], []
    step = max(1, 4_000_000 // max(1, len(lo)))
    for start in range(0, len(lo), step):
        stop = min(len(lo), start + step)
        hit = np.all((lo[start:stop, None, :] <= hi[None, :, :]) & (hi[start:stop, None, :] >= lo[None, :, :]), axis=2)
        i, j = np.nonzero(hit)
        keep = (i + start) < j
        rows.append(i[keep] + start)
        cols.append(j[keep])
    return np.concatenate(rows), np.concatenate(cols)


def _merge_boxes(lo, hi):
    while True:
        count = len(lo)
        i, j = _overlap_edges(lo, hi)
        labels = _components(count, i, j)
        unique, inverse = np.unique(labels, return_inverse=True)
        if len(unique) == count:
            return lo, hi
        new_lo = np.full((len(unique), 3), np.inf)
        new_hi = np.full((len(unique), 3), -np.inf)
        np.minimum.at(new_lo, inverse, lo)
        np.maximum.at(new_hi, inverse, hi)
        lo, hi = new_lo, new_hi


def find_clusters(base, theirs, theirs_corners, base_keys, theirs_keys, mapped, margin):
    base_changed = ~np.isin(base_keys, theirs_keys)
    theirs_changed = ~np.isin(theirs_keys, base_keys)
    theirs_tris = theirs_changed.nonzero()[0]
    base_tris = base_changed.nonzero()[0]
    base_corners = base.corners()
    ignored = 0
    if len(base_tris):
        same = _on_surface(base_corners[base_tris], theirs_corners)
        ignored += int(same.sum())
        base_tris = base_tris[~same]
    if len(theirs_tris):
        same = _on_surface(theirs_corners[theirs_tris], base_corners)
        ignored += int(same.sum())
        theirs_tris = theirs_tris[~same]
    if not len(theirs_tris) and not len(base_tris):
        return None, ignored
    ids = np.concatenate([base.tris[base_tris], mapped[theirs.tris[theirs_tris]]])
    corners = np.concatenate([base_corners[base_tris], theirs_corners[theirs_tris]])
    unique, local = np.unique(ids, return_inverse=True)
    local = local.reshape(-1, 3)
    a = np.concatenate([local[:, 0], local[:, 1]])
    b = np.concatenate([local[:, 1], local[:, 2]])
    labels = _components(len(unique), a, b)[local[:, 0]]
    _, cluster = np.unique(labels, return_inverse=True)
    count = int(cluster.max()) + 1
    lo = np.full((count, 3), np.inf)
    hi = np.full((count, 3), -np.inf)
    np.minimum.at(lo, cluster, corners.min(1))
    np.maximum.at(hi, cluster, corners.max(1))
    lo, hi = _merge_boxes(lo - margin, hi + margin)
    order = np.lexsort((lo[:, 2], lo[:, 1], lo[:, 0]))
    return (lo[order], hi[order]), ignored


_SURFACE_SAMPLES = np.array([[1 / 3, 1 / 3, 1 / 3], [0.6, 0.2, 0.2], [0.2, 0.6, 0.2], [0.2, 0.2, 0.6]])
SURFACE_TOLERANCE_MM = 1e-4
NORMAL_AGREEMENT = 0.999


def _unit_normals(tris):
    n = np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0])
    length = np.linalg.norm(n, axis=1, keepdims=True)
    return np.divide(n, length, out=np.zeros_like(n), where=length > 1e-12), length[:, 0]


def _on_surface(tris, other):
    """True for triangles lying on the other mesh's surface with the same
    orientation: re-triangulation of an unchanged face, not a geometric change."""
    normals, length = _unit_normals(tris)
    samples = np.einsum("sk,tkc->tsc", _SURFACE_SAMPLES, tris).reshape(-1, 3)
    grid = TriGrid(other, SURFACE_TOLERANCE_MM)
    distance, nearest = grid.query(samples, True)
    other_normals, _ = _unit_normals(other[np.maximum(nearest, 0)])
    agree = (nearest >= 0) & (distance <= SURFACE_TOLERANCE_MM) & \
        ((np.repeat(normals, len(_SURFACE_SAMPLES), axis=0) * other_normals).sum(1) > NORMAL_AGREEMENT)
    return agree.reshape(-1, len(_SURFACE_SAMPLES)).all(1) | (length <= 1e-12)



# ------------------------------------------------------------ distance queries

def point_tri_dist(p, t):
    a, b, c = t[:, 0], t[:, 1], t[:, 2]
    best = np.full(len(p), np.inf)
    for u, v in ((a, b), (b, c), (c, a)):
        e = v - u
        w = p - u
        ee = (e * e).sum(1)
        s = np.divide((w * e).sum(1), ee, out=np.zeros_like(ee), where=ee > 0)
        s = np.clip(s, 0.0, 1.0)
        best = np.minimum(best, np.linalg.norm(w - s[:, None] * e, axis=1))
    n = np.cross(b - a, c - a)
    nn = (n * n).sum(1)
    ok = nn > 1e-18
    inv = np.divide(1.0, nn, out=np.zeros_like(nn), where=ok)
    ap = p - a
    v = (np.cross(ap, c - a) * n).sum(1) * inv
    w = (np.cross(b - a, ap) * n).sum(1) * inv
    inside = ok & (v >= 0) & (w >= 0) & (v + w <= 1)
    plane = np.abs((ap * n).sum(1)) * np.sqrt(inv)
    return np.where(inside, plane, best)


class TriGrid:
    """Uniform grid holding every triangle in each cell its padded bbox touches,
    so any triangle within `pad` of a point is a candidate in the point's cell."""

    def __init__(self, tris, pad):
        self.tris, self.pad = tris, pad
        if not len(tris):
            self.cells, self.owner = np.zeros(0, dtype=np.int64), np.zeros(0, dtype=np.int64)
            self.origin, self.cell, self.dims = np.zeros(3), 1.0, np.ones(3, dtype=np.int64)
            return
        lo = tris.min(1) - pad
        hi = tris.max(1) + pad
        cell = max(2.0 * float(np.median((hi - lo).max(1))), 4.0 * pad, 1e-3)
        origin = lo.min(0)
        while True:
            ilo = np.floor((lo - origin) / cell).astype(np.int64)
            ihi = np.floor((hi - origin) / cell).astype(np.int64)
            span = ihi - ilo + 1
            per = span.prod(1)
            if per.sum() <= 12_000_000:
                break
            cell *= 2.0
        self.origin, self.cell = origin, cell
        self.dims = ihi.max(0) + 1
        total = int(per.sum())
        owner = np.repeat(np.arange(len(tris)), per)
        local = np.arange(total) - np.repeat(np.cumsum(per) - per, per)
        s = span[owner]
        cx = ilo[owner, 0] + local % s[:, 0]
        cy = ilo[owner, 1] + (local // s[:, 0]) % s[:, 1]
        cz = ilo[owner, 2] + local // (s[:, 0] * s[:, 1])
        ids = (cx * self.dims[1] + cy) * self.dims[2] + cz
        order = np.argsort(ids, kind="stable")
        self.cells, self.owner = ids[order], owner[order]

    def query(self, points, with_index=False):
        """Distance to the nearest triangle when it is within pad, else inf.
        With with_index, also the nearest triangle index (-1 when none)."""
        result = np.full(len(points), np.inf)
        nearest = np.full(len(points), -1, dtype=np.int64)
        if not len(points):
            return (result, nearest) if with_index else result
        cell = np.floor((points - self.origin) / self.cell).astype(np.int64)
        valid = np.all((cell >= 0) & (cell < self.dims), axis=1)
        ids = (cell[:, 0] * self.dims[1] + cell[:, 1]) * self.dims[2] + cell[:, 2]
        start = np.searchsorted(self.cells, ids, "left")
        count = np.where(valid, np.searchsorted(self.cells, ids, "right") - start, 0)
        cumulative = np.cumsum(count)
        first = 0
        while first < len(points):
            base = cumulative[first - 1] if first else 0
            last = int(np.searchsorted(cumulative, base + 3_000_000, "right"))
            last = max(last, first + 1)
            rows = np.arange(first, last)
            n = count[rows]
            if n.sum():
                point = np.repeat(rows, n)
                offset = np.arange(int(n.sum())) - np.repeat(np.cumsum(n) - n, n)
                tri = self.owner[start[point] + offset]
                distance = point_tri_dist(points[point], self.tris[tri])
                np.minimum.at(result, point, distance)
                if with_index:
                    best = distance <= result[point]
                    nearest[point[best]] = tri[best]
            first = last
        return (result, nearest) if with_index else result


def max_distance(points, grid, cutoff):
    """Largest point-to-mesh distance; exact when <= cutoff, best effort above."""
    if not len(points):
        return 0.0
    if not len(grid.tris):
        return 1e6
    d = grid.query(points)
    bad = ~(d <= cutoff)
    worst = float(d[~bad].max()) if (~bad).any() else 0.0
    if bad.any():
        sample = points[bad][:64]
        far = np.full(len(sample), np.inf)
        for start in range(0, len(grid.tris), 20000):
            chunk = grid.tris[start:start + 20000]
            pairs_p = np.repeat(sample, len(chunk), axis=0)
            pairs_t = np.tile(chunk, (len(sample), 1, 1))
            far = np.minimum(far, point_tri_dist(pairs_p, pairs_t).reshape(len(sample), len(chunk)).min(1))
        worst = max(worst, float(far.max()))
    return worst


def sample_surface(tris, count, rng, weights=None):
    a, b, c = tris[:, 0], tris[:, 1], tris[:, 2]
    if weights is None:
        weights = 0.5 * np.linalg.norm(np.cross(b - a, c - a), axis=1)
    total = float(weights.sum())
    if total <= 0 or not len(tris):
        return tris.mean(1)
    cumulative = np.cumsum(weights)
    pick = np.minimum(np.searchsorted(cumulative, rng.random(count) * total), len(tris) - 1)
    r1 = np.sqrt(rng.random(count))[:, None]
    r2 = rng.random(count)[:, None]
    return a[pick] * (1 - r1) + b[pick] * r1 * (1 - r2) + c[pick] * r1 * r2


def _in_any(points, lo, hi):
    inside = np.zeros(len(points), dtype=bool)
    for l, h in zip(lo, hi):
        inside |= np.all((points >= l) & (points <= h), axis=1)
    return inside


def _near_boxes(tris, lo, hi, pad):
    """Triangles whose bbox touches any box (grown by pad)."""
    tmin, tmax = tris.min(1), tris.max(1)
    keep = np.zeros(len(tris), dtype=bool)
    for l, h in zip(lo, hi):
        keep |= np.all((tmin <= h + pad) & (tmax >= l - pad), axis=1)
    return tris[keep]


class SurfaceSampler:
    def __init__(self, corners):
        self.corners = corners
        self.tmin, self.tmax = corners.min(1), corners.max(1)

    def in_box(self, lo, hi, count, rng):
        hit = np.nonzero(np.all((self.tmin <= hi) & (self.tmax >= lo), axis=1))[0]
        if not len(hit):
            return np.zeros((0, 3))
        tris = self.corners[hit]
        extent = self.tmax[hit] - self.tmin[hit]
        overlap = np.minimum(self.tmax[hit], hi) - np.maximum(self.tmin[hit], lo)
        fraction = np.where(extent > 1e-12, np.clip(overlap / np.maximum(extent, 1e-12), 0, 1), 1.0).prod(1)
        area = 0.5 * np.linalg.norm(np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0]), axis=1)
        points = np.concatenate([sample_surface(tris, count * 2, rng, area * fraction), tris.reshape(-1, 3)])
        inside = np.all((points >= lo) & (points <= hi), axis=1)
        return points[inside]


# -------------------------------------------------------------------- manifold

def _manifold_module():
    try:
        import manifold3d
    except ImportError as error:
        raise DomainError("UNSUPPORTED_OPERATION", "manifold3d is not installed") from error
    return manifold3d


def _status_ok(m3, manifold):
    try:
        return "NoError" in str(manifold.status())
    except Exception:
        return True


def to_manifold(m3, verts, tris, label):
    tris = np.asarray(tris, dtype=np.int64)
    corners = verts[tris]
    volume = np.einsum("ij,ij->", corners[:, 0], np.cross(corners[:, 1], corners[:, 2])) / 6.0
    if volume < 0:
        tris = tris[:, ::-1]
    mesh = m3.Mesh(vert_properties=np.ascontiguousarray(verts, dtype=np.float32),
                   tri_verts=np.ascontiguousarray(tris, dtype=np.uint32))
    manifold = m3.Manifold(mesh)
    if not _status_ok(m3, manifold) or manifold.is_empty():
        raise DomainError("BUILD_FAILED", f"{label} is not a valid manifold mesh")
    return manifold


def _box(m3, lo, hi):
    return m3.Manifold.cube(tuple(float(x) for x in (hi - lo)), False).translate(tuple(float(x) for x in lo))


def _genus(manifold):
    return int(manifold.genus())


def apply_clusters(m3, start, theirs_m, lo, hi):
    result = start
    for l, h in zip(lo, hi):
        grown = _box(m3, l - OVERLAP_MM, h + OVERLAP_MM)
        result = (result - _box(m3, l, h)) + (theirs_m ^ grown)
    return result


def extract(manifold):
    mesh = manifold.to_mesh()
    verts = np.asarray(mesh.vert_properties, dtype=np.float64)[:, :3]
    tris = np.asarray(mesh.tri_verts, dtype=np.int64)
    return verts, tris


def watertight(tris, vertex_count):
    if not len(tris):
        return False
    n = np.int64(vertex_count)
    forward = np.concatenate([tris[:, 0] * n + tris[:, 1], tris[:, 1] * n + tris[:, 2], tris[:, 2] * n + tris[:, 0]])
    reverse = np.concatenate([tris[:, 1] * n + tris[:, 0], tris[:, 2] * n + tris[:, 1], tris[:, 0] * n + tris[:, 2]])
    forward.sort()
    reverse.sort()
    return bool(np.array_equal(forward, reverse) and (forward[1:] != forward[:-1]).all())


def remove_degenerate(verts, tris):
    corners = verts[tris]
    area = 0.5 * np.linalg.norm(np.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0]), axis=1)
    bad = (area < 1e-10) | (tris[:, 0] == tris[:, 1]) | (tris[:, 1] == tris[:, 2]) | (tris[:, 0] == tris[:, 2])
    if not bad.any():
        return tris, 0
    kept = tris[~bad]
    if not watertight(kept, len(verts)):
        return tris, 0
    return kept, int(bad.sum())


# ------------------------------------------------------------------- reconcile

class _Laps:
    def __init__(self):
        self.values = {}
        self.extra = {}
        self.mark = time.perf_counter()

    def lap(self, name):
        now = time.perf_counter()
        self.values[name] = round((now - self.mark) * 1000.0, 1)
        self.mark = now


def _parse_boxes(raw):
    boxes = []
    for entry in raw or []:
        boxes.append(np.array(entry, dtype=np.float64).reshape(2, 3))
    return boxes


# ---------------------------------------------------------------- step regions

MOVED_TOLERANCE_MM = 1e-4
SAMPLE_AREA_MM2 = 0.25
MAX_SAMPLES_PER_TRI = 2000
MAX_SAMPLES_PER_SET = 200_000
REGION_CELL_MM = 1.0
REGION_GROW_MM = 0.3
MAX_REGION_BOXES = 256

_NEIGHBOURS = np.array([(dx, dy, dz) for dx in (-1, 0, 1) for dy in (-1, 0, 1) for dz in (-1, 0, 1)
                        if (dx, dy, dz) > (0, 0, 0)], dtype=np.int64)


def _surface_points(tris, rng):
    """Points on triangles: about one per SAMPLE_AREA_MM2 plus vertices and centroids."""
    extra = np.concatenate([tris.reshape(-1, 3), tris.mean(1)])
    area = 0.5 * np.linalg.norm(np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0]), axis=1)
    counts = np.minimum(np.ceil(area / SAMPLE_AREA_MM2), MAX_SAMPLES_PER_TRI).astype(np.int64)
    total = int(counts.sum())
    if total > MAX_SAMPLES_PER_SET:
        counts = (counts * (MAX_SAMPLES_PER_SET / total)).astype(np.int64)
        total = int(counts.sum())
    if not total:
        return extra
    owner = np.repeat(np.arange(len(tris)), counts)
    r1 = np.sqrt(rng.random(total))[:, None]
    r2 = rng.random(total)[:, None]
    a, b, c = tris[owner, 0], tris[owner, 1], tris[owner, 2]
    return np.concatenate([extra, a * (1 - r1) + b * r1 * (1 - r2) + c * r1 * r2])


def _moved_points(tris, other, rng):
    """Points of `tris` farther than MOVED_TOLERANCE_MM from the other surface."""
    if not len(tris):
        return np.zeros((0, 3))
    points = _surface_points(tris, rng)
    if not len(other):
        return points
    distance = TriGrid(other, MOVED_TOLERANCE_MM).query(points)
    return points[~(distance <= MOVED_TOLERANCE_MM)]


def _cluster_points(points):
    """Boxes (lo, hi) around spatially connected groups of points, grown slightly."""
    if not len(points):
        return []
    cells = np.floor(points / REGION_CELL_MM).astype(np.int64)
    unique, inverse = np.unique(cells, axis=0, return_inverse=True)
    inverse = np.asarray(inverse).reshape(-1)
    origin = unique.min(0) - 1
    dims = unique.max(0) - origin + 2
    keys = ((unique[:, 0] - origin[0]) * dims[1] + (unique[:, 1] - origin[1])) * dims[2] + (unique[:, 2] - origin[2])
    order = np.argsort(keys)
    sorted_keys = keys[order]
    rows, cols = [], []
    for step in _NEIGHBOURS:
        other = unique + step
        in_range = np.all((other - origin >= 0) & (other - origin < dims), axis=1)
        wanted = ((other[:, 0] - origin[0]) * dims[1] + (other[:, 1] - origin[1])) * dims[2] + (other[:, 2] - origin[2])
        pos = np.minimum(np.searchsorted(sorted_keys, wanted), len(sorted_keys) - 1)
        hit = in_range & (sorted_keys[pos] == wanted)
        rows.append(np.nonzero(hit)[0])
        cols.append(order[pos[hit]])
    labels = _components(len(unique), np.concatenate(rows), np.concatenate(cols))[inverse]
    _, group = np.unique(labels, return_inverse=True)
    group = np.asarray(group).reshape(-1)
    count = int(group.max()) + 1
    lo = np.full((count, 3), np.inf)
    hi = np.full((count, 3), -np.inf)
    np.minimum.at(lo, group, points)
    np.maximum.at(hi, group, points)
    lo, hi = lo - REGION_GROW_MM, hi + REGION_GROW_MM
    if count > 1:
        lo, hi = _merge_boxes(lo, hi)
    if len(lo) > MAX_REGION_BOXES:
        lo, hi = lo.min(0, keepdims=True), hi.max(0, keepdims=True)
    return [np.stack([l, h]) for l, h in zip(lo, hi)]


def _read_corners(path):
    return read_stl(path).corners() if path else np.zeros((0, 3, 3))


def moved_boxes(removed_path, added_path, rng):
    """Where a step's surface actually moved: removed triangles that are not on
    the added surface, and added triangles that are not on the removed surface.
    A step that only re-triangulated returns no boxes."""
    removed, added = _read_corners(removed_path), _read_corners(added_path)
    points = np.concatenate([_moved_points(removed, added, rng), _moved_points(added, removed, rng)])
    return _cluster_points(points)


def _result(status, reason, offset, clusters, steps, checks, written, laps):
    return dict(status=status, reason=reason, transform=[float(x) for x in offset], clusters=clusters,
                steps=steps, checks=dict(checks, **laps.extra), output_written=written, timings_ms=laps.values)


def _empty_checks():
    return dict(components=0, watertight=False, genus=0, expected_genus=0, max_dev_outside_mm=0.0,
                max_dev_inside_mm=0.0, degenerate_removed=0, retriangulated_ignored=0)


def reconcile(params):
    laps = _Laps()
    offset = np.zeros(3)
    try:
        return _reconcile(params, laps)
    except DomainError as error:
        if error.code == "INVALID_REQUEST":
            raise
        return _result("failed", str(error), offset, [], [], _empty_checks(), False, laps)
    except Exception as error:  # noqa: BLE001 - report as a failed reconcile, never crash the worker
        return _result("failed", f"{type(error).__name__}: {error}", offset, [], [], _empty_checks(), False, laps)


def _reconcile(params, laps):
    for key in ("base_path", "theirs_path", "ours_path", "out_path"):
        if not isinstance(params.get(key), str):
            raise DomainError("INVALID_REQUEST", f"reconcile_mesh requires {key}")
    tolerance = float(params.get("tolerance_mm", 0.05))
    margin = float(params.get("margin_mm", 1.0))
    rng = np.random.default_rng(12345)
    step_regions = []
    region_counts = {}
    for s in params.get("step_regions") or []:
        index = int(s["index"])
        if s.get("removed_path") or s.get("added_path"):
            boxes = moved_boxes(s.get("removed_path"), s.get("added_path"), rng)
        else:
            boxes = _parse_boxes(s.get("boxes"))
        region_counts[index] = len(boxes)
        step_regions.append((index, boxes))

    base = read_stl(params["base_path"])
    theirs = read_stl(params["theirs_path"])
    ours = read_stl(params["ours_path"])
    laps.lap("load")
    laps.extra["step_region_boxes"] = region_counts

    offset, fraction, mapped, theirs_keys, base_keys = align(base, theirs)
    laps.lap("align")
    if fraction < MIN_ALIGN_FRACTION:
        return _result("failed", "cannot align builder output", offset, [], [], _empty_checks(), False, laps)
    theirs_corners = theirs.corners(offset)

    found, ignored = find_clusters(base, theirs, theirs_corners, base_keys, theirs_keys, mapped, margin)
    laps.lap("changes")
    steps_out = [dict(index=i, status="separate") for i, _ in step_regions]
    if found is None:
        return _result("unchanged", None, offset, [], steps_out,
                       dict(_empty_checks(), retriangulated_ignored=ignored), False, laps)
    lo, hi = found

    # Classify clusters.
    step_boxes = [(index, boxes) for index, boxes in step_regions]
    touching = []
    for l, h in zip(lo, hi):
        touching.append([n for n, (_, boxes) in enumerate(step_boxes)
                         if any(np.all((box[0] <= h) & (box[1] >= l)) for box in boxes)])
    needed = sorted({n for group in touching for n in group})
    reproduced = {}
    if needed:
        ours_corners = ours.corners()
        sampler = SurfaceSampler(ours_corners)
        theirs_grid = TriGrid(theirs_corners, tolerance)
        for n in needed:
            worst, any_points = 0.0, False
            for box in step_boxes[n][1]:
                points = sampler.in_box(box[0], box[1], 2000, rng)
                if len(points):
                    any_points = True
                    worst = max(worst, max_distance(points, theirs_grid, tolerance))
            reproduced[n] = any_points and worst <= tolerance
    laps.lap("steps")

    clusters = []
    for k, group in enumerate(touching):
        missing = [step_boxes[n][0] for n in group if not reproduced[n]]
        reason = f"user edits not reproduced by builder output: steps {missing}" if missing else None
        clusters.append(dict(bbox=[lo[k].tolist(), hi[k].tolist()], applied=not missing,
                             steps=[step_boxes[n][0] for n in group], reason=reason))
    touched = {n for group in touching for n in group}
    for n, entry in enumerate(steps_out):
        if n in touched:
            entry["status"] = "reproduced" if reproduced[n] else "superseded"
    applied = np.array([c["applied"] for c in clusters])
    all_applied = bool(applied.all())
    all_reproduced = all(s["status"] == "reproduced" for s in steps_out)

    if not applied.any():
        return _result("conflict", "every change overlaps unreproduced user edits", offset, clusters, steps_out,
                       dict(_empty_checks(), retriangulated_ignored=ignored), False, laps)

    # Apply with manifold.
    m3 = _manifold_module()
    alo, ahi = lo[applied], hi[applied]
    theirs_verts = theirs.verts + offset
    ours_m = to_manifold(m3, ours.verts, ours.tris, "ours")
    base_m = to_manifold(m3, base.verts, base.tris, "base")
    theirs_m = to_manifold(m3, theirs_verts, theirs.tris, "theirs")
    laps.lap("manifolds")
    result_m = apply_clusters(m3, ours_m, theirs_m, alo, ahi)
    expected_m = apply_clusters(m3, base_m, theirs_m, alo, ahi)
    expected_genus = _genus(ours_m) + _genus(expected_m) - _genus(base_m)
    laps.lap("boolean")

    ours_grid = TriGrid(ours.corners(), tolerance)
    theirs_inside = TriGrid(_near_boxes(theirs_corners, alo, ahi, 1.0), tolerance)
    candidates = []
    if hasattr(result_m, "simplify"):
        try:
            candidates.append(result_m.simplify(SIMPLIFY_MM))
        except Exception:  # noqa: BLE001
            pass
    candidates.append(result_m)
    outcome = None
    for candidate in candidates:
        outcome = _check(m3, candidate, ours_grid, theirs_inside, alo, ahi, expected_genus, tolerance, rng)
        if outcome["ok"]:
            break
    laps.lap("checks")
    checks = outcome["checks"]
    checks["retriangulated_ignored"] = ignored
    if not outcome["ok"]:
        return _result("failed", outcome["reason"], offset, clusters, steps_out, checks, False, laps)

    if all_applied and all_reproduced:
        status, reason = "absorbed", None
        write_stl(params["out_path"], theirs_corners)
    else:
        status = "merged" if all_applied else "conflict"
        reason = None if all_applied else "some changes overlap user edits the builder output does not reproduce"
        write_stl(params["out_path"], outcome["verts"][outcome["tris"]])
    laps.lap("write")
    return _result(status, reason, offset, clusters, steps_out, checks, True, laps)


def _check(m3, manifold, ours_grid, theirs_inside, alo, ahi, expected_genus, tolerance, rng):
    verts, tris = extract(manifold)
    tris, removed = remove_degenerate(verts, tris)
    checks = _empty_checks()
    checks.update(degenerate_removed=removed, expected_genus=expected_genus)
    outcome = dict(ok=False, reason=None, checks=checks, verts=verts, tris=tris)
    checks["components"] = len(manifold.decompose())
    checks["watertight"] = watertight(tris, len(verts))
    checks["genus"] = _genus(manifold)
    ours_genus_delta = checks["genus"]
    if not _status_ok(m3, manifold) or not checks["watertight"]:
        outcome["reason"] = "merged mesh is not a valid manifold"
        return outcome
    if checks["components"] != 1:
        outcome["reason"] = f"merged mesh has {checks['components']} components"
        return outcome
    if ours_genus_delta != expected_genus:
        outcome["reason"] = f"merged genus {ours_genus_delta} differs from expected {expected_genus}"
        return outcome
    corners = verts[tris]
    result_grid = TriGrid(corners, tolerance)
    out_lo, out_hi = alo + OUTSIDE_SHRINK_MM, ahi - OUTSIDE_SHRINK_MM
    in_lo, in_hi = alo + INSIDE_SHRINK_MM, ahi - INSIDE_SHRINK_MM
    count = int(min(max(20000, len(corners)), 200000))
    points = np.concatenate([verts, sample_surface(corners, count, rng)])
    points = points[~_in_any(points, out_lo, out_hi)]
    reference = ours_grid.tris
    ref_points = np.concatenate([np.unique(reference.reshape(-1, 3), axis=0), sample_surface(reference, count, rng)])
    ref_points = ref_points[~_in_any(ref_points, out_lo, out_hi)]
    checks["max_dev_outside_mm"] = max(max_distance(points, ours_grid, OUTSIDE_TOLERANCE_MM),
                                       max_distance(ref_points, result_grid, OUTSIDE_TOLERANCE_MM))
    inside_result = _near_boxes(corners, alo, ahi, 1.0)
    inside_points = np.concatenate([inside_result.reshape(-1, 3), sample_surface(inside_result, count, rng)])
    inside_points = inside_points[_in_any(inside_points, in_lo, in_hi)]
    theirs_corners = theirs_inside.tris
    theirs_points = np.concatenate([theirs_corners.reshape(-1, 3), sample_surface(theirs_corners, count, rng)])
    theirs_points = theirs_points[_in_any(theirs_points, in_lo, in_hi)]
    inside_grid = TriGrid(inside_result, tolerance)
    checks["max_dev_inside_mm"] = max(max_distance(inside_points, theirs_inside, tolerance),
                                      max_distance(theirs_points, inside_grid, tolerance))
    if checks["max_dev_outside_mm"] > OUTSIDE_TOLERANCE_MM:
        outcome["reason"] = f"merged mesh deviates {checks['max_dev_outside_mm']:.4g} mm from ours outside changed regions"
        return outcome
    if checks["max_dev_inside_mm"] > tolerance:
        outcome["reason"] = f"merged mesh deviates {checks['max_dev_inside_mm']:.4g} mm from builder output inside changed regions"
        return outcome
    outcome["ok"] = True
    return outcome
