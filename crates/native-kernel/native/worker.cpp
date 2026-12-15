// Cadpad native geometry worker. One OCCT-backed process per revision. Rust owns
// the document and plan; this process only executes typed operations and returns
// exact properties plus display buffers. No Python, project scripts or network.
#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <map>
#include <memory>
#include <optional>
#include <set>
#include <sstream>
#include <string>
#include <unordered_map>
#include <vector>
#include <unistd.h>

#include <CommonCrypto/CommonDigest.h>

#include <nlohmann/json.hpp>

#include <BRepAlgoAPI_Check.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepAlgoAPI_Section.hxx>
#include <BRepAlgoAPI_Fuse.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepBndLib.hxx>
#include <BRepBuilderAPI_Copy.hxx>
#include <BRepBuilderAPI_MakeShape.hxx>
#include <BRep_Builder.hxx>
#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakeShape.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <BRepBuilderAPI_Transform.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <GC_MakeArcOfCircle.hxx>
#include <GeomAPI_Interpolate.hxx>
#include <GeomAPI_PointsToBSpline.hxx>
#include <Geom_BSplineCurve.hxx>
#include <Geom_BezierCurve.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <TColgp_Array1OfPnt.hxx>
#include <TColgp_HArray1OfPnt.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepFilletAPI_MakeChamfer.hxx>
#include <BRepFilletAPI_MakeFillet.hxx>
#include <BRepGProp.hxx>
#include <BRepOffsetAPI_MakeOffsetShape.hxx>
#include <BRepOffsetAPI_MakePipe.hxx>
#include <BRepOffsetAPI_MakeThickSolid.hxx>
#include <BRepOffsetAPI_ThruSections.hxx>
#include <TopTools_ListOfShape.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <BRepPrimAPI_MakeCone.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <BRepPrimAPI_MakeSphere.hxx>
#include <BRepTools.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <GCPnts_QuasiUniformDeflection.hxx>
#include <GProp_GProps.hxx>
#include <GeomAbs_CurveType.hxx>
#include <GeomAbs_SurfaceType.hxx>
#include <Poly_Triangulation.hxx>
#include <STEPCAFControl_Reader.hxx>
#include <STEPCAFControl_Writer.hxx>
#include <STEPControl_Reader.hxx>
#include <STEPControl_Writer.hxx>
#include <TCollection_ExtendedString.hxx>
#include <TDataStd_Name.hxx>
#include <TDF_Label.hxx>
#include <TDF_LabelSequence.hxx>
#include <TDocStd_Document.hxx>
#include <XCAFApp_Application.hxx>
#include <XCAFDoc_DocumentTool.hxx>
#include <XCAFDoc_ColorTool.hxx>
#include <Quantity_Color.hxx>
#include <XCAFDoc_ShapeTool.hxx>
#include <Standard_Failure.hxx>
#include <StlAPI_Writer.hxx>
#include <TopAbs_Orientation.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_FormatVersion.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Shape.hxx>
#include <gp_Ax1.hxx>
#include <gp_Ax1.hxx>
#include <gp_Ax2.hxx>
#include <gp_Circ.hxx>
#include <gp_Dir.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Trsf.hxx>
#include <gp_Vec.hxx>
#include <gp_XYZ.hxx>
#include <BRepLib.hxx>
#include <BRepGProp_Face.hxx>
#include <Geom2d_BSplineCurve.hxx>
#include <GeomFill.hxx>
#include <Geom_CylindricalSurface.hxx>
#include <Precision.hxx>
#include <TColStd_Array1OfInteger.hxx>
#include <TColStd_Array1OfReal.hxx>
#include <TColgp_Array1OfPnt2d.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Shell.hxx>
#include <TopoDS_Solid.hxx>
#include <TopoDS_Vertex.hxx>
#include <TopoDS_Wire.hxx>

using json = nlohmann::json;
using Clock = std::chrono::steady_clock;

static const char *PROTOCOL = "cadpad-native-1";
static const char *PRODUCER = "occt-7.8.1";
static const double TOL_MM = 1.0e-6;
static const char *FINGERPRINT_FORMAT = "occt-brep-v3-no-display-v1";
static const char *MESH_FORMAT = "cadpad-mesh-v2";
static const double DISPLAY_DEFLECTION = 0.1;
static const size_t MAX_REQUEST_BYTES = 64 * 1024 * 1024;
static std::string g_cache;
static std::string g_generation;
static std::string g_source_root;
/// STEPCAF metadata captured during step_import, keyed by feature id.
static std::map<std::string, json> g_step_import_meta;

struct Failure {
    std::string code;
    std::string message;
    json details = json::object();
};
struct Success {};

template <typename T>
static T *failure_as(Failure &failure) { return nullptr; }

static void fail(Failure &failure, const std::string &code, const std::string &message) {
    failure.code = code;
    failure.message = message;
}

static std::string sha256_hex(const std::string &data) {
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data.data(), static_cast<CC_LONG>(data.size()), digest);
    static const char *hex = "0123456789abcdef";
    std::string out;
    out.reserve(CC_SHA256_DIGEST_LENGTH * 2);
    for (unsigned char byte : digest) {
        out.push_back(hex[byte >> 4]);
        out.push_back(hex[byte & 15]);
    }
    return out;
}
/// Stable policy digest for display meshes. Any producer, kernel, fingerprint
/// format, mesh format or tessellation quality change invalidates reuse.
static std::string display_policy_for(double deflection) {
    std::ostringstream value;
    value << "producer=" << PRODUCER
          << ";kernel=" << PRODUCER
          << ";fingerprint_format=" << FINGERPRINT_FORMAT
          << ";mesh_format=" << MESH_FORMAT
          << ";deflection_mm=" << deflection;
    return sha256_hex(value.str());
}

static std::string read_file(const std::string &path) {
    std::ifstream stream(path, std::ios::binary);
    std::ostringstream out;
    out << stream.rdbuf();
    return out.str();
}

static bool write_file_atomic(const std::string &path, const std::string &bytes) {
    // The shared shape cache is written by concurrent workers; a unique
    // temporary keeps their metadata renames from colliding.
    static unsigned long sequence = 0;
    std::string temporary = path + ".tmp." + std::to_string(getpid()) + "."
        + std::to_string(sequence++);
    {
        std::ofstream stream(temporary, std::ios::binary | std::ios::trunc);
        if (!stream) return false;
        stream.write(bytes.data(), static_cast<std::streamsize>(bytes.size()));
        stream.flush();
        if (!stream) return false;
    }
    if (std::rename(temporary.c_str(), path.c_str()) != 0) {
        std::remove(temporary.c_str());
        return false;
    }
    return true;
}

static json buffer_artifact(const std::string &bytes, const std::string &suffix) {
    const std::string digest = sha256_hex(bytes);
    const std::string handle = digest + suffix;
    const std::string target = g_cache + "/" + handle;
    std::ifstream existing(target, std::ios::binary);
    if (existing) {
        std::ostringstream all;
        all << existing.rdbuf();
        if (all.str() == bytes) {
            return json{{"handle", handle}, {"bytes", bytes.size()}, {"sha256", digest}};
        }
    }
    if (!write_file_atomic(target, bytes)) {
        throw std::runtime_error("Could not publish mesh buffer");
    }
    return json{{"handle", handle}, {"bytes", bytes.size()}, {"sha256", digest}};
}

static std::string unique_handle(const std::string &suffix) {
    static unsigned long counter = 0;
    const std::string seed = g_generation + ":" + std::to_string(counter++) + ":" + suffix;
    // Export artifacts use the desktop's 32-hex stems; mesh buffers are
    // content addressed separately in buffer_artifact().
    return sha256_hex(seed).substr(0, 32) + suffix;
}

static double number(const json &object, const char *key, double fallback) {
    auto it = object.find(key);
    if (it == object.end() || it->is_null()) return fallback;
    if (!it->is_number()) throw std::runtime_error(std::string("`") + key + "` must be a number");
    return it->get<double>();
}

static bool boolean(const json &object, const char *key, bool fallback) {
    auto it = object.find(key);
    if (it == object.end() || it->is_null()) return fallback;
    if (!it->is_boolean()) throw std::runtime_error(std::string("`") + key + "` must be a boolean");
    return it->get<bool>();
}

static std::string text(const json &object, const char *key, const std::string &fallback) {
    auto it = object.find(key);
    if (it == object.end() || it->is_null()) return fallback;
    if (!it->is_string()) throw std::runtime_error(std::string("`") + key + "` must be a string");
    return it->get<std::string>();
}

static std::array<double, 3> vec3(const json &object, const char *key, std::array<double, 3> fallback) {
    auto it = object.find(key);
    if (it == object.end() || it->is_null()) return fallback;
    if (!it->is_array() || it->size() < 2) throw std::runtime_error(std::string("`") + key + "` must be an array");
    std::array<double, 3> out = fallback;
    for (size_t i = 0; i < std::min<size_t>(3, it->size()); ++i) {
        if (!(*it)[i].is_number()) throw std::runtime_error(std::string("`") + key + "` must contain numbers");
        out[i] = (*it)[i].get<double>();
    }
    return out;
}

static gp_Dir axis_direction(const std::string &axis) {
    if (axis == "x") return gp_Dir(1, 0, 0);
    if (axis == "y") return gp_Dir(0, 1, 0);
    if (axis == "z") return gp_Dir(0, 0, 1);
    if (axis == "-x") return gp_Dir(-1, 0, 0);
    if (axis == "-y") return gp_Dir(0, -1, 0);
    if (axis == "-z") return gp_Dir(0, 0, -1);
    throw std::runtime_error("Unsupported axis");
}

struct Bounds {
    double xmin = 0, ymin = 0, zmin = 0, xmax = 0, ymax = 0, zmax = 0;
    std::array<double, 3> min() const { return {xmin, ymin, zmin}; }
    std::array<double, 3> max() const { return {xmax, ymax, zmax}; }
    std::array<double, 3> size() const { return {xmax - xmin, ymax - ymin, zmax - zmin}; }
};

static Bounds bounds_of(const TopoDS_Shape &shape) {
    Bnd_Box box;
    BRepBndLib::AddOptimal(shape, box, false, false);
    if (box.IsVoid()) throw std::runtime_error("Geometry has no bounds");
    Bounds bounds;
    box.Get(bounds.xmin, bounds.ymin, bounds.zmin, bounds.xmax, bounds.ymax, bounds.zmax);
    return bounds;
}

static json bounds_json(const Bounds &bounds) {
    auto min = bounds.min(), max = bounds.max(), size = bounds.size();
    return json{{"min", min}, {"max", max}, {"size", size}};
}

struct Props {
    double volume = 0;
    double area = 0;
    bool solid = false;
    size_t faces = 0;
    size_t edges = 0;
};

static Props properties(const TopoDS_Shape &shape) {
    Props props;
    GProp_GProps volume;
    BRepGProp::VolumeProperties(shape, volume);
    BRepGProp::VolumeProperties(shape, volume);
    props.volume = volume.Mass();
    GProp_GProps surface;
    BRepGProp::SurfaceProperties(shape, surface);
    props.area = surface.Mass();
    TopTools_IndexedMapOfShape faces, edges;
    TopExp::MapShapes(shape, TopAbs_FACE, faces);
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    props.faces = faces.Extent();
    props.edges = edges.Extent();
    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    props.solid = solids.Extent() > 0;
    if (!props.solid) props.volume = 0;
    return props;
}

static std::string unique_handle(const std::string &suffix);
static std::string fingerprint_of(const TopoDS_Shape &shape) {
    TopoDS_Shape copied = BRepBuilderAPI_Copy(shape, false, false).Shape();
    TopTools_IndexedMapOfShape topology;
    TopExp::MapShapes(copied, topology);
    for (int index = 1; index <= topology.Extent(); ++index) {
        TopoDS_Shape item = topology.FindKey(index);
        item.Checked(false);
        item.Modified(false);
        item.Free(false);
    }
    // OCCT's BRep writer uses a process-global stream locale; writing to a
    // file avoids the libc++ locale ownership bug seen with ostringstream.
    const std::string path = g_cache + "/" + unique_handle(".brep.tmp");
    BRepTools::Write(copied, path.c_str(), false, false, TopTools_FormatVersion_VERSION_3);
    const std::string bytes = read_file(path);
    std::remove(path.c_str());
    return sha256_hex(bytes);
}

struct Mesh {
    std::vector<float> vertices;
    std::vector<float> normals;
    std::vector<uint32_t> triangles;
    std::vector<uint32_t> triangles_per_face;
    std::vector<uint32_t> face_types;
    std::vector<std::string> face_ids;
    std::vector<float> edges;
    std::vector<uint32_t> segments_per_edge;
    std::vector<uint32_t> edge_types;
    std::vector<std::string> edge_ids;
    size_t face_count = 0;
    size_t edge_count = 0;
    double deflection = 0.1;
};

static std::vector<TopoDS_Edge> edges_of(const TopoDS_Shape &shape);
static std::vector<TopoDS_Face> faces_of(const TopoDS_Shape &shape);
static int face_type_code(GeomAbs_SurfaceType type) {
    return static_cast<int>(type);
}

static Mesh mesh_shape(const TopoDS_Shape &shape, double deflection) {
    if (deflection < DISPLAY_DEFLECTION) {
        BRepTools::Clean(shape);
    }
    const double angular = std::min(0.2, std::max(0.05, deflection * 2.0));
    BRepMesh_IncrementalMesh mesher(shape, deflection, false, angular, false);
    if (!mesher.IsDone()) throw std::runtime_error("OCCT could not tessellate the shape");
    Mesh mesh;
    mesh.deflection = deflection;
    const std::vector<TopoDS_Face> faces = faces_of(shape);
    for (size_t face_index = 0; face_index < faces.size(); ++face_index) {
        const TopoDS_Face &face = faces[face_index];
        TopLoc_Location location;
        Handle(Poly_Triangulation) triangulation = BRep_Tool::Triangulation(face, location);
        uint32_t count = 0;
        if (!triangulation.IsNull()) {
            const gp_Trsf transform = location.Transformation();
            const bool reversed = face.Orientation() == TopAbs_REVERSED;
            const int nodes = triangulation->NbNodes();
            const int triangles = triangulation->NbTriangles();
            const uint32_t base = static_cast<uint32_t>(mesh.vertices.size() / 3);
            std::vector<gp_Pnt> points(nodes + 1);
            for (int i = 1; i <= nodes; ++i) {
                gp_Pnt point = triangulation->Node(i).Transformed(transform);
                points[i] = point;
                mesh.vertices.push_back(static_cast<float>(point.X()));
                mesh.vertices.push_back(static_cast<float>(point.Y()));
                mesh.vertices.push_back(static_cast<float>(point.Z()));
            }
            std::vector<float> face_normals(static_cast<size_t>(nodes) * 3, 0.0f);
            for (int i = 1; i <= triangles; ++i) {
                int a = 0, b = 0, c = 0;
                triangulation->Triangle(i).Get(a, b, c);
                if (reversed) std::swap(b, c);
                mesh.triangles.push_back(base + static_cast<uint32_t>(a - 1));
                mesh.triangles.push_back(base + static_cast<uint32_t>(b - 1));
                mesh.triangles.push_back(base + static_cast<uint32_t>(c - 1));
                const gp_Pnt &pa = points[a], &pb = points[b], &pc = points[c];
                gp_Vec ab(pa, pb), ac(pa, pc);
                gp_Vec cross = ab.Crossed(ac);
                double length = cross.Magnitude();
                if (length <= 0) continue;
                cross /= length;
                for (int node : {a, b, c}) {
                    face_normals[(node - 1) * 3] += static_cast<float>(cross.X());
                    face_normals[(node - 1) * 3 + 1] += static_cast<float>(cross.Y());
                    face_normals[(node - 1) * 3 + 2] += static_cast<float>(cross.Z());
                }
                count++;
            }
            for (int i = 0; i < nodes; ++i) {
                double x = face_normals[i * 3], y = face_normals[i * 3 + 1], z = face_normals[i * 3 + 2];
                double length = std::sqrt(x * x + y * y + z * z);
                if (length <= 0) { x = 0; y = 0; z = 1; length = 1; }
                mesh.normals.push_back(static_cast<float>(x / length));
                mesh.normals.push_back(static_cast<float>(y / length));
                mesh.normals.push_back(static_cast<float>(z / length));
            }
            BRepAdaptor_Surface surface(face);
            mesh.face_types.push_back(static_cast<uint32_t>(face_type_code(surface.GetType())));
        } else {
            mesh.face_types.push_back(0);
        }
        mesh.triangles_per_face.push_back(count);
        mesh.face_ids.push_back("face:" + std::to_string(face_index));
    }
    mesh.face_count = faces.size();
    size_t edge_index = 0;
    for (const TopoDS_Edge &edge : edges_of(shape)) {
        uint32_t segments = 0;
        try {
            BRepAdaptor_Curve curve(edge);
            double first = curve.FirstParameter(), last = curve.LastParameter();
            if (std::isfinite(first) && std::isfinite(last) && std::abs(last - first) > 0) {
                GCPnts_QuasiUniformDeflection sampler(curve, deflection, first, last);
                if (sampler.IsDone() && sampler.NbPoints() >= 2) {
                    gp_Pnt previous = curve.Value(first);
                    for (int index = 2; index <= sampler.NbPoints(); ++index) {
                        gp_Pnt point = sampler.Value(index);
                        mesh.edges.push_back(static_cast<float>(previous.X()));
                        mesh.edges.push_back(static_cast<float>(previous.Y()));
                        mesh.edges.push_back(static_cast<float>(previous.Z()));
                        mesh.edges.push_back(static_cast<float>(point.X()));
                        mesh.edges.push_back(static_cast<float>(point.Y()));
                        mesh.edges.push_back(static_cast<float>(point.Z()));
                        previous = point;
                        segments++;
                    }
                } else {
                    gp_Pnt a = curve.Value(first), b = curve.Value(last);
                    mesh.edges.push_back(static_cast<float>(a.X()));
                    mesh.edges.push_back(static_cast<float>(a.Y()));
                    mesh.edges.push_back(static_cast<float>(a.Z()));
                    mesh.edges.push_back(static_cast<float>(b.X()));
                    mesh.edges.push_back(static_cast<float>(b.Y()));
                    mesh.edges.push_back(static_cast<float>(b.Z()));
                    segments = 1;
                }
            }
            mesh.edge_types.push_back(static_cast<uint32_t>(curve.GetType()));
        } catch (const Standard_Failure &) {
            mesh.edge_types.push_back(0);
        }
        mesh.segments_per_edge.push_back(segments);
        mesh.edge_ids.push_back("edge:" + std::to_string(edge_index));
        edge_index++;
    }
    mesh.edge_count = edge_index;
    return mesh;
}

static std::string f32_bytes(const std::vector<float> &values) {
    std::string out;
    out.resize(values.size() * sizeof(float));
    std::memcpy(out.data(), values.data(), out.size());
    return out;
}
static std::string u32_bytes(const std::vector<uint32_t> &values) {
    std::string out;
    out.resize(values.size() * sizeof(uint32_t));
    std::memcpy(out.data(), values.data(), out.size());
    return out;
}

static json mesh_json(const Mesh &mesh, const json &mesh_frame) {
    json buffers;
    buffers["vertices"] = buffer_artifact(f32_bytes(mesh.vertices), ".bin");
    buffers["normals"] = buffer_artifact(f32_bytes(mesh.normals), ".bin");
    buffers["triangles"] = buffer_artifact(u32_bytes(mesh.triangles), ".bin");
    buffers["triangles_per_face"] = buffer_artifact(u32_bytes(mesh.triangles_per_face), ".bin");
    buffers["face_types"] = buffer_artifact(u32_bytes(mesh.face_types), ".bin");
    buffers["edges"] = buffer_artifact(f32_bytes(mesh.edges), ".bin");
    buffers["segments_per_edge"] = buffer_artifact(u32_bytes(mesh.segments_per_edge), ".bin");
    buffers["edge_types"] = buffer_artifact(u32_bytes(mesh.edge_types), ".bin");
    buffers["obj_vertices"] = buffers["vertices"];
    return json{
        {"buffers", buffers},
        {"face_ids", mesh.face_ids},
        {"edge_ids", mesh.edge_ids},
        {"format", MESH_FORMAT},
        {"tolerance_mm", mesh.deflection},
        {"cache_policy", display_policy_for(mesh.deflection)},
        {"mesh_frame", mesh_frame}
    };
}

using Matrix3 = std::array<std::array<double, 3>, 3>;

static Matrix3 identity_matrix3() {
    return Matrix3{{{1.0, 0.0, 0.0}, {0.0, 1.0, 0.0}, {0.0, 0.0, 1.0}}};
}

static json matrix3_json(const Matrix3 &matrix) {
    json out = json::array();
    for (const auto &row : matrix) {
        for (double value : row) out.push_back(value);
    }
    return out;
}

static bool parse_matrix3(const json &value, Matrix3 &out) {
    if (!value.is_array() || value.size() != 9) return false;
    size_t index = 0;
    for (size_t row = 0; row < 3; ++row) {
        for (size_t col = 0; col < 3; ++col) {
            if (!value[index].is_number()) return false;
            const double number = value[index].get<double>();
            if (!std::isfinite(number)) return false;
            out[row][col] = number;
            ++index;
        }
    }
    return true;
}

static Matrix3 transform_matrix3(const gp_Trsf &transform) {
    Matrix3 out{};
    for (int row = 0; row < 3; ++row) {
        for (int col = 0; col < 3; ++col) {
            out[static_cast<size_t>(row)][static_cast<size_t>(col)] =
                transform.Value(row + 1, col + 1);
        }
    }
    return out;
}

static Matrix3 multiply_matrix3(const Matrix3 &a, const Matrix3 &b) {
    Matrix3 out{};
    for (size_t row = 0; row < 3; ++row) {
        for (size_t col = 0; col < 3; ++col) {
            double sum = 0.0;
            for (size_t k = 0; k < 3; ++k) sum += a[row][k] * b[k][col];
            out[row][col] = sum;
        }
    }
    return out;
}

static Matrix3 transpose_matrix3(const Matrix3 &a) {
    Matrix3 out{};
    for (size_t row = 0; row < 3; ++row) {
        for (size_t col = 0; col < 3; ++col) out[row][col] = a[col][row];
    }
    return out;
}

static double determinant_matrix3(const Matrix3 &a) {
    return a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
         - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
         + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
}

static bool near_identity_matrix3(const Matrix3 &a) {
    for (size_t row = 0; row < 3; ++row) {
        for (size_t col = 0; col < 3; ++col) {
            const double expected = row == col ? 1.0 : 0.0;
            if (std::abs(a[row][col] - expected) > 1.0e-9) return false;
        }
    }
    return true;
}

static bool read_checked_buffer(const json &descriptor, std::string &bytes) {
    if (!descriptor.is_object()) return false;
    const std::string handle = descriptor.value("handle", "");
    const std::string sha = descriptor.value("sha256", "");
    const long long expected = descriptor.value("bytes", -1LL);
    if (handle != sha + ".bin" || handle.find('/') != std::string::npos
        || handle.find("..") != std::string::npos || expected < 0
        || expected > 16LL * 1024 * 1024) {
        return false;
    }
    bytes = read_file(g_cache + "/" + handle);
    return static_cast<long long>(bytes.size()) == expected && sha256_hex(bytes) == sha;
}

static bool rotated_buffer(
    const json &descriptor,
    const Matrix3 &delta,
    bool normals,
    std::string &bytes
) {
    if (!read_checked_buffer(descriptor, bytes) || bytes.size() % 12 != 0) return false;
    for (size_t offset = 0; offset < bytes.size(); offset += 12) {
        float values[3];
        std::memcpy(values, bytes.data() + offset, sizeof(values));
        double point[3] = {values[0], values[1], values[2]};
        double moved[3];
        for (size_t row = 0; row < 3; ++row) {
            moved[row] = delta[row][0] * point[0] + delta[row][1] * point[1]
                       + delta[row][2] * point[2];
        }
        if (normals) {
            const double length =
                std::sqrt(moved[0] * moved[0] + moved[1] * moved[1] + moved[2] * moved[2]);
            if (length > 0.0) {
                moved[0] /= length;
                moved[1] /= length;
                moved[2] /= length;
            } else {
                moved[0] = 0.0;
                moved[1] = 0.0;
                moved[2] = 1.0;
            }
        }
        values[0] = static_cast<float>(moved[0]);
        values[1] = static_cast<float>(moved[1]);
        values[2] = static_cast<float>(moved[2]);
        std::memcpy(bytes.data() + offset, values, sizeof(values));
    }
    return true;
}

static bool flipped_triangles(const json &descriptor, std::string &bytes) {
    if (!read_checked_buffer(descriptor, bytes) || bytes.size() % 12 != 0) return false;
    for (size_t offset = 0; offset < bytes.size(); offset += 12) {
        uint32_t values[3];
        std::memcpy(values, bytes.data() + offset, sizeof(values));
        std::swap(values[1], values[2]);
        std::memcpy(bytes.data() + offset, values, sizeof(values));
    }
    return true;
}

static bool transform_mesh_for_pose(
    const json &mesh,
    const Matrix3 &delta,
    const json &target_frame,
    double deflection,
    json &out
) {
    if (!mesh.is_object()) return false;
    const json *buffers = mesh.contains("buffers") && mesh["buffers"].is_object()
        ? &mesh["buffers"] : nullptr;
    if (buffers == nullptr || buffers->empty()) return false;
    const bool flip = determinant_matrix3(delta) < 0.0;
    json next_buffers = json::object();
    json vertices;
    const bool has_obj_vertices = buffers->contains("obj_vertices");
    json old_obj_vertices = has_obj_vertices ? (*buffers)["obj_vertices"] : json();
    for (auto it = buffers->begin(); it != buffers->end(); ++it) {
        const std::string &key = it.key();
        const json &descriptor = it.value();
        if (key == "vertices" || key == "edges" || key == "obj_vertices") {
            std::string bytes;
            if (!rotated_buffer(descriptor, delta, false, bytes)) return false;
            json next = buffer_artifact(bytes, ".bin");
            if (key == "vertices" || (key == "obj_vertices" && old_obj_vertices == (*buffers)["vertices"])) {
                vertices = next;
            }
            next_buffers[key] = next;
        } else if (key == "normals") {
            std::string bytes;
            if (!rotated_buffer(descriptor, delta, true, bytes)) return false;
            next_buffers[key] = buffer_artifact(bytes, ".bin");
        } else if (key == "triangles") {
            if (flip) {
                std::string bytes;
                if (!flipped_triangles(descriptor, bytes)) return false;
                next_buffers[key] = buffer_artifact(bytes, ".bin");
            } else {
                next_buffers[key] = descriptor;
            }
        } else if (key == "triangles_per_face" || key == "segments_per_edge"
                   || key == "face_types" || key == "edge_types") {
            next_buffers[key] = descriptor;
        } else {
            return false;
        }
    }
    if (!vertices.is_null() && has_obj_vertices && !next_buffers.contains("obj_vertices")) {
        next_buffers["obj_vertices"] = vertices;
    }
    if (!next_buffers.contains("vertices")) return false;
    out = mesh;
    out["buffers"] = next_buffers;
    out["format"] = MESH_FORMAT;
    out["cache_policy"] = display_policy_for(deflection);
    out["tolerance_mm"] = deflection;
    out["mesh_frame"] = target_frame;
    return true;
}

struct FeatureRecord {
    std::string id;
    std::string kind;
    double diameter = 0;
    double height = 0;
    double counterbore_diameter = 0;
    double countersink_diameter = 0;
    std::array<double, 3> at = {0, 0, 0};
    std::array<double, 2> pocket_size = {0, 0};
    double pocket_depth = 0;
    std::string axis = "z";
    bool is_hole = false;
    /// STEPCAF root product name when the feature is a step_import.
    std::string imported_name;
    int imported_roots = 0;
};

static std::string xcaf_label_name(const TDF_Label &label, const std::string &fallback) {
    Handle(TDataStd_Name) name_attr;
    if (!label.FindAttribute(TDataStd_Name::GetID(), name_attr)) return fallback;
    const TCollection_ExtendedString value = name_attr->Get();
    std::string utf8;
    utf8.reserve(static_cast<size_t>(value.Length()));
    for (Standard_Integer i = 1; i <= value.Length(); ++i) {
        Standard_ExtCharacter ch = value.Value(i);
        if (ch >= 32 && ch < 127) utf8.push_back(static_cast<char>(ch));
    }
    while (!utf8.empty() && utf8.back() == ' ') utf8.pop_back();
    size_t start = 0;
    while (start < utf8.size() && utf8[start] == ' ') ++start;
    utf8 = utf8.substr(start);
    return utf8.empty() ? fallback : utf8;
}

static json xcaf_location_translation(const TopLoc_Location &location) {
    const gp_XYZ part = location.Transformation().TranslationPart();
    return json::array({part.X(), part.Y(), part.Z()});
}

static json xcaf_label_color(const Handle(XCAFDoc_ColorTool) &colors, const TDF_Label &label);

/// Walk free shapes and components into a JSON tree for L01 hierarchy fidelity.
static json xcaf_walk(
    const Handle(XCAFDoc_ShapeTool) &shapes,
    const Handle(XCAFDoc_ColorTool) &colors,
    const TDF_Label &label,
    const std::string &fallback,
    int depth
) {
    if (depth > 32) {
        return json{{"name", fallback}, {"kind", "truncated"}, {"valid", false}};
    }
    TDF_Label referred = label;
    if (XCAFDoc_ShapeTool::IsComponent(label)) {
        XCAFDoc_ShapeTool::GetReferredShape(label, referred);
    }
    json node = {
        {"name", xcaf_label_name(label, xcaf_label_name(referred, fallback))},
    };
    const json color = xcaf_label_color(colors, label);
    if (!color.is_null()) node["color"] = color;
    if (XCAFDoc_ShapeTool::IsComponent(label)) {
        node["location"] = xcaf_location_translation(XCAFDoc_ShapeTool::GetLocation(label));
    }
    TDF_LabelSequence components;
    if (XCAFDoc_ShapeTool::GetComponents(referred, components) && components.Length() > 0) {
        json children = json::array();
        for (int index = 1; index <= components.Length(); ++index) {
            children.push_back(xcaf_walk(
                shapes,
                colors,
                components.Value(index),
                "part_" + std::to_string(index),
                depth + 1
            ));
        }
        node["kind"] = "assembly";
        node["children"] = children;
        return node;
    }
    TopoDS_Shape shape = shapes->GetShape(referred);
    node["kind"] = "solid";
    node["valid"] = !shape.IsNull();
    return node;
}

static json xcaf_label_color(const Handle(XCAFDoc_ColorTool) &colors, const TDF_Label &label) {
    if (colors.IsNull()) return nullptr;
    Quantity_Color color;
    if (!colors->GetColor(label, XCAFDoc_ColorGen, color)
        && !colors->GetColor(label, XCAFDoc_ColorSurf, color)
        && !colors->GetColor(label, XCAFDoc_ColorCurv, color)) {
        return nullptr;
    }
    return json::array({color.Red(), color.Green(), color.Blue()});
}

/// Find a named leaf shape in a STEPCAF hierarchy, preserving its placement.
static bool xcaf_find_leaf(
    const Handle(XCAFDoc_ShapeTool) &shapes,
    const TDF_Label &label,
    const TopLoc_Location &parent,
    const std::string &wanted,
    TopoDS_Shape &found,
    int depth
) {
    if (depth > 32) return false;
    TDF_Label referred = label;
    TopLoc_Location here = parent;
    if (XCAFDoc_ShapeTool::IsComponent(label)) {
        XCAFDoc_ShapeTool::GetReferredShape(label, referred);
        here = parent * XCAFDoc_ShapeTool::GetLocation(label);
    }
    TDF_LabelSequence components;
    if (XCAFDoc_ShapeTool::GetComponents(referred, components) && components.Length() > 0) {
        for (int index = 1; index <= components.Length(); ++index) {
            if (xcaf_find_leaf(shapes, components.Value(index), here, wanted, found, depth + 1)) return true;
        }
        return false;
    }
    const std::string name = xcaf_label_name(label, xcaf_label_name(referred, ""));
    if (name != wanted) return false;
    TopoDS_Shape shape = shapes->GetShape(referred);
    if (shape.IsNull()) return false;
    found = here.IsIdentity() ? shape : shape.Moved(here);
    return true;
}

/// Collect located leaf solids under a label for compound reconstruction.
static void xcaf_collect_solids(
    const Handle(XCAFDoc_ShapeTool) &shapes,
    const TDF_Label &label,
    const TopLoc_Location &parent,
    std::vector<TopoDS_Shape> &solids,
    int depth
) {
    if (depth > 32) return;
    TDF_Label referred = label;
    TopLoc_Location here = parent;
    if (XCAFDoc_ShapeTool::IsComponent(label)) {
        XCAFDoc_ShapeTool::GetReferredShape(label, referred);
        here = parent * XCAFDoc_ShapeTool::GetLocation(label);
    }
    TDF_LabelSequence components;
    if (XCAFDoc_ShapeTool::GetComponents(referred, components) && components.Length() > 0) {
        for (int index = 1; index <= components.Length(); ++index) {
            xcaf_collect_solids(shapes, components.Value(index), here, solids, depth + 1);
        }
        return;
    }
    TopoDS_Shape shape = shapes->GetShape(referred);
    if (shape.IsNull()) return;
    if (!here.IsIdentity()) shape = shape.Moved(here);
    solids.push_back(shape);
}

static std::vector<TopoDS_Face> faces_of(const TopoDS_Shape &shape) {
    std::vector<TopoDS_Face> faces;
    TopTools_IndexedMapOfShape map;
    TopExp::MapShapes(shape, TopAbs_FACE, map);
    for (int index = 1; index <= map.Extent(); ++index) faces.push_back(TopoDS::Face(map.FindKey(index)));
    return faces;
}
static std::vector<TopoDS_Edge> edges_of(const TopoDS_Shape &shape) {
    std::vector<TopoDS_Edge> edges;
    TopTools_IndexedMapOfShape map;
    TopExp::MapShapes(shape, TopAbs_EDGE, map);
    for (int index = 1; index <= map.Extent(); ++index) edges.push_back(TopoDS::Edge(map.FindKey(index)));
    return edges;
}

