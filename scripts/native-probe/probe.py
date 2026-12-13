"""Match probe.cpp using the OCCT 7.8.1 bindings shipped with Cadpad."""
import sys
import time

import cadquery  # Include the worker's CadQuery import in process startup.
from OCP.BRep import BRep_Builder, BRep_Tool
from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut
from OCP.BRepCheck import BRepCheck_Analyzer
from OCP.BRepGProp import BRepGProp
from OCP.BRepMesh import BRepMesh_IncrementalMesh
from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox, BRepPrimAPI_MakeCylinder
from OCP.GProp import GProp_GProps
from OCP.TopAbs import TopAbs_FACE
from OCP.TopExp import TopExp_Explorer
from OCP.TopLoc import TopLoc_Location
from OCP.TopoDS import TopoDS, TopoDS_Compound
from OCP.gp import gp_Ax2, gp_Dir, gp_Pnt

n = int(sys.argv[1])
start = time.perf_counter()
plate = BRepPrimAPI_MakeBox(100, 100, 5).Shape()
if n:
    cutters = TopoDS_Compound()
    builder = BRep_Builder()
    builder.MakeCompound(cutters)
    for i in range(n):
        for j in range(n):
            axis = gp_Ax2(gp_Pnt(5 + i*10, 5 + j*10, -1), gp_Dir(0, 0, 1))
            builder.Add(cutters, BRepPrimAPI_MakeCylinder(axis, 2, 7).Shape())
    plate = BRepAlgoAPI_Cut(plate, cutters).Shape()

assert BRepCheck_Analyzer(plate).IsValid()
props = GProp_GProps()
BRepGProp.VolumeProperties_s(plate, props)
mesh = BRepMesh_IncrementalMesh(plate, 0.1, False, 0.2, False)
assert mesh.IsDone()
faces = triangles = 0
it = TopExp_Explorer(plate, TopAbs_FACE)
while it.More():
    tri = BRep_Tool.Triangulation_s(TopoDS.Face_s(it.Current()), TopLoc_Location())
    faces += 1
    triangles += tri.NbTriangles()
    it.Next()
elapsed = 1000 * (time.perf_counter() - start)
print(faces, triangles, props.Mass(), elapsed, flush=True)
