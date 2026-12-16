import cadquery as cq
from parts import bracket
from dimensions import PLATE_WIDTH

assy = cq.Assembly()
assy.add(bracket.make(PLATE_WIDTH), name="bracket")