static void classify_features(
    const TopoDS_Shape &shape,
    const std::vector<FeatureRecord> &records,
    std::map<std::string, std::vector<std::string>> &features,
    json &feature_kinds,
    const std::string &fingerprint
) {
    const auto faces = faces_of(shape);
    const Bounds bounds = bounds_of(shape);
    const double z_span = std::max(1e-9, bounds.zmax - bounds.zmin);
    double top_area = -1, bottom_area = -1;
    int top_index = -1, bottom_index = -1;
    struct SurfaceInfo {
        GeomAbs_SurfaceType type;
        bool planar = false;
        gp_Dir normal;
        bool cylindrical = false;
        double radius = 0;
        gp_Ax1 axis;
        bool spherical = false;
        bool conical = false;
        double area = 0;
    };
    std::vector<SurfaceInfo> info;
    for (size_t index = 0; index < faces.size(); ++index) {
        SurfaceInfo item{};
        BRepAdaptor_Surface surface(faces[index]);
        item.type = surface.GetType();
        GProp_GProps props;
        BRepGProp::SurfaceProperties(faces[index], props);
        item.area = props.Mass();
        if (surface.GetType() == GeomAbs_Plane) {
            item.planar = true;
            item.normal = surface.Plane().Axis().Direction();
            if (faces[index].Orientation() == TopAbs_REVERSED) item.normal.Reverse();
            Bounds face_bounds = bounds_of(faces[index]);
            const bool horizontal = std::abs(item.normal.Z()) > 0.999;
            if (horizontal && item.normal.Z() > 0 && face_bounds.zmax >= bounds.zmax - TOL_MM) {
                if (item.area > top_area) { top_area = item.area; top_index = static_cast<int>(index); }
            }
            if (horizontal && item.normal.Z() < 0 && face_bounds.zmin <= bounds.zmin + TOL_MM) {
                if (item.area > bottom_area) { bottom_area = item.area; bottom_index = static_cast<int>(index); }
            }
        } else if (surface.GetType() == GeomAbs_Cylinder) {
            item.cylindrical = true;
            item.radius = surface.Cylinder().Radius();
            item.axis = surface.Cylinder().Axis();
        } else if (surface.GetType() == GeomAbs_Sphere) {
            item.spherical = true;
        } else if (surface.GetType() == GeomAbs_Cone) {
            item.conical = true;
        }
        info.push_back(item);
    }
    auto add = [&](const std::string &key, const std::string &id) {
        auto &items = features[key];
        if (std::find(items.begin(), items.end(), id) == items.end()) items.push_back(id);
    };
    if (top_index >= 0) add("__top", "face:" + std::to_string(top_index));
    if (bottom_index >= 0) add("__bottom", "face:" + std::to_string(bottom_index));
    const char *box_roles[] = {"x_min", "x_max", "y_min", "y_max"};
    const double box_limits[] = {bounds.xmin, bounds.xmax, bounds.ymin, bounds.ymax};
    const int box_axis[] = {0, 0, 1, 1};
    const double box_sign[] = {-1, 1, -1, 1};
    for (size_t index = 0; index < faces.size(); ++index) {
        if (!info[index].planar) continue;
        Bounds face_bounds = bounds_of(faces[index]);
        const gp_Dir &normal = info[index].normal;
        for (int role = 0; role < 4; ++role) {
            const int axis = box_axis[role];
            const double value = axis == 0 ? normal.X() : normal.Y();
            if (value * box_sign[role] < 0.999) continue;
            const double coordinate = axis == 0 ? (box_sign[role] < 0 ? face_bounds.xmin : face_bounds.xmax)
                                              : (box_sign[role] < 0 ? face_bounds.ymin : face_bounds.ymax);
            if (std::abs(coordinate - box_limits[role]) > TOL_MM) continue;
            add(std::string("__") + box_roles[role], "face:" + std::to_string(index));
        }
    }
    for (const FeatureRecord &record : records) {
        const std::string side_key = record.id + "/" + (record.is_hole ? "wall" : "side");
        for (size_t index = 0; index < faces.size(); ++index) {
            const SurfaceInfo &item = info[index];
            if (record.kind == "step_import") add(record.id + "/body", "face:" + std::to_string(index));
            if (record.kind == "counterbore") {
                if (item.cylindrical) {
                    if (std::abs(item.radius - record.diameter / 2) < TOL_MM) add(record.id + "/wall", "face:" + std::to_string(index));
                    if (std::abs(item.radius - record.counterbore_diameter / 2) < TOL_MM) add(record.id + "/counterbore_wall", "face:" + std::to_string(index));
                }
            }
            if (record.kind == "countersink") {
                if (item.cylindrical && std::abs(item.radius - record.diameter / 2) < TOL_MM) add(record.id + "/wall", "face:" + std::to_string(index));
                if (item.conical) add(record.id + "/countersink", "face:" + std::to_string(index));
            }
            if (record.kind == "pocket") {
                const Bounds face_bounds = bounds_of(faces[index]);
                const double top = bounds.zmax, bottom = top - record.pocket_depth;
                if (face_bounds.xmin >= record.at[0] - record.pocket_size[0] / 2 - TOL_MM
                    && face_bounds.xmax <= record.at[0] + record.pocket_size[0] / 2 + TOL_MM
                    && face_bounds.ymin >= record.at[1] - record.pocket_size[1] / 2 - TOL_MM
                    && face_bounds.ymax <= record.at[1] + record.pocket_size[1] / 2 + TOL_MM
                    && face_bounds.zmin >= bottom - TOL_MM && face_bounds.zmax <= top + TOL_MM) {
                    if (item.planar && std::abs(item.normal.Z()) > 0.999 && face_bounds.zmax <= bottom + TOL_MM) {
                        add(record.id + "/floor", "face:" + std::to_string(index));
                    } else {
                        add(record.id + "/wall", "face:" + std::to_string(index));
                    }
                }
            }
            if (record.kind == "offset" && !item.planar) add(record.id + "/surface", "face:" + std::to_string(index));
            if (record.kind == "extrude" || record.kind == "revolve" || record.kind == "sweep"
                || record.kind == "loft") {
                if (!item.planar) {
                    add(record.id + "/side", "face:" + std::to_string(index));
                } else if (record.kind == "sweep" || record.kind == "loft") {
                    const Bounds face_bounds = bounds_of(faces[index]);
                    const bool near_start =
                        std::abs(face_bounds.xmin - record.at[0]) < TOL_MM
                        && std::abs(face_bounds.ymin - record.at[1]) < TOL_MM
                        && std::abs(face_bounds.zmin - record.at[2]) < TOL_MM;
                    add(record.id + (near_start ? "/start" : "/end"), "face:" + std::to_string(index));
                } else {
                    const double nx = item.normal.X(), ny = item.normal.Y(), nz = item.normal.Z();
                    const double along = std::abs(record.axis.find('x') != std::string::npos ? nx
                        : record.axis.find('y') != std::string::npos ? ny : nz);
                    if (along > 0.999) {
                        const Bounds face_bounds = bounds_of(faces[index]);
                        const double coordinate = record.axis.find('x') != std::string::npos ? face_bounds.xmin
                            : record.axis.find('y') != std::string::npos ? face_bounds.ymin : face_bounds.zmin;
                        const double origin = record.axis.find('x') != std::string::npos ? bounds.xmin
                            : record.axis.find('y') != std::string::npos ? bounds.ymin : bounds.zmin;
                        add(record.id + (coordinate <= origin + TOL_MM ? "/start" : "/end"), "face:" + std::to_string(index));
                    } else {
                        add(record.id + "/side", "face:" + std::to_string(index));
                    }
                }
            }
            if (record.kind == "sphere" && item.spherical) add(record.id + "/surface", "face:" + std::to_string(index));
            if (record.kind == "box" && item.planar) {
                const std::string key = record.id + "/top";
                if (item.normal.Z() > 0.999) add(key, "face:" + std::to_string(index));
                const std::string bottom = record.id + "/bottom";
                if (item.normal.Z() < -0.999) add(bottom, "face:" + std::to_string(index));
            }
            if (record.kind == "cylinder" && item.cylindrical && std::abs(item.radius - record.diameter / 2) < TOL_MM) {
                add(side_key, "face:" + std::to_string(index));
            }
            if (record.is_hole && item.cylindrical && std::abs(item.radius - record.diameter / 2) < TOL_MM) {
                gp_Pnt origin = item.axis.Location();
                const std::array<double, 3> at = record.at;
                (void)at;
                const bool same_axis = std::abs(std::abs(item.axis.Direction().Z()) - 1) < 1e-6;
                if (same_axis) add(side_key, "face:" + std::to_string(index));
            }
            if (record.kind == "cone" && item.conical) add(record.id + "/side", "face:" + std::to_string(index));
            if (record.kind == "thread" && item.type == GeomAbs_BSplineSurface) {
                // Helical flanks are ruled B-spline faces.
                add(record.id + "/side", "face:" + std::to_string(index));
            }
            if (record.kind == "thread" && item.cylindrical && std::abs(item.radius - record.diameter / 2) < TOL_MM * 10.0) {
                // Crest lands of the thread are exact cylinders at the major radius, coaxial with the thread.
                try {
                    const gp_Dir thread_axis = axis_direction(record.axis);
                    if (std::abs(std::abs(item.axis.Direction().Dot(thread_axis)) - 1.0) < 1.0e-9) {
                        add(record.id + "/side", "face:" + std::to_string(index));
                    }
                } catch (const std::exception &) {
                    // Invalid thread axes fail during construction.
                }
            }
            if ((record.kind == "fillet" || record.kind == "chamfer") && !item.planar) {
                add(record.id + "/surface", "face:" + std::to_string(index));
            }
        }
        if (record.kind == "cylinder" || record.kind == "cone" || record.is_hole || record.kind == "counterbore" || record.kind == "countersink") {
            if (top_index >= 0) add(record.id + "/top", "face:" + std::to_string(top_index));
            if (bottom_index >= 0) add(record.id + "/bottom", "face:" + std::to_string(bottom_index));
        }
        if (record.kind == "box") {
            const char *roles[] = {"x_min", "x_max", "y_min", "y_max"};
            for (const char *role : roles) {
                auto it = features.find(std::string("__") + role);
                if (it != features.end()) {
                    for (const auto &id : it->second) add(record.id + "/" + role, id);
                }
            }
        }
    }
    // The unqualified top/bottom role belongs to the first additive primitive.
    auto hoist = [&](const char *hidden, const char *role) {
        auto it = features.find(hidden);
        if (it == features.end()) return;
        std::string owner;
        for (const FeatureRecord &record : records) {
            if (record.kind == "box" || record.kind == "cylinder" || record.kind == "cone") {
                owner = record.id;
                break;
            }
        }
        for (const auto &id : it->second) {
            if (!owner.empty()) add(owner + "/" + role, id);
            add(std::string(role), id);
        }
    };
    hoist("__top", "top");
    hoist("__bottom", "bottom");
    for (const auto &[key, ids] : features) {
        if (key.rfind("__", 0) == 0) continue;
        size_t face_count = 0, edge_count = 0;
        for (const auto &id : ids) {
            if (id.rfind("face:", 0) == 0) face_count++;
            else edge_count++;
        }
        const std::string digest = sha256_hex(fingerprint + ":" + key + ":" + [&] {
            std::string joined;
            for (const auto &id : features.at(key)) joined += id + ";";
            return joined;
        }());
        feature_kinds[key] = json{
            {"entity", face_count && edge_count ? "mixed" : edge_count ? "edge" : "face"},
            {"count", ids.size()},
            {"faces", face_count},
            {"edges", edge_count},
            {"hash", digest}
        };
    }
}

struct PartShape {
    std::string id;
    std::string name;
    TopoDS_Shape shape;
    std::vector<FeatureRecord> records;
    json references;
    double density = 1000.0;
    json color;
};

static gp_Trsf frame_rotation_for_axis(const std::string &axis, const std::array<double, 3> &at) {
    gp_Trsf rotation;
    if (axis == "x") rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 1, 0)), M_PI / 2);
    else if (axis == "-x") rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 1, 0)), -M_PI / 2);
    else if (axis == "y") rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(1, 0, 0)), -M_PI / 2);
    else if (axis == "-y") rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(1, 0, 0)), M_PI / 2);
    // Composition preserves the rotation; SetTranslation alone resets it.
    gp_Trsf translation;
    translation.SetTranslation(gp_Vec(at[0], at[1], at[2]));
    return translation * rotation;
}

static std::string parameter_error(const std::string &parameter, const std::string &message) {
    return "parameter `" + parameter + "`: " + message;
}

struct AxisBasis {
    gp_Dir normal;
    gp_Dir u;
    gp_Dir v;
};

static AxisBasis path_axis_basis(const std::string &axis) {
    if (axis == "z") return {gp_Dir(0, 0, 1), gp_Dir(1, 0, 0), gp_Dir(0, 1, 0)};
    if (axis == "-z") return {gp_Dir(0, 0, -1), gp_Dir(1, 0, 0), gp_Dir(0, -1, 0)};
    if (axis == "x") return {gp_Dir(1, 0, 0), gp_Dir(0, 1, 0), gp_Dir(0, 0, 1)};
    if (axis == "-x") return {gp_Dir(-1, 0, 0), gp_Dir(0, 1, 0), gp_Dir(0, 0, -1)};
    if (axis == "y") return {gp_Dir(0, 1, 0), gp_Dir(0, 0, 1), gp_Dir(1, 0, 0)};
    if (axis == "-y") return {gp_Dir(0, -1, 0), gp_Dir(0, 0, 1), gp_Dir(-1, 0, 0)};
    throw std::runtime_error(parameter_error("axis", "must be x, y, z, -x, -y or -z"));
}

static double finite_number(const json &object, const char *key, double fallback, const std::string &context) {
    const double value = number(object, key, fallback);
    if (!std::isfinite(value)) {
        throw std::runtime_error(parameter_error(context, std::string("`") + key + "` must be finite"));
    }
    return value;
}

static std::array<double, 3> number_vec3(const json &value, const std::string &what) {
    if (!value.is_array() || value.size() != 3) {
        throw std::runtime_error(parameter_error(what, "must be [x, y, z]"));
    }
    std::array<double, 3> out{};
    for (size_t index = 0; index < 3; ++index) {
        if (!value[index].is_number()) {
            throw std::runtime_error(parameter_error(what, "must contain finite numbers"));
        }
        out[index] = value[index].get<double>();
        if (!std::isfinite(out[index])) {
            throw std::runtime_error(parameter_error(what, "must contain finite numbers"));
        }
    }
    return out;
}

static std::array<double, 3> path_vec3(const json &object, const char *key, const std::string &what) {
    auto it = object.find(key);
    if (it == object.end() || it->is_null()) {
        throw std::runtime_error(parameter_error(what, std::string("needs `") + key + "`"));
    }
    return number_vec3(*it, what + "." + key);
}

static gp_Pnt point_from_array(const std::array<double, 3> &value) {
    return gp_Pnt(value[0], value[1], value[2]);
}

static gp_Pnt frame_point(
    const gp_Pnt &center,
    double radius,
    const gp_Dir &u,
    const gp_Dir &v,
    double angle,
    const gp_Dir &normal,
    double axial
) {
    return center.Translated(
        gp_Vec(u) * (radius * std::cos(angle))
        + gp_Vec(v) * (radius * std::sin(angle))
        + gp_Vec(normal) * axial);
}

struct PathSegment {
    std::string kind;
    std::vector<gp_Pnt> points;
    gp_Pnt center;
    gp_Dir normal{0, 0, 1};
    gp_Dir u{1, 0, 0};
    gp_Dir v{0, 1, 0};
    double radius = 0;
    double start_angle = 0;
    double sweep_angle = 0;
    double pitch = 0;
    double height = 0;
    double lead = 0;
    double helix_start = 0;
    int handed = 1;
    double length = 0;

    gp_Pnt evaluate(double s) const {
        const double clamped = std::max(0.0, std::min(s, length));
        if (kind == "polyline" || kind == "line") {
            if (points.empty()) throw std::runtime_error("Path segment has no points");
            double remaining = clamped;
            for (size_t index = 1; index < points.size(); ++index) {
                const double segment = points[index - 1].Distance(points[index]);
                if (remaining <= segment || index + 1 == points.size()) {
                    const double t = segment > 0 ? std::min(1.0, remaining / segment) : 0.0;
                    return points[index - 1].Translated(gp_Vec(points[index - 1], points[index]) * t);
                }
                remaining -= segment;
            }
            return points.back();
        }
        if (kind == "arc" || kind == "circle") {
            const double sign = sweep_angle >= 0 ? 1.0 : -1.0;
            const double angle = start_angle + (radius > 0 ? sign * clamped / radius : 0.0);
            return frame_point(center, radius, u, v, angle, normal, 0.0);
        }
        if (kind == "helix") {
            const double t = length > 0 ? height * (clamped / length) : 0.0;
            const double angle = helix_start + handed * 2.0 * M_PI * t / lead;
            return frame_point(center, radius, u, v, angle, normal, t);
        }
        throw std::runtime_error("Unsupported path segment kind: " + kind);
    }

    gp_Dir tangent(double s) const {
        const double clamped = std::max(0.0, std::min(s, length));
        if (kind == "polyline" || kind == "line") {
            double remaining = clamped;
            for (size_t index = 1; index < points.size(); ++index) {
                const double segment = points[index - 1].Distance(points[index]);
                if (remaining <= segment || index + 1 == points.size()) {
                    gp_Vec direction(points[index - 1], points[index]);
                    if (direction.Magnitude() <= TOL_MM) throw std::runtime_error("Path segment has zero length");
                    return gp_Dir(direction);
                }
                remaining -= segment;
            }
            throw std::runtime_error("Path segment has no direction");
        }
        if (kind == "arc" || kind == "circle") {
            const double sign = sweep_angle >= 0 ? 1.0 : -1.0;
            const double angle = start_angle + (radius > 0 ? sign * clamped / radius : 0.0);
            gp_Vec direction = gp_Vec(u) * (-std::sin(angle)) + gp_Vec(v) * std::cos(angle);
            if (sign < 0) direction.Reverse();
            return gp_Dir(direction);
        }
        if (kind == "helix") {
            const double t = length > 0 ? height * (clamped / length) : 0.0;
            const double angle = helix_start + handed * 2.0 * M_PI * t / lead;
            gp_Vec direction = gp_Vec(normal)
                + (gp_Vec(u) * (-std::sin(angle)) + gp_Vec(v) * std::cos(angle)) * (radius * handed * 2.0 * M_PI / lead);
            return gp_Dir(direction);
        }
        throw std::runtime_error("Unsupported path segment kind: " + kind);
    }

    gp_Pnt start_point() const { return evaluate(0.0); }
    gp_Pnt end_point() const { return evaluate(length); }
};

static TopoDS_Edge interpolated_edge(const std::vector<gp_Pnt> &points) {
    if (points.size() < 2) throw std::runtime_error("Curve needs at least two points");
    Handle(TColgp_HArray1OfPnt) array = new TColgp_HArray1OfPnt(1, static_cast<Standard_Integer>(points.size()));
    for (size_t index = 0; index < points.size(); ++index) {
        array->SetValue(static_cast<Standard_Integer>(index + 1), points[index]);
    }
    GeomAPI_Interpolate interpolate(array, Standard_False, 1.0e-6);
    interpolate.Perform();
    if (!interpolate.IsDone()) throw std::runtime_error("Curve interpolation failed");
    BRepBuilderAPI_MakeEdge edge(interpolate.Curve());
    if (!edge.IsDone()) throw std::runtime_error("Interpolated curve is not a valid edge");
    return edge.Edge();
}

static void append_path_segments(const json &path, std::vector<PathSegment> &out, int depth, bool legacy = false) {
    if (depth > 8) throw std::runtime_error(parameter_error("path", "composite path nesting is too deep"));
    if (path.is_array()) {
        if (path.size() < 2 || path.size() > 64) throw std::runtime_error(parameter_error("path", "needs 2 to 64 points"));
        PathSegment segment;
        segment.kind = "polyline";
        for (const auto &item : path) {
            const auto coords = number_vec3(item, "path");
            gp_Pnt point = point_from_array(coords);
            if (!segment.points.empty() && segment.points.back().Distance(point) <= 1e-9) {
                throw std::runtime_error(parameter_error("path", "has a zero-length segment"));
            }
            segment.points.push_back(point);
        }
        for (size_t index = 1; index < segment.points.size(); ++index) {
            segment.length += segment.points[index - 1].Distance(segment.points[index]);
        }
        out.push_back(segment);
        return;
    }
    if (!path.is_object()) throw std::runtime_error(parameter_error("path", "must be [x, y, z] points or a tagged path object"));
    (void)legacy;
    const std::string kind = text(path, "kind", "");
    if (kind == "polyline") {
        if (!path.contains("points") || !path["points"].is_array() || path["points"].size() < 2) {
            throw std::runtime_error(parameter_error("path", "polyline needs at least two points"));
        }
        PathSegment segment;
        segment.kind = "polyline";
        for (const auto &item : path["points"]) {
            gp_Pnt point = point_from_array(number_vec3(item, "path.points"));
            if (!segment.points.empty() && segment.points.back().Distance(point) <= 1e-9) {
                throw std::runtime_error(parameter_error("path", "polyline has a zero-length segment"));
            }
            segment.points.push_back(point);
        }
        for (size_t index = 1; index < segment.points.size(); ++index) {
            segment.length += segment.points[index - 1].Distance(segment.points[index]);
        }
        out.push_back(segment);
        return;
    }
    if (kind == "line") {
        PathSegment segment;
        segment.kind = "line";
        segment.points.push_back(point_from_array(path_vec3(path, "start", "path")));
        segment.points.push_back(point_from_array(path_vec3(path, "end", "path")));
        segment.length = segment.points[0].Distance(segment.points[1]);
        if (segment.length <= 1e-9) throw std::runtime_error(parameter_error("path", "line has zero length"));
        out.push_back(segment);
        return;
    }
    if (kind == "arc" || kind == "circle") {
        PathSegment segment;
        segment.kind = kind;
        segment.center = point_from_array(path_vec3(path, "center", "path"));
        const double radius = finite_number(path, "radius", 0.0, "path");
        if (radius <= 0.0) throw std::runtime_error(parameter_error("radius", "must be positive"));
        segment.radius = radius;
        const std::string axis = text(path, "axis", "z");
        const AxisBasis basis = path_axis_basis(axis);
        segment.normal = basis.normal;
        segment.u = basis.u;
        segment.v = basis.v;
        if (kind == "arc") {
            segment.start_angle = finite_number(path, "start_angle", 0.0, "path") * M_PI / 180.0;
            const double sweep = finite_number(path, "sweep_angle", 0.0, "path");
            if (std::abs(sweep) <= 1e-6 || std::abs(sweep) > 360.0 + 1e-6) {
                throw std::runtime_error(parameter_error("sweep_angle", "must be non-zero and at most 360 degrees"));
            }
            segment.sweep_angle = sweep * M_PI / 180.0;
            segment.length = radius * std::abs(segment.sweep_angle);
        } else {
            segment.start_angle = 0.0;
            segment.sweep_angle = 2.0 * M_PI;
            segment.length = 2.0 * M_PI * radius;
        }
        out.push_back(segment);
        return;
    }
    if (kind == "helix") {
        PathSegment segment;
        segment.kind = "helix";
        segment.center = point_from_array(path_vec3(path, "center", "path"));
        const double radius = finite_number(path, "radius", 0.0, "path");
        const double pitch = finite_number(path, "pitch", 0.0, "path");
        const double height = finite_number(path, "height", 0.0, "path");
        if (radius <= 0.0 || pitch <= 0.0 || height <= 0.0) {
            throw std::runtime_error(parameter_error("helix", "radius, pitch and height must be positive"));
        }
        const std::string handedness = text(path, "handedness", "right");
        if (handedness != "right" && handedness != "left") {
            throw std::runtime_error(parameter_error("handedness", "must be right or left"));
        }
        const std::string axis = text(path, "axis", "z");
        const AxisBasis basis = path_axis_basis(axis);
        segment.radius = radius;
        segment.pitch = pitch;
        segment.height = height;
        segment.lead = (path.contains("lead") && !path["lead"].is_null()) ? finite_number(path, "lead", pitch, "path") : pitch;
        if (segment.lead <= 0.0) throw std::runtime_error(parameter_error("lead", "must be positive"));
        segment.helix_start = finite_number(path, "start_angle", 0.0, "path") * M_PI / 180.0;
        segment.normal = basis.normal;
        segment.u = basis.u;
        segment.v = basis.v;
        segment.handed = handedness == "left" ? -1 : 1;
        const double around = radius * 2.0 * M_PI * height / segment.lead;
        segment.length = std::sqrt(height * height + around * around);
        if (segment.length <= 0.0 || !std::isfinite(segment.length)) {
            throw std::runtime_error(parameter_error("path", "helix has no finite length"));
        }
        out.push_back(segment);
        return;
    }
    if (kind == "composite") {
        if (!path.contains("segments") || !path["segments"].is_array() || path["segments"].empty()) {
            throw std::runtime_error(parameter_error("path", "composite path needs segments"));
        }
        for (const auto &item : path["segments"]) {
            std::vector<PathSegment> child;
            append_path_segments(item, child, depth + 1);
            if (child.empty()) continue;
            if (!out.empty()) {
                const double gap = out.back().end_point().Distance(child.front().start_point());
                if (gap > 1e-5) {
                    throw std::runtime_error(parameter_error("path", "composite segments do not meet (gap exceeds 1e-5 mm)"));
                }
            }
            for (const auto &segment : child) out.push_back(segment);
        }
        return;
    }
    throw std::runtime_error(parameter_error("path", "unsupported tagged path kind `" + kind + "`"));
}

struct PathCurve {
    std::vector<PathSegment> segments;
    double length = 0.0;
    bool reversed = false;
    bool closed = false;
    bool has_axis = false;
    gp_Pnt center;
    gp_Dir axis{0, 0, 1};
    double radius = 0.0;
    std::string primary_kind;

    gp_Pnt point_forward(double s) const {
        double remaining = std::max(0.0, std::min(s, length));
        for (const auto &segment : segments) {
            if (remaining <= segment.length || &segment == &segments.back()) return segment.evaluate(std::min(remaining, segment.length));
            remaining -= segment.length;
        }
        if (!segments.empty()) return segments.back().end_point();
        throw std::runtime_error("Path has no segments");
    }

    gp_Dir tangent_forward(double s) const {
        double remaining = std::max(0.0, std::min(s, length));
        for (const auto &segment : segments) {
            if (remaining <= segment.length || &segment == &segments.back()) return segment.tangent(std::min(remaining, segment.length));
            remaining -= segment.length;
        }
        throw std::runtime_error("Path has no tangent");
    }

    gp_Pnt evaluate(double s) const {
        return point_forward(reversed ? length - s : s);
    }

    gp_Dir tangent(double s) const {
        const double local = reversed ? length - s : s;
        gp_Dir direction = tangent_forward(local);
        if (reversed) direction.Reverse();
        return direction;
    }

    gp_Pnt start_point() const { return evaluate(0.0); }
    gp_Pnt end_point() const { return evaluate(length); }

    TopoDS_Edge segment_edge(const PathSegment &segment, bool reverse_segment) const {
        if (segment.kind == "polyline" || segment.kind == "line") {
            std::vector<gp_Pnt> points = segment.points;
            if (reverse_segment) std::reverse(points.begin(), points.end());
            if (points.size() == 2) {
                BRepBuilderAPI_MakeEdge edge(points[0], points[1]);
                if (!edge.IsDone()) throw std::runtime_error("Path line edge is invalid");
                return edge.Edge();
            }
            // Polyline segments are split by the caller; this branch only
            // handles line segments.
            throw std::runtime_error("Internal path polyline branch");
        }
        if (segment.kind == "arc" || segment.kind == "circle") {
            if (segment.kind == "circle" || std::abs(segment.sweep_angle) >= 2.0 * M_PI - 1e-6) {
                gp_Ax2 frame(segment.center, segment.normal, segment.u);
                gp_Circ circle(frame, segment.radius);
                BRepBuilderAPI_MakeEdge edge(circle);
                if (!edge.IsDone()) throw std::runtime_error("Circle path edge is invalid");
                TopoDS_Edge result = edge.Edge();
                if (reverse_segment) result = TopoDS::Edge(result.Reversed());
                return result;
            }
            double start = segment.start_angle;
            double sweep = segment.sweep_angle;
            if (reverse_segment) {
                start += sweep;
                sweep = -sweep;
            }
            const gp_Pnt p0 = frame_point(segment.center, segment.radius, segment.u, segment.v, start, segment.normal, 0.0);
            const gp_Pnt pm = frame_point(segment.center, segment.radius, segment.u, segment.v, start + sweep / 2.0, segment.normal, 0.0);
            const gp_Pnt p1 = frame_point(segment.center, segment.radius, segment.u, segment.v, start + sweep, segment.normal, 0.0);
            BRepBuilderAPI_MakeEdge edge(GC_MakeArcOfCircle(p0, pm, p1).Value());
            if (!edge.IsDone()) throw std::runtime_error("Arc path edge is invalid");
            return edge.Edge();
        }
        if (segment.kind == "helix") {
            const double turns = segment.height / segment.lead;
            const int samples = std::max(16, std::min(1024, static_cast<int>(std::ceil(turns * 16.0)) + 1));
            std::vector<gp_Pnt> points;
            points.reserve(static_cast<size_t>(samples) + 1);
            for (int index = 0; index <= samples; ++index) {
                const double s = segment.length * static_cast<double>(index) / static_cast<double>(samples);
                points.push_back(segment.evaluate(s));
            }
            if (reverse_segment) std::reverse(points.begin(), points.end());
            return interpolated_edge(points);
        }
        throw std::runtime_error("Unsupported path segment kind: " + segment.kind);
    }

    TopoDS_Wire wire() const {
        BRepBuilderAPI_MakeWire wire;
        if (segments.empty()) throw std::runtime_error("Path has no segments");
        for (size_t step = 0; step < segments.size(); ++step) {
            const size_t index = reversed ? segments.size() - 1 - step : step;
            const PathSegment &segment = segments[index];
            const bool reverse_segment = reversed;
            if (segment.kind == "polyline" || segment.kind == "line") {
                std::vector<gp_Pnt> points = segment.points;
                if (reverse_segment) std::reverse(points.begin(), points.end());
                for (size_t point = 1; point < points.size(); ++point) {
                    BRepBuilderAPI_MakeEdge edge(points[point - 1], points[point]);
                    if (!edge.IsDone()) throw std::runtime_error("Path segment edge is invalid");
                    wire.Add(edge.Edge());
                }
            } else {
                wire.Add(segment_edge(segment, reverse_segment));
            }
        }
        if (!wire.IsDone()) throw std::runtime_error("Path is not a valid wire");
        return wire.Wire();
    }
};

static PathCurve parse_path_curve(const json &path, bool reverse, const std::string &parameter = "path") {
    PathCurve curve;
    try {
        append_path_segments(path, curve.segments, 0);
    } catch (const std::exception &error) {
        const std::string message = error.what();
        if (message.rfind("parameter `", 0) == 0) throw;
        throw std::runtime_error(parameter_error(parameter, message));
    }
    if (curve.segments.empty()) throw std::runtime_error(parameter_error(parameter, "has no segments"));
    for (const auto &segment : curve.segments) curve.length += segment.length;
    if (!std::isfinite(curve.length) || curve.length <= TOL_MM) {
        throw std::runtime_error(parameter_error(parameter, "has zero length"));
    }
    curve.reversed = reverse;
    if (curve.segments.size() == 1) {
        const PathSegment &segment = curve.segments.front();
        curve.primary_kind = segment.kind;
        if (segment.kind == "helix" || segment.kind == "circle") {
            curve.has_axis = true;
            curve.center = segment.center;
            curve.axis = segment.normal;
            curve.radius = segment.radius;
        }
    }
    const gp_Pnt first = curve.start_point();
    const gp_Pnt last = curve.end_point();
    curve.closed = first.Distance(last) <= 1e-6;
    return curve;
}

