"""Frame plate with four M8 clearance holes (requirement fixture: mounting).

Placed at an arbitrary pose in its own file: `beam.stl` shares no coordinates
with it, so a `mounts` claim has to solve the seat from the openings.
"""
import cadquery as cq


def frame(context):
    plate = (cq.Workplane().box(60, 40, 5)
             .faces(">Z").workplane().rect(40, 20, forConstruction=True).vertices().hole(9))
    context.show(plate.rotate((0, 0, 0), (0, 0, 1), 30).translate((210, -45, 33)), name="frame")
