import cadquery as cq
from dimensions import PLATE_WIDTH


def make(width):
    return (
        cq.Workplane("XY")
        .box(width, 40, 5)
        .faces(">Z")
        .workplane()
        .hole(10)
    )
