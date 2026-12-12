"""Python mesh step: a CadQuery feature added to or cut from an STL."""
import numpy as np
import pytest

cq = pytest.importorskip("cadquery")
pytest.importorskip("manifold3d")

from cadpad_worker import mesh_feature, mesh_merge
from cadpad_worker.errors import DomainError

BOSS = "result = cq.Workplane('XY').workplane(offset=10).center(20, 15).circle(5).extrude(4)\n"
HOLE = "result = cq.Workplane('XY').workplane(offset=-1).center(20, 15).circle(4).extrude(12)\n"


@pytest.fixture
def box(tmp_path):
    path = tmp_path / "box.stl"
    cq.exporters.export(cq.Workplane("XY").box(40, 30, 10, centered=False), str(path), tolerance=0.02, angularTolerance=0.1)
    return path


def step(tmp_path, box, script, mode):
    out = tmp_path / "out.stl"
    report = mesh_feature.python_mesh_step(dict(mesh_path=str(box), out_path=str(out), script=script, mode=mode))
    return report, out


def test_a_boss_adds_its_volume_and_stays_one_component(tmp_path, box):
    report, out = step(tmp_path, box, BOSS, "add")
    boss = np.pi * 25 * 4
    assert report["volume_change"] == pytest.approx(boss, rel=0.02)
    assert report["components"] == 1 and report["genus_after"] == report["genus_before"]
    mesh = mesh_merge.read_stl(str(out))
    assert mesh_merge.watertight(mesh.tris, len(mesh.verts))
    low, high = report["changed_bounds"]
    assert low[2] < 10 < high[2]


def test_a_hole_raises_the_genus(tmp_path, box):
    report, _ = step(tmp_path, box, HOLE, "cut")
    assert report["genus_after"] == report["genus_before"] + 1
    assert report["volume_change"] < 0


def test_mesh_bounds_is_available_to_the_script(tmp_path, box):
    script = "(lo, hi) = mesh_bounds\nresult = cq.Workplane('XY').box(4, 4, 4).translate((hi[0] - 2, 15, hi[2]))\n"
    report, _ = step(tmp_path, box, script, "add")
    assert report["volume_change"] == pytest.approx(4 * 4 * 2, rel=0.02)


def test_a_script_without_result_is_a_clear_error(tmp_path, box):
    with pytest.raises(DomainError) as error:
        step(tmp_path, box, "feature = 1\n", "add")
    assert error.value.code == "INVALID_REQUEST" and "result" in str(error.value)


def test_a_result_that_is_not_a_solid_is_refused(tmp_path, box):
    with pytest.raises(DomainError) as error:
        step(tmp_path, box, "result = 5\n", "add")
    assert error.value.code == "INVALID_REQUEST"
    with pytest.raises(DomainError) as error:
        step(tmp_path, box, "result = cq.Workplane('XY').rect(2, 2)\n", "add")
    assert error.value.code == "INVALID_REQUEST"


def test_a_failing_script_reports_its_line(tmp_path, box):
    with pytest.raises(DomainError) as error:
        step(tmp_path, box, "x = 1\nraise ValueError('nope')\n", "add")
    assert error.value.code == "BUILD_FAILED" and "line 2" in str(error.value)


def test_a_feature_far_from_the_mesh_is_unsupported(tmp_path, box):
    far = "result = cq.Workplane('XY').workplane(offset=100).circle(3).extrude(4)\n"
    for mode in ("add", "cut"):
        with pytest.raises(DomainError) as error:
            step(tmp_path, box, far, mode)
        assert error.value.code == "UNSUPPORTED_EDIT" and "does not touch" in str(error.value)