static TopoDS_Wire loop_wire(const json &profile, const std::array<double, 3> &at, const std::string &axis, bool revolve) {
    if (!profile.is_object()) throw std::runtime_error("Profile loop must be an object");
    const std::string kind = text(profile, "kind", "");
    std::array<double, 2> center = {0, 0};
    if (profile.contains("center") && profile["center"].is_array()) {
        const auto &item = profile["center"];
        if (item.size() != 2) throw std::runtime_error("Profile center must be [x, y]");
        center = {item[0].get<double>(), item[1].get<double>()};
    }
    const auto point3 = [&](double x, double y) {
        // Extrusion profiles live in local XY. Revolution profiles live in the
        // meridional XZ plane, where x is radial distance and y is axial.
        return revolve ? gp_Pnt(x, 0, y) : gp_Pnt(x, y, 0);
    };
    if (kind == "bezier" || kind == "bspline") {
        if (!profile.contains("points") || !profile["points"].is_array()) {
            throw std::runtime_error(kind + " profile needs points");
        }
        std::vector<std::array<double, 2>> points;
        for (const auto &item : profile["points"]) {
            if (!item.is_array() || item.size() != 2 || !item[0].is_number() || !item[1].is_number()) {
                throw std::runtime_error(kind + " profile points must be [x, y] numbers");
            }
            const std::array<double, 2> point = {item[0].get<double>(), item[1].get<double>()};
            if (!std::isfinite(point[0]) || !std::isfinite(point[1])) {
                throw std::runtime_error(kind + " profile points must be finite");
            }
            points.push_back(point);
        }
        if (points.size() < 2) throw std::runtime_error(kind + " profile needs at least two points");
        const bool periodic = profile.value("periodic", false);
        if (periodic && points.size() > 3) {
            const auto &first = points.front();
            const auto &last = points.back();
            if (std::hypot(first[0] - last[0], first[1] - last[1]) <= 1e-6) points.pop_back();
        }
        Handle(Geom_Curve) curve;
        TopoDS_Edge profile_edge;
        if (kind == "bezier") {
            if (points.size() == 2) {
                BRepBuilderAPI_MakeEdge maker(point3(points[0][0], points[0][1]), point3(points[1][0], points[1][1]));
                if (!maker.IsDone()) throw std::runtime_error("Bezier profile line is invalid");
                profile_edge = maker.Edge();
            } else {
                TColgp_Array1OfPnt poles(1, static_cast<Standard_Integer>(points.size()));
                for (size_t index = 0; index < points.size(); ++index) {
                    poles.SetValue(static_cast<Standard_Integer>(index + 1), point3(points[index][0], points[index][1]));
                }
                curve = new Geom_BezierCurve(poles);
                BRepBuilderAPI_MakeEdge maker(curve);
                if (!maker.IsDone()) throw std::runtime_error("Bezier profile curve is not a valid edge");
                profile_edge = maker.Edge();
            }
        } else {
            const int degree = static_cast<int>(number(profile, "degree", 3));
            if (degree != 2 && degree != 3) throw std::runtime_error("bspline profile degree must be 2 or 3");
            if (periodic) {
                Handle(TColgp_HArray1OfPnt) array = new TColgp_HArray1OfPnt(1, static_cast<Standard_Integer>(points.size()));
                for (size_t index = 0; index < points.size(); ++index) {
                    array->SetValue(static_cast<Standard_Integer>(index + 1), point3(points[index][0], points[index][1]));
                }
                GeomAPI_Interpolate interpolate(array, Standard_True, 1.0e-6);
                interpolate.Perform();
                if (!interpolate.IsDone()) throw std::runtime_error("Periodic bspline profile interpolation failed");
                curve = interpolate.Curve();
                BRepBuilderAPI_MakeEdge maker(curve);
                if (!maker.IsDone()) throw std::runtime_error("Periodic bspline profile is not a valid edge");
                profile_edge = maker.Edge();
            } else if (degree == 3) {
                Handle(TColgp_HArray1OfPnt) array = new TColgp_HArray1OfPnt(1, static_cast<Standard_Integer>(points.size()));
                for (size_t index = 0; index < points.size(); ++index) {
                    array->SetValue(static_cast<Standard_Integer>(index + 1), point3(points[index][0], points[index][1]));
                }
                GeomAPI_Interpolate interpolate(array, Standard_False, 1.0e-6);
                interpolate.Perform();
                if (!interpolate.IsDone()) throw std::runtime_error("Bspline profile interpolation failed");
                curve = interpolate.Curve();
                BRepBuilderAPI_MakeEdge maker(curve);
                if (!maker.IsDone()) throw std::runtime_error("Bspline profile is not a valid edge");
                profile_edge = maker.Edge();
            } else {
                TColgp_Array1OfPnt array(1, static_cast<Standard_Integer>(points.size()));
                for (size_t index = 0; index < points.size(); ++index) {
                    array.SetValue(static_cast<Standard_Integer>(index + 1), point3(points[index][0], points[index][1]));
                }
                GeomAPI_PointsToBSpline fit(array, 2, 2, GeomAbs_C1, 1.0e-5);
                if (!fit.IsDone()) throw std::runtime_error("Quadratic bspline profile fit failed");
                curve = fit.Curve();
                BRepBuilderAPI_MakeEdge maker(curve);
                if (!maker.IsDone()) throw std::runtime_error("Quadratic bspline profile is not a valid edge");
                profile_edge = maker.Edge();
            }
        }
        BRepBuilderAPI_MakeWire wire(profile_edge);
        if (!periodic) {
            const gp_Pnt first = point3(points.front()[0], points.front()[1]);
            const gp_Pnt last = point3(points.back()[0], points.back()[1]);
            if (first.Distance(last) > 1e-6) {
                BRepBuilderAPI_MakeEdge closing(last, first);
                if (!closing.IsDone()) throw std::runtime_error(kind + " closing edge is invalid");
                wire.Add(closing.Edge());
            }
        }
        if (!wire.IsDone()) throw std::runtime_error(kind + " profile is not a closed wire");
        return wire.Wire();
    }
    if (kind == "circle") {
        const double diameter = number(profile, "diameter", 0);
        if (diameter <= 0) throw std::runtime_error("Circle profile needs a positive diameter");
        gp_Ax2 frame = revolve
            ? gp_Ax2(gp_Pnt(center[0], 0, center[1]), gp_Dir(0, 1, 0))
            : gp_Ax2(gp_Pnt(center[0], center[1], 0), gp_Dir(0, 0, 1));
        gp_Circ circle(frame, diameter / 2);
        BRepBuilderAPI_MakeEdge edge(circle);
        BRepBuilderAPI_MakeWire wire(edge.Edge());
        if (!wire.IsDone()) throw std::runtime_error("Circle profile is not a valid wire");
        return wire.Wire();
    }
    if (kind == "slot") {
        if (revolve) throw std::runtime_error("Slot profiles do not support revolve yet");
        const double slot_length = number(profile, "length", 0);
        const double slot_width = number(profile, "width", 0);
        if (slot_length <= 0 || slot_width <= 0 || slot_length < slot_width) {
            throw std::runtime_error("Slot needs length >= width > 0");
        }
        const double radius = slot_width / 2.0;
        const double straight = slot_length - slot_width;
        const double cx = center[0], cy = center[1];
        const gp_Pnt left_bottom(cx - straight / 2.0, cy - radius, 0);
        const gp_Pnt right_bottom(cx + straight / 2.0, cy - radius, 0);
        const gp_Pnt right_top(cx + straight / 2.0, cy + radius, 0);
        const gp_Pnt left_top(cx - straight / 2.0, cy + radius, 0);
        const gp_Pnt right_tip(cx + straight / 2.0 + radius, cy, 0);
        const gp_Pnt left_tip(cx - straight / 2.0 - radius, cy, 0);
        Handle(Geom_TrimmedCurve) right_arc = GC_MakeArcOfCircle(right_bottom, right_tip, right_top).Value();
        Handle(Geom_TrimmedCurve) left_arc = GC_MakeArcOfCircle(left_top, left_tip, left_bottom).Value();
        BRepBuilderAPI_MakeWire wire;
        wire.Add(BRepBuilderAPI_MakeEdge(left_bottom, right_bottom).Edge());
        wire.Add(BRepBuilderAPI_MakeEdge(right_arc).Edge());
        wire.Add(BRepBuilderAPI_MakeEdge(right_top, left_top).Edge());
        wire.Add(BRepBuilderAPI_MakeEdge(left_arc).Edge());
        if (!wire.IsDone()) throw std::runtime_error("Slot profile is not a closed wire");
        return wire.Wire();
    }
    std::vector<std::array<double, 2>> points;
    if (kind == "polygon") {
        if (!profile.contains("points") || !profile["points"].is_array()) throw std::runtime_error("Polygon profile needs points");
        for (const auto &item : profile["points"]) {
            if (!item.is_array() || item.size() != 2) throw std::runtime_error("Polygon points must be [x, y]");
            points.push_back({item[0].get<double>(), item[1].get<double>()});
        }
    } else if (kind == "rectangle") {
        std::array<double, 2> size = {0, 0};
        if (!profile.contains("size") || !profile["size"].is_array() || profile["size"].size() != 2) {
            throw std::runtime_error("Rectangle profile needs size [width, height]");
        }
        size = {profile["size"][0].get<double>(), profile["size"][1].get<double>()};
        points = {
            {center[0] - size[0] / 2, center[1] - size[1] / 2},
            {center[0] + size[0] / 2, center[1] - size[1] / 2},
            {center[0] + size[0] / 2, center[1] + size[1] / 2},
            {center[0] - size[0] / 2, center[1] + size[1] / 2},
        };
    } else {
        throw std::runtime_error("Unsupported profile kind: " + kind);
    }
    if (points.size() < 3) throw std::runtime_error("Profile needs at least three points");
    std::vector<double> bulges(points.size(), 0.0);
    if (profile.contains("bulges") && profile["bulges"].is_array()) {
        if (profile["bulges"].size() != points.size()) {
            throw std::runtime_error("Polygon bulges must match its point count");
        }
        for (size_t index = 0; index < points.size(); ++index) {
            bulges[index] = profile["bulges"][index].get<double>();
        }
    }
    BRepBuilderAPI_MakeWire wire;
    for (size_t index = 0; index < points.size(); ++index) {
        const auto &start = points[index];
        const auto &end = points[(index + 1) % points.size()];
        const double bulge = bulges[index];
        if (std::abs(bulge) <= 1e-12) {
            wire.Add(BRepBuilderAPI_MakeEdge(point3(start[0], start[1]), point3(end[0], end[1])).Edge());
            continue;
        }
        const double dx = end[0] - start[0];
        const double dy = end[1] - start[1];
        const auto mid = std::array<double, 2>{
            (start[0] + end[0]) / 2.0 - dy * bulge / 2.0,
            (start[1] + end[1]) / 2.0 + dx * bulge / 2.0};
        const gp_Pnt a = point3(start[0], start[1]);
        const gp_Pnt b = point3(mid[0], mid[1]);
        const gp_Pnt c = point3(end[0], end[1]);
        wire.Add(BRepBuilderAPI_MakeEdge(GC_MakeArcOfCircle(a, b, c).Value()).Edge());
    }
    if (!wire.IsDone()) throw std::runtime_error("Profile is not a closed wire");
    return wire.Wire();
}

static double wire_signed_area(const TopoDS_Wire &wire, bool revolve) {
    double area2 = 0.0;
    bool have_first = false;
    double first_a = 0.0, first_b = 0.0;
    double prev_a = 0.0, prev_b = 0.0;
    auto accumulate = [&](double a, double b) {
        if (!have_first) {
            first_a = a;
            first_b = b;
            have_first = true;
        } else {
            area2 += prev_a * b - a * prev_b;
        }
        prev_a = a;
        prev_b = b;
    };
    for (TopExp_Explorer exp(wire, TopAbs_EDGE); exp.More(); exp.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(exp.Current());
        BRepAdaptor_Curve curve(edge);
        const double first = curve.FirstParameter();
        const double last = curve.LastParameter();
        if (!std::isfinite(first) || !std::isfinite(last)) continue;
        const int samples = 24;
        const bool reversed = edge.Orientation() == TopAbs_REVERSED;
        for (int index = 0; index <= samples; ++index) {
            const double fraction = static_cast<double>(index) / static_cast<double>(samples);
            const double parameter = reversed ? last + (first - last) * fraction : first + (last - first) * fraction;
            const gp_Pnt point = curve.Value(parameter);
            if (revolve) accumulate(point.X(), point.Z());
            else accumulate(point.X(), point.Y());
        }
    }
    if (!have_first) return 0.0;
    area2 += prev_a * first_b - first_a * prev_b;
    return 0.5 * area2;
}

static TopoDS_Face profile_face(const json &profile, const std::array<double, 3> &at, const std::string &axis, bool revolve) {
    const TopoDS_Wire outer = loop_wire(profile, at, axis, revolve);
    BRepBuilderAPI_MakeFace maker(outer, true);
    if (!maker.IsDone()) throw std::runtime_error("Profile is not a valid face");
    const double outer_area = wire_signed_area(outer, revolve);
    if (profile.contains("holes") && profile["holes"].is_array()) {
        if (profile["holes"].size() > 32) throw std::runtime_error("Profile has too many inner loops");
        for (const auto &hole : profile["holes"]) {
            if (hole.contains("holes") && hole["holes"].is_array() && !hole["holes"].empty()) {
                throw std::runtime_error("Nested profile loops are not supported");
            }
            // Inner wires must wind opposite to the outer boundary. Determine
            // the actual curve orientation so closed Bezier/BSpline loops are
            // not flipped into an invalid face.
            TopoDS_Wire inner = loop_wire(hole, at, axis, revolve);
            const double inner_area = wire_signed_area(inner, revolve);
            if (outer_area * inner_area > 0.0) inner = TopoDS::Wire(inner.Reversed());
            maker.Add(inner);
            if (!maker.IsDone()) throw std::runtime_error("Profile inner loop is not valid");
        }
    }
    TopoDS_Face face = maker.Face();
    if (revolve && axis != "z") {
        throw std::runtime_error("Revolve currently requires the z axis");
    }
    const gp_Trsf rotation = frame_rotation_for_axis(axis, at);
    BRepBuilderAPI_Transform transform(face, rotation, true);
    return TopoDS::Face(transform.Shape());
}

static TopoDS_Shape extrude_shape(
    const json &feature,
    FeatureRecord &record,
    bool revolve,
    const TopoDS_Shape *target
) {
    const json &params = feature["params"];
    const auto at = vec3(params, "at", {0, 0, 0});
    const std::string axis = text(params, "axis", "z");
    const TopoDS_Face face = profile_face(params["profile"], at, axis, revolve);
    record.id = feature["id"];
    record.kind = revolve ? "revolve" : "extrude";
    record.at = at;
    record.axis = axis;
    if (revolve) {
        const double angle_degrees = number(params, "angle", 360.0);
        if (angle_degrees <= 0 || angle_degrees > 360) throw std::runtime_error("Revolve angle must be within (0, 360]");
        const gp_Dir direction = axis_direction(axis);
        BRepPrimAPI_MakeRevol maker(face, gp_Ax1(gp_Pnt(at[0], at[1], at[2]), direction), angle_degrees * M_PI / 180.0, true);
        maker.Build();
        if (!maker.IsDone()) throw std::runtime_error("Revolve failed");
        record.height = angle_degrees;
        return maker.Shape();
    }
    const bool through = boolean(params, "through", false);
    const bool symmetric = boolean(params, "symmetric", false);
    const std::string until = text(params, "until", "");
    if ((through ? 1 : 0) + (symmetric ? 1 : 0) + (until.empty() ? 0 : 1) > 1) {
        throw std::runtime_error("Through, until and symmetric extrusion cannot combine");
    }
    double height = number(params, "height", 0);
    TopoDS_Face prism_face = face;
    if (through) {
        if (target == nullptr || target->IsNull()) {
            throw std::runtime_error("Through extrusion needs an existing solid to clear");
        }
        Bounds b = bounds_of(*target);
        // Place the profile just outside the solid and extrude through with margin,
        // matching through-hole sizing.
        double start_x = at[0], start_y = at[1], start_z = at[2];
        if (axis == "z") {
            start_z = b.zmin - 1.0;
            height = (b.zmax - b.zmin) + 2.0;
        } else if (axis == "-z") {
            start_z = b.zmax + 1.0;
            height = (b.zmax - b.zmin) + 2.0;
        } else if (axis == "x") {
            start_x = b.xmin - 1.0;
            height = (b.xmax - b.xmin) + 2.0;
        } else if (axis == "-x") {
            start_x = b.xmax + 1.0;
            height = (b.xmax - b.xmin) + 2.0;
        } else if (axis == "y") {
            start_y = b.ymin - 1.0;
            height = (b.ymax - b.ymin) + 2.0;
        } else if (axis == "-y") {
            start_y = b.ymax + 1.0;
            height = (b.ymax - b.ymin) + 2.0;
        }
        gp_Trsf move;
        move.SetTranslation(gp_Vec(start_x - at[0], start_y - at[1], start_z - at[2]));
        BRepBuilderAPI_Transform relocated(face, move, true);
        prism_face = TopoDS::Face(relocated.Shape());
        record.at = {start_x, start_y, start_z};
    } else if (!until.empty()) {
        if (target == nullptr || target->IsNull()) {
            throw std::runtime_error("Until extrusion needs an existing solid plane");
        }
        if (until != "top" && until != "bottom") {
            throw std::runtime_error("Until must be top or bottom");
        }
        Bounds b = bounds_of(*target);
        auto along = [&](double min_v, double max_v, double origin) {
            const double stop = until == "top" ? max_v : min_v;
            height = stop - origin;
            if (axis.size() > 0 && axis[0] == '-') height = -height;
            if (height <= TOL_MM) throw std::runtime_error("Until plane is not ahead of the profile");
        };
        if (axis == "z" || axis == "-z") along(b.zmin, b.zmax, at[2]);
        else if (axis == "x" || axis == "-x") along(b.xmin, b.xmax, at[0]);
        else along(b.ymin, b.ymax, at[1]);
    }
    if (height <= 0) throw std::runtime_error("Extrusion height must be positive");
    const gp_Dir direction = axis_direction(axis);
    BRepPrimAPI_MakePrism maker(prism_face, gp_Vec(direction) * height);
    maker.Build();
    if (!maker.IsDone()) throw std::runtime_error("Extrusion failed");
    TopoDS_Shape shape = maker.Shape();
    if (symmetric) {
        // Full-height prism starts on the profile; shift so it spans ±height/2.
        gp_Trsf shift;
        shift.SetTranslation(gp_Vec(direction) * (-height / 2.0));
        BRepBuilderAPI_Transform moved(shape, shift, true);
        shape = moved.Shape();
    }
    record.height = height;
    return shape;
}

static TopoDS_Wire outer_wire_of(const TopoDS_Face &face) {
    const TopoDS_Wire wire = BRepTools::OuterWire(face);
    if (wire.IsNull()) throw std::runtime_error("Profile face has no outer wire");
    return wire;
}

static gp_Trsf loft_section_trsf(const json &section, const TopoDS_Face &face, const std::array<double, 3> &at) {
    const double rotation = number(section, "rotation", 0.0);
    const double scale = number(section, "scale", 1.0);
    if (!std::isfinite(rotation)) throw std::runtime_error(parameter_error("rotation", "loft section rotation must be finite"));
    if (!std::isfinite(scale) || scale <= 0.0) {
        throw std::runtime_error(parameter_error("scale", "loft section scale must be positive and finite"));
    }
    const std::string alignment = text(section, "alignment", "raw");
    if (alignment != "raw" && alignment != "center") {
        throw std::runtime_error(parameter_error("alignment", "loft section alignment must be raw or center"));
    }
    double pivot_x = 0.0, pivot_y = 0.0;
    const bool explicit_center = section.contains("center") && !section["center"].is_null();
    if (explicit_center) {
        const auto center = vec3(section, "center", {0, 0, 0});
        pivot_x = center[0];
        pivot_y = center[1];
    } else if (alignment == "center") {
        const Bounds box = bounds_of(face);
        pivot_x = (box.xmin + box.xmax) / 2.0;
        pivot_y = (box.ymin + box.ymax) / 2.0;
    }
    double target_x = at[0];
    double target_y = at[1];
    if (alignment != "center") {
        target_x += pivot_x;
        target_y += pivot_y;
    }
    gp_Trsf scale_trsf;
    scale_trsf.SetScale(gp_Pnt(pivot_x, pivot_y, 0.0), scale);
    gp_Trsf rotate_trsf;
    rotate_trsf.SetRotation(gp_Ax1(gp_Pnt(pivot_x, pivot_y, 0.0), gp_Dir(0, 0, 1)), rotation * M_PI / 180.0);
    gp_Trsf translate_trsf;
    translate_trsf.SetTranslation(gp_Vec(target_x - pivot_x, target_y - pivot_y, at[2]));
    return translate_trsf * rotate_trsf * scale_trsf;
}

static std::vector<std::array<double, 2>> json_points2(const json &value, const std::string &context) {
    if (!value.is_array()) throw std::runtime_error(parameter_error(context.c_str(), "must be an array of [x, y] numbers"));
    std::vector<std::array<double, 2>> points;
    for (const auto &item : value) {
        if (!item.is_array() || item.size() != 2 || !item[0].is_number() || !item[1].is_number()) {
            throw std::runtime_error(parameter_error(context.c_str(), "must contain [x, y] numbers"));
        }
        const std::array<double, 2> point = {item[0].get<double>(), item[1].get<double>()};
        if (!std::isfinite(point[0]) || !std::isfinite(point[1])) {
            throw std::runtime_error(parameter_error(context.c_str(), "must contain finite numbers"));
        }
        points.push_back(point);
    }
    return points;
}

static json points_json2(const std::vector<std::array<double, 2>> &points) {
    json out = json::array();
    for (const auto &point : points) out.push_back(json::array({point[0], point[1]}));
    return out;
}

/// Linear interpolation of two resolved loft profiles with the same kind. Used
/// only for intermediate sections inserted when a loft carries a guide curve.
static json interpolate_profile(const json &first, const json &second, double t) {
    if (!first.is_object() || !second.is_object()) {
        throw std::runtime_error(parameter_error("guide", "guided loft profiles must be objects"));
    }
    const std::string kind = text(first, "kind", "");
    if (kind != text(second, "kind", "")) {
        throw std::runtime_error(parameter_error("guide", "guided loft adjacent profiles must have the same kind"));
    }
    if ((first.contains("holes") && first["holes"].is_array() && !first["holes"].empty())
        || (second.contains("holes") && second["holes"].is_array() && !second["holes"].empty())) {
        throw std::runtime_error(parameter_error("guide", "guided loft does not support inner profile loops"));
    }
    auto lerp = [t](double a, double b) { return a + (b - a) * t; };
    auto number_pair = [&](const char *key, double fallback) {
        return lerp(number(first, key, fallback), number(second, key, fallback));
    };
    auto profile_points = [&](const json &profile, const char *key) {
        if (!profile.contains(key) || profile[key].is_null()) return std::vector<std::array<double, 2>>{};
        return json_points2(profile[key], key);
    };
    auto profile_center = [](const json &profile) -> std::array<double, 2> {
        if (!profile.contains("center") || profile["center"].is_null()) return {0.0, 0.0};
        const json &value = profile["center"];
        if (!value.is_array() || value.size() != 2 || !value[0].is_number() || !value[1].is_number()) {
            throw std::runtime_error(parameter_error("center", "must contain [x, y] numbers"));
        }
        return {value[0].get<double>(), value[1].get<double>()};
    };
    auto center_pair = [&]() -> json {
        const auto a = profile_center(first);
        const auto b = profile_center(second);
        return json::array({lerp(a[0], b[0]), lerp(a[1], b[1])});
    };
    auto lerp_points = [&](const char *key) -> json {
        auto a = profile_points(first, key);
        auto b = profile_points(second, key);
        if (a.empty() || a.size() != b.size()) {
            throw std::runtime_error(parameter_error("guide", "guided loft adjacent profiles need matching point counts for `" + std::string(key) + "`"));
        }
        std::vector<std::array<double, 2>> out;
        out.reserve(a.size());
        for (size_t index = 0; index < a.size(); ++index) {
            out.push_back({lerp(a[index][0], b[index][0]), lerp(a[index][1], b[index][1])});
        }
        return points_json2(out);
    };
    auto lerp_number_pair = [&](const char *key, double fallback) -> json {
        auto read = [&](const json &profile) {
            if (!profile.contains(key) || profile[key].is_null()) return std::array<double, 2>{fallback, fallback};
            if (!profile[key].is_array() || profile[key].size() != 2 || !profile[key][0].is_number() || !profile[key][1].is_number()) {
                throw std::runtime_error(parameter_error("guide", std::string("loft profile `") + key + "` must be [a, b]"));
            }
            return std::array<double, 2>{profile[key][0].get<double>(), profile[key][1].get<double>()};
        };
        auto a = read(first);
        auto b = read(second);
        return json::array({lerp(a[0], b[0]), lerp(a[1], b[1])});
    };
    json out = first;
    out.erase("holes");
    if (kind == "circle") {
        out["diameter"] = number_pair("diameter", 0.0);
        out["center"] = center_pair();
    } else if (kind == "rectangle") {
        out["size"] = lerp_number_pair("size", 0.0);
        out["center"] = center_pair();
    } else if (kind == "slot") {
        out["length"] = number_pair("length", 0.0);
        out["width"] = number_pair("width", 0.0);
        out["center"] = center_pair();
    } else if (kind == "polygon") {
        auto a = profile_points(first, "points");
        auto b = profile_points(second, "points");
        if (a.empty() || a.size() != b.size()) {
            throw std::runtime_error(parameter_error("guide", "guided loft adjacent polygon profiles need matching point counts"));
        }
        out["points"] = lerp_points("points");
        const bool has_bulges = (first.contains("bulges") && !first["bulges"].is_null())
            || (second.contains("bulges") && !second["bulges"].is_null());
        if (has_bulges) {
            std::vector<double> bulges_a(a.size(), 0.0), bulges_b(b.size(), 0.0);
            if (first.contains("bulges") && first["bulges"].is_array()) {
                if (first["bulges"].size() != a.size()) throw std::runtime_error(parameter_error("guide", "polygon bulges must match the point count"));
                for (size_t index = 0; index < a.size(); ++index) bulges_a[index] = first["bulges"][index].get<double>();
            }
            if (second.contains("bulges") && second["bulges"].is_array()) {
                if (second["bulges"].size() != b.size()) throw std::runtime_error(parameter_error("guide", "polygon bulges must match the point count"));
                for (size_t index = 0; index < b.size(); ++index) bulges_b[index] = second["bulges"][index].get<double>();
            }
            json bulges = json::array();
            for (size_t index = 0; index < a.size(); ++index) bulges.push_back(lerp(bulges_a[index], bulges_b[index]));
            out["bulges"] = bulges;
        } else {
            out.erase("bulges");
        }
    } else if (kind == "bezier" || kind == "bspline") {
        auto a = profile_points(first, "points");
        auto b = profile_points(second, "points");
        if (a.empty() || a.size() != b.size()) {
            throw std::runtime_error(parameter_error("guide", "guided loft adjacent profiles need matching point counts"));
        }
        if (number(first, "degree", 3.0) != number(second, "degree", 3.0)
            || boolean(first, "closed", true) != boolean(second, "closed", true)
            || boolean(first, "periodic", false) != boolean(second, "periodic", false)) {
            throw std::runtime_error(parameter_error("guide", "guided loft adjacent curve profiles must share degree, closed and periodic flags"));
        }
        out["points"] = lerp_points("points");
    } else {
        throw std::runtime_error(parameter_error("guide", "guided loft cannot interpolate profile kind `" + kind + "`"));
    }
    return out;
}

static json interpolate_section(const json &first, const json &second, double t, const std::array<double, 3> &at, const json &profile) {
    json out = json::object();
    out["profile"] = profile;
    out["at"] = json::array({at[0], at[1], at[2]});
    const double rotation_a = number(first, "rotation", 0.0);
    const double rotation_b = number(second, "rotation", 0.0);
    out["rotation"] = rotation_a + (rotation_b - rotation_a) * t;
    const double scale_a = number(first, "scale", 1.0);
    const double scale_b = number(second, "scale", 1.0);
    out["scale"] = scale_a + (scale_b - scale_a) * t;
    const std::string alignment = text(first, "alignment", "raw");
    if (alignment != text(second, "alignment", "raw")) {
        throw std::runtime_error(parameter_error("guide", "guided loft adjacent sections must use the same alignment"));
    }
    out["alignment"] = alignment;
    const bool has_center = (first.contains("center") && !first["center"].is_null())
        || (second.contains("center") && !second["center"].is_null());
    if (has_center) {
        auto read_center = [](const json &section) -> std::array<double, 2> {
            if (!section.contains("center") || section["center"].is_null()) return {0.0, 0.0};
            const json &value = section["center"];
            if (!value.is_array() || value.size() != 2 || !value[0].is_number() || !value[1].is_number()) {
                throw std::runtime_error(parameter_error("center", "must contain [x, y] numbers"));
            }
            return {value[0].get<double>(), value[1].get<double>()};
        };
        const auto a = read_center(first);
        const auto b = read_center(second);
        out["center"] = json::array({a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t});
    }
    return out;
}

/// Find the guide-curve parameter closest to a section origin. The search is
/// bounded and deterministic so the same guide and sections always insert the
/// same intermediate sections.
static double closest_path_s(const PathCurve &curve, const gp_Pnt &target, double &distance) {
    auto dist = [&](double s) { return target.Distance(curve.point_forward(s)); };
    const int samples = 512;
    double best_s = 0.0;
    double best = dist(0.0);
    for (int index = 1; index <= samples; ++index) {
        const double s = curve.length * static_cast<double>(index) / static_cast<double>(samples);
        const double value = dist(s);
        if (value < best) {
            best = value;
            best_s = s;
        }
    }
    double step = curve.length / static_cast<double>(samples);
    for (int iteration = 0; iteration < 16; ++iteration) {
        const double lo = std::max(0.0, best_s - step);
        const double hi = std::min(curve.length, best_s + step);
        for (int index = 0; index <= 8; ++index) {
            const double s = lo + (hi - lo) * static_cast<double>(index) / 8.0;
            const double value = dist(s);
            if (value < best) {
                best = value;
                best_s = s;
            }
        }
        step *= 0.5;
    }
    distance = best;
    return best_s;
}

static TopoDS_Shape loft_shape(const json &feature, FeatureRecord &record) {
    const json &params = feature["params"];
    if (!params.contains("sections") || !params["sections"].is_array() || params["sections"].size() < 2) {
        throw std::runtime_error("Loft needs at least two sections");
    }
    const bool ruled = boolean(params, "ruled", false);
    std::vector<json> prepared;
    const bool has_guide = params.contains("guide") && !params["guide"].is_null();
    if (has_guide) {
        const int guide_steps = static_cast<int>(number(params, "guide_steps", 4.0));
        if (guide_steps < 1 || guide_steps > 16) {
            throw std::runtime_error(parameter_error("guide_steps", "must be an integer from 1 to 16"));
        }
        const PathCurve guide = parse_path_curve(params["guide"], false, "guide");
        std::vector<double> section_s;
        std::vector<double> section_distance;
        for (const auto &section : params["sections"]) {
            if (!section.is_object() || !section.contains("profile")) {
                throw std::runtime_error(parameter_error("sections", "loft section needs a profile"));
            }
            const auto at = vec3(section, "at", {0, 0, 0});
            double distance = 0.0;
            const double s = closest_path_s(guide, gp_Pnt(at[0], at[1], at[2]), distance);
            if (distance > 1e-2) {
                throw std::runtime_error(parameter_error(
                    "guide",
                    "loft section origin is off the guide curve by " + std::to_string(distance) + " mm (limit 0.01 mm)"));
            }
            section_s.push_back(s);
            section_distance.push_back(distance);
        }
        if (section_s.front() > 1e-2 || guide.length - section_s.back() > 1e-2) {
            throw std::runtime_error(parameter_error("guide", "guide curve endpoints must match the first and last section origins"));
        }
        for (size_t index = 1; index < section_s.size(); ++index) {
            if (section_s[index] <= section_s[index - 1] + TOL_MM) {
                throw std::runtime_error(parameter_error("guide", "guide curve must visit section origins in order with distinct positions"));
            }
        }
        for (size_t index = 0; index < params["sections"].size(); ++index) {
            const auto &section = params["sections"][index];
            prepared.push_back(section);
            if (index + 1 >= params["sections"].size() || guide_steps <= 1) continue;
            const auto &next = params["sections"][index + 1];
            for (int step = 1; step < guide_steps; ++step) {
                const double t = static_cast<double>(step) / static_cast<double>(guide_steps);
                const double s = section_s[index] + (section_s[index + 1] - section_s[index]) * t;
                const gp_Pnt point = guide.point_forward(s);
                const auto at = std::array<double, 3>{point.X(), point.Y(), point.Z()};
                const json profile = interpolate_profile(section["profile"], next["profile"], t);
                prepared.push_back(interpolate_section(section, next, t, at, profile));
            }
        }
    } else {
        for (const auto &section : params["sections"]) {
            if (!section.is_object() || !section.contains("profile")) {
                throw std::runtime_error(parameter_error("sections", "loft section needs a profile"));
            }
            prepared.push_back(section);
        }
    }
    BRepOffsetAPI_ThruSections loft(Standard_True, ruled, 1.0e-6);
    std::array<double, 3> first_at = {0, 0, 0};
    std::array<double, 3> last_at = {0, 0, 0};
    size_t index = 0;
    for (const auto &section : prepared) {
        const auto at = vec3(section, "at", {0, 0, 0});
        TopoDS_Face base_face = profile_face(section["profile"], {0, 0, 0}, "z", false);
        const gp_Trsf transform = loft_section_trsf(section, base_face, at);
        BRepBuilderAPI_Transform placed(base_face, transform, true);
        TopoDS_Face face = TopoDS::Face(placed.Shape());
        loft.AddWire(outer_wire_of(face));
        if (index == 0) first_at = at;
        last_at = at;
        ++index;
    }
    loft.Build();
    if (!loft.IsDone()) {
        std::ostringstream evidence;
        evidence << "sections=" << prepared.size() << " (authored " << params["sections"].size() << "), guide="
                 << (has_guide ? "yes" : "no") << ", first_at=(" << first_at[0] << ", " << first_at[1] << ", "
                 << first_at[2] << "), last_at=(" << last_at[0] << ", " << last_at[1] << ", " << last_at[2]
                 << "); check section correspondence, alignment, rotation and scale; no section was altered";
        throw std::runtime_error(parameter_error("sections", "loft could not be built: " + evidence.str()));
    }
    record.id = feature["id"];
    record.kind = "loft";
    record.at = first_at;
    record.height = std::sqrt(
        (last_at[0] - first_at[0]) * (last_at[0] - first_at[0])
        + (last_at[1] - first_at[1]) * (last_at[1] - first_at[1])
        + (last_at[2] - first_at[2]) * (last_at[2] - first_at[2]));
    return loft.Shape();
}

static gp_Vec rotate_vector_about_axis(const gp_Vec &value, const gp_Dir &axis, double angle) {
    const double cos_angle = std::cos(angle);
    const double sin_angle = std::sin(angle);
    const gp_Vec direction(axis);
    return value * cos_angle
        + direction.Crossed(value) * sin_angle
        + direction * (direction.Dot(value) * (1.0 - cos_angle));
}

static TopoDS_Shape positive_volume_shape(TopoDS_Shape shape) {
    GProp_GProps props;
    BRepGProp::VolumeProperties(shape, props);
    if (props.Mass() < 0.0) shape = shape.Reversed();
    return shape;
}

/// Trim a swept solid to the axial span between the path endpoints. Radial
/// helix sweeps and threads put an axial-width profile at each section, which
/// would otherwise overhang both ends of the requested length.
static TopoDS_Shape trim_to_axis_span(
    const TopoDS_Shape &shape,
    const gp_Pnt &center,
    const gp_Dir &axis,
    double low,
    double high
) {
    if (std::abs(high - low) <= TOL_MM) return shape;
    const double a0 = std::min(low, high);
    const double a1 = std::max(low, high);
    const Bounds bounds = bounds_of(shape);
    const double margin = std::max({bounds.xmax - bounds.xmin, bounds.ymax - bounds.ymin, bounds.zmax - bounds.zmin, 1.0}) + 1.0;
    const double ax = std::abs(axis.X()), ay = std::abs(axis.Y()), az = std::abs(axis.Z());
    TopoDS_Shape box;
    if (ax >= ay && ax >= az) {
        const double sign = axis.X() >= 0.0 ? 1.0 : -1.0;
        const double p0 = center.X() + sign * a0;
        const double p1 = center.X() + sign * a1;
        const double lo = std::min(p0, p1), hi = std::max(p0, p1);
        box = BRepPrimAPI_MakeBox(
            gp_Pnt(lo, bounds.ymin - margin, bounds.zmin - margin),
            std::max(hi - lo, TOL_MM * 10.0),
            (bounds.ymax - bounds.ymin) + 2.0 * margin,
            (bounds.zmax - bounds.zmin) + 2.0 * margin).Shape();
    } else if (ay >= ax && ay >= az) {
        const double sign = axis.Y() >= 0.0 ? 1.0 : -1.0;
        const double p0 = center.Y() + sign * a0;
        const double p1 = center.Y() + sign * a1;
        const double lo = std::min(p0, p1), hi = std::max(p0, p1);
        box = BRepPrimAPI_MakeBox(
            gp_Pnt(bounds.xmin - margin, lo, bounds.zmin - margin),
            (bounds.xmax - bounds.xmin) + 2.0 * margin,
            std::max(hi - lo, TOL_MM * 10.0),
            (bounds.zmax - bounds.zmin) + 2.0 * margin).Shape();
    } else {
        const double sign = axis.Z() >= 0.0 ? 1.0 : -1.0;
        const double p0 = center.Z() + sign * a0;
        const double p1 = center.Z() + sign * a1;
        const double lo = std::min(p0, p1), hi = std::max(p0, p1);
        box = BRepPrimAPI_MakeBox(
            gp_Pnt(bounds.xmin - margin, bounds.ymin - margin, lo),
            (bounds.xmax - bounds.xmin) + 2.0 * margin,
            (bounds.ymax - bounds.ymin) + 2.0 * margin,
            std::max(hi - lo, TOL_MM * 10.0)).Shape();
    }
    BRepAlgoAPI_Common common(shape, box);
    common.Build();
    if (!common.IsDone()) {
        throw std::runtime_error(parameter_error("length", "endpoint trimming failed while bounding the sweep to its path endpoints"));
    }
    TopoDS_Shape trimmed = common.Shape();
    TopTools_IndexedMapOfShape solids;
    if (!trimmed.IsNull()) TopExp::MapShapes(trimmed, TopAbs_SOLID, solids);
    if (trimmed.IsNull() || solids.Extent() == 0) {
        throw std::runtime_error(parameter_error("length", "endpoint trimming removed the whole sweep at its path endpoints"));
    }
    return positive_volume_shape(trimmed);
}

