//! Foundation layer for Cadpad's pure-Rust geometry kernel.
//!
//! The crate is dependency-free and intentionally owns the numerical
//! primitives every higher-level kernel task builds on:
//!
//! - [`math`]: points, vectors, directions, axes, rigid transforms and
//!   axis-aligned bounding boxes (F1).
//! - [`tolerance`]: the single source of every geometric tolerance and
//!   per-entity tolerance growth rule (F2).
//! - [`predicates`]: exact, adaptively filtered orientation, incircle,
//!   side-of and point-in-polygon decisions (F3).
//!
//! F2 policy: no tolerance literal may live outside [`tolerance`]. The
//! integration test `tests/tolerance_policy.rs` scans this crate's `src/`
//! tree and fails the build if one appears.

mod fast_hash;
mod bigint;
mod boolean_geom;

pub mod analysis;
pub mod boolean;
pub mod brep_mesh;
pub mod brep_props;
pub mod classification;
pub mod closest;
pub mod curves;
pub mod fillet;
pub mod fitting;
pub mod geom;
pub mod intersection;
pub mod math;
pub mod meshing;
pub mod offset;
pub mod predicates;
pub mod save_format;
pub mod snapshot;
pub mod spatial;
pub mod stitching;
pub mod surfaces;
pub mod tolerance;
pub mod topology;
pub mod validity;

pub use math::{
    Aabb2, Aabb3, Axis2, Axis3, Direction2, Direction3, Point2, Point3, Quaternion,
    Transform2, Transform3, Vector2, Vector3,
};
pub use analysis::{
    ClassifyCurve, ClassifySurface, CurveType, MassProperties, SampleCurve, SurfaceType,
    box_mass_properties, classify_curve, classify_surface, curve_polyline_max_deviation,
    cylinder_mass_properties, mesh_mass_properties, point_to_polyline_distance,
    sample_curve, sample_curve_adaptive, sample_curve_adaptive_with_policy,
    sample_curve_with_policy, sphere_mass_properties, triangle_mesh_mass_properties,
    truncated_cone_mass_properties,
};
pub use boolean::*;
pub use meshing::{
    Deflection, EdgeInput, EdgeRef, FaceInput, Mesh, MeshCurve, MeshInput, MeshSurface,
    SurfaceDomain, WatertightCheck, mesh_parametric_surface, mesh_parametric_surface_arc,
    mesh_planar_polygon,
};
pub use predicates::{
    PointLocation, Side, Sign, incircle, incircle_exact, incircle_filtered, incircle_value,
    orient2d, orient2d_exact, orient2d_filtered, orient2d_value, orient3d, orient3d_exact,
    orient3d_filtered, orient3d_value, point_in_polygon, side_of_line, side_of_plane,
};
pub use curves::{
    Arc, BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Helix, Line, TrimmedCurve,
};
pub use surfaces::{
    Cone, Curvatures, Cylinder, ExtrusionSurface, NurbsSurface, OffsetSurface,
    ParameterCurve, Plane, RevolutionSurface, Sphere, Surface, Torus,
    PCURVE_CONSISTENCY_SAMPLES, check_pcurve_consistency,
    check_pcurve_consistency_with_tolerance, pcurve_consistent,
    pcurve_consistent_with_tolerance, pcurve_max_deviation,
};
pub use tolerance::{
    ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, EntityTolerance, LINEAR_TOLERANCE_MM,
    MAX_ENTITY_TOLERANCE_MM, OPERATION_TOLERANCE_GROWTH_MM,
};
pub use fitting::{
    Parameterization, approximate_bspline, approximate_bspline_2d,
    approximate_bspline_with, interpolate_bspline, interpolate_bspline_2d,
    interpolate_bspline_with,
};
pub use closest::{
    ClosestCurvePoint, ClosestSurfacePoint, closest_point_on_curve,
    closest_point_on_surface,
};
pub use spatial::{
    Bvh, PairQueryStats, QueryStats, aabb_distance, aabb_overlap,
    default_spatial_tolerance, expand_aabb, point_aabb_distance,
};
pub use intersection::{
    AnalyticCurve, AnalyticSurface, CurveCurveIntersection, CurveIntersectionPoint,
    CurveOverlap, CurveSurfaceIntersection, CurveSurfaceOverlap, CurveSurfacePoint,
    Hyperbola, Parabola, SurfaceOverlap, SurfaceSurfaceIntersection, TangentEvidence,
    intersect_circle_arc, intersect_circle_bezier, intersect_circle_bspline,
    intersect_circle_circle, intersect_circle_curve, intersect_circle_cylinder,
    intersect_circle_plane, intersect_circle_sphere, intersect_cone_cone,
    intersect_cone_sphere, intersect_curve_cylinder, intersect_curve_plane,
    intersect_curve_sphere, intersect_cylinder_cone, intersect_cylinder_cylinder,
    intersect_line_arc, intersect_line_bezier, intersect_line_bspline,
    intersect_line_circle, intersect_line_curve, intersect_line_cylinder,
    intersect_line_line, intersect_line_plane, intersect_line_sphere,
    intersect_plane_cone, intersect_plane_cylinder, intersect_plane_plane,
    intersect_plane_sphere, intersect_sphere_cylinder, intersect_sphere_sphere,
    intersect_surfaces,
};
pub use stitching::{
    EdgeFragment, FaceFragment, StitchError, StitchResult, Stitcher, assemble_face,
    assemble_loops, classify_solids, sew_shells, stitch_solids, validate_pcurves,
    validate_pcurves_with_tolerance,
};
pub use topology::FacePcurveBinding;

/// Where the `CADPAD_DEBUG_*` switches write.
pub(crate) fn debug_log(name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        std::env::temp_dir().join(name)
    } else {
        std::path::Path::new("/tmp").join(name)
    }
}
