#include <BRepAlgoAPI_Cut.hxx>
#include <BRepBuilderAPI_MakeShape.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepGProp.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <GProp_GProps.hxx>
#include <TopExp_Explorer.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Compound.hxx>
#include <chrono>
#include <iostream>

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    int n = std::stoi(argv[1]);
    using Clock = std::chrono::steady_clock;
    auto start = Clock::now();
    auto plate = BRepPrimAPI_MakeBox(100, 100, 5).Shape();
    if (n) {
        TopoDS_Compound cutters;
        BRep_Builder builder;
        builder.MakeCompound(cutters);
        for (int i = 0; i < n; ++i) {
            for (int j = 0; j < n; ++j) {
                gp_Ax2 axis(gp_Pnt(5 + i*10, 5 + j*10, -1), gp_Dir(0,0,1));
                builder.Add(cutters, BRepPrimAPI_MakeCylinder(axis, 2, 7).Shape());
            }
        }
        plate = BRepAlgoAPI_Cut(plate, cutters).Shape();
    }
    if (!BRepCheck_Analyzer(plate).IsValid()) return 2;
    GProp_GProps props;
    BRepGProp::VolumeProperties(plate, props);
    BRepMesh_IncrementalMesh mesh(plate, 0.1, false, 0.2, false);
    if (!mesh.IsDone()) return 3;
    int faces = 0, triangles = 0;
    for (TopExp_Explorer it(plate, TopAbs_FACE); it.More(); it.Next()) {
        TopLoc_Location loc;
        auto tri = BRep_Tool::Triangulation(TopoDS::Face(it.Current()), loc);
        if (tri.IsNull()) return 4;
        ++faces;
        triangles += tri->NbTriangles();
    }
    auto elapsed = std::chrono::duration<double, std::milli>(Clock::now()-start);
    std::cout.precision(15);
    std::cout << faces << ' ' << triangles << ' ' << props.Mass() << ' ' << elapsed.count() << '\n';
}
