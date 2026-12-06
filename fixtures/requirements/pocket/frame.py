"""Slab with a hexagonal pocket for an M8 nut (requirement fixture: pocket).

`nut.stl` is a separate mesh file in its own frame, so a claim that the nut
fits the pocket needs the two placed together first.
"""
import cadquery as cq


def slab(context):
    body = cq.Workplane().box(60, 40, 12)
    # 13.4 mm across flats (an M8 nut is 13 mm) and 7 mm deep (it is 6.5 mm).
    pocket = cq.Workplane().polygon(6, 13.4 / 0.8660254).extrude(7).translate((0, 0, 6 - 7))
    context.show(body.cut(pocket), name="model")