static void check_sweep_self_interference(
    const TopoDS_Shape &shape,
    const PathCurve &curve,
    const std::string &frame,
    double twist_degrees,
    const json &profile
) {
    const TopoDS_Wire wire = loop_wire(profile, {0, 0, 0}, "z", false);
    const Bounds base = bounds_of(wire);
    if (frame == "radial" && curve.has_axis) {
        std::ostringstream evidence;
        evidence << "path length " << curve.length << " mm, frame `" << frame << "`, profile bounds "
                 << (base.xmax - base.xmin) << " x " << (base.ymax - base.ymin) << " mm";
        if (curve.radius + base.xmin <= TOL_MM) {
            throw std::runtime_error(parameter_error(
                "profile",
                "sweep self-intersects: profile min x " + std::to_string(base.xmin)
                    + " mm reaches the path axis for path radius " + std::to_string(curve.radius)
                    + " mm; " + evidence.str()));
        }
        if (curve.primary_kind == "helix" && !curve.segments.empty()) {
            const double lead = curve.segments.front().lead;
            const double axial_extent = base.ymax - base.ymin;
            if (axial_extent > lead + TOL_MM) {
                throw std::runtime_error(parameter_error(
                    "profile",
                    "helical sweep self-intersects: profile axial extent " + std::to_string(axial_extent)
                        + " mm exceeds helix lead " + std::to_string(lead)
                        + " mm; " + evidence.str()));
            }
        }
        // Radial sweeps with no twist are governed by these closed-form
        // interference checks; the OCCT face/face checker is prohibitively slow
        // for dense helical section sets.
        if (std::abs(twist_degrees) <= 1e-9) return;
    }
    BRepAlgoAPI_Check check(shape, Standard_False, Standard_True);
    check.Perform();
    if (check.IsValid()) return;
    const Bounds solid = bounds_of(shape);
    std::ostringstream evidence;
    evidence << "path length " << curve.length << " mm, frame `" << frame << "`, profile bounds "
             << (base.xmax - base.xmin) << " x " << (base.ymax - base.ymin) << " mm, solid bounds "
             << (solid.xmax - solid.xmin) << " x " << (solid.ymax - solid.ymin) << " x "
             << (solid.zmax - solid.zmin) << " mm; OCCT self-interference check failed";
    throw std::runtime_error(parameter_error(
        "profile",
        "sweep self-intersects: " + evidence.str() + "; reduce profile size, twist or bend"));
}

static int sweep_section_count(const PathCurve &curve, const std::string &frame, double twist_degrees) {
    const int twist_steps = std::abs(twist_degrees) <= 1e-9
        ? 2
        : std::max(2, static_cast<int>(std::ceil(std::abs(twist_degrees) / 10.0)) + 1);
    int base = 2;
    if (curve.segments.size() == 1) {
        const PathSegment &segment = curve.segments.front();
        if (segment.kind == "helix") {
            const double turns = segment.height / segment.lead;
            base = static_cast<int>(std::ceil(turns * 16.0)) + 1;
        } else if (segment.kind == "arc" || segment.kind == "circle") {
            base = static_cast<int>(std::ceil(std::abs(segment.sweep_angle) / (M_PI / 18.0))) + 1;
        } else if (segment.kind == "polyline") {
            base = static_cast<int>(segment.points.size()) + (frame == "auto" ? 0 : 2);
        }
    } else {
        base = static_cast<int>(std::ceil(curve.length / 2.0)) + 1;
    }
    const int count = std::max(base, twist_steps);
    return std::max(2, std::min(512, count));
}

static TopoDS_Shape helical_sweep_solid(
    const std::vector<std::array<double, 2>> &profile,
    const gp_Ax2 &base,
    double path_radius,
    double start_angle,
    int handed,
    double lead,
    double length);

// Straight-edged, hole-free profile points exactly as loop_wire places them
// (polygon points as given, rectangle around `center`). Empty when the profile
// has arcs, curves or other kinds, so callers fall back to the general loft.
static std::vector<std::array<double, 2>> straight_profile_points(const json &profile) {
    std::vector<std::array<double, 2>> points;
    if (!profile.is_object()) return points;
    const std::string kind = text(profile, "kind", "");
    if (profile.contains("holes") && profile["holes"].is_array() && !profile["holes"].empty()) return points;
    if (profile.contains("bulges") && profile["bulges"].is_array()) {
        for (const auto &bulge : profile["bulges"]) {
            if (!bulge.is_number() || std::abs(bulge.get<double>()) > 1e-12) return points;
        }
    }
    if (kind == "polygon") {
        if (!profile.contains("points") || !profile["points"].is_array()) return points;
        for (const auto &item : profile["points"]) {
            if (!item.is_array() || item.size() != 2 || !item[0].is_number() || !item[1].is_number()) return {};
            points.push_back({item[0].get<double>(), item[1].get<double>()});
        }
    } else if (kind == "rectangle") {
        if (!profile.contains("size") || !profile["size"].is_array() || profile["size"].size() != 2
            || !profile["size"][0].is_number() || !profile["size"][1].is_number()) return points;
        std::array<double, 2> center = {0, 0};
        if (profile.contains("center") && profile["center"].is_array()) {
            const auto &item = profile["center"];
            if (item.size() != 2 || !item[0].is_number() || !item[1].is_number()) return points;
            center = {item[0].get<double>(), item[1].get<double>()};
        }
        const double w = profile["size"][0].get<double>();
        const double h = profile["size"][1].get<double>();
        points = {
            {center[0] - w / 2, center[1] - h / 2},
            {center[0] + w / 2, center[1] - h / 2},
            {center[0] + w / 2, center[1] + h / 2},
            {center[0] - w / 2, center[1] + h / 2},
        };
    } else {
        return points;
    }
    if (points.size() > 1) {
        const auto &first = points.front();
        const auto &last = points.back();
        if (std::hypot(first[0] - last[0], first[1] - last[1]) <= 1e-9) points.pop_back();
    }
    for (const auto &point : points) {
        if (!std::isfinite(point[0]) || !std::isfinite(point[1])) return {};
    }
    if (points.size() < 3) return {};
    double area2 = 0.0;
    for (size_t index = 0; index < points.size(); ++index) {
        const auto &a = points[index];
        const auto &b = points[(index + 1) % points.size()];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    if (area2 < 0.0) std::reverse(points.begin(), points.end());
    return points;
}

static TopoDS_Shape sweep_sectioned_shape(
    const json &params,
    const PathCurve &curve,
    const std::string &frame,
    double twist_degrees,
    FeatureRecord &record
) {
    if (frame == "radial" && !curve.has_axis) {
        throw std::runtime_error(parameter_error("frame", "radial sweep frame requires a helix or circle path"));
    }
    if (params["profile"].contains("holes") && params["profile"]["holes"].is_array()
        && !params["profile"]["holes"].empty()) {
        throw std::runtime_error(parameter_error("profile", "section-based sweeps do not support inner loops"));
    }
    if (curve.closed) {
        throw std::runtime_error(parameter_error("path", "section-based sweep does not support a closed path"));
    }
    // Fast path: a straight-edged profile on a single unreversed, untwisted
    // radial helix is built with the exact helical construction (cylindrical
    // and ruled faces in one-turn pieces). The loft below makes one spline
    // surface over every turn, which is slow to build and to boolean against.
    if (frame == "radial" && curve.primary_kind == "helix" && curve.segments.size() == 1
        && !curve.reversed && std::abs(twist_degrees) <= 1e-12) {
        const std::vector<std::array<double, 2>> points = straight_profile_points(params["profile"]);
        if (!points.empty()) {
            try {
                const PathSegment &segment = curve.segments.front();
                const gp_Ax2 base(segment.center, segment.normal, segment.u);
                TopoDS_Shape fast = helical_sweep_solid(
                    points, base, segment.radius, segment.helix_start, segment.handed, segment.lead, segment.height);
                const double start_axial = gp_Vec(curve.center, curve.start_point()).Dot(gp_Vec(curve.axis));
                const double end_axial = gp_Vec(curve.center, curve.end_point()).Dot(gp_Vec(curve.axis));
                fast = trim_to_axis_span(fast, curve.center, curve.axis, start_axial, end_axial);
                record.id = params.value("id", record.id);
                return fast;
            } catch (const std::exception &) {
                // Fall through to the general loft.
            }
        }
    }
    const TopoDS_Wire base_wire = loop_wire(params["profile"], {0, 0, 0}, "z", false);
    const int samples = sweep_section_count(curve, frame, twist_degrees);
    const double twist_radians = twist_degrees * M_PI / 180.0;
    BRepOffsetAPI_ThruSections loft(Standard_True, Standard_False, 1.0e-6);
    // Do not enable the variational smoother: OCCT 7.8.1 crashes inside
    // AppDef_Variational/FEmTool_ProfileMatrix for helical and twisted sections.
    loft.SetMaxDegree(3);
    const gp_Pnt start = curve.evaluate(0.0);
    const gp_Dir start_tangent = curve.tangent(0.0);
    const gp_Ax3 initial_frame(start, start_tangent);
    gp_Vec fixed_x(initial_frame.XDirection());
    gp_Vec fixed_y(initial_frame.YDirection());
    gp_Vec fixed_z(initial_frame.Direction());
    gp_Vec auto_u(initial_frame.XDirection());
    gp_Vec auto_v(initial_frame.YDirection());
    gp_Dir previous_tangent = start_tangent;
    for (int index = 0; index < samples; ++index) {
        const double s = curve.length * static_cast<double>(index) / static_cast<double>(samples - 1);
        const gp_Pnt point = curve.evaluate(s);
        const gp_Dir tangent = curve.tangent(s);
        gp_Vec local_x;
        gp_Vec local_y;
        gp_Dir local_z(0, 0, 1);
        if (frame == "radial") {
            gp_Vec radial(curve.center, point);
            const gp_Vec axis(curve.axis);
            radial -= axis * radial.Dot(axis);
            if (radial.Magnitude() <= 1e-9) {
                throw std::runtime_error(parameter_error("frame", "radial frame is degenerate on the path axis"));
            }
            const gp_Dir radial_dir(radial);
            gp_Vec normal = gp_Vec(radial_dir).Crossed(axis);
            if (normal.Magnitude() <= 1e-9) {
                throw std::runtime_error(parameter_error("frame", "radial frame has a degenerate axis"));
            }
            local_z = gp_Dir(normal);
            local_x = gp_Vec(radial_dir);
            local_y = axis;
        } else if (frame == "fixed") {
            local_x = fixed_x;
            local_y = fixed_y;
            local_z = gp_Dir(fixed_z);
        } else {
            if (index > 0) {
                gp_Vec cross = gp_Vec(previous_tangent).Crossed(gp_Vec(tangent));
                const double dot = std::max(-1.0, std::min(1.0, previous_tangent.Dot(tangent)));
                const double magnitude = cross.Magnitude();
                if (magnitude > 1e-12) {
                    const double angle = std::atan2(magnitude, dot);
                    const gp_Dir axis(cross);
                    auto_u = rotate_vector_about_axis(auto_u, axis, angle);
                    auto_v = rotate_vector_about_axis(auto_v, axis, angle);
                }
            }
            local_x = auto_u;
            local_y = auto_v;
            local_z = tangent;
        }
        if (std::abs(twist_radians) > 1e-12) {
            const double fraction = curve.length > 0 ? s / curve.length : 0.0;
            const double angle = twist_radians * fraction;
            local_x = rotate_vector_about_axis(local_x, local_z, angle);
            local_y = rotate_vector_about_axis(local_y, local_z, angle);
        }
        // Keep the local frame right-handed before mapping the XY profile.
        const gp_Vec ortho_y = gp_Vec(local_z).Crossed(local_x);
        if (ortho_y.Magnitude() <= 1e-12) {
            throw std::runtime_error(parameter_error("frame", "sweep frame is degenerate"));
        }
        const gp_Ax3 target(point, local_z, gp_Dir(local_x));
        (void)local_y;
        gp_Trsf transform;
        transform.SetTransformation(target, gp_Ax3(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1)));
        BRepBuilderAPI_Transform placed(base_wire, transform, true);
        if (!placed.IsDone()) {
            throw std::runtime_error(parameter_error("path", "sweep section placement failed"));
        }
        loft.AddWire(TopoDS::Wire(placed.Shape()));
        previous_tangent = tangent;
    }
    loft.Build();
    if (!loft.IsDone()) {
        const Bounds base = bounds_of(base_wire);
        std::ostringstream evidence;
        evidence << "path length " << curve.length << " mm, frame `" << frame << "`, samples " << samples
                 << ", twist " << twist_degrees << " deg, profile bounds " << (base.xmax - base.xmin) << " x "
                 << (base.ymax - base.ymin) << " mm; no profile or path was altered";
        throw std::runtime_error(parameter_error("path", "sweep could not be built for frame `" + frame + "`: " + evidence.str()));
    }
    TopoDS_Shape shape = positive_volume_shape(loft.Shape());
    // Flat profiles are clipped to the axial span so their axial width cannot
    // overhang the path endpoints; circular profiles keep their round ends.
    if (frame == "radial" && curve.primary_kind == "helix"
        && params["profile"].value("kind", std::string()) != "circle") {
        const double start_axial = gp_Vec(curve.center, curve.start_point()).Dot(gp_Vec(curve.axis));
        const double end_axial = gp_Vec(curve.center, curve.end_point()).Dot(gp_Vec(curve.axis));
        shape = trim_to_axis_span(shape, curve.center, curve.axis, start_axial, end_axial);
    }
    record.id = params.value("id", record.id);
    (void)record;
    return shape;
}

static TopoDS_Shape sweep_shape(const json &feature, FeatureRecord &record) {
    const json &params = feature["params"];
    if (!params.contains("path")) throw std::runtime_error(parameter_error("path", "sweep needs a path"));
    if (!params.contains("profile")) throw std::runtime_error(parameter_error("profile", "sweep needs a profile"));
    const std::string frame = text(params, "frame", "auto");
    if (frame != "auto" && frame != "radial" && frame != "fixed") {
        throw std::runtime_error(parameter_error("frame", "must be auto, radial or fixed"));
    }
    const double twist = number(params, "twist", 0.0);
    if (!std::isfinite(twist)) throw std::runtime_error(parameter_error("twist", "must be finite"));
    const bool reverse = boolean(params, "reverse", false);
    const PathCurve curve = parse_path_curve(params["path"], reverse);
    record.id = feature["id"];
    record.kind = "sweep";
    record.at = {curve.start_point().X(), curve.start_point().Y(), curve.start_point().Z()};
    record.height = curve.length;
    TopoDS_Shape shape;
    if (frame == "auto" && std::abs(twist) <= 1e-9) {
        const TopoDS_Wire path_wire = curve.wire();
        const gp_Pnt start = curve.start_point();
        const gp_Dir direction = curve.tangent(0.0);
        TopoDS_Face profile = profile_face(params["profile"], {0, 0, 0}, "z", false);
        gp_Trsf align;
        align.SetTransformation(gp_Ax3(start, direction), gp_Ax3(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1)));
        BRepBuilderAPI_Transform placed(profile, align, true);
        BRepOffsetAPI_MakePipe pipe(path_wire, placed.Shape());
        pipe.Build();
        if (!pipe.IsDone()) {
            const Bounds base = bounds_of(placed.Shape());
            std::ostringstream evidence;
            evidence << "path length " << curve.length << " mm, frame `auto`, profile bounds "
                     << (base.xmax - base.xmin) << " x " << (base.ymax - base.ymin)
                     << " mm; the legacy polyline pipe failed without changing the profile or path";
            throw std::runtime_error(parameter_error("path", "sweep could not be built along the path: " + evidence.str()));
        }
        shape = positive_volume_shape(pipe.Shape());
    } else {
        shape = sweep_sectioned_shape(params, curve, frame, twist, record);
        check_sweep_self_interference(shape, curve, frame, twist, params["profile"]);
    }
    return shape;
}

static gp_Trsf transform_trsf_from_params(const json &params) {
    const auto translate = vec3(params, "translate", {0, 0, 0});
    const auto rotate = vec3(params, "rotate", {0, 0, 0});
    const auto about = vec3(params, "about", {0, 0, 0});
    const std::string mirror = text(params, "mirror", "");
    if (!mirror.empty() && mirror != "x" && mirror != "y" && mirror != "z") {
        throw std::runtime_error(parameter_error("mirror", "transform mirror must be x, y or z"));
    }
    for (double value : rotate) {
        if (!std::isfinite(value)) throw std::runtime_error(parameter_error("rotate", "must be finite degrees"));
    }
    for (double value : translate) {
        if (!std::isfinite(value)) throw std::runtime_error(parameter_error("translate", "must be finite"));
    }
    gp_Trsf rx, ry, rz;
    rx.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(1, 0, 0)), rotate[0] * M_PI / 180.0);
    ry.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 1, 0)), rotate[1] * M_PI / 180.0);
    rz.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1)), rotate[2] * M_PI / 180.0);
    gp_Trsf to_about, from_about;
    to_about.SetTranslation(gp_Vec(about[0], about[1], about[2]));
    from_about.SetTranslation(gp_Vec(-about[0], -about[1], -about[2]));
    gp_Trsf rotation_about = to_about * (rz * ry * rx) * from_about;
    gp_Trsf mirror_about;
    if (!mirror.empty()) {
        const gp_Dir normal = mirror == "x" ? gp_Dir(1, 0, 0) : (mirror == "y" ? gp_Dir(0, 1, 0) : gp_Dir(0, 0, 1));
        gp_Trsf reflection;
        reflection.SetMirror(gp_Ax2(gp_Pnt(0, 0, 0), normal));
        mirror_about = to_about * reflection * from_about;
    }
    gp_Trsf translation;
    translation.SetTranslation(gp_Vec(translate[0], translate[1], translate[2]));
    return translation * rotation_about * mirror_about;
}

static TopoDS_Shape pattern_shape(const json &params, const TopoDS_Shape &base, FeatureRecord &record) {
    const std::string kind = text(params, "kind", "");
    if (kind != "circular" && kind != "linear" && kind != "path") {
        throw std::runtime_error(parameter_error("kind", "pattern kind must be circular, linear or path"));
    }
    const double count_value = number(params, "count", 0.0);
    if (!std::isfinite(count_value) || std::floor(count_value) != count_value || count_value < 2.0 || count_value > 64.0) {
        throw std::runtime_error(parameter_error("count", "pattern count must be an integer from 2 to 64"));
    }
    const int count = static_cast<int>(count_value);
    std::vector<gp_Trsf> steps;
    steps.reserve(static_cast<size_t>(count - 1));
    if (kind == "circular") {
        const double angle_degrees = finite_number(params, "angle", 0.0, "pattern");
        if (std::abs(angle_degrees) <= 1e-9) {
            throw std::runtime_error(parameter_error("angle", "circular pattern angle must be non-zero"));
        }
        const auto center = vec3(params, "center", {0, 0, 0});
        const std::string axis = text(params, "axis", "z");
        gp_Dir direction(0, 0, 1);
        try {
            direction = axis_direction(axis);
        } catch (const std::exception &) {
            throw std::runtime_error(parameter_error("axis", "pattern axis must be a principal axis"));
        }
        const gp_Ax1 rotation_axis(gp_Pnt(center[0], center[1], center[2]), direction);
        for (int index = 1; index < count; ++index) {
            gp_Trsf transform;
            transform.SetRotation(rotation_axis, angle_degrees * M_PI / 180.0 * static_cast<double>(index));
            steps.push_back(transform);
        }
    } else if (kind == "linear") {
        const auto step = vec3(params, "step", {0, 0, 0});
        if (std::abs(step[0]) + std::abs(step[1]) + std::abs(step[2]) <= 1e-9) {
            throw std::runtime_error(parameter_error("step", "linear pattern step must be non-zero"));
        }
        for (int index = 1; index < count; ++index) {
            gp_Trsf transform;
            transform.SetTranslation(gp_Vec(step[0], step[1], step[2]) * static_cast<double>(index));
            steps.push_back(transform);
        }
    } else {
        if (!params.contains("path") || params["path"].is_null()) {
            throw std::runtime_error(parameter_error("path", "path pattern needs a path"));
        }
        const PathCurve curve = parse_path_curve(params["path"], false);
        const gp_Pnt origin = curve.start_point();
        const gp_Dir start_tangent = curve.tangent(0.0);
        for (int index = 1; index < count; ++index) {
            const double s = curve.closed
                ? curve.length * static_cast<double>(index) / static_cast<double>(count)
                : curve.length * static_cast<double>(index) / static_cast<double>(count - 1);
            const gp_Pnt point = curve.evaluate(s);
            const gp_Dir tangent = curve.tangent(s);
            gp_Trsf rotation;
            const gp_Vec cross = gp_Vec(start_tangent).Crossed(gp_Vec(tangent));
            const double dot = std::max(-1.0, std::min(1.0, start_tangent.Dot(tangent)));
            if (cross.Magnitude() > 1e-12) {
                rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(cross)), std::atan2(cross.Magnitude(), dot));
            } else if (dot < 0.0) {
                gp_Vec perpendicular = gp_Vec(start_tangent).Crossed(gp_Vec(0, 0, 1));
                if (perpendicular.Magnitude() <= 1e-9) perpendicular = gp_Vec(start_tangent).Crossed(gp_Vec(0, 1, 0));
                rotation.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(perpendicular)), M_PI);
            }
            gp_Trsf to_point, from_origin;
            to_point.SetTranslation(gp_Vec(point.X(), point.Y(), point.Z()));
            from_origin.SetTranslation(gp_Vec(-origin.X(), -origin.Y(), -origin.Z()));
            steps.push_back(to_point * rotation * from_origin);
        }
    }
    TopoDS_Shape combined = base;
    for (size_t index = 0; index < steps.size(); ++index) {
        BRepBuilderAPI_Transform copy(base, steps[index], true);
        if (!copy.IsDone()) {
            throw std::runtime_error(parameter_error("count", "pattern instance " + std::to_string(index + 2) + " could not be placed"));
        }
        BRepAlgoAPI_Fuse fuse(combined, copy.Shape());
        fuse.Build();
        if (!fuse.IsDone()) {
            const Bounds bounds = bounds_of(combined);
            std::ostringstream evidence;
            evidence << "pattern " << kind << ", count " << count << ", failed at instance " << (index + 2)
                     << ", body bounds " << (bounds.xmax - bounds.xmin) << " x " << (bounds.ymax - bounds.ymin)
                     << " x " << (bounds.zmax - bounds.zmin) << " mm; no instance was dropped";
            throw std::runtime_error(parameter_error("count", "pattern fuse failed: " + evidence.str()));
        }
        combined = fuse.Shape();
    }
    record.kind = "pattern";
    return positive_volume_shape(combined);
}

static std::vector<std::array<double, 2>> thread_profile_uv(
    bool internal,
    bool additive,
    double pitch,
    double depth,
    double margin
) {
    const double w_top = pitch * 0.5;
    const double w_root = pitch * 0.08;
    const double w_base = pitch * 0.94;
    const double w_base_ext = pitch * 0.88;
    std::vector<std::array<double, 2>> profile;
    if (!additive && !internal) {
        // Extend the flanks past the major cylinder so the cutting tool crosses
        // the target surface through face interiors rather than along an edge;
        // the width at the nominal cylinder radius remains w_top.
        const double outer_y = w_top / 2 + (w_top / 2 - w_root / 2) * (margin / depth);
        profile = {
            {-depth, -w_root / 2}, {margin, -outer_y},
            {margin, outer_y}, {-depth, w_root / 2}};
    } else if (!additive && internal) {
        // Likewise extend the internal cutter into the bore void instead of
        // placing its corner edge on the target bore surface.
        const double outer_y = w_top / 2 + (w_top / 2 - w_root / 2) * (margin / depth);
        profile = {
            {depth, -w_root / 2}, {depth, w_root / 2},
            {-margin, outer_y}, {-margin, -outer_y}};
    } else if (additive && !internal) {
        profile = {
            {-margin, -w_base_ext / 2}, {0.0, -w_base / 2}, {depth, -w_top / 2},
            {depth, w_top / 2}, {0.0, w_base / 2}, {-margin, w_base_ext / 2}};
    } else {
        profile = {
            {margin, -w_base_ext / 2}, {0.0, -w_base / 2}, {-depth, -w_top / 2},
            {-depth, w_top / 2}, {0.0, w_base / 2}, {margin, w_base_ext / 2}};
    }
    double area = 0.0;
    for (size_t index = 0; index < profile.size(); ++index) {
        const auto &a = profile[index];
        const auto &b = profile[(index + 1) % profile.size()];
        area += a[0] * b[1] - b[0] * a[1];
    }
    if (area < 0.0) std::reverse(profile.begin(), profile.end());
    return profile;
}

/// Longest helix piece, in turns, that shares one face. Each piece is its own
/// exactly-bounded face, so a boolean only meets the pieces near the other
/// shape instead of one surface spanning every turn.
static const double THREAD_SEGMENT_TURNS = 1.0;
/// Approximation tolerance of the 3D helix curves lifted from exact pcurves.
static const double THREAD_CURVE_TOLERANCE = 1.0e-6;

/// Straight pcurve (degree-1 B-spline) whose parameter runs over [0, length]
/// regardless of the 2D distance covered, so it matches the 3D edge range.
static Handle(Geom2d_BSplineCurve) straight_pcurve(const gp_Pnt2d &from, const gp_Pnt2d &to, double length) {
    TColgp_Array1OfPnt2d poles(1, 2);
    poles(1) = from;
    poles(2) = to;
    TColStd_Array1OfReal knots(1, 2);
    knots(1) = 0.0;
    knots(2) = length;
    TColStd_Array1OfInteger multiplicities(1, 2);
    multiplicities(1) = 2;
    multiplicities(2) = 2;
    return new Geom2d_BSplineCurve(poles, knots, multiplicities, 1);
}

static TopoDS_Shape helical_sweep_solid(
    const std::vector<std::array<double, 2>> &profile,
    const gp_Ax2 &base,
    double path_radius,
    double start_angle,
    int handed,
    double lead,
    double length
) {
    // Native helical construction. Every profile vertex traces a helix on its
    // own cylinder (an exact pcurve line in the cylinder's angle/axial space,
    // lifted to 3D by BRepLib::BuildCurves3d). Profile edges between equal
    // radii become faces on exact cylinders (crest/root lands); the others
    // become ruled faces between two helices (flanks). The surface is cut into
    // pieces of at most THREAD_SEGMENT_TURNS turns that share their helix and
    // profile edges, so approximation accuracy per turn is constant for any
    // length, no loft section cap exists, and no face spans the whole thread.
    const size_t count = profile.size();
    if (count < 3 || !(length > 0.0) || !(lead > 0.0)) {
        throw std::runtime_error(parameter_error("depth", "thread profile section is degenerate"));
    }
    const gp_Pnt origin = base.Location();
    const gp_Dir axis = base.Direction();
    const gp_Dir x_dir = base.XDirection();
    const gp_Dir y_dir = base.YDirection();
    const double rate = static_cast<double>(handed) * 2.0 * M_PI / lead;
    const int segments = std::max(1, static_cast<int>(std::ceil(length / lead / THREAD_SEGMENT_TURNS - 1.0e-9)));
    const double span = length / static_cast<double>(segments);
    const double vertex_tolerance = 1.0e-6;
    auto angle_at = [&](double t) { return start_angle + rate * t; };
    auto radial_at = [&](double angle) {
        return gp_Vec(x_dir) * std::cos(angle) + gp_Vec(y_dir) * std::sin(angle);
    };
    auto radius_of = [&](size_t index) { return path_radius + profile[index][0]; };
    auto vertex_point = [&](size_t index, double t) {
        return origin.Translated(radial_at(angle_at(t)) * radius_of(index) + gp_Vec(axis) * (t + profile[index][1]));
    };
    auto fail_section = [&](const std::string &what) {
        std::ostringstream evidence;
        evidence << what << ": path radius " << path_radius << " mm, lead " << lead << " mm, length " << length
                 << " mm, profile points " << count << "; check diameter, depth, pitch and starts";
        throw std::runtime_error(parameter_error("depth", "helical sweep could not be built: " + evidence.str()));
    };
    for (size_t i = 0; i < count; ++i) {
        if (radius_of(i) <= TOL_MM) {
            throw std::runtime_error(parameter_error(
                "depth", "profile reaches the helix axis; reduce depth or increase the helix radius"));
        }
    }
    BRep_Builder builder;
    // Vertices and profile-line edges at every segment boundary.
    std::vector<std::vector<TopoDS_Vertex>> vertices(static_cast<size_t>(segments) + 1, std::vector<TopoDS_Vertex>(count));
    std::vector<std::vector<TopoDS_Edge>> sections(static_cast<size_t>(segments) + 1, std::vector<TopoDS_Edge>(count));
    for (int k = 0; k <= segments; ++k) {
        const double t = span * static_cast<double>(k);
        for (size_t i = 0; i < count; ++i) {
            TopoDS_Vertex vertex;
            builder.MakeVertex(vertex, vertex_point(i, t), vertex_tolerance);
            vertices[k][i] = vertex;
        }
        for (size_t i = 0; i < count; ++i) {
            BRepBuilderAPI_MakeEdge line(vertices[k][i], vertices[k][(i + 1) % count]);
            if (!line.IsDone()) fail_section("thread profile section is degenerate");
            sections[k][i] = line.Edge();
        }
    }
    // Per segment: a cylinder in a frame that starts at the segment's angle,
    // so cylinder parameters stay in one turn and neighbours never need seams.
    TopoDS_Shell shell;
    builder.MakeShell(shell);
    for (int k = 0; k < segments; ++k) {
        const double t0 = span * static_cast<double>(k);
        const double t1 = span * static_cast<double>(k + 1);
        const double u_end = rate * span;
        const gp_Vec local_x = radial_at(angle_at(t0));
        const gp_Ax3 frame(origin, axis, gp_Dir(local_x));
        std::map<long long, Handle(Geom_CylindricalSurface)> cylinders;
        auto cylinder_for = [&](size_t index) {
            const long long key = std::llround(radius_of(index) * 1.0e9);
            auto found = cylinders.find(key);
            if (found != cylinders.end()) return found->second;
            Handle(Geom_CylindricalSurface) surface = new Geom_CylindricalSurface(frame, radius_of(index));
            cylinders[key] = surface;
            return surface;
        };
        // Helix edge per vertex over this segment.
        std::vector<TopoDS_Edge> helices(count);
        for (size_t i = 0; i < count; ++i) {
            const Handle(Geom_CylindricalSurface) surface = cylinder_for(i);
            Handle(Geom2d_BSplineCurve) pcurve = straight_pcurve(
                gp_Pnt2d(0.0, t0 + profile[i][1]), gp_Pnt2d(u_end, t1 + profile[i][1]), span);
            BRepBuilderAPI_MakeEdge maker(pcurve, surface, vertices[k][i], vertices[k + 1][i], 0.0, span);
            if (!maker.IsDone()) fail_section("thread helix edge could not be created");
            TopoDS_Edge edge = maker.Edge();
            BRepLib::BuildCurves3d(edge, THREAD_CURVE_TOLERANCE, GeomAbs_C1, 14, 100);
            Standard_Real first = 0.0, last = 0.0;
            if (BRep_Tool::Curve(edge, first, last).IsNull()) fail_section("thread helix curve could not be built");
            helices[i] = edge;
        }
        for (size_t j = 0; j < count; ++j) {
            const size_t n = (j + 1) % count;
            const double dy = profile[n][1] - profile[j][1];
            const bool land = std::abs(radius_of(j) - radius_of(n)) <= 1.0e-9;
            Handle(Geom_Surface) surface;
            gp_Pnt2d corner[4];
            double section_length[2];
            for (int side = 0; side < 2; ++side) {
                Standard_Real first = 0.0, last = 0.0;
                BRep_Tool::Range(sections[k + side][j], first, last);
                section_length[side] = last - first;
            }
            bool forward = false;
            if (land) {
                surface = cylinder_for(j);
                corner[0] = gp_Pnt2d(0.0, t0 + profile[j][1]);
                corner[1] = gp_Pnt2d(u_end, t1 + profile[j][1]);
                corner[2] = gp_Pnt2d(u_end, t1 + profile[n][1]);
                corner[3] = gp_Pnt2d(0.0, t0 + profile[n][1]);
                // The cylinder normal is radial, outward for a rising axial edge.
                forward = dy > 0.0;
            } else {
                Standard_Real f1, l1, f2, l2;
                TopLoc_Location l;
                Handle(Geom_Curve) c1 = BRep_Tool::Curve(helices[j], l, f1, l1);
                Handle(Geom_Curve) c2 = BRep_Tool::Curve(helices[n], l, f2, l2);
                c1 = new Geom_TrimmedCurve(c1, f1, l1);
                c2 = new Geom_TrimmedCurve(c2, f2, l2);
                Handle(Geom_Surface) ruled = GeomFill::Surface(c1, c2);
                if (ruled.IsNull()) fail_section("thread flank surface could not be built");
                Standard_Real u1, u2, v1, v2;
                ruled->Bounds(u1, u2, v1, v2);
                corner[0] = gp_Pnt2d(u1, v1);
                corner[1] = gp_Pnt2d(u2, v1);
                corner[2] = gp_Pnt2d(u2, v2);
                corner[3] = gp_Pnt2d(u1, v2);
                surface = ruled;
                forward = handed > 0;
            }
            // Natural direction pcurves of the four edges on this surface.
            struct Side { TopoDS_Edge edge; int from; int to; };
            Side sides[4] = {
                {helices[j], 0, 1}, {sections[k + 1][j], 1, 2}, {helices[n], 3, 2}, {sections[k][j], 0, 3}};
            const double lengths[4] = {span, section_length[1], span, section_length[0]};
            for (int index = 0; index < 4; ++index) {
                Handle(Geom2d_BSplineCurve) pcurve = straight_pcurve(
                    corner[sides[index].from], corner[sides[index].to], lengths[index]);
                builder.UpdateEdge(sides[index].edge, pcurve, surface, TopLoc_Location(), vertex_tolerance);
            }
            double area = 0.0;
            for (int index = 0; index < 4; ++index) {
                const gp_Pnt2d &a = corner[index];
                const gp_Pnt2d &b = corner[(index + 1) % 4];
                area += a.X() * b.Y() - b.X() * a.Y();
            }
            TopoDS_Wire wire;
            builder.MakeWire(wire);
            if (area > 0.0) {
                builder.Add(wire, sides[0].edge.Oriented(TopAbs_FORWARD));
                builder.Add(wire, sides[1].edge.Oriented(TopAbs_FORWARD));
                builder.Add(wire, sides[2].edge.Oriented(TopAbs_REVERSED));
                builder.Add(wire, sides[3].edge.Oriented(TopAbs_REVERSED));
            } else {
                builder.Add(wire, sides[3].edge.Oriented(TopAbs_FORWARD));
                builder.Add(wire, sides[2].edge.Oriented(TopAbs_FORWARD));
                builder.Add(wire, sides[1].edge.Oriented(TopAbs_REVERSED));
                builder.Add(wire, sides[0].edge.Oriented(TopAbs_REVERSED));
            }
            wire.Closed(Standard_True);
            TopoDS_Face face;
            builder.MakeFace(face, surface, TopLoc_Location(), vertex_tolerance);
            builder.Add(face, wire);
            if (!forward) face.Reverse();
            builder.Add(shell, face);
        }
    }
    // Planar end caps in the radial planes of the first and last sections.
    for (int end = 0; end < 2; ++end) {
        const int k = end == 0 ? 0 : segments;
        BRepBuilderAPI_MakeWire wire_maker;
        for (size_t i = 0; i < count; ++i) wire_maker.Add(sections[k][i]);
        if (!wire_maker.IsDone()) fail_section("thread end profile is not a closed wire");
        BRepBuilderAPI_MakeFace cap_maker(wire_maker.Wire(), Standard_True);
        if (!cap_maker.IsDone()) fail_section("thread end cap could not be built");
        TopoDS_Face cap = cap_maker.Face();
        const double t = span * static_cast<double>(k);
        const double angle = angle_at(t);
        const gp_Vec tangential = (gp_Vec(y_dir) * std::cos(angle) - gp_Vec(x_dir) * std::sin(angle)) * static_cast<double>(handed);
        const gp_Vec outward = end == 0 ? tangential.Reversed() : tangential;
        BRepGProp_Face props(cap);
        Standard_Real u1, u2, v1, v2;
        props.Bounds(u1, u2, v1, v2);
        gp_Pnt at;
        gp_Vec normal;
        props.Normal(0.5 * (u1 + u2), 0.5 * (v1 + v2), at, normal);
        if (normal.Dot(outward) < 0.0) cap.Reverse();
        builder.Add(shell, cap);
    }
    shell.Closed(BRep_Tool::IsClosed(shell));
    BRepLib::UpdateTolerances(shell);
    TopoDS_Solid solid;
    builder.MakeSolid(solid);
    builder.Add(solid, shell);
    const TopoDS_Shape oriented = positive_volume_shape(solid);
    if (!BRepCheck_Analyzer(oriented).IsValid()) {
        fail_section("the swept thread solid is not valid (profile may self-intersect for this lead and radius)");
    }
    return oriented;
}

