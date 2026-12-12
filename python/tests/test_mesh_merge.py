"""Three-way mesh reconcile on synthetic CadQuery parts exported as binary STL."""
import numpy as np
import pytest

cq = pytest.importorskip("cadquery")
pytest.importorskip("manifold3d")

from cadpad_worker import mesh_merge

NOTCH_BOX = [[41.0, 6.0, 5.0], [49.0, 14.0, 11.0]]


def export(shape, path):
    cq.exporters.export(shape, str(path), tolerance=0.02, angularTolerance=0.1)
    return str(path)


def cylinder(x, y, radius, height, z0):
    return cq.Workplane("XY").workplane(offset=z0).center(x, y).circle(radius).extrude(height)


def base_part():
    plate = cq.Workplane("XY").box(60, 40, 10, centered=False)
    for x, y in ((8, 8), (8, 32), (24, 8), (24, 32)):
        plate = plate.union(cylinder(x, y, 3, 2, 10))
    return plate.cut(cylinder(30, 20, 2, 12, -1))


def notch(shape):
    return shape.cut(cq.Workplane("XY").box(6, 6, 4, centered=False).translate((42, 7, 6)))


def boss(shape):
    return shape.union(cylinder(10, 20, 4, 5, 10))


def foot(shape):
    return shape.union(cylinder(10, 20, 4, 5, -5))


def other_hole(shape):
    return shape.cut(cylinder(45, 10, 2.5, 8, 4))


def triangles(path):
    return mesh_merge.read_stl(str(path)).corners()


def volume(path):
    t = triangles(path)
    return float(np.einsum("ij,ij->", t[:, 0], np.cross(t[:, 1], t[:, 2])) / 6.0)


def run(tmp_path, base, ours, theirs, steps=()):
    paths = {}
    for name, shape in (("base", base), ("ours", ours), ("theirs", theirs)):
        paths[name] = export(shape, tmp_path / f"{name}.stl")
    out = tmp_path / "out.stl"
    result = mesh_merge.reconcile(dict(
        base_path=paths["base"], theirs_path=paths["theirs"], ours_path=paths["ours"], out_path=str(out),
        step_regions=[dict(index=i, boxes=[box]) for i, box in steps], tolerance_mm=0.05, margin_mm=1.0))
    return result, out


def test_unchanged_builder_output(tmp_path):
    base = base_part()
    result, out = run(tmp_path, base, notch(base), base, steps=[(1, NOTCH_BOX)])
    assert result["status"] == "unchanged"
    assert result["clusters"] == []
    assert not result["output_written"] and not out.exists()
    assert result["steps"] == [dict(index=1, status="separate")]


def test_builder_change_away_from_the_edit_merges(tmp_path):
    base = base_part()
    result, out = run(tmp_path, base, notch(base), boss(base), steps=[(1, NOTCH_BOX)])
    assert result["status"] == "merged", result
    assert result["output_written"]
    assert result["steps"] == [dict(index=1, status="separate")]
    assert all(c["applied"] for c in result["clusters"])
    # Boss and edit share the top face; the cluster must hug the boss, not the face.
    assert len(result["clusters"]) == 1
    (lo, hi), = [c["bbox"] for c in result["clusters"]]
    assert hi[0] < 30.0 and lo[0] < 10.0 and hi[2] > 14.0
    assert result["checks"]["retriangulated_ignored"] > 0
    assert result["checks"]["components"] == 1 and result["checks"]["watertight"]
    assert result["checks"]["max_dev_outside_mm"] <= 1e-3
    # Edit survives and the boss appears: volume = ours + (boss change).
    ours_path, base_path, theirs_path = (tmp_path / f"{n}.stl" for n in ("ours", "base", "theirs"))
    expected = volume(ours_path) + volume(theirs_path) - volume(base_path)
    assert volume(out) == pytest.approx(expected, abs=2.0)
    assert triangles(out)[:, :, 2].max() == pytest.approx(15.0, abs=1e-3)


