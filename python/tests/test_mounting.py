"""Mounting faces (`mount_features`): holes and slots on planar faces, BRep and STL alike."""
import cadquery as cq
import pytest

from cadpad_worker.model import Model, Part
from cadpad_worker.mounting import mount_features, part_faces
from cadpad_worker.requirements_eval import evaluate_plan_chunk


def plate_with_holes():
    # 60 x 40 x 5 plate, four 9 mm (M8 clearance) holes on a 40 x 20 rectangle.
    return (cq.Workplane().box(60, 40, 5)
            .faces(">Z").workplane().rect(40, 20, forConstruction=True).vertices().hole(9)).val()


def plate_with_slots():
    # Two 9 mm wide, 30 mm long slots, 40 mm apart, along x.
    return (cq.Workplane().box(80, 30, 6)
            .faces(">Z").workplane().pushPoints([(-20, 0), (20, 0)]).slot2D(30, 9).cutThruAll()).val()


def openings(face):
    return sorted((o["kind"], round(o["r"], 3)) for o in face["openings"])


def test_brep_plate_reports_round_holes_on_both_faces():
    faces = part_faces(plate_with_holes(), "frame")
    labels = sorted(f["label"] for f in faces[:2])
    assert labels == ["frame bottom face", "frame top face"]
    for face in faces[:2]:
        assert openings(face) == [("circle", 4.5)] * 4
    top = next(f for f in faces if f["label"] == "frame top face")
    centres = [o["c"] for o in top["openings"]]
    # Spacing is what matters (the face frame's origin is arbitrary): a 40 x 20 rectangle.
    gaps = sorted(round(((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2) ** 0.5, 3)
                  for i, a in enumerate(centres) for b in centres[i + 1:])
    assert gaps == pytest.approx([20, 20, 40, 40, 2000 ** 0.5, 2000 ** 0.5], abs=1e-3)


def test_a_land_split_by_a_relief_groove_is_one_mounting_face():
    # 60 x 40 x 5 plate, a 0.4 mm deep groove across its top splits the top
    # into two lands that never touch: one hole on one land, two on the other.
    # The holes seat as one pattern, as they do against a flat mating part.
    plate = (cq.Workplane().box(60, 40, 5)
             .faces(">Z").workplane().center(0, 2).rect(60, 8).cutBlind(-0.4)
             .faces("<Z").workplane(centerOption="CenterOfBoundBox")
             .pushPoints([(-10, -12), (10, -12), (0, 13)]).hole(6)).val()
    top = [f for f in part_faces(plate, "beam") if f["label"] == "beam top face"]
    seat = max(top, key=lambda f: len(f["openings"]))
    assert openings(seat) == [("circle", 3.0)] * 3


def test_slots_are_fitted_as_stadiums():
    faces = part_faces(plate_with_slots(), "beam")
    top = next(f for f in faces if f["label"] == "beam top face")
    assert [o["kind"] for o in top["openings"]] == ["slot", "slot"]
    for o in top["openings"]:
        assert o["r"] == pytest.approx(4.5, abs=0.02)
        length = ((o["p"][0] - o["q"][0]) ** 2 + (o["p"][1] - o["q"][1]) ** 2) ** 0.5
        assert length == pytest.approx(30 - 9, abs=0.05)


def test_stl_round_trip_finds_the_same_holes(tmp_path):
    from OCP.StlAPI import StlAPI_Reader
    from OCP.TopoDS import TopoDS_Shape
    path = tmp_path / "plate.stl"
    cq.exporters.export(cq.Workplane().add(plate_with_holes()), str(path), tolerance=0.01, angularTolerance=0.05)
    shape = TopoDS_Shape()
    assert StlAPI_Reader().Read(shape, str(path))
    mesh = cq.Shape.cast(shape)
    faces = part_faces(mesh, "model")
    assert len(faces) >= 2
    for face in faces[:2]:
        assert [o["kind"] for o in face["openings"]] == ["circle"] * 4
        for o in face["openings"]:
            assert o["r"] == pytest.approx(4.5, abs=0.05)



def test_stl_facets_skip_remeshing_and_match_it(tmp_path, monkeypatch):
    from OCP.StlAPI import StlAPI_Reader
    from OCP.TopoDS import TopoDS_Shape
    from cadpad_worker import mounting
    path = tmp_path / "plate.stl"
    cq.exporters.export(cq.Workplane().add(plate_with_holes()), str(path), tolerance=0.01, angularTolerance=0.05)
    shape = TopoDS_Shape()
    assert StlAPI_Reader().Read(shape, str(path))
    mesh = cq.Shape.cast(shape)
    assert mounting._facet_triangles(mesh) is not None
    assert mounting._facet_triangles(plate_with_holes()) is None  # a BRep is meshed as before
    fast = part_faces(mesh, "model", include_boxes=True)
    monkeypatch.setattr(mounting, "_facet_triangles", lambda shape: None)
    assert part_faces(mesh, "model", include_boxes=True) == fast

def test_report_is_deterministic_and_plain_parts_have_none():
    a = mount_features([("frame", plate_with_holes())])
    b = mount_features([("frame", plate_with_holes())])
    assert a == b
    assert a["boxes"]
    plain = mount_features([("block", cq.Workplane().box(10, 10, 10).val())])
    assert plain["faces"] == []
    assert plain["boxes"]


def test_rectangular_pocket_and_open_ended_slot_are_generic_polygons():
    # Plate with a closed 12x10 rectangular pocket AND an open-ended 9 mm wide, 15 mm deep U-slot on the +x edge.
    plate = (
        cq.Workplane().box(60, 40, 5)
        .faces(">Z").workplane().center(-12, 0).rect(12, 10).cutThruAll()
        .faces(">Z").workplane().center(30, 0).rect(30, 9).cutThruAll()
    ).val()
    faces = part_faces(plate, "bracket")
    top = next(f for f in faces if f["label"] == "bracket top face")
    polygons = [o for o in top["openings"] if o["kind"] == "polygon"]
    assert len(polygons) == 2
    for p in polygons:
        assert len(p["pts"]) >= 4


def test_evaluate_plan_chunk_returns_features(tmp_path):
    model = Model(tmp_path / "cache")
    model.revision = "r1"
    model.parts = {"frame": Part("frame", plate_with_holes(), (0, 0, 0), {}, None)}
    result = evaluate_plan_chunk(model, dict(states=[dict(id="s", measurements=[
        dict(id="m", primitive="mount_features", a=["frame"])])], limits=dict(workers=0)))
    m = result["results"]["states"][0]["measurements"][0]
    assert m["status"] == "ok"
    assert m["value"] == 8.0  # four holes, seen from the top and the bottom face
    assert {f["label"] for f in m["features"]["faces"]} == {"frame top face", "frame bottom face"}
