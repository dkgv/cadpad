import cadquery as cq

from cadpad_worker import topology


def test_indexed_topology_matches_cadquery_publication_order():
    box = cq.Solid.makeBox(1, 2, 3)
    sphere = cq.Workplane().sphere(1).val()
    assembly = cq.Compound.makeCompound([box, sphere, box.translate((5, 0, 0))])
    for shape in (box, sphere, assembly, box.Faces()[0], box.Edges()[0]):
        assert topology.has_solids(shape) == bool(shape.Solids())
        for actual, expected in ((topology.faces(shape), shape.Faces()),
                                 (topology.edges(shape), shape.Edges())):
            assert len(actual) == len(expected)
            assert all(a.wrapped.IsEqual(b.wrapped) for a, b in zip(actual, expected))


def test_custom_topology_methods_are_respected(monkeypatch):
    box = cq.Solid.makeBox(1, 2, 3)
    monkeypatch.setattr(box, "Edges", lambda: [])
    monkeypatch.setattr(box, "Faces", lambda: [])
    monkeypatch.setattr(box, "Solids", lambda: [])
    assert topology.edges(box) == topology.faces(box) == []
    assert not topology.has_solids(box)