static TopoDS_Shape thread_shape(const json &feature, FeatureRecord &record) {
    const json &params = feature["params"];
    const double diameter = number(params, "diameter", 0.0);
    const double pitch = number(params, "pitch", 0.0);
    const double length = number(params, "length", 0.0);
    const double depth = number(params, "depth", 0.0);
    if (!std::isfinite(diameter) || diameter <= 0.0) {
        throw std::runtime_error(parameter_error("diameter", "thread diameter must be positive"));
    }
    if (!std::isfinite(pitch) || pitch <= 0.0) {
        throw std::runtime_error(parameter_error("pitch", "thread pitch must be positive"));
    }
    if (!std::isfinite(length) || length <= 0.0) {
        throw std::runtime_error(parameter_error("length", "thread length must be positive"));
    }
    if (!std::isfinite(depth) || depth <= 0.0 || depth >= diameter / 2.0) {
        throw std::runtime_error(parameter_error("depth", "thread depth must be positive and less than half the major diameter"));
    }
    const double starts_value = number(params, "starts", 1.0);
    if (!std::isfinite(starts_value) || std::floor(starts_value) != starts_value || starts_value < 1.0 || starts_value > 8.0) {
        throw std::runtime_error(parameter_error("starts", "thread starts must be an integer from 1 to 8"));
    }
    const int starts = static_cast<int>(starts_value);
    const std::string handedness = text(params, "handedness", "right");
    if (handedness != "right" && handedness != "left") {
        throw std::runtime_error(parameter_error("handedness", "thread handedness must be right or left"));
    }
    const bool internal = boolean(params, "internal", false);
    const bool additive = feature.value("operation", std::string("cut")) == "add";
    const auto at = vec3(params, "at", {0, 0, 0});
    const std::string axis = text(params, "axis", "z");
    gp_Dir direction(0, 0, 1);
    try {
        direction = axis_direction(axis);
    } catch (const std::exception &) {
        throw std::runtime_error(parameter_error("axis", "thread axis must be a principal axis"));
    }
    const double major_radius = diameter / 2.0;
    const double minor_radius = major_radius - depth;
    if (minor_radius <= TOL_MM) {
        throw std::runtime_error(parameter_error("depth", "thread minor diameter is not positive"));
    }
    const double margin = std::max(0.01, std::min(pitch * 0.15, depth * 0.4));
    const auto profile = thread_profile_uv(internal, additive, pitch, depth, margin);
    double path_radius = major_radius;
    if ((!internal && additive) || (internal && !additive)) path_radius = minor_radius;
    const gp_Ax2 base(gp_Pnt(at[0], at[1], at[2]), direction);
    const double lead = pitch * static_cast<double>(starts);
    const int handed = handedness == "right" ? 1 : -1;
    // Starts are a pitch apart axially and every profile is narrower than the
    // pitch, so they never touch: keep them as disjoint solids of one compound
    // instead of fusing helical surfaces against each other.
    std::vector<TopoDS_Shape> trimmed_starts;
    for (int start = 0; start < starts; ++start) {
        const double phase = 2.0 * M_PI * static_cast<double>(start) / static_cast<double>(starts);
        TopoDS_Shape shape = helical_sweep_solid(profile, base, path_radius, phase, handed, lead, length);
        trimmed_starts.push_back(trim_to_axis_span(shape, base.Location(), base.Direction(), 0.0, length));
    }
    TopoDS_Shape combined;
    if (trimmed_starts.size() == 1) {
        combined = trimmed_starts.front();
    } else {
        TopoDS_Compound compound;
        BRep_Builder compound_builder;
        compound_builder.MakeCompound(compound);
        for (const TopoDS_Shape &item : trimmed_starts) compound_builder.Add(compound, item);
        combined = compound;
    }
    record.id = feature["id"];
    record.kind = "thread";
    record.diameter = diameter;
    record.height = length;
    record.at = at;
    record.axis = axis;
    record.is_hole = internal;
    return combined;
}

static TopoDS_Shape tool_shape(const json &feature, FeatureRecord &record, const TopoDS_Shape *target) {
    const json &params = feature["params"];
    const std::string kind = feature["kind"];
    const std::array<double, 3> at = vec3(params, "at", {0, 0, 0});
    record.id = feature["id"];
    record.kind = kind;
    record.at = at;
    if (kind == "extrude") return extrude_shape(feature, record, false, target);
    if (kind == "revolve") return extrude_shape(feature, record, true, target);
    if (kind == "sweep") return sweep_shape(feature, record);
    if (kind == "loft") return loft_shape(feature, record);
    if (kind == "thread") return thread_shape(feature, record);
    if (kind == "box") {
        auto size = vec3(params, "size", {0, 0, 0});
        const std::string anchor = text(params, "anchor", "corner");
        const gp_Pnt corner = anchor == "center"
            ? gp_Pnt(at[0] - size[0] / 2, at[1] - size[1] / 2, at[2] - size[2] / 2)
            : gp_Pnt(at[0], at[1], at[2]);
        return BRepPrimAPI_MakeBox(corner, size[0], size[1], size[2]).Shape();
    }
    if (kind == "cylinder") {
        const std::string axis = text(params, "axis", "z");
        const gp_Ax2 frame(gp_Pnt(at[0], at[1], at[2]), axis_direction(axis));
        const double diameter = number(params, "diameter", 0);
        const double height = number(params, "height", 0);
        record.diameter = diameter;
        record.height = height;
        record.axis = axis;
        return BRepPrimAPI_MakeCylinder(frame, diameter / 2, height).Shape();
    }
    if (kind == "sphere") {
        const double diameter = number(params, "diameter", 0);
        record.diameter = diameter;
        return BRepPrimAPI_MakeSphere(gp_Pnt(at[0], at[1], at[2]), diameter / 2).Shape();
    }
    if (kind == "cone") {
        const std::string axis = text(params, "axis", "z");
        const gp_Ax2 frame(gp_Pnt(at[0], at[1], at[2]), axis_direction(axis));
        const double bottom = number(params, "bottom_diameter", 0);
        const double top = number(params, "top_diameter", 0);
        const double height = number(params, "height", 0);
        record.diameter = bottom;
        record.height = height;
        record.axis = axis;
        return BRepPrimAPI_MakeCone(frame, bottom / 2, top / 2, height).Shape();
    }
    if (kind == "step_import") {
        const std::string asset = text(params, "asset", "");
        if (asset.empty() || asset[0] == '/' || asset.find('\\') != std::string::npos
            || asset.find("..") != std::string::npos) {
            throw std::runtime_error("STEP import needs a safe managed asset key");
        }
        if (g_source_root.empty()) throw std::runtime_error("STEP import has no staged source root");
        const std::string path = g_source_root + "/assets/" + asset;
        TopoDS_Shape shape;
        json hierarchy = json::array();
        // Prefer XCAF so product names, free-shape counts and component locations
        // survive import. Hierarchy JSON feeds L01 occurrence expansion.
        Handle(TDocStd_Document) document;
        Handle(XCAFApp_Application) app = XCAFApp_Application::GetApplication();
        app->NewDocument("MDTV-XCAF", document);
        STEPCAFControl_Reader caf;
        caf.SetNameMode(true);
        if (caf.ReadFile(path.c_str()) == IFSelect_RetDone && caf.Transfer(document)) {
            Handle(XCAFDoc_ShapeTool) shapes = XCAFDoc_DocumentTool::ShapeTool(document->Main());
            Handle(XCAFDoc_ColorTool) colors = XCAFDoc_DocumentTool::ColorTool(document->Main());
            TDF_LabelSequence roots;
            shapes->GetFreeShapes(roots);
            record.imported_roots = roots.Length();
            std::vector<TopoDS_Shape> solids;
            for (int index = 1; index <= roots.Length(); ++index) {
                const TDF_Label root = roots.Value(index);
                const std::string fallback =
                    roots.Length() == 1 ? "imported" : ("part_" + std::to_string(index));
                hierarchy.push_back(xcaf_walk(shapes, colors, root, fallback, 0));
                if (index == 1) {
                    record.imported_name = xcaf_label_name(root, fallback);
                }
                xcaf_collect_solids(shapes, root, TopLoc_Location(), solids, 0);
            }
            const std::string component = text(params, "component", "");
            bool component_selected = false;
            bool stem_selected = false;
            if (component.empty() && roots.Length() > 1) {
                const size_t slash = asset.find_last_of("/\\");
                std::string stem = slash == std::string::npos ? asset : asset.substr(slash + 1);
                const size_t dot = stem.find_last_of('.');
                if (dot != std::string::npos && dot > 0) stem = stem.substr(0, dot);
                int matches = 0;
                TopoDS_Shape matched;
                for (int index = 1; index <= roots.Length(); ++index) {
                    const TDF_Label root = roots.Value(index);
                    if (xcaf_label_name(root, "") != stem) continue;
                    matches++;
                    matched = shapes->GetShape(root);
                }
                if (matches == 1 && !matched.IsNull()) {
                    shape = matched;
                    record.imported_name = stem;
                    stem_selected = true;
                }
            }
            if (!component.empty()) {
                bool found = false;
                for (int index = 1; index <= roots.Length() && !found; ++index) {
                    found = xcaf_find_leaf(shapes, roots.Value(index), TopLoc_Location(), component, shape, 0);
                }
                if (!found || shape.IsNull()) {
                    throw std::runtime_error("STEP component `" + component + "` was not found");
                }
                solids.clear();
                component_selected = true;
            }
            if (component_selected) {
                record.imported_name = component;
            } else if (stem_selected) {
                // Reopen the named solid when one free root matches the asset stem.
            } else if (solids.size() == 1) {
                shape = solids[0];
            } else if (solids.size() > 1) {
                TopoDS_Compound compound;
                BRep_Builder builder;
                builder.MakeCompound(compound);
                for (const TopoDS_Shape &child : solids) builder.Add(compound, child);
                shape = compound;
            } else if (roots.Length() > 0) {
                shape = shapes->GetShape(roots.Value(1));
            }
        }
        if (shape.IsNull()) {
            STEPControl_Reader reader;
            if (reader.ReadFile(path.c_str()) != IFSelect_RetDone) {
                throw std::runtime_error("STEP asset could not be read: " + asset);
            }
            if (reader.TransferRoots() == 0) throw std::runtime_error("STEP asset has no transferable roots: " + asset);
            shape = reader.OneShape();
        }
        if (shape.IsNull()) throw std::runtime_error("STEP asset produced no shape: " + asset);
        BRepCheck_Analyzer analyzer(shape);
        if (!analyzer.IsValid()) throw std::runtime_error("STEP asset is not a valid solid: " + asset);
        record.id = feature["id"];
        record.kind = kind;
        g_step_import_meta[record.id] = json{
            {"imported_name", record.imported_name},
            {"imported_roots", record.imported_roots},
            {"selected_component", text(params, "component", "")},
            {"units", "mm"},
            {"hierarchy", hierarchy},
            {"asset", asset}
        };
        return shape;
    }
    if (kind == "hole") {
        if (!feature.contains("params")) throw std::runtime_error("Hole has no parameters");
        const double diameter = number(params, "diameter", 0);
        const bool through = boolean(params, "through", true);
        const std::string axis = text(params, "axis", "z");
        record.diameter = diameter;
        record.is_hole = true;
        record.axis = axis;
        // Through holes span the whole part. The caller replaces this placeholder
        // height after the target shape exists.
        const double height = through ? 1.0 : number(params, "depth", 0);
        const gp_Ax2 frame(gp_Pnt(at[0], at[1], at[2]), axis_direction(axis));
        return BRepPrimAPI_MakeCylinder(frame, diameter / 2, height).Shape();
    }
    throw std::runtime_error("Unsupported tool shape: " + kind);
}

static TopoDS_Shape make_hole(const json &feature, const TopoDS_Shape &target, FeatureRecord &record) {
    const json &params = feature["params"];
    const std::string kind = feature["kind"];
    const std::array<double, 3> at = vec3(params, "at", {0, 0, 0});
    const double diameter = number(params, "diameter", 0);
    const bool through = boolean(params, "through", true);
    std::string axis = text(params, "axis", "z");
    record.id = feature["id"];
    record.kind = kind;
    record.at = at;
    record.diameter = diameter;
    record.is_hole = true;
    record.axis = axis;
    Bounds b = bounds_of(target);
    const bool vertical = axis == "z" || axis == "-z";
    double height = 1.0;
    double start = at[2];
    if (through) {
        if (!vertical) {
            height = std::max(b.size()[0], b.size()[1]) * 2 + 2;
        } else if (axis == "z") {
            start = b.zmin - 1.0;
            height = (b.zmax - b.zmin) + 2.0;
        } else {
            start = b.zmax + 1.0;
            height = (b.zmax - b.zmin) + 2.0;
        }
    } else {
        height = number(params, "depth", 0);
        if (height <= 0) throw std::runtime_error("Blind hole depth must be positive");
        if (!vertical) throw std::runtime_error("Blind holes currently require a z axis");
        if (axis == "z") {
            start = at[2];
            if (start <= b.zmin) start = b.zmax;
            start -= height;
            axis = "z";
        } else {
            start = at[2];
            if (start >= b.zmax) start = b.zmin;
            axis = "-z";
        }
    }
    gp_Ax2 frame(gp_Pnt(at[0], at[1], start), axis_direction(axis));
    return BRepPrimAPI_MakeCylinder(frame, diameter / 2, height).Shape();
}

static TopoDS_Shape make_holes(const json &feature, const TopoDS_Shape &target, std::vector<FeatureRecord> &records, bool &pattern) {
    const std::string kind = feature["kind"];
    if (kind != "hole_pattern") {
        FeatureRecord record;
        TopoDS_Shape hole = make_hole(feature, target, record);
        records.push_back(record);
        pattern = false;
        return hole;
    }
    const json &params = feature["params"];
    const double diameter = number(params, "diameter", 0);
    const std::array<double, 3> at = vec3(params, "at", {0, 0, 0});
    const int columns = static_cast<int>(number(params, "columns", 1));
    const int rows = static_cast<int>(number(params, "rows", 1));
    const double spacing_x = number(params, "spacing_x", 0);
    const double spacing_y = number(params, "spacing_y", 0);
    if (columns > 1 && spacing_x <= 0) throw std::runtime_error("A hole grid with several columns needs spacing_x");
    if (rows > 1 && spacing_y <= 0) throw std::runtime_error("A hole grid with several rows needs spacing_y");
    json single = feature;
    single["kind"] = "hole";
    BRep_Builder builder;
    TopoDS_Compound compound;
    builder.MakeCompound(compound);
    for (int row = 0; row < rows; ++row) {
        for (int column = 0; column < columns; ++column) {
            json hole = single;
            hole["params"]["at"] = json::array({at[0] + column * spacing_x, at[1] + row * spacing_y, at[2]});
            FeatureRecord record;
            TopoDS_Shape shape = make_hole(hole, target, record);
            record.id = feature["id"];
            record.kind = "hole";
            record.is_hole = true;
            record.at = vec3(hole["params"], "at", {0, 0, 0});
            records.push_back(record);
            builder.Add(compound, shape);
        }
    }
    pattern = true;
    return compound;
}

static TopoDS_Shape make_special_cut(const json &feature, const TopoDS_Shape &target, std::vector<FeatureRecord> &records) {
    const json &params = feature["params"];
    const std::string kind = feature["kind"];
    const std::string id = feature["id"];
    const auto at = vec3(params, "at", {0, 0, 0});
    const Bounds bounds = bounds_of(target);
    FeatureRecord record;
    record.id = id;
    record.kind = kind;
    record.at = at;
    record.axis = text(params, "axis", "z");
    if (kind == "counterbore" || kind == "countersink") {
        json single = feature;
        single["kind"] = "hole";
        FeatureRecord pilot;
        TopoDS_Shape pilot_shape = make_hole(single, target, pilot);
        record.diameter = pilot.diameter;
        record.is_hole = true;
        if (record.axis != "z") throw std::runtime_error(std::string(kind) + " currently requires the z axis");
        if (kind == "counterbore") {
            const double counterbore = number(params, "counterbore_diameter", 0);
            const double depth = number(params, "counterbore_depth", 0);
            if (counterbore <= record.diameter || depth <= 0) throw std::runtime_error("Counterbore needs a larger diameter and positive depth");
            record.counterbore_diameter = counterbore;
            gp_Ax2 frame(gp_Pnt(at[0], at[1], bounds.zmax - depth), gp_Dir(0, 0, 1));
            TopoDS_Shape counterbore_shape = BRepPrimAPI_MakeCylinder(frame, counterbore / 2, depth + 1.0).Shape();
            BRepAlgoAPI_Fuse fuse(pilot_shape, counterbore_shape);
            fuse.Build();
            if (!fuse.IsDone()) throw std::runtime_error("Counterbore tool fuse failed");
            pilot_shape = fuse.Shape();
        } else {
            const double countersink = number(params, "countersink_diameter", 0);
            const double angle = number(params, "angle", 90.0);
            if (countersink <= record.diameter || angle <= 0 || angle >= 180) throw std::runtime_error("Countersink needs a larger diameter and an angle between 0 and 180 degrees");
            const double depth = (countersink - record.diameter) / 2.0 / std::tan(angle * M_PI / 360.0);
            record.countersink_diameter = countersink;
            record.height = depth;
            gp_Ax2 frame(gp_Pnt(at[0], at[1], bounds.zmax - depth), gp_Dir(0, 0, 1));
            TopoDS_Shape countersink_shape = BRepPrimAPI_MakeCone(frame, record.diameter / 2, countersink / 2, depth + 0.001).Shape();
            BRepAlgoAPI_Fuse fuse(pilot_shape, countersink_shape);
            fuse.Build();
            if (!fuse.IsDone()) throw std::runtime_error("Countersink tool fuse failed");
            pilot_shape = fuse.Shape();
        }
        records.push_back(record);
        return pilot_shape;
    }
    if (kind == "pocket") {
        const auto size = vec3(params, "size", {0, 0, 0});
        const double depth = number(params, "depth", 0);
        if (size[0] <= 0 || size[1] <= 0 || depth <= 0) throw std::runtime_error("Pocket needs positive size and depth");
        record.pocket_size = {size[0], size[1]};
        record.pocket_depth = depth;
        const gp_Pnt corner(at[0] - size[0] / 2, at[1] - size[1] / 2, bounds.zmax - depth);
        records.push_back(record);
        return BRepPrimAPI_MakeBox(corner, size[0], size[1], depth + 1.0).Shape();
    }
    throw std::runtime_error("Unsupported special cut: " + kind);
}

static bool select_edges(
    const TopoDS_Shape &shape,
    const std::string &selector,
    std::vector<TopoDS_Edge> &selected
) {
    const auto edges = edges_of(shape);
    const Bounds bounds = bounds_of(shape);
    for (const auto &edge : edges) {
        const Bounds b = bounds_of(edge);
        const auto size = b.size();
        bool take = false;
        if (selector == "all") take = true;
        else if (selector == "vertical") take = size[2] > TOL_MM && size[0] < TOL_MM && size[1] < TOL_MM;
        else if (selector == "outer_vertical") {
            const bool outer_x = std::abs(b.xmin - bounds.xmin) < TOL_MM || std::abs(b.xmin - bounds.xmax) < TOL_MM;
            const bool outer_y = std::abs(b.ymin - bounds.ymin) < TOL_MM || std::abs(b.ymin - bounds.ymax) < TOL_MM;
            take = size[2] > TOL_MM && size[0] < TOL_MM && size[1] < TOL_MM && outer_x && outer_y;
        }
        else if (selector == "horizontal") take = size[2] <= TOL_MM && (size[0] > TOL_MM || size[1] > TOL_MM);
        else if (selector == "top") take = size[2] <= TOL_MM && b.zmin >= bounds.zmax - TOL_MM;
        else if (selector == "bottom") take = size[2] <= TOL_MM && b.zmax <= bounds.zmin + TOL_MM;
        else if (selector == "x") take = size[1] <= TOL_MM && size[2] <= TOL_MM && size[0] > TOL_MM;
        else if (selector == "y") take = size[0] <= TOL_MM && size[2] <= TOL_MM && size[1] > TOL_MM;
        else if (selector == "z") take = size[0] <= TOL_MM && size[1] <= TOL_MM && size[2] > TOL_MM;
        if (take) selected.push_back(edge);
    }
    return !selected.empty();
}

struct LineageCapture {
    /// Input entities with the semantic roles they had before the operation.
    std::vector<std::pair<TopoDS_Shape, std::vector<std::string>>> inputs;
    std::vector<std::pair<TopoDS_Shape, std::vector<TopoDS_Shape>>> modified;
    std::vector<TopoDS_Shape> generated;
    std::vector<TopoDS_Shape> retained;
    std::vector<TopoDS_Shape> deleted;
};

struct LineageStep {
    std::string feature;
    std::string operation;
    LineageCapture capture;
};

static void collect_capture(
    const TopoDS_Shape &before,
    const TopoDS_Shape &after,
    BRepBuilderAPI_MakeShape *maker,
    const std::map<std::string, std::vector<std::string>> &before_features,
    LineageCapture &capture
) {
    // Index the topology once per step: rebuilding face/edge maps per entity made
    // lineage capture quadratic in part size (seconds per feature on ~1k-face parts).
    std::vector<TopoDS_Shape> previous;
    TopTools_IndexedMapOfShape before_faces, before_edges, previous_map;
    if (!before.IsNull()) {
        TopExp::MapShapes(before, TopAbs_FACE, before_faces);
        TopExp::MapShapes(before, TopAbs_EDGE, before_edges);
        for (int index = 1; index <= before_faces.Extent(); ++index) previous.push_back(before_faces.FindKey(index));
        for (int index = 1; index <= before_edges.Extent(); ++index) previous.push_back(before_edges.FindKey(index));
        for (const auto &shape : previous) previous_map.Add(shape);
    }
    std::map<std::string, std::vector<std::string>> roles_by_id;
    for (const auto &[key, ids] : before_features) {
        if (key.rfind("__", 0) == 0) continue;
        for (const auto &id : ids) {
            auto &roles = roles_by_id[id];
            if (roles.empty() || roles.back() != key) roles.push_back(key);
        }
    }
    auto roles_of = [&](const TopoDS_Shape &entity) {
        std::vector<std::string> roles;
        std::string id;
        if (const int face = before_faces.FindIndex(entity); face > 0) {
            id = "face:" + std::to_string(face - 1);
        } else if (const int edge = before_edges.FindIndex(entity); edge > 0) {
            id = "edge:" + std::to_string(edge - 1);
        }
        if (id.empty()) return roles;
        if (const auto found = roles_by_id.find(id); found != roles_by_id.end()) roles = found->second;
        if (roles.empty()) roles.push_back(id);
        return roles;
    };
    for (const auto &input : previous) capture.inputs.push_back({input, roles_of(input)});
    std::vector<TopoDS_Shape> next;
    for (const auto &face : faces_of(after)) next.push_back(face);
    for (const auto &edge : edges_of(after)) next.push_back(edge);
    TopTools_IndexedMapOfShape after_map;
    for (const auto &shape : next) after_map.Add(shape);
    TopTools_IndexedMapOfShape modified_outputs;
    if (maker != nullptr) {
        for (const auto &input : previous) {
            const TopTools_ListOfShape &modified = maker->Modified(input);
            bool changed = false;
            for (TopTools_ListIteratorOfListOfShape it(modified); it.More(); it.Next()) {
                const TopoDS_Shape &output = it.Value();
                if (output.IsNull() || !after_map.Contains(output)) continue;
                capture.modified.push_back({input, {output}});
                modified_outputs.Add(output);
                changed = true;
            }
            if (changed) continue;
            if (maker->IsDeleted(input)) {
                capture.deleted.push_back(input);
            } else if (after_map.Contains(input)) {
                capture.retained.push_back(input);
            } else {
                capture.deleted.push_back(input);
            }
        }
    }
    for (const auto &output : next) {
        const bool known = previous_map.Contains(output);
        if (!known && !modified_outputs.Contains(output)) {
            capture.generated.push_back(output);
        }
    }
}

/// Published entity ids ("face:N" / "edge:N", indexed as faces_of/edges_of) by TShape,
/// built once per shape; the first index wins for a TShape seen under several locations.
struct EntityIdIndex {
    std::unordered_map<const TopoDS_TShape *, std::string> ids;
    explicit EntityIdIndex(const TopoDS_Shape &shape) {
        const auto faces = faces_of(shape);
        for (size_t index = 0; index < faces.size(); ++index) {
            ids.emplace(faces[index].TShape().get(), "face:" + std::to_string(index));
        }
        const auto edges = edges_of(shape);
        for (size_t index = 0; index < edges.size(); ++index) {
            ids.emplace(edges[index].TShape().get(), "edge:" + std::to_string(index));
        }
    }
    std::string operator()(const TopoDS_Shape &entity) const {
        if (entity.IsNull()) return "";
        const auto found = ids.find(entity.TShape().get());
        return found == ids.end() ? std::string() : found->second;
    }
};

/// Roles of a step's inputs by shape (first IsSame match wins).
struct InputRoles {
    TopTools_IndexedMapOfShape shapes;
    std::vector<const std::vector<std::string> *> roles;
    explicit InputRoles(const LineageCapture &capture) {
        for (const auto &[shape, input_roles] : capture.inputs) {
            if (shapes.Contains(shape)) continue;
            shapes.Add(shape);
            roles.push_back(&input_roles);
        }
    }
    std::vector<std::string> operator()(const TopoDS_Shape &input) const {
        const int index = shapes.FindIndex(input);
        return index > 0 ? *roles[static_cast<size_t>(index - 1)] : std::vector<std::string>{};
    }
};

static json lineage_publication(const TopoDS_Shape &shape, const std::vector<LineageStep> &steps) {
    json out = json::object();
    const EntityIdIndex entity_id(shape);
    for (const auto &step : steps) {
        const InputRoles roles_of_input(step.capture);
        json generated = json::array();
        for (const auto &entity : step.capture.generated) {
            const std::string id = entity_id(entity);
            if (!id.empty()) generated.push_back(id);
        }
        json retained = json::array();
        for (const auto &entity : step.capture.retained) {
            const std::string id = entity_id(entity);
            if (!id.empty()) retained.push_back(id);
        }
        json modified = json::array();
        for (const auto &[input, outputs] : step.capture.modified) {
            json to = json::array();
            for (const auto &output : outputs) {
                const std::string id = entity_id(output);
                if (!id.empty()) to.push_back(id);
            }
            if (to.empty()) continue;
            const auto from = roles_of_input(input);
            modified.push_back(json{{"from", from}, {"to", to}});
        }
        // First-seen order with hashed membership; a linear find per role was quadratic.
        json deleted = json::array();
        std::set<std::string> deleted_seen;
        for (const auto &entity : step.capture.deleted) {
            for (const auto &role : roles_of_input(entity)) {
                if (deleted_seen.insert(role).second) deleted.push_back(role);
            }
        }
        json inputs = json::array();
        std::set<std::string> inputs_seen;
        for (const auto &[_, roles] : step.capture.inputs) {
            for (const auto &role : roles) {
                if (inputs_seen.insert(role).second) inputs.push_back(role);
            }
        }
        std::sort(generated.begin(), generated.end());
        generated.erase(std::unique(generated.begin(), generated.end()), generated.end());
        std::sort(retained.begin(), retained.end());
        retained.erase(std::unique(retained.begin(), retained.end()), retained.end());
        out[step.feature] = json{
            {"operation", step.operation},
            {"inputs", inputs},
            {"generated", generated},
            {"retained", retained},
            {"modified", modified},
            {"deleted", deleted}
        };
    }
    return out;
}

static TopoDS_Shape finish_shape(
    const std::string &kind,
    const json &params,
    const TopoDS_Shape &shape,
    const std::map<std::string, std::vector<std::string>> &before_features,
    LineageCapture *capture
) {
    auto capture_result = [&](BRepBuilderAPI_MakeShape &maker, const TopoDS_Shape &result) {
        if (capture != nullptr) collect_capture(shape, result, &maker, before_features, *capture);
        return result;
    };
    std::vector<TopoDS_Edge> selected;
    const std::string selector = text(params, "edges", "all");
    if (!select_edges(shape, selector, selected)) {
        throw std::runtime_error(parameter_error("edges", "no edges match selector `" + selector + "`"));
    }
    if (kind == "offset") {
        const double distance = number(params, "distance", 0);
        if (distance == 0) throw std::runtime_error(parameter_error("distance", "offset distance must not be zero"));
        BRepOffsetAPI_MakeOffsetShape offset;
        offset.PerformByJoin(shape, distance, 1.0e-5);
        offset.Build();
        if (!offset.IsDone()) throw std::runtime_error(parameter_error("distance", "offset failed for distance=" + std::to_string(distance) + " mm"));
        return capture_result(offset, offset.Shape());
    }
    if (kind == "shell") {
        const double thickness = number(params, "thickness", 0);
        if (!std::isfinite(thickness) || thickness <= 0.0) {
            throw std::runtime_error(parameter_error("thickness", "shell thickness must be positive and finite"));
        }
        const std::string selector = text(params, "faces", "top");
        TopTools_ListOfShape opening;
        const Bounds bounds = bounds_of(shape);
        for (const auto &face : faces_of(shape)) {
            BRepAdaptor_Surface surface(face);
            if (surface.GetType() != GeomAbs_Plane) continue;
            gp_Dir normal = surface.Plane().Axis().Direction();
            if (face.Orientation() == TopAbs_REVERSED) normal.Reverse();
            const Bounds face_bounds = bounds_of(face);
            const bool take =
                selector == "all" ||
                (selector == "top" && normal.Z() > 0.999 && face_bounds.zmax >= bounds.zmax - TOL_MM) ||
                (selector == "bottom" && normal.Z() < -0.999 && face_bounds.zmin <= bounds.zmin + TOL_MM);
            if (take) opening.Append(face);
        }
        BRepOffsetAPI_MakeThickSolid shell;
        shell.MakeThickSolidByJoin(shape, opening, -std::abs(thickness), 1.0e-5);
        shell.Build();
        if (!shell.IsDone() || shell.Shape().IsNull()) {
            throw std::runtime_error(parameter_error("thickness", "shell could not be built for thickness=" + std::to_string(thickness) + " mm"));
        }
        GProp_GProps before_props;
        GProp_GProps after_props;
        BRepGProp::VolumeProperties(shape, before_props);
        BRepGProp::VolumeProperties(shell.Shape(), after_props);
        if (!std::isfinite(after_props.Mass())
            || after_props.Mass() >= before_props.Mass() - TOL_MM * TOL_MM * TOL_MM) {
            throw std::runtime_error(parameter_error(
                "thickness",
                "shell could not be built for thickness=" + std::to_string(thickness)
                    + " mm; inward offset removed no material (volume "
                    + std::to_string(before_props.Mass()) + " -> " + std::to_string(after_props.Mass())
                    + "), no thinner wall was substituted"));
        }
        return capture_result(shell, shell.Shape());
    }
    if (kind == "fillet") {
        const double radius = number(params, "radius", 0);
        if (!std::isfinite(radius) || radius <= 0.0) {
            throw std::runtime_error(parameter_error("radius", "fillet radius must be positive and finite"));
        }
        BRepFilletAPI_MakeFillet fillet(shape);
        for (const auto &edge : selected) fillet.Add(radius, edge);
        fillet.Build();
        if (!fillet.IsDone()) {
            const Bounds box = bounds_of(shape);
            const std::string evidence = "radius=" + std::to_string(radius) + " mm on " + std::to_string(selected.size())
                + " selected edges; part bounds " + std::to_string(box.size()[0]) + " x " + std::to_string(box.size()[1])
                + " x " + std::to_string(box.size()[2]) + " mm; no fillet radius was substituted";
            throw std::runtime_error(parameter_error("radius", "fillet could not be built: " + evidence));
        }
        return capture_result(fillet, fillet.Shape());
    }
    const double distance = number(params, "distance", 0);
    if (!std::isfinite(distance) || distance <= 0.0) {
        throw std::runtime_error(parameter_error("distance", "chamfer distance must be positive and finite"));
    }
    BRepFilletAPI_MakeChamfer chamfer(shape);
    for (const auto &edge : selected) chamfer.Add(distance, edge);
    chamfer.Build();
    if (!chamfer.IsDone()) {
        const Bounds box = bounds_of(shape);
        const std::string evidence = "distance=" + std::to_string(distance) + " mm on " + std::to_string(selected.size())
            + " selected edges; part bounds " + std::to_string(box.size()[0]) + " x " + std::to_string(box.size()[1])
            + " x " + std::to_string(box.size()[2]) + " mm";
        throw std::runtime_error(parameter_error("distance", "chamfer could not be built: " + evidence));
    }
    return capture_result(chamfer, chamfer.Shape());
}