def test_builder_change_in_edited_region_conflicts(tmp_path):
    base = base_part()
    result, out = run(tmp_path, base, notch(base), boss(other_hole(base)), steps=[(1, NOTCH_BOX)])
    assert result["status"] == "conflict", result
    held = [c for c in result["clusters"] if not c["applied"]]
    applied = [c for c in result["clusters"] if c["applied"]]
    assert len(held) == 1 and held[0]["steps"] == [1] and "1" in held[0]["reason"]
    assert applied and result["steps"] == [dict(index=1, status="superseded")]
    assert result["output_written"]
    # The user's notch is kept, the boss on the same top face is applied.
    assert applied[0]["bbox"][1][0] < 30.0
    ours_path = tmp_path / "ours.stl"
    assert triangles(out)[:, :, 2].max() == pytest.approx(15.0, abs=1e-3)
    boss_volume = 3.14159 * 16 * 5
    assert volume(out) == pytest.approx(volume(ours_path) + boss_volume, abs=5.0)


def test_builder_reproducing_the_edit_is_absorbed(tmp_path):
    base = base_part()
    result, out = run(tmp_path, base, notch(base), notch(base), steps=[(1, NOTCH_BOX)])
    assert result["status"] == "absorbed", result
    assert result["steps"] == [dict(index=1, status="reproduced")]
    assert result["output_written"]
    assert len(triangles(out)) == len(triangles(tmp_path / "theirs.stl"))


def test_translated_builder_output_is_aligned(tmp_path):
    base = base_part()
    # The part grew at its min side and the builder re-seated it at x >= 0.
    wing = cq.Workplane("XY").box(6, 40, 10, centered=False).translate((-6, 0, 0))
    theirs = base.union(wing).translate((6, 0, 0))
    result, out = run(tmp_path, base, base, theirs)
    assert result["transform"] == pytest.approx([-6.0, 0.0, 0.0], abs=1e-4)
    assert result["status"] in ("absorbed", "merged")
    assert triangles(out)[:, :, 0].min() == pytest.approx(-6.0, abs=1e-3)


def _only_in(a, b):
    """Triangles of `a` that `b` does not have, matched by rounded corners."""
    seen = {tuple(np.round(t, 4).ravel()) for t in b}
    return np.array([t for t in a if tuple(np.round(t, 4).ravel()) not in seen])


def test_step_regions_follow_the_moved_surface_not_the_retriangulation(tmp_path):
    base = cq.Workplane("XY").box(20, 20, 22)
    ours = cq.Workplane("XY").box(20, 20, 19).translate((0, 0, -1.5))  # top cut down to z=8
    theirs = base.faces("<Z").workplane().hole(4, 6)  # blind hole, ends at z=-5
    paths = {name: export(shape, tmp_path / f"{name}.stl")
             for name, shape in (("base", base), ("ours", ours), ("theirs", theirs))}
    base_tris, ours_tris = triangles(paths["base"]), triangles(paths["ours"])
    removed, added = tmp_path / "removed.stl", tmp_path / "added.stl"
    mesh_merge.write_stl(str(removed), _only_in(base_tris, ours_tris))
    mesh_merge.write_stl(str(added), _only_in(ours_tris, base_tris))
    whole = [[-11.3, -11.3, -11.3], [11.3, 11.3, 11.3]]

    def reconcile(region):
        return mesh_merge.reconcile(dict(
            base_path=paths["base"], theirs_path=paths["theirs"], ours_path=paths["ours"],
            out_path=str(tmp_path / "out.stl"), step_regions=[dict(index=1, **region)],
            tolerance_mm=0.05, margin_mm=1.0))

    precise = reconcile(dict(boxes=[whole], removed_path=str(removed), added_path=str(added)))
    assert precise["status"] == "merged", precise
    assert precise["steps"] == [dict(index=1, status="separate")]
    assert precise["checks"]["step_region_boxes"] == {1: 1}
    assert triangles(tmp_path / "out.stl")[:, :, 2].max() == pytest.approx(8.0, abs=1e-3)

    coarse = reconcile(dict(boxes=[whole]))
    assert coarse["status"] == "conflict", coarse
    assert coarse["steps"] == [dict(index=1, status="superseded")]

    boxes = mesh_merge.moved_boxes(str(removed), str(added), np.random.default_rng(1))
    assert len(boxes) == 1
    assert boxes[0][0][2] == pytest.approx(7.7, abs=0.05) and boxes[0][1][2] == pytest.approx(11.3, abs=0.05)
    # An edit that only re-triangulates moved nothing: no boxes, separate everywhere.
    assert mesh_merge.moved_boxes(str(removed), str(removed), np.random.default_rng(1)) == []
