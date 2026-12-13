"""Read CadQuery topology in publication order without OCP's slow map iterator."""
import cadquery as cq
from OCP.BRep import BRep_Tool
from OCP.TopoDS import TopoDS

_ENTITIES = cq.Shape._entities
_FACES = cq.Shape.Faces
_EDGES = cq.Shape.Edges
_SOLIDS = cq.Shape.Solids


def _stock(shape, method, original):
    return (getattr(method, "__func__", None) is original
            and getattr(shape._entities, "__func__", None) is _ENTITIES)


def _items(shape, kind):
    # CadQuery 2.6.1 returns a TopTools_IndexedMapOfShape. Its one-based
    # keys follow the same order as iteration, including located instances.
    items = shape._entities(kind)
    for index in range(1, items.Extent() + 1):
        yield items.FindKey(index)


def faces(shape):
    if not _stock(shape, shape.Faces, _FACES):
        return shape.Faces()
    return [cq.Face(item) for item in _items(shape, "Face")]


def edges(shape):
    if not _stock(shape, shape.Edges, _EDGES):
        return shape.Edges()
    # Match Shape.Edges: pole edges have no published CadQuery identity.
    return [cq.Edge(item) for item in _items(shape, "Edge")
            if not BRep_Tool.Degenerated_s(TopoDS.Edge_s(item))]


def has_solids(shape):
    if not _stock(shape, shape.Solids, _SOLIDS):
        return bool(shape.Solids())
    return shape._entities("Solid").Extent() > 0