static TopoDS_Shape boolean_shape(
    const std::string &operation,
    const TopoDS_Shape &target,
    const TopoDS_Shape &tool,
    const std::map<std::string, std::vector<std::string>> &before_features,
    LineageCapture *capture
) {
    auto capture_result = [&](BRepBuilderAPI_MakeShape &maker, const TopoDS_Shape &result) {
        if (capture != nullptr) collect_capture(target, result, &maker, before_features, *capture);
        return result;
    };
    if (operation == "cut") {
        BRepAlgoAPI_Cut cut(target, tool);
        cut.Build();
        if (!cut.IsDone()) throw std::runtime_error("Cut failed");
        return capture_result(cut, cut.Shape());
    }
    if (operation == "intersect") {
        BRepAlgoAPI_Common common(target, tool);
        common.Build();
        if (!common.IsDone()) throw std::runtime_error("Intersection failed");
        return capture_result(common, common.Shape());
    }
    if (operation == "split") {
        BRepAlgoAPI_Splitter splitter;
        TopTools_ListOfShape arguments;
        TopTools_ListOfShape tools;
        arguments.Append(target);
        tools.Append(tool);
        splitter.SetArguments(arguments);
        splitter.SetTools(tools);
        splitter.Build();
        if (!splitter.IsDone()) throw std::runtime_error("Split failed");
        return capture_result(splitter, splitter.Shape());
    }
    BRepAlgoAPI_Fuse fuse(target, tool);
    fuse.Build();
    if (!fuse.IsDone()) throw std::runtime_error("Union failed");
    return capture_result(fuse, fuse.Shape());
}

static void validate_solid(const TopoDS_Shape &shape, const std::string &part) {
    if (shape.IsNull()) throw std::runtime_error("Part `" + part + "` produced no geometry");
    BRepCheck_Analyzer analyzer(shape);
    if (!analyzer.IsValid()) {
        throw std::runtime_error("Part `" + part + "` produced an invalid solid");
    }
    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    if (solids.Extent() == 0) throw std::runtime_error("Part `" + part + "` has no solid bodies");
}

static std::string feature_param_context(const json &params) {
    if (!params.is_object()) return "";
    std::string context;
    for (auto it = params.begin(); it != params.end(); ++it) {
        if (context.size() >= 320) break;
        if (!context.empty()) context += ", ";
        const std::string &key = it.key();
        const json &value = it.value();
        if (value.is_string() || value.is_number() || value.is_boolean()) {
            context += key + "=" + value.dump();
        } else if (value.is_array()) {
            context += key + "=[" + std::to_string(value.size()) + "]";
        } else if (value.is_object()) {
            context += key + "=" + (value.contains("kind") && value["kind"].is_string() ? value["kind"].get<std::string>() : std::string("<object>"));
        }
    }
    return context;
}

static std::string feature_failure_message(const json &feature, const std::string &kind, const std::string &detail) {
    std::string message = "Feature `" + feature.value("id", std::string("?")) + "` (" + kind + ") failed";
    const std::string context = feature_param_context(feature.value("params", json::object()));
    if (!context.empty()) message += " [params: " + context + "]";
    return message + ": " + detail;
}

static std::string g_dispatch_logs;

/// Feature-level progress contract. The host parses worker stderr for lines
/// `CADPAD_PROGRESS <compact json>` to name the feature that is running when a
/// build is slow. `start` is written (and flushed) before the feature runs and
/// `done` with the elapsed milliseconds when it leaves, successfully or not.
/// The same timing is appended to the dispatch logs.
class FeatureProgress {
public:
    FeatureProgress(const json &part, const json &feature)
        : part_name_(part.value("name", std::string())),
          part_id_(part.value("id", std::string())),
          feature_id_(feature.value("id", std::string())),
          kind_(feature.value("kind", std::string())),
          started_(Clock::now()) {
        emit("start", nullptr);
    }
    ~FeatureProgress() {
        const double ms = std::chrono::duration<double, std::milli>(Clock::now() - started_).count();
        emit("done", &ms);
        std::ostringstream line;
        line.setf(std::ios::fixed);
        line.precision(1);
        line << "feature " << part_name_ << "/" << feature_id_ << " " << kind_ << " " << ms << " ms\n";
        g_dispatch_logs += line.str();
    }
    FeatureProgress(const FeatureProgress &) = delete;
    FeatureProgress &operator=(const FeatureProgress &) = delete;

private:
    void emit(const char *stage, const double *ms) const {
        nlohmann::ordered_json line = {
            {"part", part_name_}, {"part_id", part_id_}, {"feature", feature_id_},
            {"kind", kind_}, {"stage", stage}};
        if (ms != nullptr) line["ms"] = std::round(*ms * 10.0) / 10.0;
        const std::string text = "CADPAD_PROGRESS " + line.dump(-1, ' ', false, nlohmann::ordered_json::error_handler_t::replace) + "\n";
        std::fwrite(text.data(), 1, text.size(), stderr);
        std::fflush(stderr);
    }
    std::string part_name_;
    std::string part_id_;
    std::string feature_id_;
    std::string kind_;
    Clock::time_point started_;
};

static TopoDS_Shape build_part(
    const json &part,
    std::vector<FeatureRecord> &records,
    std::string &error,
    std::vector<LineageStep> &lineage,
    json &lineage_json
) {
    TopoDS_Shape shape;
    bool has_shape = false;
    const auto &features = part["features"];
    for (const auto &feature : features) {
        if (feature.value("suppressed", false)) continue;
        const std::string kind = feature["kind"];
        const std::string operation = feature["operation"];
        FeatureProgress progress(part, feature);
        FeatureRecord record;
        try {
            std::map<std::string, std::vector<std::string>> before_features;
            json before_kinds = json::object();
            if (has_shape) {
                classify_features(shape, records, before_features, before_kinds, "");
            }
            LineageStep step;
            step.feature = feature.value("id", std::string("?"));
            step.operation = operation;
            if (kind == "transform") {
                if (!has_shape) throw std::runtime_error(parameter_error("operation", "transform needs existing geometry"));
                const gp_Trsf transform = transform_trsf_from_params(feature["params"]);
                if (transform.Form() != gp_Identity) {
                    BRepBuilderAPI_Transform moved(shape, transform, true);
                    if (!moved.IsDone()) throw std::runtime_error(parameter_error("translate", "transform could not be applied to the body"));
                    const TopoDS_Shape result = positive_volume_shape(moved.Shape());
                    collect_capture(shape, result, &moved, before_features, step.capture);
                    shape = result;
                } else {
                    collect_capture(shape, shape, nullptr, before_features, step.capture);
                }
                record.id = feature["id"];
                record.kind = kind;
                records.push_back(record);
                lineage.push_back(step);
                continue;
            }
            if (kind == "pattern") {
                if (!has_shape) throw std::runtime_error(parameter_error("operation", "pattern needs existing geometry"));
                record.id = feature["id"];
                record.kind = kind;
                const TopoDS_Shape previous = shape;
                shape = pattern_shape(feature["params"], previous, record);
                collect_capture(previous, shape, nullptr, before_features, step.capture);
                records.push_back(record);
                lineage.push_back(step);
                continue;
            }
            if (kind == "fillet" || kind == "chamfer" || kind == "shell" || kind == "offset") {
                if (!has_shape) throw std::runtime_error("Finish features need existing geometry");
                record.id = feature["id"];
                record.kind = kind;
                shape = finish_shape(kind, feature["params"], shape, before_features, &step.capture);
                records.push_back(record);
                lineage.push_back(step);
                continue;
            }
            TopoDS_Shape tool;
            std::vector<FeatureRecord> made;
            if (kind == "hole" || kind == "hole_pattern") {
                bool pattern = false;
                tool = make_holes(feature, shape, made, pattern);
                if (!made.empty()) record = made[0];
            } else if (kind == "counterbore" || kind == "countersink" || kind == "pocket") {
                tool = make_special_cut(feature, shape, made);
                if (!made.empty()) record = made[0];
            } else {
                tool = tool_shape(feature, record, has_shape ? &shape : nullptr);
            }
            if (!has_shape) {
                if (operation == "cut" || operation == "intersect") {
                    throw std::runtime_error("The first feature must add material");
                }
                if (feature["kind"] == "extrude" && boolean(feature["params"], "through", false)) {
                    throw std::runtime_error("Through extrusion needs an existing solid");
                }
                shape = tool;
                collect_capture(TopoDS_Shape(), shape, nullptr, before_features, step.capture);
                has_shape = true;
            } else {
                shape = boolean_shape(operation, shape, tool, before_features, &step.capture);
            }
            if (kind == "hole" || kind == "hole_pattern" || kind == "counterbore" || kind == "countersink" || kind == "pocket") {
                for (const auto &item : made) records.push_back(item);
            } else {
                records.push_back(record);
            }
            lineage.push_back(step);
            if (!shape.IsNull()) {
                BRepCheck_Analyzer analyzer(shape);
                if (!analyzer.IsValid()) throw std::runtime_error("Boolean produced an invalid shape");
            }
        } catch (const Standard_Failure &failure) {
            const std::string detail = failure.GetMessageString() ? failure.GetMessageString() : "geometry failure";
            error = feature_failure_message(feature, kind, "OCCT: " + detail);
            return TopoDS_Shape();
        } catch (const std::exception &failure) {
            error = feature_failure_message(feature, kind, failure.what());
            return TopoDS_Shape();
        }
    }
    if (!has_shape) {
        error = "Part has no active features";
        return TopoDS_Shape();
    }
    lineage_json = lineage_publication(shape, lineage);
    return shape;
}

static gp_Trsf rotation_transform(std::array<double, 3> degrees) {
    gp_Trsf transform;
    transform.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(1, 0, 0)), degrees[0] * M_PI / 180.0);
    gp_Trsf y;
    y.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 1, 0)), degrees[1] * M_PI / 180.0);
    gp_Trsf z;
    z.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1)), degrees[2] * M_PI / 180.0);
    gp_Trsf out = z * y * transform;
    return out;
}

static const json *occurrence_by_id(const json &occurrences, const std::string &id) {
    if (!occurrences.is_array()) return nullptr;
    for (const auto &item : occurrences) {
        if (item.value("id", std::string()) == id) return &item;
    }
    return nullptr;
}

static gp_Trsf local_occurrence_trsf(const json &occurrence, bool include_translation) {
    std::array<double, 3> rotation = vec3(occurrence, "rotation", {0, 0, 0});
    std::array<double, 3> frame_rotation = vec3(occurrence, "frame_rotation", {0, 0, 0});
    std::array<double, 3> position = vec3(occurrence, "position", {0, 0, 0});
    std::string mirror = text(occurrence, "mirror", "");
    gp_Trsf transform = rotation_transform(rotation) * rotation_transform(frame_rotation);
    if (!mirror.empty()) {
        gp_Dir normal = mirror == "x" ? gp_Dir(1, 0, 0) : (mirror == "y" ? gp_Dir(0, 1, 0) : gp_Dir(0, 0, 1));
        gp_Trsf reflection;
        reflection.SetMirror(gp_Ax2(gp_Pnt(0, 0, 0), normal));
        transform = transform * reflection;
    }
    if (include_translation) transform.SetTranslationPart(gp_Vec(position[0], position[1], position[2]));
    return transform;
}

static gp_Trsf world_occurrence_trsf(const json &occurrence, const json &occurrences, bool include_translation, std::set<std::string> &seen) {
    const std::string id = occurrence.value("id", std::string());
    if (!id.empty() && !seen.insert(id).second) {
        throw std::runtime_error("Occurrence parent cycle at `" + id + "`");
    }
    gp_Trsf local = local_occurrence_trsf(occurrence, include_translation);
    const std::string parent = occurrence.value("parent", std::string());
    if (parent.empty()) return local;
    const json *parent_occurrence = occurrence_by_id(occurrences, parent);
    if (!parent_occurrence) throw std::runtime_error("Missing parent occurrence `" + parent + "`");
    return world_occurrence_trsf(*parent_occurrence, occurrences, true, seen) * local;
}

/// Display mesh transform: world rotation only. Translation is published as
/// `position` so the viewer can instance identical solids.
static TopoDS_Shape transform_for_occurrence(const TopoDS_Shape &shape, const json &occurrence, const json &occurrences) {
    std::set<std::string> seen;
    gp_Trsf world = world_occurrence_trsf(occurrence, occurrences, true, seen);
    gp_Trsf rotation = world;
    rotation.SetTranslationPart(gp_Vec(0, 0, 0));
    if (rotation.Form() == gp_Identity) return shape;
    std::string mirror = text(occurrence, "mirror", "");
    if (!mirror.empty()) {
        BRepBuilderAPI_Transform mirrored(shape, rotation, true);
        return mirrored.Shape();
    }
    return shape.Moved(TopLoc_Location(rotation));
}

/// Full world pose for STEP/STL export. Unlike display meshes, exported solids
/// must embed translation so independent readers see the assembly placement.
static TopoDS_Shape world_shape_for_occurrence(const TopoDS_Shape &shape, const json &occurrence, const json &occurrences) {
    std::set<std::string> seen;
    gp_Trsf world = world_occurrence_trsf(occurrence, occurrences, true, seen);
    if (world.Form() == gp_Identity) return shape;
    return BRepBuilderAPI_Transform(shape, world, true).Shape();
}

/// Linear placement of a display mesh: world rotation/mirror without
/// translation (the viewer applies the published position separately).
static Matrix3 occurrence_mesh_matrix(const json &occurrence, const json &occurrences) {
    std::set<std::string> seen;
    gp_Trsf world = world_occurrence_trsf(occurrence, occurrences, true, seen);
    world.SetTranslationPart(gp_Vec(0, 0, 0));
    return transform_matrix3(world);
}

static const json *occurrence_with_id(const json &occurrences, const std::string &id) {
    if (!occurrences.is_array()) return nullptr;
    for (const auto &item : occurrences) {
        if (item.value("id", std::string()) == id) return &item;
    }
    return nullptr;
}

static bool looks_like_uuid(const std::string &value) {
    if (value.size() != 36) return false;
    for (size_t index = 0; index < value.size(); ++index) {
        const char ch = value[index];
        if (index == 8 || index == 13 || index == 18 || index == 23) {
            if (ch != '-') return false;
        } else if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f') || (ch >= 'A' && ch <= 'F'))) {
            return false;
        }
    }
    return true;
}

/// Shape cache entries are content-addressed by compiled part key. The app
/// root is shared across workspaces so reopening the same project folder
/// reuses BReps; older builds passed a per-workspace UUID subdirectory.
static std::string normalize_solid_cache(const std::string &path) {
    if (path.empty()) return path;
    std::filesystem::path target(path);
    const std::filesystem::path parent = target.parent_path();
    if (parent.filename() == "shape-cache" && looks_like_uuid(target.filename().string())) {
        return parent.string();
    }
    return path;
}

struct ModelState {
    std::string revision;
    json plan;
    json result;
    std::map<std::string, TopoDS_Shape> parts;
    std::map<std::string, TopoDS_Shape> occurrences;
};

static std::shared_ptr<ModelState> g_model;
static std::map<std::string, TopoDS_Shape> g_solids;
static std::map<std::string, json> g_lineages;
static int g_solid_hits = 0;
static int g_solid_misses = 0;
static int g_mesh_hits = 0;
static int g_mesh_misses = 0;
static int g_mesh_transforms = 0;
static std::map<std::string, json> g_part_lineage;
static std::string g_solid_cache;

/// Restore an immutable BRep from the shared shape cache. Entries are keyed by
/// the compiled part key, so operation version, kernel, tolerance, inputs and
/// upstream digests are part of the filename. A mismatched producer, geometry
/// fingerprint or invalid shape is discarded and rebuilt.
static bool read_solid_cache(const std::string &key, TopoDS_Shape &shape, json &lineage) {
    if (g_solid_cache.empty() || key.empty()) return false;
    const std::string digest = sha256_hex(key);
    const std::string brep_path = g_solid_cache + "/" + digest + ".brep";
    const std::string meta_path = g_solid_cache + "/" + digest + ".json";
    try {
        const json meta = json::parse(read_file(meta_path));
        if (meta.value("key", "") != key || meta.value("producer", "") != PRODUCER
            || meta.value("format", "") != FINGERPRINT_FORMAT) {
            return false;
        }
        BRep_Builder builder;
        TopoDS_Shape restored;
        if (!BRepTools::Read(restored, brep_path.c_str(), builder)) return false;
        if (restored.IsNull() || !BRepCheck_Analyzer(restored).IsValid()) return false;
        if (fingerprint_of(restored) != meta.value("fingerprint", "")) return false;
        shape = restored;
        lineage = meta.value("lineage", json::object());
        return true;
    } catch (const std::exception &) {
        return false;
    }
}

static void write_solid_cache(const std::string &key, const TopoDS_Shape &shape, const json &lineage) {
    if (g_solid_cache.empty() || key.empty()) return;
    std::filesystem::create_directories(g_solid_cache);
    const std::string digest = sha256_hex(key);
    const std::string brep_path = g_solid_cache + "/" + digest + ".brep";
    const std::string brep_temp = brep_path + ".tmp-" + std::to_string(getpid());
    if (!BRepTools::Write(shape, brep_temp.c_str())) return;
    std::rename(brep_temp.c_str(), brep_path.c_str());
    const json meta = json{
        {"key", key},
        {"producer", PRODUCER},
        {"format", FINGERPRINT_FORMAT},
        {"fingerprint", fingerprint_of(shape)},
        {"lineage", lineage}
    };
    write_file_atomic(g_solid_cache + "/" + digest + ".json", meta.dump());
}

static TopoDS_Shape cached_solid(
    const json &part,
    std::string &error,
    std::vector<FeatureRecord> &records,
    json &lineage
) {
    const std::string key = part.value("key", "");
    if (!key.empty()) {
        auto found = g_solids.find(key);
        if (found != g_solids.end() && !found->second.IsNull()) {
            auto stored = g_lineages.find(key);
            if (stored != g_lineages.end()) lineage = stored->second;
            ++g_solid_hits;
            return BRepBuilderAPI_Copy(found->second).Shape();
        }
        TopoDS_Shape restored;
        json restored_lineage = json::object();
        if (read_solid_cache(key, restored, restored_lineage)) {
            if (g_solids.size() >= 64) g_solids.erase(g_solids.begin());
            g_solids[key] = BRepBuilderAPI_Copy(restored).Shape();
            g_lineages[key] = restored_lineage;
            lineage = restored_lineage;
            ++g_solid_hits;
            return restored;
        }
    }
    ++g_solid_misses;
    std::vector<LineageStep> steps;
    TopoDS_Shape shape = build_part(part, records, error, steps, lineage);
    if (!shape.IsNull() && !key.empty()) {
        if (g_solids.size() >= 64) g_solids.erase(g_solids.begin());
        g_solids[key] = BRepBuilderAPI_Copy(shape).Shape();
        g_lineages[key] = lineage;
        write_solid_cache(key, shape, lineage);
    }
    return shape;
}

static json part_publication(
    const json &plan_part,
    const json &occurrence,
    const json &occurrences,
    const TopoDS_Shape &shape,
    const TopoDS_Shape &local_shape,
    const std::string &revision,
    bool generate_mesh
) {
    const std::string name = occurrence.value("name", plan_part["name"].get<std::string>());
    std::set<std::string> seen;
    gp_Trsf world = world_occurrence_trsf(occurrence, occurrences, true, seen);
    const gp_XYZ translation = world.TranslationPart();
    const Bounds bounds = bounds_of(shape);
    const Props props = properties(shape);
    // The fingerprint identifies the part-local shape so pose-only edits keep
    // the same geometry identity and display buffers can be reused.
    const std::string fingerprint = fingerprint_of(local_shape);
    std::vector<FeatureRecord> records;
    for (const auto &feature : plan_part["features"]) {
        FeatureRecord record;
        record.id = feature["id"];
        record.kind = feature["kind"];
        if (feature["kind"] == "counterbore" || feature["kind"] == "countersink" || feature["kind"] == "pocket") {
            record.at = vec3(feature["params"], "at", {0, 0, 0});
            record.diameter = number(feature["params"], "diameter", 0);
            record.counterbore_diameter = number(feature["params"], "counterbore_diameter", 0);
            record.countersink_diameter = number(feature["params"], "countersink_diameter", 0);
            const auto pocket = vec3(feature["params"], "size", {0, 0, 0});
            record.pocket_size = {pocket[0], pocket[1]};
            record.pocket_depth = number(feature["params"], "depth", 0);
            record.is_hole = feature["kind"] != "pocket";
        }
        if (feature["kind"] == "extrude" || feature["kind"] == "revolve" || feature["kind"] == "sweep"
            || feature["kind"] == "loft") {
            record.axis = text(feature["params"], "axis", "z");
            record.at = vec3(feature["params"], "at", {0, 0, 0});
            if (feature["kind"] == "sweep" && feature["params"].contains("path")) {
                const auto &path = feature["params"]["path"];
                if (path.is_array() && !path.empty()) {
                    const auto &start = path[0];
                    if (start.is_array() && start.size() == 3) {
                        record.at = {start[0].get<double>(), start[1].get<double>(), start[2].get<double>()};
                    }
                } else if (path.is_object()) {
                    try {
                        const PathCurve curve = parse_path_curve(path, false);
                        const gp_Pnt start = curve.start_point();
                        record.at = {start.X(), start.Y(), start.Z()};
                    } catch (const std::exception &) {
                        // Invalid paths fail during construction; publication keeps defaults.
                    }
                }
            }
            if (feature["kind"] == "loft" && feature["params"].contains("sections")
                && feature["params"]["sections"].is_array() && !feature["params"]["sections"].empty()) {
                const auto &first = feature["params"]["sections"][0];
                if (first.is_object()) record.at = vec3(first, "at", {0, 0, 0});
            }
            record.height = feature["kind"] == "revolve"
                ? number(feature["params"], "angle", 360.0)
                : number(feature["params"], "height", 0);
        }
        if (feature["kind"] == "hole" || feature["kind"] == "hole_pattern" || feature["kind"] == "cylinder") {
            record.diameter = number(feature["params"], "diameter", 0);
            record.at = vec3(feature["params"], "at", {0, 0, 0});
            record.is_hole = feature["kind"] == "hole" || feature["kind"] == "hole_pattern";
        }
        if (feature["kind"] == "thread") {
            record.diameter = number(feature["params"], "diameter", 0);
            record.height = number(feature["params"], "length", 0);
            record.at = vec3(feature["params"], "at", {0, 0, 0});
            record.axis = text(feature["params"], "axis", "z");
            record.is_hole = boolean(feature["params"], "internal", false);
        }
        records.push_back(record);
    }
    std::map<std::string, std::vector<std::string>> feature_map;
    json feature_kinds = json::object();
    classify_features(shape, records, feature_map, feature_kinds, fingerprint);
    json features = json::object();
    for (const auto &[key, ids] : feature_map) {
        if (key.rfind("__", 0) == 0) continue;
        features[key] = ids;
    }
    json face_areas = json::array();
    json face_perimeters = json::array();
    json face_curved_perimeters = json::array();
    double total_face_area = 0.0;
    for (const auto &face : faces_of(shape)) {
        GProp_GProps props;
        BRepGProp::SurfaceProperties(face, props);
        // Some periodic trimmed faces can integrate with a signed value; a
        // face area is the non-negative magnitude.
        const double face_area = std::abs(props.Mass());
        face_areas.push_back(face_area);
        total_face_area += face_area;

        TopTools_IndexedMapOfShape face_edges;
        TopExp::MapShapes(face, TopAbs_EDGE, face_edges);
        double perimeter = 0.0;
        double curved_perimeter = 0.0;
        for (int edge_idx = 1; edge_idx <= face_edges.Extent(); ++edge_idx) {
            const TopoDS_Edge &edge = TopoDS::Edge(face_edges(edge_idx));
            if (BRep_Tool::Degenerated(edge)) continue;
            GProp_GProps edge_props;
            BRepGProp::LinearProperties(edge, edge_props);
            const double edge_len = std::abs(edge_props.Mass());
            perimeter += edge_len;
            BRepAdaptor_Curve curve(edge);
            if (curve.GetType() != GeomAbs_Line) {
                curved_perimeter += edge_len;
            }
        }
        face_perimeters.push_back(perimeter);
        face_curved_perimeters.push_back(curved_perimeter);
    }
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
    TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
    int loose_edges = 0;
    for (int index = 1; index <= edge_faces.Extent(); ++index) {
        // A loose edge has no incident face. Seam edges of a closed periodic
        // surface still have one, and analytic solids are validated separately.
        if (edge_faces.FindFromIndex(index).Extent() == 0) loose_edges++;
    }
    const auto size = bounds.size();
    json dimensions = json::array();
    const char *axes[] = {"x", "y", "z"};
    for (int index = 0; index < 3; ++index) {
        dimensions.push_back(json{
            {"id", name + ":" + axes[index]},
            {"kind", "overall"},
            {"axis", axes[index]},
            {"value", size[index]},
            {"unit", "mm"}
        });
    }
    json part = json{
        {"id", sha256_hex(name).substr(0, 24)},
        {"instance_id", name},
        {"name", name},
        {"position", json::array({translation.X(), translation.Y(), translation.Z()})},
        {"bounds", bounds_json(bounds)},
        {"face_areas", face_areas},
        {"face_perimeters", face_perimeters},
        {"face_curved_perimeters", face_curved_perimeters},
        {"volume", props.volume},
        {"area", total_face_area},
        {"shape_kind", props.solid ? "Solid" : "Compound"},
        {"face_count", props.faces},
        {"edge_count", props.edges},
        {"features", features},
        {"feature_kinds", feature_kinds},
        {"accuracy", "exact"},
        {"units", "mm"},
        {"geometry_fingerprint", json{
            {"format", FINGERPRINT_FORMAT},
            {"sha256", fingerprint},
            {"producer", PRODUCER},
            {"kernel", PRODUCER}
        }},
        {"dimensions", dimensions},
        {"visible", occurrence.value("visible", true)},
        {"topology", json{{"faces", faces_of(shape).size()}, {"edges", edges_of(shape).size()}, {"loose_edges", loose_edges}}},
        {"native", json{{"part", plan_part["id"]}, {"occurrence", occurrence["id"]}}}
    };
    json step_imports = json::object();
    for (const auto &feature : plan_part["features"]) {
        if (feature.value("kind", "") != "step_import") continue;
        const std::string feature_id = feature.value("id", "");
        auto meta = g_step_import_meta.find(feature_id);
        if (meta != g_step_import_meta.end()) step_imports[feature_id] = meta->second;
    }
    if (!step_imports.empty()) part["step_imports"] = step_imports;
    const std::string lineage_key = plan_part.value("key", plan_part.value("id", ""));
    auto lineage = g_part_lineage.find(lineage_key);
    if (lineage != g_part_lineage.end() && !lineage->second.empty()) {
        part["lineage"] = lineage->second;
    }
    if (!occurrence.is_null() && occurrence.contains("color") && !occurrence["color"].is_null()) {
        part["color"] = occurrence["color"];
    } else if (plan_part.contains("color") && !plan_part["color"].is_null()) {
        part["color"] = plan_part["color"];
    }
    const double density = plan_part.value("density_kg_m3", 0.0);
    if (density > 0) part["mass_kg"] = props.volume * 1e-9 * density;
    if (occurrence.contains("fastener") && occurrence["fastener"].is_object()) {
        part["fastener"] = occurrence["fastener"];
    }
    if (generate_mesh) {
        gp_Trsf placement = world;
        placement.SetTranslationPart(gp_Vec(0, 0, 0));
        Mesh mesh = mesh_shape(shape, DISPLAY_DEFLECTION);
        ++g_mesh_misses;
        part["mesh"] = mesh_json(mesh, matrix3_json(transform_matrix3(placement)));
    }
    return part;
}

static json build(const json &params, const std::string &revision) {
    if (!params.contains("plan") || !params["plan"].is_object()) {
        throw std::runtime_error("Native build requires a compiled plan");
    }
    const json &plan = params["plan"];
    if (plan.value("plan_version", 0) != 1) throw std::runtime_error("Unsupported native plan version");
    if (plan.value("units", "") != "mm") throw std::runtime_error("Native plans use millimetres");
    const bool generate_mesh = params.value("generate_mesh", true);
    g_source_root = params.value("source_root", "");
    g_solid_cache = normalize_solid_cache(params.value("solid_cache", ""));
    g_solid_hits = 0;
    g_solid_misses = 0;
    g_mesh_hits = 0;
    g_mesh_misses = 0;
    g_mesh_transforms = 0;
    auto state = std::make_shared<ModelState>();
    state->revision = revision;
    state->plan = plan;
    std::map<std::string, TopoDS_Shape> shapes;
    for (const auto &part : plan["parts"]) {
        std::string error;
        std::vector<FeatureRecord> records;
        json lineage = json::object();
        TopoDS_Shape shape = cached_solid(part, error, records, lineage);
        if (shape.IsNull()) throw std::runtime_error("Part `" + part["name"].get<std::string>() + "` failed: " + error);
        g_part_lineage[part.value("key", part.value("id", ""))] = lineage;
        validate_solid(shape, part["name"]);
        shapes[part["id"].get<std::string>()] = shape;
        state->parts[part["id"].get<std::string>()] = shape;
    }
    json parts = json::array();
    for (const auto &occurrence : plan["occurrences"]) {
        const std::string part_id = occurrence["part"];
        auto shape_it = shapes.find(part_id);
        if (shape_it == shapes.end()) throw std::runtime_error("Occurrence references a missing built part");
        TopoDS_Shape placed = transform_for_occurrence(shape_it->second, occurrence, plan["occurrences"]);
        const json *plan_part = nullptr;
        for (const auto &part : plan["parts"]) {
            if (part["id"] == part_id) { plan_part = &part; break; }
        }
        if (!plan_part) throw std::runtime_error("Plan part missing");
        json publication = part_publication(*plan_part, occurrence, plan["occurrences"], placed, shape_it->second, revision, generate_mesh);
        // Resolve and validate this part's stable references against OCCT output.
        if (plan_part->contains("references")) {
            json resolved = json::object();
            for (const auto &reference : (*plan_part)["references"]) {
                const std::string feature = reference["feature"];
                const std::string role = reference["role"];
                const std::string key = feature + "/" + role;
                json ids = publication["features"].contains(key) ? publication["features"][key] : json::array();
                if (!ids.is_array()) ids = json::array();
                const std::string expected = reference.value("expected", "one");
                size_t count = ids.size();
                if (expected == "one" && count != 1) {
                    throw std::runtime_error("Reference `" + reference["id"].get<std::string>() + "` expected one entity, found " + std::to_string(count));
                }
                if (expected != "many" && count == 0 && expected == "one") {
                    throw std::runtime_error("Reference `" + reference["id"].get<std::string>() + "` is unresolved");
                }
                resolved[reference["id"]] = ids;
            }
            publication["resolved_references"] = resolved;
        }
        parts.push_back(publication);
        state->occurrences[occurrence["name"]] = placed;
    }
    state->result = json{
        {"parts", parts},
        {"parameters", plan.value("parameters", json::object())},
        {"annotations", json::array()},
        {"units", "mm"},
        {"revision", revision},
        {"dependencies", json{{"cadpad-native", "1"}, {"occt", "7.8.1"}}},
        {"source_dependencies", json::array()},
        {"native", json{{"plan_version", 1}, {"kernel", plan.value("kernel", "")}}},
        {"cache", json{{"solid_hits", g_solid_hits}, {"solid_misses", g_solid_misses}}}
    };
    g_model = state;
    return state->result;
}

static json require_model() {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    return g_model->result;
}

static json remesh(const json &params) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    json result = g_model->result;
    const double deflection = params.value("deflection", DISPLAY_DEFLECTION);
    const json reuse = params.value("reuse_meshes", json::object());
    const std::string policy = display_policy_for(deflection);
    const json occurrences = g_model->plan.value("occurrences", json::array());
    g_mesh_hits = 0;
    g_mesh_misses = 0;
    g_mesh_transforms = 0;
    for (auto &part : result["parts"]) {
        const std::string fingerprint = part["geometry_fingerprint"].value("sha256", "");
        const std::string occurrence_id = part["native"].value("occurrence", "");
        const json *occurrence = occurrence_with_id(occurrences, occurrence_id);
        const Matrix3 frame = occurrence != nullptr
            ? occurrence_mesh_matrix(*occurrence, occurrences)
            : identity_matrix3();
        const json frame_json = matrix3_json(frame);
        if (!fingerprint.empty() && reuse.contains(fingerprint) && reuse[fingerprint].is_object()) {
            const json &offered = reuse[fingerprint];
            const bool compatible = offered.value("format", "") == MESH_FORMAT
                && offered.value("cache_policy", "") == policy
                && std::abs(offered.value("tolerance_mm", -1.0) - deflection) <= 1.0e-12;
            if (compatible) {
                Matrix3 old_frame = identity_matrix3();
                const bool has_frame = offered.contains("mesh_frame");
                if (!has_frame || parse_matrix3(offered["mesh_frame"], old_frame)) {
                    const Matrix3 delta = multiply_matrix3(frame, transpose_matrix3(old_frame));
                    if (!has_frame && !near_identity_matrix3(frame)) {
                        // Legacy mesh without placement metadata cannot be re-posed safely.
                    } else if (near_identity_matrix3(delta)) {
                        json reused = offered;
                        reused["mesh_frame"] = frame_json;
                        reused["format"] = MESH_FORMAT;
                        reused["cache_policy"] = policy;
                        reused["tolerance_mm"] = deflection;
                        part["mesh"] = reused;
                        ++g_mesh_hits;
                        continue;
                    } else {
                        json transformed;
                        if (transform_mesh_for_pose(offered, delta, frame_json, deflection, transformed)) {
                            part["mesh"] = transformed;
                            ++g_mesh_hits;
                            ++g_mesh_transforms;
                            continue;
                        }
                    }
                }
            }
        }
        const std::string name = part["instance_id"];
        auto it = g_model->occurrences.find(name);
        if (it == g_model->occurrences.end()) continue;
        ++g_mesh_misses;
        part["mesh"] = mesh_json(mesh_shape(it->second, deflection), frame_json);
    }
    g_dispatch_logs = "mesh_hits=" + std::to_string(g_mesh_hits)
        + " mesh_misses=" + std::to_string(g_mesh_misses)
        + " mesh_transforms=" + std::to_string(g_mesh_transforms) + "\n";
    return result;
}

static json export_shape(const json &params, const std::string &revision) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    const std::string format = params.value("format", "STEP");
    const bool step = format == "STEP" || format == "step";
    const bool stl = format == "STL" || format == "stl";
    if (!step && !stl) throw std::runtime_error("Unsupported export format");
    const json &plan = g_model->plan;
    const json &plan_occurrences = plan.value("occurrences", json::array());
    auto occurrence_named = [&](const std::string &name) -> const json * {
        for (const auto &item : plan_occurrences) {
            if (item.value("name", "") == name || item.value("id", "") == name) return &item;
        }
        return nullptr;
    };
    auto posed = [&](const json &occurrence) {
        const std::string part_id = occurrence.value("part", "");
        auto part = g_model->parts.find(part_id);
        if (part == g_model->parts.end()) throw std::runtime_error("Unknown part `" + part_id + "` for export");
        return world_shape_for_occurrence(part->second, occurrence, plan_occurrences);
    };
    TopoDS_Compound compound;
    BRep_Builder builder;
    builder.MakeCompound(compound);
    json exported = json::array();
    auto add_occurrence = [&](const json &occurrence) {
        TopoDS_Shape shape = posed(occurrence);
        builder.Add(compound, shape);
        json item = {
            {"id", occurrence.value("id", "")},
            {"name", occurrence.value("name", "")},
            {"part", occurrence.value("part", "")}
        };
        if (occurrence.contains("parent") && !occurrence["parent"].is_null() && !occurrence["parent"].get<std::string>().empty()) {
            item["parent"] = occurrence["parent"];
        }
        exported.push_back(item);
    };
    if (params.contains("instance_id") && !params["instance_id"].is_null()) {
        const std::string name = params["instance_id"];
        const json *occurrence = occurrence_named(name);
        if (!occurrence) throw std::runtime_error("Unknown part instance: " + name);
        add_occurrence(*occurrence);
    } else if (params.contains("occurrences") && params["occurrences"].is_array()) {
        for (const auto &name : params["occurrences"]) {
            const json *occurrence = occurrence_named(name.get<std::string>());
            if (!occurrence) throw std::runtime_error("Unknown instance " + name.get<std::string>());
            add_occurrence(*occurrence);
        }
    } else {
        for (const auto &occurrence : plan_occurrences) {
            if (!occurrence.value("visible", true)) continue;
            add_occurrence(occurrence);
        }
    }
    const std::string handle = unique_handle(step ? ".step" : ".stl");
    const std::string path = g_cache + "/" + handle;
    if (step) {
        // Named free shapes per occurrence so STEPCAF import recovers hierarchy.
        Handle(TDocStd_Document) document;
        Handle(XCAFApp_Application) app = XCAFApp_Application::GetApplication();
        app->NewDocument("MDTV-XCAF", document);
        Handle(XCAFDoc_ShapeTool) shapes = XCAFDoc_DocumentTool::ShapeTool(document->Main());
        Handle(XCAFDoc_ColorTool) colors = XCAFDoc_DocumentTool::ColorTool(document->Main());
        auto write_named = [&](const json &occurrence) {
            TopoDS_Shape shape = posed(occurrence);
            TDF_Label label = shapes->AddShape(shape, Standard_False);
            const std::string name = occurrence.value("name", occurrence.value("id", "part"));
            TDataStd_Name::Set(label, TCollection_ExtendedString(name.c_str()));
            if (occurrence.contains("color") && occurrence["color"].is_array()
                && occurrence["color"].size() == 3) {
                const Quantity_Color color(
                    occurrence["color"][0].get<double>(),
                    occurrence["color"][1].get<double>(),
                    occurrence["color"][2].get<double>(),
                    Quantity_TOC_RGB);
                colors->SetColor(label, color, XCAFDoc_ColorSurf);
            }
        };
        if (params.contains("instance_id") && !params["instance_id"].is_null()) {
            const json *occurrence = occurrence_named(params["instance_id"].get<std::string>());
            if (!occurrence) throw std::runtime_error("Unknown part instance for STEPCAF export");
            write_named(*occurrence);
        } else if (params.contains("occurrences") && params["occurrences"].is_array()) {
            for (const auto &name : params["occurrences"]) {
                const json *occurrence = occurrence_named(name.get<std::string>());
                if (!occurrence) throw std::runtime_error("Unknown instance for STEPCAF export");
                write_named(*occurrence);
            }
        } else {
            for (const auto &occurrence : plan_occurrences) {
                if (!occurrence.value("visible", true)) continue;
                write_named(occurrence);
            }
        }
        STEPCAFControl_Writer writer;
        writer.SetNameMode(true);
        if (!writer.Transfer(document, STEPControl_AsIs)) {
            throw std::runtime_error("STEPCAF transfer failed");
        }
        if (writer.Write(path.c_str()) != IFSelect_RetDone) {
            throw std::runtime_error("STEPCAF write failed");
        }
    } else {
        BRepMesh_IncrementalMesh mesher(compound, 0.025, false, 0.1, false);
        if (!mesher.IsDone()) throw std::runtime_error("STL tessellation failed");
        StlAPI_Writer writer;
        writer.ASCIIMode() = false;
        if (!writer.Write(compound, path.c_str())) throw std::runtime_error("STL write failed");
    }
    const std::string bytes = read_file(path);
    if (bytes.empty()) throw std::runtime_error("Export produced no bytes");
    const Bounds bounds = bounds_of(compound);
    return json{
        {"handle", handle},
        {"bytes", bytes.size()},
        {"sha256", sha256_hex(bytes)},
        {"format", step ? "STEP" : "STL"},
        {"units", "mm"},
        {"revision", revision},
        {"pose_version", params.value("pose_version", 0)},
        {"bounds", bounds_json(bounds)},
        {"occurrences", exported}
    };
}

static json inspect(const json &params, const std::string &revision) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    const std::string query = params.value("query", "");
    json entities = json::array();
    std::vector<TopoDS_Shape> measured;
    for (const auto &ref : params.value("entities", json::array())) {
        const std::string name = ref.value("instance_id", "");
        const std::string entity_id = ref.value("entity_id", "part:0");
        auto occurrence = g_model->occurrences.find(name);
        if (occurrence == g_model->occurrences.end()) throw std::runtime_error("Unknown instance " + name);
        const TopoDS_Shape &shape = occurrence->second;
        const bool is_part = entity_id.rfind("part:", 0) == 0;
        const bool is_face = entity_id.rfind("face:", 0) == 0;
        const bool is_edge = entity_id.rfind("edge:", 0) == 0;
        if (!is_part && !is_face && !is_edge) throw std::runtime_error("Unknown entity kind");
        TopoDS_Shape entity = shape;
        if (is_face) {
            const auto faces = faces_of(shape);
            const int index = std::stoi(entity_id.substr(5));
            if (index < 0 || static_cast<size_t>(index) >= faces.size()) throw std::runtime_error("Face index is out of range");
            entity = faces[index];
        } else if (is_edge) {
            const auto edges = edges_of(shape);
            const int index = std::stoi(entity_id.substr(5));
            if (index < 0 || static_cast<size_t>(index) >= edges.size()) throw std::runtime_error("Edge index is out of range");
            entity = edges[index];
        }
        // Assembly queries need the published world translation; display meshes
        // omit it so identical solids can be instanced.
        if ((query == "distance" || query == "interference") && g_model->plan.contains("occurrences")) {
            const json *plan_occurrence = nullptr;
            for (const auto &item : g_model->plan["occurrences"]) {
                if (item.value("name", "") == name || item.value("id", "") == name) {
                    plan_occurrence = &item;
                    break;
                }
            }
            if (plan_occurrence) {
                entity = world_shape_for_occurrence(entity, *plan_occurrence, g_model->plan["occurrences"]);
            }
        }
        measured.push_back(entity);
        const Bounds bounds = bounds_of(entity);
        GProp_GProps props;
        BRepGProp::VolumeProperties(entity, props);
        gp_Pnt center(0, 0, 0);
        // Use the centre of mass of the surface for faces and length properties for edges.
        if (is_face) {
            GProp_GProps surface;
            BRepGProp::SurfaceProperties(entity, surface);
            center = surface.CentreOfMass();
        } else if (is_edge) {
            GProp_GProps linear;
            BRepGProp::LinearProperties(entity, linear);
            center = linear.CentreOfMass();
        }
        json item{
            {"reference", ref},
            {"bounds", bounds_json(bounds)},
            {"center", json::array({center.X(), center.Y(), center.Z()})},
            {"coordinate_space", "part_local"},
            {"world_bounds", bounds_json(bounds)},
            {"world_center", json::array({center.X(), center.Y(), center.Z()})},
            {"semantic_labels", json::array()},
            {"kind", is_part ? "part" : is_face ? "face" : "edge"}
        };
        for (const auto &published : g_model->result["parts"]) {
            if (published["instance_id"] != name) continue;
            if (!published["features"].is_object()) continue;
            for (const auto &[key, ids] : published["features"].items()) {
                if (!ids.is_array()) continue;
                for (const auto &id : ids) {
                    if (id == entity_id) item["semantic_labels"].push_back(key);
                }
            }
            break;
        }
        if (is_face) {
            BRepAdaptor_Surface surface(TopoDS::Face(entity));
            std::string type = "OTHER";
            if (surface.GetType() == GeomAbs_Plane) type = "PLANE";
            else if (surface.GetType() == GeomAbs_Cylinder) type = "CYLINDER";
            else if (surface.GetType() == GeomAbs_Sphere) type = "SPHERE";
            else if (surface.GetType() == GeomAbs_Cone) type = "CONE";
            else if (surface.GetType() == GeomAbs_Torus) type = "TORUS";
            GProp_GProps surface_props;
            BRepGProp::SurfaceProperties(entity, surface_props);
            item["surface_type"] = type;
            item["area"] = surface_props.Mass();
            if (type == "PLANE") {
                gp_Dir normal = surface.Plane().Axis().Direction();
                item["normal"] = json::array({normal.X(), normal.Y(), normal.Z()});
                item["world_normal"] = item["normal"];
            }
            if (type == "CYLINDER") item["radius"] = surface.Cylinder().Radius();
            if (type == "SPHERE") item["radius"] = surface.Sphere().Radius();
        } else if (is_edge) {
            BRepAdaptor_Curve curve(TopoDS::Edge(entity));
            std::string type = "OTHER";
            if (curve.GetType() == GeomAbs_Line) type = "LINE";
            else if (curve.GetType() == GeomAbs_Circle) type = "CIRCLE";
            else if (curve.GetType() == GeomAbs_Ellipse) type = "ELLIPSE";
            else if (curve.GetType() == GeomAbs_BSplineCurve) type = "BSPLINE";
            item["curve_type"] = type;
            GProp_GProps linear;
            BRepGProp::LinearProperties(entity, linear);
            item["length"] = linear.Mass();
            if (type == "CIRCLE") item["radius"] = curve.Circle().Radius();
        }
        (void)is_part;
        (void)props;
        entities.push_back(item);
    }
    if (query == "distance") {
        if (measured.size() != 2) throw std::runtime_error("Distance needs two entities");
        BRepExtrema_DistShapeShape extrema(measured[0], measured[1]);
        extrema.Perform();
        if (!extrema.IsDone()) throw std::runtime_error("Distance query failed");
        const double distance = extrema.Value();
        json points = json::array();
        if (extrema.NbSolution() > 0) {
            const gp_Pnt a = extrema.PointOnShape1(1);
            const gp_Pnt b = extrema.PointOnShape2(1);
            points = json::array({
                json::array({a.X(), a.Y(), a.Z()}),
                json::array({b.X(), b.Y(), b.Z()})
            });
        }
        return json{
            {"distance", distance},
            {"points", points},
            {"entities", entities},
            {"revision", revision},
            {"pose_version", params.value("pose_version", 0)},
            {"accuracy", "exact"},
            {"units", "mm"}
        };
    }
    if (query == "interference") {
        if (measured.size() != 2) throw std::runtime_error("Interference needs two entities");
        BRepAlgoAPI_Common common(measured[0], measured[1]);
        common.Build();
        if (!common.IsDone()) throw std::runtime_error("Interference query failed");
        TopoDS_Shape overlap = common.Shape();
        GProp_GProps props;
        BRepGProp::VolumeProperties(overlap, props);
        const double volume = props.Mass();
        return json{
            {"interferes", volume > TOL_MM * TOL_MM * TOL_MM},
            {"overlap_volume", volume},
            {"entities", entities},
            {"revision", revision},
            {"pose_version", params.value("pose_version", 0)},
            {"accuracy", "exact"},
            {"units", "mm"}
        };
    }
    if (query == "section") {
        if (measured.empty()) throw std::runtime_error("Section needs at least one entity");
        const std::string plane_axis = params.value("axis", "x");
        const double offset = params.value("offset", 0.0);
        const std::string radial_axis = params.value("radial_axis", "z");
        if (!std::isfinite(offset)) throw std::runtime_error("Section offset must be finite");
        gp_Pnt plane_origin(0, 0, 0);
        gp_Dir plane_normal;
        if (plane_axis == "x") { plane_origin = gp_Pnt(offset, 0, 0); plane_normal = gp_Dir(1, 0, 0); }
        else if (plane_axis == "y") { plane_origin = gp_Pnt(0, offset, 0); plane_normal = gp_Dir(0, 1, 0); }
        else if (plane_axis == "z") { plane_origin = gp_Pnt(0, 0, offset); plane_normal = gp_Dir(0, 0, 1); }
        else throw std::runtime_error("Section plane axis must be x, y or z");
        if (radial_axis != "x" && radial_axis != "y" && radial_axis != "z") {
            throw std::runtime_error("Section radial_axis must be x, y or z");
        }
        const gp_Pln plane(plane_origin, plane_normal);
        auto axial = [&](const gp_Pnt &point) {
            if (radial_axis == "x") return point.X();
            if (radial_axis == "y") return point.Y();
            return point.Z();
        };
        auto radial = [&](const gp_Pnt &point) {
            if (radial_axis == "x") return std::hypot(point.Y(), point.Z());
            if (radial_axis == "y") return std::hypot(point.X(), point.Z());
            return std::hypot(point.X(), point.Y());
        };
        json sections = json::array();
        for (const auto &shape : measured) {
            BRepAlgoAPI_Section section(shape, plane);
            section.Build();
            if (!section.IsDone()) throw std::runtime_error("Section query failed");
            const std::vector<TopoDS_Edge> edges = edges_of(section.Shape());
            double total_length = 0.0;
            double axial_min = std::numeric_limits<double>::infinity();
            double axial_max = -std::numeric_limits<double>::infinity();
            struct Sample { double axial; double radial; };
            std::vector<Sample> samples;
            for (const auto &edge : edges) {
                GProp_GProps linear;
                BRepGProp::LinearProperties(edge, linear);
                total_length += linear.Mass();
                BRepAdaptor_Curve curve(edge);
                const double first = curve.FirstParameter();
                const double last = curve.LastParameter();
                for (int step = 0; step <= 32; ++step) {
                    const double parameter = first + (last - first) * static_cast<double>(step) / 32.0;
                    const gp_Pnt point = curve.Value(parameter);
                    const double axial_value = axial(point);
                    axial_min = std::min(axial_min, axial_value);
                    axial_max = std::max(axial_max, axial_value);
                    samples.push_back({axial_value, radial(point)});
                }
            }
            json entry = json{{ "edges", edges.size() }, { "length", total_length }, { "bounds", edges.empty() ? json(nullptr) : bounds_json(bounds_of(section.Shape())) }};
            if (!edges.empty()) {
                double radial_min = std::numeric_limits<double>::infinity();
                double radial_max = -std::numeric_limits<double>::infinity();
                const double axial_span = axial_max - axial_min;
                const double end_tolerance = std::min(1e-5, std::max(0.0, axial_span * 1e-6));
                for (const auto &sample : samples) {
                    if (axial_span > 1e-6 && (std::abs(sample.axial - axial_min) <= end_tolerance || std::abs(sample.axial - axial_max) <= end_tolerance)) continue;
                    radial_min = std::min(radial_min, sample.radial);
                    radial_max = std::max(radial_max, sample.radial);
                }
                if (std::isfinite(radial_min) && std::isfinite(radial_max)) {
                    entry["radial"] = json{{ "min", radial_min }, { "max", radial_max }};
                }
            }
            sections.push_back(entry);
        }
        return json{
            {"query", "section"},
            {"axis", plane_axis},
            {"offset", offset},
            {"radial_axis", radial_axis},
            {"sections", sections},
            {"entities", entities},
            {"revision", revision},
            {"pose_version", params.value("pose_version", 0)},
            {"accuracy", "exact"},
            {"units", "mm"}
        };
    }
    return json{
        {"entities", entities},
        {"revision", revision},
        {"pose_version", params.value("pose_version", 0)},
        {"accuracy", "exact"},
        {"units", "mm"},
        {"history_names", json{{"status", "unavailable"}, {"reason", "native_roles_only"}}}
    };
}

static json thumbnail(const json &params) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    const std::string only = params.value("instance_id", "");
    json parts = json::object();
    for (const auto &[name, shape] : g_model->occurrences) {
        if (!only.empty() && name != only) continue;
        const std::string path = g_cache + "/" + unique_handle(".stl");
        BRepMesh_IncrementalMesh mesher(shape, 0.5, false, 0.5, false);
        StlAPI_Writer writer;
        writer.ASCIIMode() = false;
        if (!writer.Write(shape, path.c_str())) continue;
        const std::string bytes = read_file(path);
        static const char *alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        std::string encoded;
        size_t index = 0;
        while (index + 2 < bytes.size()) {
            uint32_t chunk = (uint8_t)bytes[index] << 16 | (uint8_t)bytes[index + 1] << 8 | (uint8_t)bytes[index + 2];
            encoded.push_back(alphabet[(chunk >> 18) & 63]);
            encoded.push_back(alphabet[(chunk >> 12) & 63]);
            encoded.push_back(alphabet[(chunk >> 6) & 63]);
            encoded.push_back(alphabet[chunk & 63]);
            index += 3;
        }
        if (index < bytes.size()) {
            uint32_t chunk = (uint8_t)bytes[index] << 16;
            if (index + 1 < bytes.size()) chunk |= (uint8_t)bytes[index + 1] << 8;
            encoded.push_back(alphabet[(chunk >> 18) & 63]);
            encoded.push_back(alphabet[(chunk >> 12) & 63]);
            encoded.push_back(index + 1 < bytes.size() ? alphabet[(chunk >> 6) & 63] : '=');
            encoded.push_back('=');
        }
        parts[name] = encoded;
    }
    return json{{"parts", parts}};
}

static json published_part(const std::string &name) {
    for (const auto &part : g_model->result.value("parts", json::array())) {
        if (part.value("instance_id", "") == name || part.value("name", "") == name) return part;
    }
    return json(nullptr);
}

static json resolve_features(const json &params) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    const json refs = params.value("references", json::array());
    if (!refs.is_array() || refs.size() > 64) {
        throw std::runtime_error("references must be an array of at most 64 items");
    }
    json resolved = json::array();
    for (const auto &ref : refs) {
        if (!ref.is_object()) throw std::runtime_error("Each feature reference must be an object");
        const std::string part_name = ref.value("part", "");
        json part = published_part(part_name);
        if (part.is_null() || part.empty()) {
            resolved.push_back(json{{"status", "missing_part"}, {"reference", ref}});
            continue;
        }
        const std::string kind = ref.value("kind", "role");
        if (kind == "geometric") {
            resolved.push_back(json{
                {"status", "unavailable"},
                {"reason", "native_roles_only"},
                {"reference", ref}
            });
            continue;
        }
        if (kind != "role" && kind != "history") {
            throw std::runtime_error("Feature reference kind must be role, history or geometric");
        }
        const std::string feature = ref.value("feature", ref.value("name", ""));
        const std::string role = ref.value("role", "");
        const std::string key = role.empty() ? feature : feature + "/" + role;
        json ids = part["features"].contains(key) ? part["features"][key] : json::array();
        if (!ids.is_array() || ids.empty()) {
            resolved.push_back(json{{"status", "missing"}, {"key", key}, {"count", 0}, {"reference", ref}});
            continue;
        }
        const std::string expected = ref.value("expected", "one");
        if (expected == "one" && ids.size() != 1) {
            resolved.push_back(json{
                {"status", "ambiguous"},
                {"key", key},
                {"count", ids.size()},
                {"entities", ids},
                {"reference", ref}
            });
            continue;
        }
        resolved.push_back(json{
            {"status", "resolved"},
            {"key", key},
            {"count", ids.size()},
            {"entities", ids},
            {"positional", false},
            {"reference", ref}
        });
    }
    return json{{"references", resolved}, {"revision", g_model->revision}, {"producer", PRODUCER}};
}

static std::vector<std::string> plan_part_names(const json &value) {
    std::vector<std::string> names;
    if (value.is_string()) {
        names.push_back(value.get<std::string>());
        return names;
    }
    if (!value.is_array()) return names;
    for (const auto &item : value) {
        if (item.is_string()) names.push_back(item.get<std::string>());
    }
    std::sort(names.begin(), names.end());
    names.erase(std::unique(names.begin(), names.end()), names.end());
    return names;
}

static TopoDS_Shape plan_world_shape(const std::string &name) {
    auto occurrence = g_model->occurrences.find(name);
    if (occurrence == g_model->occurrences.end()) {
        throw std::runtime_error("Unknown part `" + name + "` for plan evaluation");
    }
    TopoDS_Shape shape = occurrence->second;
    if (g_model->plan.contains("occurrences")) {
        for (const auto &item : g_model->plan["occurrences"]) {
            if (item.value("name", "") == name || item.value("id", "") == name) {
                return world_shape_for_occurrence(shape, item, g_model->plan["occurrences"]);
            }
        }
    }
    return shape;
}

struct PlanEntity {
    std::string label;
    std::string part;
    std::string kind;
    TopoDS_Shape shape;
};

static std::vector<std::string> feature_entity_ids(const json &part, const json &feature) {
    const std::string kind = feature.value("kind", "explicit");
    if (kind == "geometric") {
        throw std::runtime_error("Geometric references are not resolvable on native roles");
    }
    const std::string name = feature.value("name", "");
    if (name.empty()) throw std::runtime_error("Feature reference has no name");
    std::vector<std::string> ids;
    if (part.contains("features") && part["features"].is_object()) {
        for (const auto &[key, value] : part["features"].items()) {
            if (key == name || key.rfind(name + "/", 0) == 0) {
                if (value.is_array()) {
                    for (const auto &id : value) {
                        if (id.is_string()) ids.push_back(id.get<std::string>());
                    }
                }
            }
        }
    }
    std::sort(ids.begin(), ids.end());
    ids.erase(std::unique(ids.begin(), ids.end()), ids.end());
    return ids;
}

static PlanEntity plan_entity(const json &ref) {
    if (ref.is_string()) {
        const std::string name = ref.get<std::string>();
        return PlanEntity{name, name, "part", plan_world_shape(name)};
    }
    if (!ref.is_object()) throw std::runtime_error("Plan entities must be part names or feature objects");
    const std::string part_name = ref.value("part", "");
    if (part_name.empty()) throw std::runtime_error("Feature reference needs a part");
    const TopoDS_Shape world = plan_world_shape(part_name);
    if (!ref.contains("feature") || ref["feature"].is_null()) {
        return PlanEntity{part_name, part_name, "part", world};
    }
    json part = published_part(part_name);
    if (part.is_null() || part.empty()) throw std::runtime_error("Unknown part `" + part_name + "`");
    const auto ids = feature_entity_ids(part, ref["feature"]);
    if (ids.empty()) {
        const std::string name = ref["feature"].value("name", "");
        throw std::runtime_error("Feature `" + name + "` of part `" + part_name + "` has no published entities");
    }
    if (ids.size() > 64) throw std::runtime_error("Feature reference resolves to too many entities");
    TopTools_IndexedMapOfShape faces;
    TopTools_IndexedMapOfShape edges;
    TopExp::MapShapes(world, TopAbs_FACE, faces);
    TopExp::MapShapes(world, TopAbs_EDGE, edges);
    std::vector<PlanEntity> out;
    for (const auto &id : ids) {
        if (id.rfind("face:", 0) == 0) {
            const int index = std::stoi(id.substr(5)) + 1;
            if (index <= 0 || index > faces.Extent()) throw std::runtime_error("Face reference is out of range");
            out.push_back(PlanEntity{part_name + "/" + id, part_name, "face", faces.FindKey(index)});
        } else if (id.rfind("edge:", 0) == 0) {
            const int index = std::stoi(id.substr(5)) + 1;
            if (index <= 0 || index > edges.Extent()) throw std::runtime_error("Edge reference is out of range");
            out.push_back(PlanEntity{part_name + "/" + id, part_name, "edge", edges.FindKey(index)});
        }
    }
    if (out.empty()) throw std::runtime_error("Feature reference resolves to no faces or edges");
    // A single feature ref keeps one label; callers see all members as items.
    return out[0];
}

static std::vector<PlanEntity> plan_entities(const json &value, const char *what) {
    std::vector<PlanEntity> out;
    if (value.is_string()) {
        out.push_back(plan_entity(value));
        return out;
    }
    if (!value.is_array()) throw std::runtime_error(std::string(what) + " must be a part list or feature list");
    for (const auto &item : value) {
        if (item.is_object() && item.contains("feature")) {
            // Expand feature members into separate entities.
            const std::string part_name = item.value("part", "");
            if (part_name.empty()) throw std::runtime_error("Feature reference needs a part");
            json part = published_part(part_name);
            if (part.is_null() || part.empty()) throw std::runtime_error("Unknown part `" + part_name + "`");
            const auto ids = feature_entity_ids(part, item["feature"]);
            const TopoDS_Shape world = plan_world_shape(part_name);
            TopTools_IndexedMapOfShape faces;
            TopTools_IndexedMapOfShape edges;
            TopExp::MapShapes(world, TopAbs_FACE, faces);
            TopExp::MapShapes(world, TopAbs_EDGE, edges);
            for (const auto &id : ids) {
                if (id.rfind("face:", 0) == 0) {
                    const int index = std::stoi(id.substr(5)) + 1;
                    if (index <= 0 || index > faces.Extent()) throw std::runtime_error("Face reference is out of range");
                    out.push_back(PlanEntity{part_name + "/" + id, part_name, "face", faces.FindKey(index)});
                } else if (id.rfind("edge:", 0) == 0) {
                    const int index = std::stoi(id.substr(5)) + 1;
                    if (index <= 0 || index > edges.Extent()) throw std::runtime_error("Edge reference is out of range");
                    out.push_back(PlanEntity{part_name + "/" + id, part_name, "edge", edges.FindKey(index)});
                }
            }
            continue;
        }
        out.push_back(plan_entity(item));
    }
    std::sort(out.begin(), out.end(), [](const PlanEntity &a, const PlanEntity &b) {
        return a.label < b.label;
    });
    out.erase(std::unique(out.begin(), out.end(), [](const PlanEntity &a, const PlanEntity &b) {
        return a.label == b.label;
    }), out.end());
    return out;
}

static std::vector<double> entity_radii(const PlanEntity &entity) {
    std::vector<double> radii;
    auto add = [&](const TopoDS_Shape &shape) {
        if (shape.ShapeType() == TopAbs_FACE) {
            BRepAdaptor_Surface surface(TopoDS::Face(shape));
            if (surface.GetType() == GeomAbs_Cylinder) radii.push_back(surface.Cylinder().Radius());
            else if (surface.GetType() == GeomAbs_Sphere) radii.push_back(surface.Sphere().Radius());
        } else if (shape.ShapeType() == TopAbs_EDGE) {
            BRepAdaptor_Curve curve(TopoDS::Edge(shape));
            if (curve.GetType() == GeomAbs_Circle) radii.push_back(curve.Circle().Radius());
        }
    };
    if (entity.kind == "part") {
        for (const auto &face : faces_of(entity.shape)) add(face);
        for (const auto &edge : edges_of(entity.shape)) add(edge);
    } else {
        add(entity.shape);
    }
    return radii;
}

static double entity_measure(const std::string &primitive, const PlanEntity &entity) {
    if (primitive == "diameter" || primitive == "radius") {
        auto radii = entity_radii(entity);
        if (radii.empty()) throw std::runtime_error(entity.label + ": no cylinder, circle or sphere to measure");
        const double first = radii.front();
        for (double radius : radii) {
            if (std::abs(radius - first) > 1e-9 * std::max(1.0, std::abs(first))) {
                throw std::runtime_error(entity.label + ": members give different radii");
            }
        }
        return primitive == "diameter" ? 2.0 * first : first;
    }
    if (primitive == "length") {
        if (entity.kind == "edge") {
            GProp_GProps props;
            BRepGProp::LinearProperties(entity.shape, props);
            return props.Mass();
        }
        Bounds bounds = bounds_of(entity.shape);
        return std::max({bounds.xmax - bounds.xmin, bounds.ymax - bounds.ymin, bounds.zmax - bounds.zmin});
    }
    if (primitive == "area") {
        if (entity.kind == "edge") throw std::runtime_error(entity.label + ": an edge has no area");
        GProp_GProps props;
        BRepGProp::SurfaceProperties(entity.shape, props);
        return props.Mass();
    }
    if (primitive == "volume") {
        if (entity.kind != "part") throw std::runtime_error(entity.label + ": volume needs solid parts");
        GProp_GProps props;
        BRepGProp::VolumeProperties(entity.shape, props);
        return props.Mass();
    }
    throw std::runtime_error("Unknown entity measure `" + primitive + "`");
}

static std::vector<std::pair<gp_Pnt, gp_Dir>> entity_axes(const PlanEntity &entity) {
    std::vector<std::pair<gp_Pnt, gp_Dir>> strict;
    std::vector<std::pair<gp_Pnt, gp_Dir>> loose;
    auto add = [&](const TopoDS_Shape &shape) {
        if (shape.ShapeType() == TopAbs_FACE) {
            BRepAdaptor_Surface surface(TopoDS::Face(shape));
            if (surface.GetType() == GeomAbs_Cylinder) {
                gp_Ax1 axis = surface.Cylinder().Axis();
                strict.push_back({axis.Location(), axis.Direction()});
            } else if (surface.GetType() == GeomAbs_Plane) {
                gp_Ax1 axis = surface.Plane().Axis();
                gp_Dir direction = axis.Direction();
                if (shape.Orientation() == TopAbs_REVERSED) direction.Reverse();
                Bounds bounds = bounds_of(shape);
                strict.push_back({gp_Pnt((bounds.xmin + bounds.xmax) / 2.0,
                                         (bounds.ymin + bounds.ymax) / 2.0,
                                         (bounds.zmin + bounds.zmax) / 2.0), direction});
            }
        } else if (shape.ShapeType() == TopAbs_EDGE) {
            BRepAdaptor_Curve curve(TopoDS::Edge(shape));
            if (curve.GetType() == GeomAbs_Circle) {
                gp_Ax1 axis = curve.Circle().Axis();
                strict.push_back({axis.Location(), axis.Direction()});
            } else if (curve.GetType() == GeomAbs_Line) {
                gp_Pnt point = curve.Value(curve.FirstParameter());
                loose.push_back({point, curve.Line().Direction()});
            }
        }
    };
    if (entity.kind == "part") {
        for (const auto &face : faces_of(entity.shape)) add(face);
        for (const auto &edge : edges_of(entity.shape)) add(edge);
    } else {
        add(entity.shape);
    }
    return strict.empty() ? loose : strict;
}

static std::pair<gp_Pnt, gp_Dir> entity_axis_single(const PlanEntity &entity) {
    auto axes = entity_axes(entity);
    if (axes.empty()) {
        throw std::runtime_error(entity.label + ": no measurable axis (need a cylinder face, circle or line edge, or plane face)");
    }
    const gp_Dir d0 = axes[0].second;
    for (size_t index = 1; index < axes.size(); ++index) {
        if (std::abs(d0.Dot(axes[index].second)) < 1.0 - 1e-9) {
            throw std::runtime_error(entity.label + ": members give different axes");
        }
        gp_Vec offset = gp_Vec(axes[0].first, axes[index].first).Crossed(d0);
        const double scale = std::max({1.0, axes[0].first.Distance(gp_Pnt(0, 0, 0)), axes[index].first.Distance(gp_Pnt(0, 0, 0))});
        if (offset.Magnitude() > 1e-6 * scale) {
            throw std::runtime_error(entity.label + ": members give offset axes");
        }
    }
    return axes[0];
}

static double axis_distance(const std::pair<gp_Pnt, gp_Dir> &a, const std::pair<gp_Pnt, gp_Dir> &b) {
    gp_Vec w(a.first, b.first);
    gp_Vec normal = gp_Vec(a.second).Crossed(gp_Vec(b.second));
    if (normal.Magnitude() > 1e-12) return std::abs(w.Dot(normal)) / normal.Magnitude();
    return w.Crossed(gp_Vec(a.second)).Magnitude();
}

static std::array<double, 4> profile_measure(const TopoDS_Shape &shape, const gp_Dir &direction) {
    gp_Trsf transform;
    const gp_Vec from(0, 0, 1);
    const gp_Vec to(direction);
    const double dot = std::max(-1.0, std::min(1.0, from.Dot(to)));
    const gp_Vec cross = from.Crossed(to);
    if (dot < -1.0 + 1e-12) {
        transform.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(1, 0, 0)), M_PI);
    } else if (cross.Magnitude() > 1e-12) {
        transform.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(cross)), -std::acos(dot));
    }
    BRepBuilderAPI_Transform rotated(shape, transform, true);
    const Bounds bounds = bounds_of(rotated.Shape());
    return {
        (bounds.xmin + bounds.xmax) / 2.0,
        (bounds.ymin + bounds.ymax) / 2.0,
        bounds.xmax - bounds.xmin,
        bounds.ymax - bounds.ymin,
    };
}

static gp_Dir plan_direction(const json &value) {
    if (value.is_string()) {
        const std::string axis = value.get<std::string>();
        if (axis == "x") return gp_Dir(1, 0, 0);
        if (axis == "y") return gp_Dir(0, 1, 0);
        if (axis == "z") return gp_Dir(0, 0, 1);
        if (axis == "-x") return gp_Dir(-1, 0, 0);
        if (axis == "-y") return gp_Dir(0, -1, 0);
        if (axis == "-z") return gp_Dir(0, 0, -1);
        throw std::runtime_error("Unknown axis `" + axis + "`");
    }
    if (value.is_array() && value.size() == 3) {
        gp_Vec vector(value[0].get<double>(), value[1].get<double>(), value[2].get<double>());
        if (vector.Magnitude() <= 1e-12) throw std::runtime_error("Axis vector is degenerate");
        return gp_Dir(vector);
    }
    if (value.is_object()) {
        PlanEntity entity;
        if (value.contains("on")) {
            json ref = json{{"part", value["on"]}, {"feature", value["feature"]}};
            entity = plan_entity(ref);
        } else if (value.contains("part")) {
            entity = plan_entity(value);
        } else {
            throw std::runtime_error("Axis object needs a part");
        }
        return entity_axis_single(entity).second;
    }
    throw std::runtime_error("Axis must be x/y/z, a vector or a part feature");
}

static double shape_volume(const TopoDS_Shape &shape) {
    GProp_GProps props;
    BRepGProp::VolumeProperties(shape, props);
    return props.Mass();
}

static double project_extent(const Bounds &bounds, const gp_Dir &direction) {
    std::array<double, 3> low = {bounds.xmin, bounds.ymin, bounds.zmin};
    std::array<double, 3> high = {bounds.xmax, bounds.ymax, bounds.zmax};
    double min_value = std::numeric_limits<double>::infinity();
    double max_value = -std::numeric_limits<double>::infinity();
    for (int mask = 0; mask < 8; ++mask) {
        const double x = mask & 1 ? high[0] : low[0];
        const double y = mask & 2 ? high[1] : low[1];
        const double z = mask & 4 ? high[2] : low[2];
        const double value = x * direction.X() + y * direction.Y() + z * direction.Z();
        min_value = std::min(min_value, value);
        max_value = std::max(max_value, value);
    }
    return max_value - min_value;
}

static TopoDS_Shape common_shape(const TopoDS_Shape &a, const TopoDS_Shape &b) {
    BRepAlgoAPI_Common common(a, b);
    common.Build();
    if (!common.IsDone()) throw std::runtime_error("Common boolean failed");
    return common.Shape();
}

static double contact_area(const TopoDS_Shape &a, const TopoDS_Shape &b) {
    const TopoDS_Shape common_all = common_shape(a, b);
    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(common_all, TopAbs_SOLID, solids);
    for (int index = 1; index <= solids.Extent(); ++index) {
        if (shape_volume(solids.FindKey(index)) > 0.0) return 0.0;
    }
    double total = 0.0;
    for (const auto &face_a : faces_of(a)) {
        const Bounds bounds_a = bounds_of(face_a);
        for (const auto &face_b : faces_of(b)) {
            const Bounds bounds_b = bounds_of(face_b);
            if (bounds_a.xmin > bounds_b.xmax || bounds_b.xmin > bounds_a.xmax
                || bounds_a.ymin > bounds_b.ymax || bounds_b.ymin > bounds_a.ymax
                || bounds_a.zmin > bounds_b.zmax || bounds_b.zmin > bounds_a.zmax) continue;
            const TopoDS_Shape shared = common_shape(face_a, face_b);
            GProp_GProps props;
            BRepGProp::SurfaceProperties(shared, props);
            if (std::isfinite(props.Mass())) total += props.Mass();
        }
    }
    return total;
}

static double plan_distance(const TopoDS_Shape &a, const TopoDS_Shape &b) {
    BRepExtrema_DistShapeShape extrema(a, b);
    extrema.SetMultiThread(Standard_False);
    extrema.Perform();
    if (!extrema.IsDone()) throw std::runtime_error("Distance failed");
    return extrema.Value();
}

static double bbox_corner_distance(const TopoDS_Shape &a, const TopoDS_Shape &b) {
    const Bounds left = bounds_of(a);
    const Bounds right = bounds_of(b);
    double best = 0.0;
    for (int i = 0; i < 8; ++i) {
        const gp_Pnt p(i & 1 ? left.xmax : left.xmin, i & 2 ? left.ymax : left.ymin, i & 4 ? left.zmax : left.zmin);
        for (int j = 0; j < 8; ++j) {
            const gp_Pnt q(j & 1 ? right.xmax : right.xmin, j & 2 ? right.ymax : right.ymin, j & 4 ? right.zmax : right.zmin);
            best = std::max(best, p.Distance(q));
        }
    }
    return best;
}

static double shadow_clearance(const TopoDS_Shape &a, const TopoDS_Shape &b, const gp_Dir &direction) {
    const Bounds left = bounds_of(a);
    const Bounds right = bounds_of(b);
    auto interval = [&](const Bounds &bounds) {
        std::pair<double, double> out{std::numeric_limits<double>::infinity(), -std::numeric_limits<double>::infinity()};
        const std::array<double, 3> low = {bounds.xmin, bounds.ymin, bounds.zmin};
        const std::array<double, 3> high = {bounds.xmax, bounds.ymax, bounds.zmax};
        for (int mask = 0; mask < 8; ++mask) {
            const double x = mask & 1 ? high[0] : low[0];
            const double y = mask & 2 ? high[1] : low[1];
            const double z = mask & 4 ? high[2] : low[2];
            const double value = x * direction.X() + y * direction.Y() + z * direction.Z();
            out.first = std::min(out.first, value);
            out.second = std::max(out.second, value);
        }
        return out;
    };
    const auto a_interval = interval(left);
    const auto b_interval = interval(right);
    if (b_interval.second < a_interval.first) return std::numeric_limits<double>::infinity();
    if (b_interval.first <= a_interval.second) return 0.0;
    return b_interval.first - a_interval.second;
}

static std::array<double, 3> vec_sub3(const std::array<double, 3> &a, const std::array<double, 3> &b) {
    return {a[0] - b[0], a[1] - b[1], a[2] - b[2]};
}
static double dot3(const std::array<double, 3> &a, const std::array<double, 3> &b) {
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}
static std::array<double, 3> unit3(std::array<double, 3> v) {
    const double length = std::sqrt(dot3(v, v));
    if (length <= 1e-12) throw std::runtime_error("A mounting frame direction is degenerate");
    return {v[0] / length, v[1] / length, v[2] / length};
}

static std::vector<gp_Pnt> sample_shape_points(const TopoDS_Shape &shape) {
    TopoDS_Shape meshed = BRepBuilderAPI_Copy(shape).Shape();
    const Bounds bounds = bounds_of(meshed);
    const double diagonal = std::sqrt(
        (bounds.xmax - bounds.xmin) * (bounds.xmax - bounds.xmin)
        + (bounds.ymax - bounds.ymin) * (bounds.ymax - bounds.ymin)
        + (bounds.zmax - bounds.zmin) * (bounds.zmax - bounds.zmin));
    const double deflection = std::max(0.01, diagonal * 2.0e-4);
    BRepMesh_IncrementalMesh mesher(meshed, deflection, false, 0.2, false);
    if (!mesher.IsDone()) throw std::runtime_error("Could not sample fastener geometry");
    std::vector<gp_Pnt> points;
    for (const auto &face : faces_of(meshed)) {
        TopLoc_Location location;
        Handle(Poly_Triangulation) triangulation = BRep_Tool::Triangulation(face, location);
        if (triangulation.IsNull()) continue;
        const gp_Trsf transform = location.Transformation();
        const int nodes = triangulation->NbNodes();
        for (int index = 1; index <= nodes; ++index) {
            points.push_back(triangulation->Node(index).Transformed(transform));
        }
    }
    return points;
}

static std::pair<gp_Pnt, gp_Dir> fastener_axis(const TopoDS_Shape &shape, const std::string &label) {
    std::vector<std::pair<gp_Pnt, gp_Dir>> axes;
    for (const auto &face : faces_of(shape)) {
        BRepAdaptor_Surface surface(face);
        if (surface.GetType() == GeomAbs_Cylinder) {
            gp_Ax1 axis = surface.Cylinder().Axis();
            axes.push_back({axis.Location(), axis.Direction()});
        }
    }
    for (const auto &edge : edges_of(shape)) {
        BRepAdaptor_Curve curve(edge);
        if (curve.GetType() == GeomAbs_Circle) {
            gp_Ax1 axis = curve.Circle().Axis();
            axes.push_back({axis.Location(), axis.Direction()});
        }
    }
    if (axes.empty()) {
        throw std::runtime_error(label + ": fastener has no cylindrical face or circular edge");
    }
    const gp_Dir direction = axes[0].second;
    for (const auto &axis : axes) {
        if (std::abs(direction.Dot(axis.second)) < 1.0 - 1e-9) {
            throw std::runtime_error(label + ": fastener members give different axes");
        }
        gp_Vec offset = gp_Vec(axes[0].first, axis.first).Crossed(direction);
        const double scale = std::max({1.0, axes[0].first.Distance(gp_Pnt(0, 0, 0)), axis.first.Distance(gp_Pnt(0, 0, 0))});
        if (offset.Magnitude() > 1e-6 * scale) {
            throw std::runtime_error(label + ": fastener members give offset axes");
        }
    }
    return axes[0];
}

static double thread_protrusion_for(const std::string &name, const json &occurrence) {
    const TopoDS_Shape shape = plan_world_shape(name);
    const auto axis = fastener_axis(shape, name);
    const auto samples = sample_shape_points(shape);
    if (samples.empty()) throw std::runtime_error(name + ": fastener has no measurable extent");
    std::vector<double> ts;
    std::vector<double> radii;
    for (const auto &point : samples) {
        gp_Vec relative(axis.first, point);
        const double t = relative.Dot(gp_Vec(axis.second));
        ts.push_back(t);
        radii.push_back((relative - gp_Vec(axis.second) * t).Magnitude());
    }
    const double low = *std::min_element(ts.begin(), ts.end());
    const double high = *std::max_element(ts.begin(), ts.end());
    const double span = high - low;
    if (span <= 1e-9) throw std::runtime_error(name + ": fastener has no axial extent");
    const double step = std::max(0.01, span * 2.0e-4);
    const double band = std::max(0.25 * span, step);
    double low_sum = 0.0, high_sum = 0.0;
    int low_count = 0, high_count = 0;
    for (size_t index = 0; index < ts.size(); ++index) {
        if (ts[index] <= low + band) { low_sum += radii[index]; low_count++; }
        if (ts[index] >= high - band) { high_sum += radii[index]; high_count++; }
    }
    const double low_mean = low_count ? low_sum / low_count : 0.0;
    const double high_mean = high_count ? high_sum / high_count : 0.0;
    const double scale = std::max({low_mean, high_mean, 1e-9});
    int head_at_low = -1;
    if (std::abs(low_mean - high_mean) > 0.05 * scale) head_at_low = low_mean > high_mean ? 1 : 0;
    double mates_low = std::numeric_limits<double>::infinity();
    double mates_high = -std::numeric_limits<double>::infinity();
    const auto &mates = occurrence.contains("fastener") && occurrence["fastener"].is_object()
        ? occurrence["fastener"].value("mates", json::array()) : json::array();
    if (!mates.is_array() || mates.empty()) {
        throw std::runtime_error(name + ": thread_protrusion needs fastener metadata with mates");
    }
    for (const auto &mate : mates) {
        if (!mate.is_string()) continue;
        // Document references are stable IDs, while the shape registry uses names.
        const auto &instances = g_model->plan.at("occurrences");
        const auto target = std::find_if(instances.begin(), instances.end(),
            [&](const json &item) { return item.at("id") == mate; });
        if (target == instances.end()) {
            throw std::runtime_error(name + ": thread_protrusion requires an occurrence ID, got " +
                                     mate.get<std::string>());
        }
        const TopoDS_Shape mate_shape = plan_world_shape(target->at("name").get<std::string>());
        const Bounds bounds = bounds_of(mate_shape);
        for (double x : {bounds.xmin, bounds.xmax}) {
            for (double y : {bounds.ymin, bounds.ymax}) {
                for (double z : {bounds.zmin, bounds.zmax}) {
                    const gp_Vec relative(axis.first, gp_Pnt(x, y, z));
                    const double t = relative.Dot(gp_Vec(axis.second));
                    mates_low = std::min(mates_low, t);
                    mates_high = std::max(mates_high, t);
                }
            }
        }
    }
    if (!std::isfinite(mates_low) || !std::isfinite(mates_high)) {
        throw std::runtime_error(name + ": fastener mates could not be measured");
    }
    const double over_low = mates_low - low;
    const double over_high = high - mates_high;
    double protrusion = 0.0;
    if (head_at_low < 0) protrusion = std::max(over_low, over_high);
    else if (head_at_low == 1) protrusion = over_high;
    else protrusion = over_low;
    return std::max(0.0, protrusion);
}

static const json *plan_occurrence_for(const std::string &name) {
    if (!g_model->plan.contains("occurrences")) return nullptr;
    for (const auto &item : g_model->plan["occurrences"]) {
        if (item.value("name", "") == name || item.value("id", "") == name) return &item;
    }
    return nullptr;
}

/// Planar mounting faces and circular/slot/polygon inner openings, read from
/// exact BRep topology. Coordinates are per-face (u, v, n) with u x v = n and
/// origin on the plane, so the Rust seat solver can mirror and overlay them.
static json mount_features_for(const std::vector<std::string> &names) {
    json faces = json::array();
    json boxes = json::array();
    int face_limit = 0;
    for (const auto &name : names) {
        const TopoDS_Shape shape = plan_world_shape(name);
        const Bounds part_bounds = bounds_of(shape);
        boxes.push_back(json{
            {"min", json::array({part_bounds.xmin, part_bounds.ymin, part_bounds.zmin})},
            {"max", json::array({part_bounds.xmax, part_bounds.ymax, part_bounds.zmax})}
        });
        for (const auto &face : faces_of(shape)) {
            if (face_limit >= 12) break;
            BRepAdaptor_Surface surface(face);
            if (surface.GetType() != GeomAbs_Plane) continue;
            gp_Dir normal = surface.Plane().Axis().Direction();
            if (face.Orientation() == TopAbs_REVERSED) normal.Reverse();
            const std::array<double, 3> n = {normal.X(), normal.Y(), normal.Z()};
            std::array<double, 3> axis = {0, 0, 0};
            int pick = 0;
            for (int index = 0; index < 3; ++index) {
                if (index == 0 || std::abs(n[index]) < std::abs(n[pick])) pick = index;
            }
            axis[pick] = 1.0;
            const double projection = dot3(axis, n);
            const std::array<double, 3> u = unit3({
                axis[0] - n[0] * projection,
                axis[1] - n[1] * projection,
                axis[2] - n[2] * projection,
            });
            const std::array<double, 3> v = {
                n[1] * u[2] - n[2] * u[1],
                n[2] * u[0] - n[0] * u[2],
                n[0] * u[1] - n[1] * u[0],
            };
            GProp_GProps face_props;
            BRepGProp::SurfaceProperties(face, face_props);
            const gp_Pnt center = face_props.CentreOfMass();
            const std::array<double, 3> origin = {center.X(), center.Y(), center.Z()};
            const auto project = [&](const gp_Pnt &point) {
                const std::array<double, 3> delta = {
                    point.X() - origin[0],
                    point.Y() - origin[1],
                    point.Z() - origin[2],
                };
                return json::array({dot3(delta, u), dot3(delta, v)});
            };
            json openings = json::array();
            const TopoDS_Wire outer = BRepTools::OuterWire(face);
            for (TopExp_Explorer wires(face, TopAbs_WIRE); wires.More(); wires.Next()) {
                const TopoDS_Wire wire = TopoDS::Wire(wires.Current());
                if (wire.IsSame(outer)) continue;
                struct LoopEdge {
                    GeomAbs_CurveType type;
                    gp_Pnt start;
                    gp_Pnt end;
                    double radius;
                    gp_Pnt circle_center;
                    bool has_line_midpoint = false;
                    gp_Pnt midpoint;
                };
                std::vector<LoopEdge> edges;
                for (TopExp_Explorer walk(wire, TopAbs_EDGE); walk.More(); walk.Next()) {
                    const TopoDS_Edge edge = TopoDS::Edge(walk.Current());
                    BRepAdaptor_Curve curve(edge);
                    LoopEdge item{};
                    item.type = curve.GetType();
                    item.start = curve.Value(curve.FirstParameter());
                    item.end = curve.Value(curve.LastParameter());
                    item.radius = 0.0;
                    if (item.type == GeomAbs_Circle) {
                        const gp_Circ circle = curve.Circle();
                        item.radius = circle.Radius();
                        item.circle_center = circle.Axis().Location();
                    } else if (item.type == GeomAbs_Line) {
                        item.has_line_midpoint = true;
                        const gp_Pnt a = curve.Value(curve.FirstParameter());
                        const gp_Pnt b = curve.Value(curve.LastParameter());
                        item.midpoint = gp_Pnt((a.X() + b.X()) / 2.0, (a.Y() + b.Y()) / 2.0, (a.Z() + b.Z()) / 2.0);
                    }
                    edges.push_back(item);
                }
                if (edges.size() == 1 && edges[0].type == GeomAbs_Circle) {
                    openings.push_back(json{
                        {"kind", "circle"},
                        {"c", project(edges[0].circle_center)},
                        {"r", edges[0].radius}
                    });
                } else {
                    std::vector<gp_Pnt> mids;
                    double radius = 0.0;
                    for (const auto &item : edges) {
                        if (item.has_line_midpoint) mids.push_back(item.midpoint);
                        if (item.type == GeomAbs_Circle && radius == 0.0) radius = item.radius;
                    }
                    if (mids.size() == 2 && radius > 0.0) {
                        openings.push_back(json{
                            {"kind", "slot"},
                            {"p", project(mids[0])},
                            {"q", project(mids[1])},
                            {"r", radius}
                        });
                    } else if (edges.size() >= 3) {
                        json pts = json::array();
                        for (const auto &item : edges) {
                            const json point = project(item.start);
                            if (pts.empty() || pts.back() != point) pts.push_back(point);
                        }
                        if (pts.size() >= 3) openings.push_back(json{{"kind", "polygon"}, {"pts", pts}});
                    }
                }
            }
            faces.push_back(json{
                {"normal", json::array({n[0], n[1], n[2]})},
                {"u", json::array({u[0], u[1], u[2]})},
                {"origin", json::array({origin[0], origin[1], origin[2]})},
                {"label", name},
                {"openings", openings}
            });
            ++face_limit;
        }
    }
    return json{{"faces", faces}, {"boxes", boxes}};
}

static json evaluate_plan_chunk(const json &params, const std::string &revision) {
    if (!g_model) throw std::runtime_error("No built revision in this worker");
    if (!revision.empty() && revision != g_model->revision) {
        throw std::runtime_error("Plan chunk revision does not match the built model");
    }
    const auto t0 = Clock::now();
    json states_out = json::array();
    json timing_measurements = json::array();
    double chunk_limit = 120.0;
    if (params.contains("limits") && params["limits"].is_object()) {
        chunk_limit = params["limits"].value("chunk_time_limit_s", chunk_limit);
    }
    for (const auto &state : params.value("states", json::array())) {
        const std::string state_id = state.value("id", "");
        if ((state.contains("params") && !state["params"].is_null() && !state["params"].empty())
            || (state.contains("moves") && state["moves"].is_array() && !state["moves"].empty())) {
            states_out.push_back(json{
                {"id", state_id},
                {"status", "error"},
                {"error", {
                    {"code", "UNSUPPORTED_OPERATION"},
                    {"message", "Native plan evaluation supports rest-state measurements only"}
                }},
                {"measurements", json::array()}
            });
            continue;
        }
        json measurements_out = json::array();
        for (const auto &spec : state.value("measurements", json::array())) {
            const std::string mid = spec.value("id", "");
            const std::string primitive = spec.value("primitive", "");
            const auto t_meas = Clock::now();
            auto fail = [&](const std::string &reason) {
                measurements_out.push_back(json{
                    {"id", mid},
                    {"primitive", primitive},
                    {"status", "error"},
                    {"value", nullptr},
                    {"witness", nullptr},
                    {"reason", reason},
                    {"items", json::array()},
                    {"pairs_total", 0},
                    {"pairs_pruned", 0}
                });
            };
            try {
                const double elapsed = std::chrono::duration<double>(Clock::now() - t0).count();
                if (elapsed > chunk_limit) {
                    fail("chunk_time_limit");
                    continue;
                }
                json items = json::array();
                int pairs = 0;
                double value = 0.0;
                json witness = nullptr;
                double min_value = std::numeric_limits<double>::infinity();
                double max_value = -std::numeric_limits<double>::infinity();
                if (primitive == "thread_protrusion") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    double best = std::numeric_limits<double>::infinity();
                    json witness = nullptr;
                    for (const auto &entity : a_entities) {
                        const json *occurrence = plan_occurrence_for(entity.part);
                        if (occurrence == nullptr) throw std::runtime_error(entity.part + ": fastener occurrence is missing");
                        const double protrusion = thread_protrusion_for(entity.part, *occurrence);
                        items.push_back(json{{"a", entity.label}, {"status", "ok"}, {"value", protrusion}});
                        if (protrusion < best) {
                            best = protrusion;
                            witness = json::array({entity.label});
                        }
                        pairs++;
                    }
                    if (!std::isfinite(best)) {
                        fail("thread_protrusion needs at least one fastener");
                        continue;
                    }
                    value = best;
                    json measurement = json{
                        {"id", mid},
                        {"primitive", primitive},
                        {"status", "ok"},
                        {"value", value},
                        {"witness", witness},
                        {"reason", nullptr},
                        {"items", items},
                        {"pairs_total", pairs},
                        {"pairs_pruned", 0}
                    };
                    measurements_out.push_back(measurement);
                    continue;
                } else if (primitive == "mount_features") {
                    auto names = plan_part_names(spec.value("a", json::array()));
                    if (names.empty()) {
                        fail("mount_features needs at least one part");
                        continue;
                    }
                    const json features = mount_features_for(names);
                    double opening_count = 0.0;
                    for (const auto &face : features["faces"]) {
                        opening_count += static_cast<double>(face["openings"].size());
                    }
                    json measurement = json{
                        {"id", mid},
                        {"primitive", primitive},
                        {"status", "ok"},
                        {"value", opening_count},
                        {"witness", nullptr},
                        {"reason", nullptr},
                        {"items", json::array()},
                        {"pairs_total", static_cast<int>(names.size())},
                        {"pairs_pruned", 0},
                        {"features", features}
                    };
                    measurements_out.push_back(measurement);
                    continue;
                }
                if (primitive == "interference" || primitive == "min_clearance" || primitive == "distance"
                    || primitive == "gap") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    if (a_entities.empty() || b_entities.empty()) {
                        fail("Measurement needs non-empty a and b part sets");
                        continue;
                    }
                    double total = 0.0;
                    double best = std::numeric_limits<double>::infinity();
                    json best_item = nullptr;
                    double gap_max = 0.0;
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            if (a.label == b.label) continue;
                            if (primitive == "interference" && a.label > b.label
                                && std::any_of(a_entities.begin(), a_entities.end(), [&](const PlanEntity &e) { return e.label == b.label; })
                                && std::any_of(b_entities.begin(), b_entities.end(), [&](const PlanEntity &e) { return e.label == a.label; })) {
                                continue;
                            }
                            ++pairs;
                            const double distance = plan_distance(a.shape, b.shape);
                            if (primitive == "interference") {
                                const TopoDS_Shape common = common_shape(a.shape, b.shape);
                                const double volume = shape_volume(common);
                                total += volume;
                                items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", volume}});
                                if (volume > TOL_MM * TOL_MM * TOL_MM && volume > (witness.is_null() ? 0.0 : -1.0)) {
                                    witness = json::array({a.label, b.label});
                                    best = volume;
                                }
                            } else {
                                if (primitive == "gap") gap_max = std::max(gap_max, bbox_corner_distance(a.shape, b.shape));
                                items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", distance}});
                                if (distance < best) {
                                    best = distance;
                                    best_item = json::array({a.label, b.label});
                                }
                            }
                        }
                    }
                    if (primitive == "interference") {
                        value = total;
                        if (!witness.is_null()) witness = witness;
                    } else {
                        if (!std::isfinite(best)) {
                            fail("No part pairs to measure");
                            continue;
                        }
                        value = best;
                        witness = best_item;
                        if (primitive == "gap") max_value = gap_max;
                    }
                } else if (primitive == "extent") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    if (a_entities.empty()) {
                        fail("extent needs at least one part");
                        continue;
                    }
                    const std::string axis = spec.value("axis", "x");
                    const int index = axis == "x" ? 0 : (axis == "y" ? 1 : 2);
                    double low = std::numeric_limits<double>::infinity();
                    double high = -std::numeric_limits<double>::infinity();
                    for (const auto &entity : a_entities) {
                        const Bounds bounds = bounds_of(entity.shape);
                        const double lo = index == 0 ? bounds.xmin : (index == 1 ? bounds.ymin : bounds.zmin);
                        const double hi = index == 0 ? bounds.xmax : (index == 1 ? bounds.ymax : bounds.zmax);
                        low = std::min(low, lo);
                        high = std::max(high, hi);
                        pairs++;
                    }
                    value = high - low;
                    min_value = low;
                    max_value = high;
                } else if (primitive == "outside_volume") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto env = plan_entities(spec.value("env", json::array()), "env");
                    for (const auto &entity : a_entities) {
                        TopoDS_Shape cut = entity.shape;
                        for (const auto &other : env) {
                            if (other.label == entity.label) continue;
                            BRepAlgoAPI_Cut op(cut, other.shape);
                            op.Build();
                            if (!op.IsDone()) throw std::runtime_error("Outside-volume cut failed");
                            cut = op.Shape();
                        }
                        const double volume = shape_volume(cut);
                        value += volume;
                        items.push_back(json{{"a", entity.label}, {"status", "ok"}, {"value", volume}});
                        pairs++;
                    }
                } else if (primitive == "valid_solid_count") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    int valid = 0;
                    for (const auto &entity : a_entities) {
                        TopTools_IndexedMapOfShape solids;
                        TopExp::MapShapes(entity.shape, TopAbs_SOLID, solids);
                        for (int index = 1; index <= solids.Extent(); ++index) {
                            if (BRepCheck_Analyzer(solids.FindKey(index)).IsValid()) valid++;
                        }
                        pairs++;
                    }
                    value = valid;
                    items.push_back(json{{"status", "ok"}, {"value", valid}});
                } else if (primitive == "contact_area") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            if (a.label == b.label) continue;
                            const double area = contact_area(a.shape, b.shape);
                            value += area;
                            items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", area}});
                            if (area > 0.0) witness = json::array({a.label, b.label});
                            pairs++;
                        }
                    }
                } else if (primitive == "diameter_difference") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    double best = -std::numeric_limits<double>::infinity();
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            const double difference = entity_measure("diameter", a) - entity_measure("diameter", b);
                            items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", difference}});
                            if (std::abs(difference) > best) {
                                best = std::abs(difference);
                                value = difference;
                                witness = json::array({a.label, b.label});
                            }
                            pairs++;
                        }
                    }
                } else if (primitive == "clearance_along") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    std::vector<gp_Dir> directions;
                    for (const auto &item : spec.value("dirs", json::array())) directions.push_back(plan_direction(item));
                    if (directions.empty()) {
                        fail("clearance_along needs at least one direction");
                        continue;
                    }
                    double best = std::numeric_limits<double>::infinity();
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            for (const auto &direction : directions) {
                                const double clearance = shadow_clearance(a.shape, b.shape, direction);
                                items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", clearance}});
                                if (clearance < best) {
                                    best = clearance;
                                    witness = json::array({a.label, b.label});
                                }
                                pairs++;
                            }
                        }
                    }
                    value = best;
                } else if (primitive == "overlap_depth") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    const gp_Dir direction = plan_direction(json(spec.value("along", std::string("z"))));
                    double best = 0.0;
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            const TopoDS_Shape common = common_shape(a.shape, b.shape);
                            const double volume = shape_volume(common);
                            const double depth = volume <= 0.0 ? 0.0 : project_extent(bounds_of(common), direction);
                            items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", depth}});
                            if (depth > best) {
                                best = depth;
                                witness = json::array({a.label, b.label});
                            }
                            pairs++;
                        }
                    }
                    value = best;
                } else if (primitive == "axis_offset" || primitive == "axis_angle") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    double best = -std::numeric_limits<double>::infinity();
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            const auto axis_a = entity_axis_single(a);
                            const auto axis_b = entity_axis_single(b);
                            const double measured = primitive == "axis_offset"
                                ? axis_distance(axis_a, axis_b)
                                : std::acos(std::min(1.0, std::abs(axis_a.second.Dot(axis_b.second))));
                            items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", measured}});
                            if (measured > best) {
                                best = measured;
                                value = measured;
                                witness = json::array({a.label, b.label});
                            }
                            pairs++;
                        }
                    }
                } else if (primitive == "profile_centre" || primitive == "profile_size") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    auto b_entities = plan_entities(spec.value("b", json::array()), "b");
                    const gp_Dir direction = plan_direction(json(spec.value("axis", std::string("z"))));
                    double best = std::numeric_limits<double>::infinity();
                    for (const auto &a : a_entities) {
                        for (const auto &b : b_entities) {
                            const auto left = profile_measure(a.shape, direction);
                            const auto right = profile_measure(b.shape, direction);
                            const double measured = primitive == "profile_centre"
                                ? std::hypot(right[0] - left[0], right[1] - left[1])
                                : std::max(right[2], right[3]) - std::max(left[2], left[3]);
                            items.push_back(json{{"a", a.label}, {"b", b.label}, {"status", "ok"}, {"value", measured}});
                            if (measured < best) {
                                best = measured;
                                value = measured;
                                witness = json::array({a.label, b.label});
                            }
                            pairs++;
                        }
                    }
                } else if (primitive == "diameter" || primitive == "radius" || primitive == "length"
                           || primitive == "area" || primitive == "volume") {
                    auto a_entities = plan_entities(spec.value("a", json::array()), "a");
                    if (a_entities.empty()) {
                        fail(primitive + " needs at least one entity");
                        continue;
                    }
                    double best = -std::numeric_limits<double>::infinity();
                    for (const auto &entity : a_entities) {
                        const double measured = entity_measure(primitive, entity);
                        value += measured;
                        items.push_back(json{{"a", entity.label}, {"status", "ok"}, {"value", measured}});
                        if (measured > best) {
                            best = measured;
                            witness = json::array({entity.label});
                        }
                        pairs++;
                    }
                    if (primitive == "diameter" || primitive == "radius" || primitive == "length") value = best;
                } else {
                    fail("Native plan executor does not support `" + primitive + "` yet");
                    continue;
                }
                json measurement = json{
                    {"id", mid},
                    {"primitive", primitive},
                    {"status", "ok"},
                    {"value", value},
                    {"witness", witness},
                    {"reason", nullptr},
                    {"items", items},
                    {"pairs_total", pairs},
                    {"pairs_pruned", 0}
                };
                if (std::isfinite(min_value) && std::isfinite(max_value)) {
                    measurement["min"] = min_value;
                    measurement["max"] = max_value;
                } else if (std::isfinite(max_value)) {
                    measurement["max"] = max_value;
                }
                measurements_out.push_back(measurement);
                const double measured_s = std::chrono::duration<double>(Clock::now() - t_meas).count();
                timing_measurements.push_back(json{
                    {"state", state_id}, {"id", mid}, {"broad_s", measured_s}, {"job_cpu_s", measured_s}
                });
            } catch (const std::exception &error) {
                fail(error.what());
            }
        }
        states_out.push_back(json{
            {"id", state_id},
            {"status", "ok"},
            {"measurements", measurements_out}
        });
    }
    json results = json{{"states", states_out}};
    const std::string canonical = results.dump();
    return json{
        {"format", "requirements-eval-v1"},
        {"chunk_id", params.value("chunk_id", "")},
        {"status", "complete"},
        {"reason", nullptr},
        {"results", results},
        {"results_sha256", sha256_hex(canonical)},
        {"timings", {
            {"total_s", std::chrono::duration<double>(Clock::now() - t0).count()},
            {"measurements", timing_measurements},
            {"phases", json::object()},
            {"states", json::array()},
            {"jobs", json::array()}
        }},
        {"cache", json{{"result_hits", 0}, {"result_misses", 0}}}
    };
}

static json dispatch(const std::string &method, const json &params, const std::string &revision) {
    g_dispatch_logs.clear();
    if (method == "build") return build(params, revision);
    if (method == "remesh") return remesh(params);
    if (method == "export") return export_shape(params, revision);
    if (method == "inspect") return inspect(params, revision);
    if (method == "thumbnail") return thumbnail(params);
    if (method == "resolve_features") return resolve_features(params);
    if (method == "evaluate_plan_chunk") return evaluate_plan_chunk(params, revision);
    if (method == "validate") {
        if (!g_model) throw std::runtime_error("No built revision in this worker");
        return json{{"valid", true}, {"revision", revision}};
    }
    throw std::runtime_error("Unknown method " + method);
}

int main(int argc, char **argv) {
    // OCCT may print diagnostics on stdout. Keep a private descriptor for
    // protocol messages and route accidental writes to stderr.
    int protocol_fd = dup(STDOUT_FILENO);
    if (protocol_fd < 0) return 2;
    dup2(STDERR_FILENO, STDOUT_FILENO);
    for (int index = 1; index < argc; ++index) {
        std::string arg = argv[index];
        if (arg == "--cache" && index + 1 < argc) g_cache = argv[++index];
        else if (arg == "--generation" && index + 1 < argc) g_generation = argv[++index];
    }
    if (g_cache.empty() || g_generation.empty()) {
        std::fprintf(stderr, "native worker requires --cache and --generation\n");
        return 2;
    }
    FILE *out = fdopen(protocol_fd, "w");
    if (!out) return 2;
    std::string line;
    while (std::getline(std::cin, line)) {
        json response;
        std::string revision;
        json id = nullptr;
        std::string method;
        try {
            if (line.size() > MAX_REQUEST_BYTES) throw std::runtime_error("Request exceeds 64 MiB metadata capacity");
            json request = json::parse(line);
            id = request.value("id", json(nullptr));
            revision = request.value("revision", "");
            method = request.value("method", "");
            if (!request.is_object()) throw std::runtime_error("Expected a JSON-RPC request object");
            if (request.value("jsonrpc", "") != "2.0") throw std::runtime_error("Unsupported JSON-RPC version");
            if (request.value("protocol_version", 0) != 1) throw std::runtime_error("Unsupported private protocol version");
            if (request.value("worker_generation", "") != g_generation) {
                throw std::runtime_error("Worker generation mismatch");
            }
            const std::string producer = request.value("producer", PRODUCER);
            if (producer != PRODUCER) throw std::runtime_error("Incompatible geometry producer");
            if (request.contains("producer_protocol") && request.value("producer_protocol", "") != PROTOCOL) {
                throw std::runtime_error("Incompatible native protocol");
            }
            if (revision.empty() || method.empty()) throw std::runtime_error("Request requires revision and method");
            const json params = request.value("params", json::object());
            if (!params.is_object()) throw std::runtime_error("Request params must be an object");
            json result = dispatch(method, params, revision);
            json display_policy = nullptr;
            if (method == "build" || method == "remesh") {
                const double deflection = params.value("deflection", DISPLAY_DEFLECTION);
                display_policy = display_policy_for(deflection);
            }
            response = json{
                {"jsonrpc", "2.0"},
                {"id", id},
                {"protocol_version", 1},
                {"worker_generation", g_generation},
                {"producer", PRODUCER},
                {"producer_protocol", PROTOCOL},
                {"revision", revision},
                {"progress", nullptr},
                {"logs", g_dispatch_logs},
                {"logs_truncated", false},
                {"result", result},
                {"geometry_cache", nullptr},
                {"display_cache_policy", display_policy}
            };
        } catch (const std::exception &error) {
            response = json{
                {"jsonrpc", "2.0"},
                {"id", id},
                {"protocol_version", 1},
                {"worker_generation", g_generation},
                {"producer", PRODUCER},
                {"producer_protocol", PROTOCOL},
                {"revision", revision},
                {"progress", nullptr},
                {"logs", ""},
                {"logs_truncated", false},
                {"error", json{
                    {"code", -32000},
                    {"message", error.what()},
                    {"data", json{{"code", "BUILD_FAILED"}, {"traceback", error.what()}}}
                }}
            };
            if (method == "export" || method == "inspect") response["error"]["data"]["code"] = "UNSUPPORTED_OPERATION";
        }
        std::string encoded = response.dump();
        std::fwrite(encoded.data(), 1, encoded.size(), out);
        std::fputc('\n', out);
        std::fflush(out);
    }
    // OCCT 7.8.1's STEP static registries tear down in an unsafe order on
    // process exit in some source builds. The worker owns no durable state;
    // terminate without running static destructors so a clean protocol EOF
    // can never become a crash after the final successful reply.
    _exit(0);
}
