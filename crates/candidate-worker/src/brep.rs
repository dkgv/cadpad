//! General B-rep shape backed by the pure-Rust `cadpad-kernel` topology.
//!
//! Unlike the fixture-shaped variants (`Box`, `BooleanBox`, ...) a
//! [`BrepShape`] carries an arbitrary kernel [`Topology`] plus a root
//! occurrence and answers every `Shape` query generically from the typed
//! surfaces and curves behind the topology handles. Exact properties (mass,
//! per-face area/centroid/perimeter, edge lengths) are integrated once by
//! `cadpad_kernel::brep_props` and cached; bounds and support points come from
//! analytic edge extremes plus the display tessellation, so they never depend
//! on the kind of solid.

use crate::WorkerError;
use crate::geometry::{Bounds, MassProperties, Mat3, TOL_MM, sha256_hex};
use crate::primitives::{
    Axis, CURVE_CIRCLE, CURVE_LINE, EdgeInfo, FaceInfo, SURFACE_CONE, SURFACE_CYLINDER,
    SURFACE_PLANE, SURFACE_SPHERE, SURFACE_TORUS,
};
use crate::profile::EdgeGeometry3D;
use cadpad_kernel::boolean::{BooleanOperand, BooleanResult};
use cadpad_kernel::brep_mesh::{mesh_topology, sample_edge};
use cadpad_kernel::brep_props::{
    edge_length, topology_mass_and_face_properties, topology_mass_properties,
};
use cadpad_kernel::curves::Curve as GeomCurve;
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, edge_curve_geom, face_surface_geom};
use cadpad_kernel::math::{Direction3, Point3, Transform3, Vector3};
use cadpad_kernel::meshing::Deflection;
use cadpad_kernel::snapshot::{Reader, Snapshot};
use cadpad_kernel::surfaces::Surface as GeomSurface;
use cadpad_kernel::topology::{
    Orientation, Shape as KShape, ShapeId, ShapeKind, Topology,
};
use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static BOOLEAN_TOTAL_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_STITCH_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_VALIDATION_NANOS: AtomicU64 = AtomicU64::new(0);
static CACHE_MASS_NANOS: AtomicU64 = AtomicU64::new(0);
static CACHE_MESH_NANOS: AtomicU64 = AtomicU64::new(0);
static CACHE_FACES_NANOS: AtomicU64 = AtomicU64::new(0);
static CACHE_OTHER_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_FIT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_AABB_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_BOUNDS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_FIT_COUNT: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_INTERSECTION_STAGE_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_ROOTS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_PAIRS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_CANON_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_SPLIT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_CLASSIFY_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_ASSEMBLY_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_ORIENT_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_PLAN_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_COMMIT_NANOS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BooleanProfile {
    pub total_ns: u128,
    pub extract_ns: u128,
    pub extract_fit_ns: u128,
    pub extract_aabb_ns: u128,
    pub extract_bounds_ns: u128,
    pub extract_fit_count: u64,
    pub intersection_ns: u128,
    pub roots_ns: u128,
    pub pairs_ns: u128,
    pub canon_ns: u128,
    pub split_ns: u128,
    pub classification_ns: u128,
    pub stitching_ns: u128,
    pub stitch_assembly_ns: u128,
    pub stitch_orient_ns: u128,
    pub stitch_plan_ns: u128,
    pub stitch_commit_ns: u128,
    pub validation_ns: u128,
}

impl BooleanProfile {
    pub(crate) fn frontier_intersection_ns(self) -> u128 {
        self.total_ns.saturating_sub(
            self.extract_ns
                .saturating_add(self.intersection_ns)
                .saturating_add(self.split_ns)
                .saturating_add(self.classification_ns)
                .saturating_add(self.stitching_ns)
                .saturating_add(self.validation_ns),
        )
    }
}

pub(crate) fn reset_boolean_profile() {
    BOOLEAN_TOTAL_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_STITCH_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_VALIDATION_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_EXTRACT_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_EXTRACT_FIT_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_EXTRACT_AABB_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_EXTRACT_BOUNDS_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_EXTRACT_FIT_COUNT.store(0, Ordering::Relaxed);
    BOOLEAN_INTERSECTION_STAGE_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_ROOTS_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_PAIRS_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_CANON_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_SPLIT_NANOS.store(0, Ordering::Relaxed);
    BOOLEAN_CLASSIFY_NANOS.store(0, Ordering::Relaxed);
    STITCH_ASSEMBLY_NANOS.store(0, Ordering::Relaxed);
    STITCH_ORIENT_NANOS.store(0, Ordering::Relaxed);
    STITCH_PLAN_NANOS.store(0, Ordering::Relaxed);
    STITCH_COMMIT_NANOS.store(0, Ordering::Relaxed);
    CACHE_MASS_NANOS.store(0, Ordering::Relaxed);
    CACHE_MESH_NANOS.store(0, Ordering::Relaxed);
    CACHE_FACES_NANOS.store(0, Ordering::Relaxed);
    CACHE_OTHER_NANOS.store(0, Ordering::Relaxed);
}

pub(crate) fn take_brep_cache_timings() -> (u128, u128, u128, u128) {
    (
        CACHE_MASS_NANOS.swap(0, Ordering::Relaxed) as u128,
        CACHE_MESH_NANOS.swap(0, Ordering::Relaxed) as u128,
        CACHE_FACES_NANOS.swap(0, Ordering::Relaxed) as u128,
        CACHE_OTHER_NANOS.swap(0, Ordering::Relaxed) as u128,
    )
}

pub(crate) fn take_boolean_profile() -> BooleanProfile {
    BooleanProfile {
        total_ns: BOOLEAN_TOTAL_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_ns: BOOLEAN_EXTRACT_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_fit_ns: BOOLEAN_EXTRACT_FIT_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_aabb_ns: BOOLEAN_EXTRACT_AABB_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_bounds_ns: BOOLEAN_EXTRACT_BOUNDS_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_fit_count: BOOLEAN_EXTRACT_FIT_COUNT.swap(0, Ordering::Relaxed),
        intersection_ns: BOOLEAN_INTERSECTION_STAGE_NANOS.swap(0, Ordering::Relaxed) as u128,
        roots_ns: BOOLEAN_ROOTS_NANOS.swap(0, Ordering::Relaxed) as u128,
        pairs_ns: BOOLEAN_PAIRS_NANOS.swap(0, Ordering::Relaxed) as u128,
        canon_ns: BOOLEAN_CANON_NANOS.swap(0, Ordering::Relaxed) as u128,
        split_ns: BOOLEAN_SPLIT_NANOS.swap(0, Ordering::Relaxed) as u128,
        classification_ns: BOOLEAN_CLASSIFY_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitching_ns: BOOLEAN_STITCH_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitch_assembly_ns: STITCH_ASSEMBLY_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitch_orient_ns: STITCH_ORIENT_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitch_plan_ns: STITCH_PLAN_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitch_commit_ns: STITCH_COMMIT_NANOS.swap(0, Ordering::Relaxed) as u128,
        validation_ns: BOOLEAN_VALIDATION_NANOS.swap(0, Ordering::Relaxed) as u128,
    }
}

fn record_boolean_profile(total_ns: u128, stages: cadpad_kernel::boolean::BooleanStageTimes) {
    let add = |counter: &AtomicU64, value: u128| {
        counter.fetch_add(value.min(u64::MAX as u128) as u64, Ordering::Relaxed);
    };
    add(&BOOLEAN_TOTAL_NANOS, total_ns);
    add(&BOOLEAN_EXTRACT_NANOS, stages.extract_ns);
    add(&BOOLEAN_EXTRACT_FIT_NANOS, stages.extract_fit_ns);
    add(&BOOLEAN_EXTRACT_AABB_NANOS, stages.extract_aabb_ns);
    add(&BOOLEAN_EXTRACT_BOUNDS_NANOS, stages.extract_bounds_ns);
    BOOLEAN_EXTRACT_FIT_COUNT.fetch_add(stages.extract_fit_count, Ordering::Relaxed);
    add(&BOOLEAN_INTERSECTION_STAGE_NANOS, stages.intersection_ns);
    add(&BOOLEAN_ROOTS_NANOS, stages.roots_ns);
    add(&BOOLEAN_PAIRS_NANOS, stages.pairs_ns);
    add(&BOOLEAN_CANON_NANOS, stages.canon_ns);
    add(&BOOLEAN_SPLIT_NANOS, stages.split_ns);
    add(&BOOLEAN_CLASSIFY_NANOS, stages.classification_ns);
    add(&BOOLEAN_STITCH_NANOS, stages.stitching_ns);
    add(&BOOLEAN_VALIDATION_NANOS, stages.validation_ns);
}

/// Surface type code published for B-spline surfaces (matches imported STEP).
pub const SURFACE_BSPLINE: u32 = 6;
/// Curve type code published for non-line, non-circle curves.
pub const CURVE_OTHER: u32 = 2;

/// Linear deflection of the internal sampling tessellation used for bounds.
const SUPPORT_DEFLECTION: f64 = 0.02;
const SUPPORT_ANGULAR: f64 = 0.2;
const CURVE_SUPPORT_SAMPLES: usize = 128;

pub(crate) fn pt(point: Point3) -> [f64; 3] {
    [point.x, point.y, point.z]
}

pub(crate) fn vc(vector: Vector3) -> [f64; 3] {
    [vector.x, vector.y, vector.z]
}

pub(crate) fn dr(direction: Direction3) -> [f64; 3] {
    vc(direction.as_vector())
}

fn dotp(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn subp(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn crossp(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let length = dotp(a, a).sqrt();
    if length > 0.0 && length.is_finite() {
        [a[0] / length, a[1] / length, a[2] / length]
    } else {
        a
    }
}

fn principal_axis(direction: [f64; 3]) -> Axis {
    let mut best = 0usize;
    for index in 1..3 {
        if direction[index].abs() > direction[best].abs() {
            best = index;
        }
    }
    match (best, direction[best] >= 0.0) {
        (0, true) => Axis::X,
        (0, false) => Axis::NegX,
        (1, true) => Axis::Y,
        (1, false) => Axis::NegY,
        (_, true) => Axis::Z,
        (_, false) => Axis::NegZ,
    }
}

// ---------------------------------------------------------------------------
// Geometry transforms
// ---------------------------------------------------------------------------

/// Re-express a surface in the frame given by `transform`.
pub fn transform_surface(geom: &SurfaceGeom, transform: &Transform3) -> SurfaceGeom {
    match geom {
        SurfaceGeom::Plane(s) => SurfaceGeom::Plane(s.transformed(transform)),
        SurfaceGeom::Cylinder(s) => SurfaceGeom::Cylinder(s.transformed(transform)),
        SurfaceGeom::Cone(s) => SurfaceGeom::Cone(s.transformed(transform)),
        SurfaceGeom::Sphere(s) => SurfaceGeom::Sphere(s.transformed(transform)),
        SurfaceGeom::Torus(s) => SurfaceGeom::Torus(s.transformed(transform)),
        SurfaceGeom::Nurbs(s) => SurfaceGeom::Nurbs(s.transformed(transform)),
        SurfaceGeom::Helical(s) => SurfaceGeom::Helical(s.transformed(transform)),
    }
}

/// Re-express a curve in the frame given by `transform`.
pub fn transform_curve(geom: &CurveGeom, transform: &Transform3) -> CurveGeom {
    match geom {
        CurveGeom::Segment { start, end } => CurveGeom::Segment {
            start: transform.transform_point(*start),
            end: transform.transform_point(*end),
        },
        CurveGeom::Line(c) => CurveGeom::Line(c.transformed(transform)),
        CurveGeom::Circle(c) => CurveGeom::Circle(c.transformed(transform)),
        CurveGeom::Arc(c) => CurveGeom::Arc(c.transformed(transform)),
        CurveGeom::Ellipse(c) => CurveGeom::Ellipse(c.transformed(transform)),
        CurveGeom::Bezier(c) => CurveGeom::Bezier(c.transformed(transform)),
        CurveGeom::BSpline(c) => CurveGeom::BSpline(c.transformed(transform)),
        CurveGeom::Helix(c) => CurveGeom::Helix(c.transformed(transform)),
    }
}

fn circle_of(curve: &CurveGeom) -> Option<&cadpad_kernel::curves::Circle> {
    match curve {
        CurveGeom::Circle(circle) => Some(circle),
        CurveGeom::Arc(arc) => Some(&arc.circle),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Occurrence walk
// ---------------------------------------------------------------------------

fn compose(parent: KShape, child: KShape) -> KShape {
    KShape::new(
        child.id(),
        parent.orientation().compose(child.orientation()),
        parent.placement().compose(child.placement()),
    )
}

#[derive(Default)]
struct Occurrences {
    faces: BTreeMap<ShapeId, KShape>,
    edges: BTreeMap<ShapeId, KShape>,
    face_edges: BTreeMap<ShapeId, Vec<ShapeId>>,
}

fn walk(topology: &Topology, occurrence: KShape, out: &mut Occurrences) {
    match topology.kind(occurrence.id()) {
        Some(ShapeKind::Compound) => {
            for child in topology.compound_children(occurrence).unwrap_or(&[]) {
                walk(topology, compose(occurrence, *child), out);
            }
        }
        Some(ShapeKind::Solid) => {
            for shell in topology.solid_shells(occurrence).unwrap_or(&[]) {
                walk(topology, compose(occurrence, *shell), out);
            }
        }
        Some(ShapeKind::Shell) => {
            for face in topology.shell_faces(occurrence).unwrap_or(&[]) {
                walk(topology, compose(occurrence, *face), out);
            }
        }
        Some(ShapeKind::Face) => {
            if out.faces.contains_key(&occurrence.id()) {
                return;
            }
            out.faces.insert(occurrence.id(), occurrence);
            let mut wires = Vec::new();
            if let Some(outer) = topology.face_outer_wire(occurrence) {
                wires.push(outer);
            }
            wires.extend_from_slice(topology.face_inner_wires(occurrence).unwrap_or(&[]));
            let mut edge_ids: Vec<ShapeId> = Vec::new();
            for wire in wires {
                let wire_occurrence = compose(occurrence, wire);
                for edge in topology.wire_edges(wire).unwrap_or(&[]) {
                    let edge_occurrence = compose(wire_occurrence, *edge);
                    out.edges.entry(edge.id()).or_insert(edge_occurrence);
                    if !edge_ids.contains(&edge.id()) {
                        edge_ids.push(edge.id());
                    }
                }
            }
            out.face_edges.insert(occurrence.id(), edge_ids);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Cached data
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct EdgeCache {
    occurrence: KShape,
    curve: CurveGeom,
    range: (f64, f64),
    start: [f64; 3],
    end: [f64; 3],
    info: EdgeInfo,
}

#[derive(Clone, Debug)]
struct FaceCache {
    surface: SurfaceGeom,
    /// Edge indices (into `BrepShape::edges`) bounding the face.
    edges: Vec<usize>,
    /// Tessellation vertices of the face (root frame).
    points: Vec<[f64; 3]>,
    /// Triangles, kept only for sphere/torus faces whose support points can
    /// lie in the face interior.
    triangles: Vec<[[f64; 3]; 3]>,
    info: FaceInfo,
}

#[derive(Clone, Debug)]
struct BrepCache {
    mass: MassProperties,
    faces: Vec<FaceCache>,
    edges: Vec<EdgeCache>,
    fingerprint: String,
    solids: usize,
    shells: usize,
}

/// General B-rep shape: a kernel topology, its root occurrence and the
/// persistent face roles, with exact properties cached at construction or on
/// first use for boolean results.
#[derive(Clone, Debug)]
pub struct BrepShape {
    pub feature_id: String,
    pub topology: Topology,
    pub root: KShape,
    /// Face records in deterministic traversal order (ascending id).
    pub faces: Vec<ShapeId>,
    /// Edge records in deterministic traversal order (ascending id).
    pub edges: Vec<ShapeId>,
    /// Persistent roles per face (parallel to `faces`).
    pub face_roles: Vec<Vec<String>>,
    cache: OnceLock<BrepCache>,
}

fn failure(feature_id: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::simple(message).feature(feature_id)
}

fn surface_info_fields(surface: &SurfaceGeom) -> (&'static str, u32) {
    match surface {
        SurfaceGeom::Plane(_) => ("PLANE", SURFACE_PLANE),
        SurfaceGeom::Cylinder(_) => ("CYLINDER", SURFACE_CYLINDER),
        SurfaceGeom::Cone(_) => ("CONE", SURFACE_CONE),
        SurfaceGeom::Sphere(_) => ("SPHERE", SURFACE_SPHERE),
        SurfaceGeom::Torus(_) => ("TORUS", SURFACE_TORUS),
        SurfaceGeom::Nurbs(_) | SurfaceGeom::Helical(_) => ("BSPLINE", SURFACE_BSPLINE),
    }
}

fn edge_info_for(curve: &CurveGeom, range: (f64, f64), start: [f64; 3], end: [f64; 3], length: f64) -> EdgeInfo {
    let midpoint = |a: [f64; 3], b: [f64; 3]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5];
    match curve {
        CurveGeom::Segment { .. } | CurveGeom::Line(_) => EdgeInfo {
            curve_type: "LINE",
            type_code: CURVE_LINE,
            length,
            center: midpoint(start, end),
            radius: None,
        },
        CurveGeom::Circle(_) | CurveGeom::Arc(_) => {
            let circle = circle_of(curve).expect("circle curve");
            EdgeInfo {
                curve_type: "CIRCLE",
                type_code: CURVE_CIRCLE,
                length,
                center: pt(circle.center),
                radius: Some(circle.radius),
            }
        }
        CurveGeom::Ellipse(ellipse) => EdgeInfo {
            curve_type: "ELLIPSE",
            type_code: CURVE_CIRCLE,
            length,
            center: pt(ellipse.center),
            radius: None,
        },
        CurveGeom::Bezier(_) | CurveGeom::BSpline(_) | CurveGeom::Helix(_) => EdgeInfo {
            curve_type: "BSPLINE",
            type_code: CURVE_OTHER,
            length,
            center: pt(curve.eval(0.5 * (range.0 + range.1))),
            radius: None,
        },
    }
}

/// Value of `direction . x` maximized over the curve restricted to `range`.
fn curve_support(edge: &EdgeCache, direction: [f64; 3]) -> f64 {
    match &edge.curve {
        CurveGeom::Segment { .. } | CurveGeom::Line(_) => {
            dotp(direction, edge.start).max(dotp(direction, edge.end))
        }
        CurveGeom::Circle(_) | CurveGeom::Arc(_) => {
            let circle = circle_of(&edge.curve).expect("circle curve");
            let x = dr(circle.x_axis);
            let y = vc(circle.y_axis());
            let a = dotp(direction, x);
            let b = dotp(direction, y);
            let amplitude = (a * a + b * b).sqrt();
            let offset = dotp(direction, pt(circle.center));
            let (t0, t1) = (edge.range.0.min(edge.range.1), edge.range.0.max(edge.range.1));
            let value = |t: f64| offset + circle.radius * (a * t.cos() + b * t.sin());
            let mut best = value(t0).max(value(t1));
            if amplitude > 0.0 {
                let phase = b.atan2(a);
                let k = ((t0 - phase) / TAU).ceil();
                let candidate = phase + k * TAU;
                if candidate <= t1 {
                    best = best.max(offset + circle.radius * amplitude);
                }
            }
            best
        }
        other => {
            let mut best = f64::NEG_INFINITY;
            for index in 0..=CURVE_SUPPORT_SAMPLES {
                let s = index as f64 / CURVE_SUPPORT_SAMPLES as f64;
                let t = edge.range.0 + (edge.range.1 - edge.range.0) * s;
                best = best.max(dotp(direction, pt(other.eval(t))));
            }
            best
        }
    }
}

fn point_in_triangles(point: [f64; 3], triangles: &[[[f64; 3]; 3]], plane_tolerance: f64) -> bool {
    for triangle in triangles {
        let e1 = subp(triangle[1], triangle[0]);
        let e2 = subp(triangle[2], triangle[0]);
        let normal = crossp(e1, e2);
        let area2 = dotp(normal, normal);
        if area2 <= 1.0e-24 {
            continue;
        }
        let d = subp(point, triangle[0]);
        let distance = dotp(d, normal) / area2.sqrt();
        if distance.abs() > plane_tolerance {
            continue;
        }
        // Barycentric coordinates of the projection of `point`.
        let d11 = dotp(e1, e1);
        let d12 = dotp(e1, e2);
        let d22 = dotp(e2, e2);
        let p1 = dotp(d, e1);
        let p2 = dotp(d, e2);
        let det = d11 * d22 - d12 * d12;
        if det.abs() <= 1.0e-30 {
            continue;
        }
        let v = (d22 * p1 - d12 * p2) / det;
        let w = (d11 * p2 - d12 * p1) / det;
        let u = 1.0 - v - w;
        let slack = -0.02;
        if u >= slack && v >= slack && w >= slack {
            return true;
        }
    }
    false
}

/// Point of an analytic surface maximizing `direction . x` over the whole
/// surface, for surfaces whose maximum can fall in a face interior.
fn interior_support_point(surface: &SurfaceGeom, direction: [f64; 3]) -> Option<[f64; 3]> {
    let length = dotp(direction, direction).sqrt();
    if !(length > 0.0) {
        return None;
    }
    let d = [direction[0] / length, direction[1] / length, direction[2] / length];
    match surface {
        SurfaceGeom::Sphere(sphere) => {
            let c = pt(sphere.center);
            Some([
                c[0] + d[0] * sphere.radius,
                c[1] + d[1] * sphere.radius,
                c[2] + d[2] * sphere.radius,
            ])
        }
        SurfaceGeom::Torus(torus) => {
            let c = pt(torus.center);
            let axis = dr(torus.axis);
            let along = dotp(d, axis);
            let horizontal = [
                d[0] - axis[0] * along,
                d[1] - axis[1] * along,
                d[2] - axis[2] * along,
            ];
            let hl = dotp(horizontal, horizontal).sqrt();
            let ring_dir = if hl > 1.0e-9 {
                [horizontal[0] / hl, horizontal[1] / hl, horizontal[2] / hl]
            } else {
                dr(torus.x_axis)
            };
            Some([
                c[0] + ring_dir[0] * torus.major_radius + d[0] * torus.minor_radius,
                c[1] + ring_dir[1] * torus.major_radius + d[1] * torus.minor_radius,
                c[2] + ring_dir[2] * torus.major_radius + d[2] * torus.minor_radius,
            ])
        }
        _ => None,
    }
}

impl BrepShape {
    /// Build a shape from a kernel topology and root occurrence. Face and
    /// edge order is the deterministic traversal order of the topology.
    /// `face_roles_by_face_id` maps face records to persistent role names.
    pub fn new(
        feature_id: &str,
        topology: Topology,
        root: KShape,
        face_roles_by_face_id: BTreeMap<ShapeId, Vec<String>>,
    ) -> Result<Self, WorkerError> {
        let profile_started = Instant::now();
        let traversal = topology
            .traverse(root)
            .ok_or_else(|| failure(feature_id, "brep root is not part of its topology"))?;
        let faces = traversal.faces.clone();
        let edges = traversal.edges.clone();
        if faces.is_empty() {
            return Err(failure(feature_id, "brep has no faces"));
        }
        let mut occurrences = Occurrences::default();
        walk(&topology, root, &mut occurrences);
        let edge_index: BTreeMap<ShapeId, usize> =
            edges.iter().enumerate().map(|(index, id)| (*id, index)).collect();

        // Both readers use the same immutable topology. Overlap the two
        // expensive passes on large solids, keeping small primitives inline.
        let integrate = || {
            let started = Instant::now();
            let result = topology_mass_and_face_properties(&topology, root);
            CACHE_MASS_NANOS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            result
        };
        let tessellate = || {
            let started = Instant::now();
            let result = mesh_topology(
                &topology,
                root,
                Deflection::new(SUPPORT_DEFLECTION, SUPPORT_ANGULAR),
            );
            CACHE_MESH_NANOS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            result
        };
        let (properties, mesh) = if faces.len() >= 64 && !cfg!(target_family = "wasm") {
            std::thread::scope(|scope| {
                let mesh = scope.spawn(tessellate);
                (integrate(), mesh.join().unwrap())
            })
        } else {
            (integrate(), tessellate())
        };
        let (mass, face_properties_by_id) = properties
            .map_err(|error| failure(feature_id, error.to_string()))?;
        let mesh = mesh.map_err(|error| failure(feature_id, error.to_string()))?;
        let face_properties_by_id: BTreeMap<ShapeId, _> =
            face_properties_by_id.into_iter().collect();
        let mass = MassProperties {
            volume: mass.volume,
            area: mass.area,
            centroid: pt(mass.centroid),
            inertia: mass.inertia,
        };

        // Edges.
        let mut edge_caches = Vec::with_capacity(edges.len());
        for id in &edges {
            let occurrence = occurrences.edges.get(id).copied().unwrap_or_else(|| {
                KShape::new(*id, Orientation::Forward, root.placement())
            });
            let local = edge_curve_geom(&topology, occurrence).ok_or_else(|| {
                failure(feature_id, "brep edge has no typed curve geometry")
            })?;
            let curve = transform_curve(&local, &occurrence.placement());
            let range = topology
                .edge_parameter_range(occurrence)
                .ok_or_else(|| failure(feature_id, "brep edge has no parameter range"))?;
            let canonical = occurrence.with_orientation(Orientation::Forward);
            let (start, end) = topology
                .edge_endpoints(canonical)
                .ok_or_else(|| failure(feature_id, "brep edge has no endpoints"))?;
            let length = edge_length(&topology, canonical);
            let info = edge_info_for(&curve, range, pt(start), pt(end), length);
            edge_caches.push(EdgeCache {
                occurrence: canonical,
                curve,
                range,
                start: pt(start),
                end: pt(end),
                info,
            });
        }

        let face_position: BTreeMap<ShapeId, usize> =
            faces.iter().enumerate().map(|(index, id)| (*id, index)).collect();
        let mut face_points: Vec<Vec<[f64; 3]>> = vec![Vec::new(); faces.len()];
        let mut face_triangles: Vec<Vec<[[f64; 3]; 3]>> = vec![Vec::new(); faces.len()];
        let mut face_vertex_seen: Vec<std::collections::BTreeSet<u32>> =
            vec![std::collections::BTreeSet::new(); faces.len()];
        let mut mesh_to_local: Vec<Option<usize>> = vec![None; mesh.faces.len()];
        for (mesh_index, id) in mesh.faces.iter().enumerate() {
            mesh_to_local[mesh_index] = face_position.get(id).copied();
        }

        // Faces.
        let mut face_caches = Vec::with_capacity(faces.len());
        let mut surfaces = Vec::with_capacity(faces.len());
        for id in &faces {
            let occurrence = occurrences
                .faces
                .get(id)
                .copied()
                .unwrap_or_else(|| KShape::new(*id, Orientation::Forward, root.placement()));
            let local = face_surface_geom(&topology, occurrence)
                .ok_or_else(|| failure(feature_id, "brep face has no typed surface geometry"))?;
            surfaces.push((
                transform_surface(&local, &occurrence.placement()),
                occurrence.orientation().is_reversed(),
                occurrence,
            ));
        }
        for (triangle, mesh_face) in mesh.mesh.triangles.iter().zip(mesh.mesh.face_ids.iter()) {
            let Some(Some(local)) = mesh_to_local.get(*mesh_face as usize) else {
                continue;
            };
            let local = *local;
            let keep_triangles = matches!(
                surfaces[local].0,
                SurfaceGeom::Sphere(_) | SurfaceGeom::Torus(_)
            );
            let corners = [
                pt(mesh.mesh.vertices[triangle[0] as usize]),
                pt(mesh.mesh.vertices[triangle[1] as usize]),
                pt(mesh.mesh.vertices[triangle[2] as usize]),
            ];
            for (slot, vertex) in triangle.iter().enumerate() {
                if face_vertex_seen[local].insert(*vertex) {
                    face_points[local].push(corners[slot]);
                }
            }
            if keep_triangles {
                face_triangles[local].push(corners);
            }
        }
        let profile_faces_started = Instant::now();
        for (index, (surface, reversed, occurrence)) in surfaces.into_iter().enumerate() {
            let properties = face_properties_by_id
                .get(&faces[index])
                .ok_or_else(|| failure(feature_id, "brep face has no integrated properties"))?;
            let mut edge_indices = Vec::new();
            for edge_id in occurrences.face_edges.get(&faces[index]).into_iter().flatten() {
                if let Some(position) = edge_index.get(edge_id) {
                    edge_indices.push(*position);
                }
            }
            let curved_perimeter: f64 = edge_indices
                .iter()
                .filter(|position| edge_caches[**position].info.type_code != CURVE_LINE)
                .map(|position| edge_caches[*position].info.length)
                .sum();
            let (surface_type, type_code) = surface_info_fields(&surface);
            let mut info = FaceInfo {
                surface_type,
                type_code,
                area: properties.area,
                perimeter: properties.perimeter,
                curved_perimeter,
                center: pt(properties.centroid),
                normal: None,
                radius: None,
                bottom_radius: None,
                top_radius: None,
            };
            match &surface {
                SurfaceGeom::Plane(plane) => {
                    let outward = match properties.plane_normal {
                        Some(normal) => vc(normal),
                        None => {
                            let n = dr(plane.normal);
                            if reversed { [-n[0], -n[1], -n[2]] } else { n }
                        }
                    };
                    info.normal = Some(unit(outward));
                }
                SurfaceGeom::Cylinder(cylinder) => info.radius = Some(cylinder.radius),
                SurfaceGeom::Sphere(sphere) => {
                    info.radius = Some(sphere.radius);
                    info.center = pt(sphere.center);
                }
                SurfaceGeom::Torus(torus) => info.radius = Some(torus.minor_radius),
                SurfaceGeom::Cone(cone) => {
                    let tangent = cone.half_angle.tan();
                    let mut low = f64::INFINITY;
                    let mut high = f64::NEG_INFINITY;
                    for position in &edge_indices {
                        let edge = &edge_caches[*position];
                        for step in 0..=8 {
                            let s = step as f64 / 8.0;
                            let t = edge.range.0 + (edge.range.1 - edge.range.0) * s;
                            let point = edge.curve.eval(t);
                            if let Some((_, v)) = surface_inverse(&surface, point) {
                                low = low.min(v);
                                high = high.max(v);
                            }
                        }
                    }
                    if low.is_finite() && high.is_finite() {
                        info.bottom_radius = Some((low * tangent).max(0.0));
                        info.top_radius = Some((high * tangent).max(0.0));
                    }
                }
                SurfaceGeom::Nurbs(_) | SurfaceGeom::Helical(_) => {}
            }
            face_caches.push(FaceCache {
                surface,
                edges: edge_indices,
                points: std::mem::take(&mut face_points[index]),
                triangles: std::mem::take(&mut face_triangles[index]),
                info,
            });
        }

        let face_roles: Vec<Vec<String>> = faces
            .iter()
            .map(|id| face_roles_by_face_id.get(id).cloned().unwrap_or_default())
            .collect();
        let profile_fingerprint_started = Instant::now();
        let fingerprint = canonical_fingerprint(&topology, root, &traversal, &face_roles);
        let profile_faces_nanos = profile_faces_started
            .elapsed()
            .saturating_sub(profile_fingerprint_started.elapsed())
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        CACHE_FACES_NANOS.fetch_add(profile_faces_nanos, Ordering::Relaxed);
        CACHE_OTHER_NANOS.fetch_add(
            profile_started
                .elapsed()
                .as_nanos()
                .saturating_sub(profile_faces_nanos as u128)
                .min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
        let solids = traversal.solids.len();
        let shells = traversal.shells.len();
        Ok(Self {
            feature_id: feature_id.to_owned(),
            topology,
            root,
            faces,
            edges,
            face_roles,
            cache: OnceLock::from(BrepCache {
                mass,
                faces: face_caches,
                edges: edge_caches,
                fingerprint,
                solids,
                shells,
            }),
        })
    }

    /// Construct only the topology and role data needed to chain another
    /// boolean. Expensive exact properties and tessellation are deferred until
    /// a geometric query; normal public construction remains eager and
    /// fallible through [`BrepShape::new`].
    pub(crate) fn new_intermediate(
        feature_id: &str,
        topology: Topology,
        root: KShape,
        face_roles_by_face_id: BTreeMap<ShapeId, Vec<String>>,
    ) -> Result<Self, WorkerError> {
        let traversal = topology
            .traverse(root)
            .ok_or_else(|| failure(feature_id, "brep root is not part of its topology"))?;
        let faces = traversal.faces.clone();
        let edges = traversal.edges.clone();
        if faces.is_empty() {
            return Err(failure(feature_id, "brep has no faces"));
        }
        let face_roles = faces
            .iter()
            .map(|id| face_roles_by_face_id.get(id).cloned().unwrap_or_default())
            .collect();
        Ok(Self {
            feature_id: feature_id.to_owned(),
            topology,
            root,
            faces,
            edges,
            face_roles,
            cache: OnceLock::new(),
        })
    }

    fn cache(&self) -> &BrepCache {
        self.try_cache()
            .unwrap_or_else(|error| panic!("deferred B-rep cache construction failed: {error:?}"))
    }

    /// Build the deferred cache (mass properties, tessellation, fingerprint)
    /// if needed, reporting a failure instead of panicking.
    fn try_cache(&self) -> Result<&BrepCache, WorkerError> {
        if let Some(cache) = self.cache.get() {
            return Ok(cache);
        }
        let roles = self
            .faces
            .iter()
            .copied()
            .zip(self.face_roles.iter().cloned())
            .collect();
        let materialized =
            BrepShape::new(&self.feature_id, self.topology.copy(), self.root, roles)?;
        let cache = materialized
            .cache
            .into_inner()
            .expect("eager B-rep construction initializes its cache");
        Ok(self.cache.get_or_init(|| cache))
    }

    /// Fingerprint, building the deferred cache first; the first caller to
    /// touch a deferred B-rep should use this so a failure becomes an error.
    pub fn try_fingerprint(&self) -> Result<String, WorkerError> {
        Ok(self.try_cache()?.fingerprint.clone())
    }

    /// Replace the per-face roles (indexed like `faces`) and refresh the
    /// fingerprint, which covers roles.
    pub fn with_roles(mut self, mut roles: Vec<Vec<String>>) -> Self {
        roles.resize(self.faces.len(), Vec::new());
        self.face_roles = roles;
        if let Some(cache) = self.cache.get_mut()
            && let Some(traversal) = self.topology.traverse(self.root)
        {
            cache.fingerprint =
                canonical_fingerprint(&self.topology, self.root, &traversal, &self.face_roles);
        }
        self
    }

    /// Publish faces that carry the role `from` under the name `to` as well.
    fn with_role_aliases(self, aliases: &[(String, String)]) -> Self {
        let mut roles = self.face_roles.clone();
        for names in &mut roles {
            for (from, to) in aliases {
                if names.contains(from) && !names.contains(to) {
                    names.push(to.clone());
                }
            }
        }
        self.with_roles(roles)
    }

    pub fn fingerprint(&self) -> String {
        self.cache().fingerprint.clone()
    }

    pub fn volume(&self) -> f64 {
        self.cache().mass.volume
    }

    pub fn area(&self) -> f64 {
        self.cache().mass.area
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.cache().mass
    }

    pub fn solid_count(&self) -> usize {
        self.cache().solids.max(1)
    }

    pub fn shell_count(&self) -> usize {
        self.cache().shells.max(1)
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.cache().faces[index].info.clone()
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.cache().edges[index].info.clone()
    }

    /// Typed surface of face `index` in the root frame.
    pub fn face_surface(&self, index: usize) -> Option<&SurfaceGeom> {
        self.cache().faces.get(index).map(|face| &face.surface)
    }

    /// Typed curve and parameter range of edge `index` in the root frame.
    pub fn edge_curve(&self, index: usize) -> Option<(&CurveGeom, (f64, f64))> {
        self.cache().edges.get(index).map(|edge| (&edge.curve, edge.range))
    }

    /// Edge indices bounding face `index`.
    pub fn face_edge_indices(&self, index: usize) -> &[usize] {
        &self.cache().faces[index].edges
    }

    /// Kernel occurrence of edge `index` (root-frame placement applied).
    pub fn edge_occurrence(&self, index: usize) -> KShape {
        self.cache().edges[index].occurrence
    }

    /// Closed-manifold status derived directly from the shell edge uses.
    /// Returns `(closed, loose_edges)` where an edge is loose unless it is
    /// used exactly twice by the faces of the solid.
    pub fn topology_status(&self) -> (bool, usize) {
        let mut uses: BTreeMap<ShapeId, usize> = BTreeMap::new();
        for face_id in &self.faces {
            let face = KShape::new(*face_id, Orientation::Forward, Transform3::IDENTITY);
            let mut wires = Vec::new();
            if let Some(outer) = self.topology.face_outer_wire(face) {
                wires.push(outer);
            }
            if let Some(inners) = self.topology.face_inner_wires(face) {
                wires.extend_from_slice(inners);
            }
            for wire in wires {
                for edge in self.topology.wire_edges(wire).unwrap_or(&[]) {
                    *uses.entry(edge.id()).or_insert(0) += 1;
                }
            }
        }
        let loose_edges = self
            .edges
            .iter()
            .filter(|edge| uses.get(edge).copied().unwrap_or(0) != 2)
            .count();
        (loose_edges == 0, loose_edges)
    }

    /// For each edge, the distinct faces (by index) that bound it.
    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        let mut incidence = vec![Vec::new(); self.edges.len()];
        for (face_index, face) in self.cache().faces.iter().enumerate() {
            for edge in &face.edges {
                if !incidence[*edge].contains(&face_index) {
                    incidence[*edge].push(face_index);
                }
            }
        }
        incidence
    }

    /// Roles as `(role, face index)` pairs in face order.
    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = Vec::new();
        for (index, names) in self.face_roles.iter().enumerate() {
            for name in names {
                roles.push((name.clone(), index));
            }
        }
        roles
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        let edge = self.cache().edges.get(index)?;
        let circle = circle_of(&edge.curve)?;
        Some((
            pt(circle.center),
            circle.radius,
            principal_axis(dr(circle.normal)),
        ))
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        let edge = self.cache().edges.get(index)?;
        match edge.curve {
            CurveGeom::Segment { .. } | CurveGeom::Line(_) => Some((edge.start, edge.end)),
            _ => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        let edge = self.cache().edges.get(index)?;
        match &edge.curve {
            CurveGeom::Segment { .. } | CurveGeom::Line(_) => Some(EdgeGeometry3D::Line {
                start: edge.start,
                end: edge.end,
            }),
            CurveGeom::Circle(_) | CurveGeom::Arc(_) => {
                let circle = circle_of(&edge.curve)?;
                Some(EdgeGeometry3D::Arc {
                    center: pt(circle.center),
                    e1: dr(circle.x_axis),
                    e2: vc(circle.y_axis()),
                    radius: circle.radius,
                    start_angle: edge.range.0,
                    sweep: edge.range.1 - edge.range.0,
                })
            }
            _ => None,
        }
    }

    /// Display polyline of edge `index` in the rotated frame.
    pub fn edge_polyline(&self, index: usize, rotation: Mat3, deflection: f64) -> Vec<[f64; 3]> {
        let Some(edge) = self.cache().edges.get(index) else {
            return Vec::new();
        };
        sample_edge(
            &self.topology,
            edge.occurrence,
            Deflection::new(deflection, SUPPORT_ANGULAR),
        )
        .into_iter()
        .map(|point| rotation.mul_vec(pt(point)))
        .collect()
    }

    fn edge_support(&self, index: usize, direction: [f64; 3]) -> f64 {
        curve_support(&self.cache().edges[index], direction)
    }

    fn face_support(&self, index: usize, direction: [f64; 3]) -> f64 {
        let face = &self.cache().faces[index];
        let mut best = f64::NEG_INFINITY;
        for edge in &face.edges {
            best = best.max(self.edge_support(*edge, direction));
        }
        for point in &face.points {
            best = best.max(dotp(direction, *point));
        }
        if !face.triangles.is_empty() {
            if let Some(candidate) = interior_support_point(&face.surface, direction) {
                if point_in_triangles(candidate, &face.triangles, 4.0 * SUPPORT_DEFLECTION) {
                    best = best.max(dotp(direction, candidate));
                }
            }
        }
        best
    }

    /// Maximum of `direction . x` over the whole shape.
    pub fn support_value(&self, direction: [f64; 3]) -> f64 {
        let mut best = f64::NEG_INFINITY;
        for index in 0..self.cache().faces.len() {
            best = best.max(self.face_support(index, direction));
        }
        if best.is_finite() { best } else { 0.0 }
    }

    /// Point of the shape maximizing `direction . x`, from the dense sample
    /// set (edges, tessellation, analytic interior extremes).
    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let length = dotp(direction, direction).sqrt();
        if !(length > 0.0) {
            return self.mass_properties().centroid;
        }
        let mut best_value = f64::NEG_INFINITY;
        let mut best_point = self.cache().mass.centroid;
        let mut consider = |point: [f64; 3]| {
            let value = dotp(direction, point);
            if value > best_value {
                best_value = value;
                best_point = point;
            }
        };
        for face in &self.cache().faces {
            for point in &face.points {
                consider(*point);
            }
            if !face.triangles.is_empty() {
                if let Some(candidate) = interior_support_point(&face.surface, direction) {
                    if point_in_triangles(candidate, &face.triangles, 4.0 * SUPPORT_DEFLECTION) {
                        consider(candidate);
                    }
                }
            }
        }
        for edge in &self.cache().edges {
            consider(edge.start);
            consider(edge.end);
            match &edge.curve {
                CurveGeom::Segment { .. } | CurveGeom::Line(_) => {}
                CurveGeom::Circle(_) | CurveGeom::Arc(_) => {
                    let circle = circle_of(&edge.curve).expect("circle curve");
                    let x = dr(circle.x_axis);
                    let y = vc(circle.y_axis());
                    let phase = dotp(direction, y).atan2(dotp(direction, x));
                    let (t0, t1) = (edge.range.0.min(edge.range.1), edge.range.0.max(edge.range.1));
                    let k = ((t0 - phase) / TAU).ceil();
                    let t = phase + k * TAU;
                    if t <= t1 {
                        consider(pt(edge.curve.eval(t)));
                    }
                }
                other => {
                    for step in 0..=CURVE_SUPPORT_SAMPLES {
                        let s = step as f64 / CURVE_SUPPORT_SAMPLES as f64;
                        let t = edge.range.0 + (edge.range.1 - edge.range.0) * s;
                        consider(pt(other.eval(t)));
                    }
                }
            }
        }
        best_point
    }

    fn rotated_bounds_from<F: Fn([f64; 3]) -> f64>(rotation: Mat3, support: F) -> Bounds {
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis in 0..3 {
            let row = rotation.0[axis];
            let negated = [-row[0], -row[1], -row[2]];
            max[axis] = support(row);
            min[axis] = -support(negated);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        Self::rotated_bounds_from(rotation, |direction| self.support_value(direction))
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        Self::rotated_bounds_from(rotation, |direction| self.face_support(index, direction))
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        Self::rotated_bounds_from(rotation, |direction| self.edge_support(index, direction))
    }
}

fn surface_inverse(surface: &SurfaceGeom, point: Point3) -> Option<(f64, f64)> {
    surface.inverse(point)
}

// ---------------------------------------------------------------------------
// Canonical fingerprint
// ---------------------------------------------------------------------------

struct Canon(Vec<u8>);

impl Canon {
    fn tag(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
    }

    fn u(&mut self, value: usize) {
        self.0.extend_from_slice(&(value as u64).to_le_bytes());
    }

    fn f(&mut self, value: f64) {
        let value = if value == 0.0 { 0.0 } else { value };
        self.0.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    fn point(&mut self, value: Point3) {
        self.f(value.x);
        self.f(value.y);
        self.f(value.z);
    }

    fn direction(&mut self, value: Direction3) {
        let vector = value.as_vector();
        self.f(vector.x);
        self.f(vector.y);
        self.f(vector.z);
    }

    fn transform(&mut self, value: Transform3) {
        let (w, x, y, z) = value.rotation().components();
        for component in [w, x, y, z] {
            self.f(component);
        }
        let t = value.translation();
        self.f(t.x);
        self.f(t.y);
        self.f(t.z);
    }

    fn orientation(&mut self, value: Orientation) {
        self.u(match value {
            Orientation::Forward => 0,
            Orientation::Reversed => 1,
            Orientation::Internal => 2,
            Orientation::External => 3,
        });
    }

    fn surface(&mut self, surface: &SurfaceGeom) {
        match surface {
            SurfaceGeom::Plane(s) => {
                self.tag("plane");
                self.point(s.origin);
                self.direction(s.normal);
                self.direction(s.x_axis);
            }
            SurfaceGeom::Cylinder(s) => {
                self.tag("cylinder");
                self.point(s.origin);
                self.direction(s.axis);
                self.direction(s.x_axis);
                self.f(s.radius);
            }
            SurfaceGeom::Cone(s) => {
                self.tag("cone");
                self.point(s.apex);
                self.direction(s.axis);
                self.direction(s.x_axis);
                self.f(s.half_angle);
            }
            SurfaceGeom::Sphere(s) => {
                self.tag("sphere");
                self.point(s.center);
                self.direction(s.axis);
                self.direction(s.x_axis);
                self.f(s.radius);
            }
            SurfaceGeom::Torus(s) => {
                self.tag("torus");
                self.point(s.center);
                self.direction(s.axis);
                self.direction(s.x_axis);
                self.f(s.major_radius);
                self.f(s.minor_radius);
            }
            SurfaceGeom::Nurbs(s) => {
                self.tag("nurbs");
                let (du, dv) = s.degrees();
                self.u(du);
                self.u(dv);
                let (ku, kv) = s.knots();
                self.u(ku.len());
                for knot in ku {
                    self.f(*knot);
                }
                self.u(kv.len());
                for knot in kv {
                    self.f(*knot);
                }
                for row in s.control_points() {
                    self.u(row.len());
                    for point in row {
                        self.point(*point);
                    }
                }
                match s.weights() {
                    Some(weights) => {
                        self.tag("w");
                        for row in weights {
                            for weight in row {
                                self.f(*weight);
                            }
                        }
                    }
                    None => self.tag("nw"),
                }
            }
            SurfaceGeom::Helical(s) => {
                self.tag("helical");
                self.point(s.axis.origin);
                self.direction(s.axis.direction);
                self.direction(s.x_axis);
                self.f(s.radius);
                self.f(s.lead);
                self.f(s.handedness);
                self.f(s.height);
                for point in s.profile {
                    for coordinate in point {
                        self.f(coordinate);
                    }
                }
            }
        }
    }

    fn circle(&mut self, c: &cadpad_kernel::curves::Circle) {
        self.point(c.center);
        self.direction(c.normal);
        self.direction(c.x_axis);
        self.f(c.radius);
    }

    fn curve(&mut self, curve: &CurveGeom) {
        match curve {
            CurveGeom::Segment { start, end } => {
                self.tag("segment");
                self.point(*start);
                self.point(*end);
            }
            CurveGeom::Line(c) => {
                self.tag("line");
                self.point(c.origin);
                self.direction(c.direction);
            }
            CurveGeom::Circle(c) => {
                self.tag("circle");
                self.circle(c);
            }
            CurveGeom::Arc(c) => {
                self.tag("arc");
                self.circle(&c.circle);
                self.f(c.start_angle);
                self.f(c.sweep_angle);
            }
            CurveGeom::Ellipse(c) => {
                self.tag("ellipse");
                self.point(c.center);
                self.direction(c.normal);
                self.direction(c.x_axis);
                self.f(c.semi_major);
                self.f(c.semi_minor);
            }
            CurveGeom::Bezier(c) => {
                self.tag("bezier");
                for point in c.control_points() {
                    self.point(*point);
                }
                if let Some(weights) = c.weights() {
                    for weight in weights {
                        self.f(*weight);
                    }
                }
            }
            CurveGeom::BSpline(c) => {
                self.tag("bspline");
                self.u(c.degree());
                for knot in c.knots() {
                    self.f(*knot);
                }
                for point in c.control_points() {
                    self.point(*point);
                }
                if let Some(weights) = c.weights() {
                    for weight in weights {
                        self.f(*weight);
                    }
                }
            }
            CurveGeom::Helix(c) => {
                self.tag("helix");
                self.point(c.axis.origin);
                self.direction(c.axis.direction);
                self.direction(c.x_axis);
                self.f(c.radius);
                self.f(c.pitch);
            }
        }
    }
}

fn canonical_fingerprint(
    topology: &Topology,
    root: KShape,
    traversal: &cadpad_kernel::topology::Traversal,
    face_roles: &[Vec<String>],
) -> String {
    let mut position: BTreeMap<ShapeId, usize> = BTreeMap::new();
    for list in [
        &traversal.vertices,
        &traversal.edges,
        &traversal.wires,
        &traversal.faces,
        &traversal.shells,
        &traversal.solids,
        &traversal.compounds,
    ] {
        for (index, id) in list.iter().enumerate() {
            position.insert(*id, index);
        }
    }
    let at = |shape: KShape| position.get(&shape.id()).copied().unwrap_or(usize::MAX);
    let mut canon = Canon(Vec::new());
    canon.tag("cadpad-brep-v1");
    let identity = |canon: &mut Canon, child: KShape| {
        canon.u(at(child));
        canon.orientation(child.orientation());
        canon.transform(child.placement());
    };
    canon.tag("vertices");
    for id in &traversal.vertices {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        match topology.vertex_point(shape) {
            Some(point) => canon.point(point),
            None => canon.tag("?"),
        }
    }
    canon.tag("edges");
    for id in &traversal.edges {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        match edge_curve_geom(topology, shape) {
            Some(curve) => canon.curve(&curve),
            None => {
                canon.tag("opaque");
                if let (Some(curve), Some(range)) =
                    (topology.edge_curve(shape), topology.edge_parameter_range(shape))
                {
                    for step in 0..=8 {
                        let t = range.0 + (range.1 - range.0) * (step as f64 / 8.0);
                        canon.point(curve.point_at(t));
                    }
                }
            }
        }
        if let Some(range) = topology.edge_parameter_range(shape) {
            canon.f(range.0);
            canon.f(range.1);
        }
        if let Some((start, end)) = topology.edge_vertices(shape) {
            canon.u(at(start));
            canon.u(at(end));
        }
    }
    canon.tag("wires");
    for id in &traversal.wires {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        for edge in topology.wire_edges(shape).unwrap_or(&[]) {
            identity(&mut canon, *edge);
        }
        canon.tag("/");
    }
    canon.tag("faces");
    for (index, id) in traversal.faces.iter().enumerate() {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        match face_surface_geom(topology, shape) {
            Some(surface) => canon.surface(&surface),
            None => canon.tag("opaque"),
        }
        if let Some(outer) = topology.face_outer_wire(shape) {
            identity(&mut canon, outer);
        }
        for inner in topology.face_inner_wires(shape).unwrap_or(&[]) {
            identity(&mut canon, *inner);
        }
        canon.tag("roles");
        if let Some(roles) = face_roles.get(index) {
            for role in roles {
                canon.tag(role);
            }
        }
    }
    canon.tag("shells");
    for id in &traversal.shells {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        for face in topology.shell_faces(shape).unwrap_or(&[]) {
            identity(&mut canon, *face);
        }
        canon.tag("/");
    }
    canon.tag("solids");
    for id in &traversal.solids {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        for shell in topology.solid_shells(shape).unwrap_or(&[]) {
            identity(&mut canon, *shell);
        }
        canon.tag("/");
    }
    canon.tag("compounds");
    for id in &traversal.compounds {
        let shape = KShape::new(*id, Orientation::Forward, Transform3::IDENTITY);
        for child in topology.compound_children(shape).unwrap_or(&[]) {
            canon.u(topology.kind(child.id()).map(ShapeKind::rank).unwrap_or(u8::MAX) as usize);
            identity(&mut canon, *child);
        }
        canon.tag("/");
    }
    canon.tag("root");
    identity(&mut canon, root);
    sha256_hex(&canon.0)
}

// ---------------------------------------------------------------------------
// Boolean role propagation
// ---------------------------------------------------------------------------

/// Both operands of a boolean merged into one topology arena (the kernel
/// takes a single topology), with maps from combined face ids back to each
/// operand's face index.
#[derive(Clone, Debug)]
pub struct CombinedOperands {
    pub topology: Topology,
    pub a_root: KShape,
    pub b_root: KShape,
    /// Combined face id -> face index in operand A.
    pub a_faces: BTreeMap<ShapeId, usize>,
    /// Combined face id -> face index in operand B.
    pub b_faces: BTreeMap<ShapeId, usize>,
}

/// Merge `a` and `b` into one topology using [`Topology::append`]. Operand A
/// keeps its record ids; operand B's ids are shifted by the append offset.
pub fn combined_operands(a: &BrepShape, b: &BrepShape) -> CombinedOperands {
    let mut topology = a.topology.copy();
    let a_root = a.root;
    let b_root = topology.append(&b.topology, b.root);
    let a_faces = a
        .faces
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, index))
        .collect();
    let b_faces = b
        .faces
        .iter()
        .enumerate()
        .map(|(index, id)| (Topology::append_offset(b.root.id(), b_root.id(), *id), index))
        .collect();
    CombinedOperands {
        topology,
        a_root,
        b_root,
        a_faces,
        b_faces,
    }
}

/// Map every output face of a boolean back to its source face's roles through
/// the kernel's `face_origins`. The result is keyed by the result topology's
/// face ids, ready for [`BrepShape::new`]. Cut-tool faces keep the tool's
/// roles; split fragments of one face all inherit that face's roles.
pub fn roles_after_boolean(
    a: &BrepShape,
    b: &BrepShape,
    combined: &CombinedOperands,
    result: &BooleanResult,
) -> BTreeMap<ShapeId, Vec<String>> {
    let mut roles = BTreeMap::new();
    for origin in &result.face_origins {
        let inherited = match origin.operand {
            BooleanOperand::A => combined
                .a_faces
                .get(&origin.source_face)
                .and_then(|index| a.face_roles.get(*index)),
            BooleanOperand::B { .. } => combined
                .b_faces
                .get(&origin.source_face)
                .and_then(|index| b.face_roles.get(*index)),
        };
        if let Some(names) = inherited {
            roles.insert(origin.face, names.clone());
        }
    }
    roles
}

/// Tolerance used when comparing source and kernel face descriptions.
pub(crate) const MATCH_TOLERANCE: f64 = if TOL_MM > 1.0e-6 { TOL_MM } else { 1.0e-6 };

/// The tool of a hole-like cut. The faces it leaves behind are published under
/// the feature's own role names (`wall`, `floor`, ...), as they are when the
/// same cut is made analytically, so a reference keeps resolving whichever way
/// the solid is built. The primitive's names stay for documents that use them.
pub(crate) fn machined_cut_tool(
    tool: crate::primitives::Shape,
    feature_id: &str,
    aliases: &[(&str, &str)],
) -> crate::primitives::Shape {
    let Some(brep) = crate::brep_build::to_brep(&tool) else {
        return tool;
    };
    let aliases = aliases
        .iter()
        .map(|(from, to)| (format!("{feature_id}/{from}"), format!("{feature_id}/{to}")))
        .collect::<Vec<_>>();
    crate::primitives::Shape::Brep(Box::new(brep.with_role_aliases(&aliases)))
}

/// Execute a B-rep boolean operation between two shapes using `cadpad-kernel`.
///
/// Converts both operands via [`crate::brep_build::to_brep`], merges them into
/// one [`Topology`], runs [`cadpad_kernel::boolean::boolean_solids`], and maps
/// persistent face roles onto the resulting [`BrepShape`].
pub fn brep_boolean(
    existing: &crate::primitives::Shape,
    tool: &crate::primitives::Shape,
    op: cadpad_kernel::boolean::BooleanOp,
    feature_id: &str,
) -> Result<crate::primitives::Shape, WorkerError> {
    let Some(a) = crate::brep_build::to_brep(existing) else {
        if let crate::primitives::Shape::Compound(compound) = existing {
            if !compound.cuts.is_empty() {
                if let Some(cause) = crate::brep_build::explain_compound_cut_failure(compound) {
                    return Err(cause);
                }
            }
        }
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` boolean operates on a {}; it cannot be converted to a B-rep solid by the candidate kernel",
                existing.kind()
            ),
        )
        .feature(feature_id));
    };
    // A faceted loft or a straight extrude is rebuilt with corners that lie
    // on the other solid's surfaces to within rounding placed exactly on them.
    let healed = match tool {
        crate::primitives::Shape::Loft(loft) => crate::brep_build::heal_loft_against(loft, &a)
            .map(crate::primitives::Shape::Loft),
        crate::primitives::Shape::Extrude(extrude) => {
            crate::brep_build::heal_extrude_against(extrude, &a)
                .map(crate::primitives::Shape::Extrude)
        }
        _ => None,
    };
    let tool = healed.as_ref().unwrap_or(tool);
    let Some(b) = crate::brep_build::to_brep(tool) else {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` boolean tool `{}` cannot be converted to a B-rep solid by the candidate kernel",
                tool.kind()
            ),
        )
        .feature(feature_id));
    };
    let brep = brep_boolean_from_breps(&a, &b, op, feature_id)?;
    Ok(crate::primitives::Shape::Brep(Box::new(brep)))
}

/// Chain a boolean on already converted operands without eagerly recomputing
/// exact mass properties, face integrals and tessellation for the intermediate
/// result. Those caches are initialized on demand if a caller queries them.
pub(crate) fn brep_boolean_intermediate(
    a: &BrepShape,
    b: &BrepShape,
    op: cadpad_kernel::boolean::BooleanOp,
    feature_id: &str,
) -> Result<BrepShape, WorkerError> {
    brep_boolean_from_breps(a, b, op, feature_id)
}

fn brep_boolean_from_breps(
    a: &BrepShape,
    b: &BrepShape,
    op: cadpad_kernel::boolean::BooleanOp,
    feature_id: &str,
) -> Result<BrepShape, WorkerError> {
    try_brep_boolean(a, b, op, feature_id)?.ok_or_else(|| {
        WorkerError::new(
            "BUILD_FAILED",
            format!(
                "Feature `{feature_id}` boolean {} produced an empty solid",
                op.name()
            ),
        )
        .feature(feature_id)
    })
}

/// Bounds of the part of `solid` that lies inside `region`, or `None` when
/// they share no volume.
pub(crate) fn bounds_inside(
    solid: &crate::primitives::Shape,
    region: &crate::primitives::Shape,
    feature_id: &str,
) -> Result<Option<Bounds>, WorkerError> {
    let convert = |shape: &crate::primitives::Shape| {
        crate::brep_build::to_brep(shape).ok_or_else(|| {
            WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` operates on a {}; it cannot be converted to a B-rep solid by the candidate kernel",
                    shape.kind()
                ),
            )
            .feature(feature_id)
        })
    };
    let shared = try_brep_boolean(
        &convert(solid)?,
        &convert(region)?,
        cadpad_kernel::boolean::BooleanOp::Common,
        feature_id,
    )?;
    Ok(shared.map(|shared| crate::primitives::Shape::Brep(Box::new(shared)).bounds()))
}

/// Volume shared by `a` and `b`, with `b` turned and then moved into the frame
/// of `a`. 0 when they share none.
pub(crate) fn common_volume(
    a: &crate::primitives::Shape,
    b: &crate::primitives::Shape,
    rotation: Mat3,
    translation: [f64; 3],
) -> Result<f64, WorkerError> {
    let unsupported = |shape: &crate::primitives::Shape| {
        WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!("a {} cannot be converted to a solid", shape.kind()),
        )
    };
    let a_solid = crate::brep_build::to_brep(a).ok_or_else(|| unsupported(a))?;
    let b_solid = crate::brep_build::to_placed_brep(b, rotation, translation)
        .ok_or_else(|| unsupported(b))?;
    let shared = try_brep_boolean(
        &a_solid,
        &b_solid,
        cadpad_kernel::boolean::BooleanOp::Common,
        "interference",
    )?;
    Ok(shared.map_or(0.0, |shared| shared.volume()))
}

/// Run a boolean on converted operands; `None` is an empty result.
fn try_brep_boolean(
    a: &BrepShape,
    b: &BrepShape,
    op: cadpad_kernel::boolean::BooleanOp,
    feature_id: &str,
) -> Result<Option<BrepShape>, WorkerError> {
    let combined = combined_operands(a, b);
    let _ = cadpad_kernel::boolean::take_boolean_stage_times();
    let started = Instant::now();
    let boolean = cadpad_kernel::boolean::boolean_solids(
        &combined.topology,
        combined.a_root,
        combined.b_root,
        op,
    );
    let total_ns = started.elapsed().as_nanos();
    let stages = cadpad_kernel::boolean::take_boolean_stage_times();
    record_boolean_profile(total_ns, stages);
    let (assembly_ns, orient_ns, plan_ns, commit_ns) =
        cadpad_kernel::stitching::take_stitch_stage_times();
    let add = |counter: &AtomicU64, value: u128| {
        counter.fetch_add(value.min(u64::MAX as u128) as u64, Ordering::Relaxed);
    };
    add(&STITCH_ASSEMBLY_NANOS, assembly_ns);
    add(&STITCH_ORIENT_NANOS, orient_ns);
    add(&STITCH_PLAN_NANOS, plan_ns);
    add(&STITCH_COMMIT_NANOS, commit_ns);
    let result = boolean.map_err(|error| {
        let code = if matches!(
            error,
            cadpad_kernel::boolean::BooleanError::UnsupportedSurface(_)
        ) {
            "UNSUPPORTED_OPERATION"
        } else {
            "BUILD_FAILED"
        };
        WorkerError::new(
            code,
            format!(
                "Feature `{feature_id}` boolean {} failed: {error}",
                op.name()
            ),
        )
        .feature(feature_id)
    })?;
    let roles = roles_after_boolean(a, b, &combined, &result);
    let Some(root) = result.shape else {
        return Ok(None);
    };
    BrepShape::new_intermediate(feature_id, result.topology, root, roles).map(Some)
}

/// Split `existing` by `tool` into `Cut` (`A \ B`) and `Common` (`A ∩ B`)
/// pieces using `cadpad-kernel`.
pub fn brep_split_by_tool(
    existing: &crate::primitives::Shape,
    tool: &crate::primitives::Shape,
    feature_id: &str,
) -> Result<crate::primitives::Shape, WorkerError> {
    use cadpad_kernel::boolean::BooleanOp;
    let cut = brep_boolean(existing, tool, BooleanOp::Cut, feature_id);
    let common = brep_boolean(existing, tool, BooleanOp::Common, feature_id);
    match (cut, common) {
        (Ok(a), Ok(b)) => Ok(crate::primitives::Shape::Compound(
            crate::compound::CompoundShape::new(vec![a, b]),
        )),
        (Ok(a), Err(_)) => Ok(a),
        (Err(_), Ok(b)) => Ok(b),
        (Err(err), Err(_)) => Err(err),
    }
}

/// Split `existing` by an arbitrary plane using a half-space box tool.
pub fn brep_split_by_plane(
    existing: &crate::primitives::Shape,
    origin: [f64; 3],
    normal: [f64; 3],
    feature_id: &str,
) -> Result<crate::primitives::Shape, WorkerError> {
    let n = unit(normal);
    let bounds = existing.bounds();
    let dx = bounds.max[0] - bounds.min[0];
    let dy = bounds.max[1] - bounds.min[1];
    let dz = bounds.max[2] - bounds.min[2];
    let span = (dx * dx + dy * dy + dz * dz).sqrt().max(10.0) * 4.0;
    let center = [
        0.5 * (bounds.min[0] + bounds.max[0]),
        0.5 * (bounds.min[1] + bounds.max[1]),
        0.5 * (bounds.min[2] + bounds.max[2]),
    ];
    let dist_from_origin = dotp(subp(center, origin), n);
    let box_half = span + dist_from_origin.abs();
    let ref_vec = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = unit(crossp(ref_vec, n));
    let v = unit(crossp(n, u));
    let rotation = Mat3([
        [u[0], v[0], n[0]],
        [u[1], v[1], n[1]],
        [u[2], v[2], n[2]],
    ]);
    let half_space = crate::primitives::Shape::Transformed(Box::new(
        crate::transform::TransformedShape::wrap(
            crate::primitives::Shape::Box(crate::geometry::BoxShape {
                min: [-box_half, -box_half, 0.0],
                max: [box_half, box_half, box_half * 2.0],
                feature_id: feature_id.to_owned(),
            }),
            rotation,
            origin,
        ),
    ));
    brep_split_by_tool(existing, &half_space, feature_id)
}

/// Surface and curve type names that a snapshot may contain.
const TYPE_NAMES: [&str; 9] = [
    "PLANE", "CYLINDER", "CONE", "SPHERE", "TORUS", "BSPLINE", "LINE", "CIRCLE", "ELLIPSE",
];

fn write_type_name(name: &str, out: &mut Vec<u8>) -> Option<()> {
    let index = TYPE_NAMES.iter().position(|known| *known == name)?;
    out.push(u8::try_from(index).ok()?);
    Some(())
}

fn read_type_name(input: &mut Reader<'_>) -> Option<&'static str> {
    TYPE_NAMES.get(usize::from(u8::read(input)?)).copied()
}

impl Snapshot for FaceInfo {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        let Self {
            surface_type,
            type_code,
            area,
            perimeter,
            curved_perimeter,
            center,
            normal,
            radius,
            bottom_radius,
            top_radius,
        } = self;
        write_type_name(surface_type, out)?;
        type_code.write(out)?;
        area.write(out)?;
        perimeter.write(out)?;
        curved_perimeter.write(out)?;
        center.write(out)?;
        normal.write(out)?;
        radius.write(out)?;
        bottom_radius.write(out)?;
        top_radius.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            surface_type: read_type_name(input)?,
            type_code: Snapshot::read(input)?,
            area: Snapshot::read(input)?,
            perimeter: Snapshot::read(input)?,
            curved_perimeter: Snapshot::read(input)?,
            center: Snapshot::read(input)?,
            normal: Snapshot::read(input)?,
            radius: Snapshot::read(input)?,
            bottom_radius: Snapshot::read(input)?,
            top_radius: Snapshot::read(input)?,
        })
    }
}

impl Snapshot for EdgeInfo {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        let Self {
            curve_type,
            type_code,
            length,
            center,
            radius,
        } = self;
        write_type_name(curve_type, out)?;
        type_code.write(out)?;
        length.write(out)?;
        center.write(out)?;
        radius.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            curve_type: read_type_name(input)?,
            type_code: Snapshot::read(input)?,
            length: Snapshot::read(input)?,
            center: Snapshot::read(input)?,
            radius: Snapshot::read(input)?,
        })
    }
}

cadpad_kernel::snapshot_struct!(MassProperties {
    volume,
    area,
    centroid,
    inertia,
});
cadpad_kernel::snapshot_struct!(EdgeCache {
    occurrence,
    curve,
    range,
    start,
    end,
    info,
});
cadpad_kernel::snapshot_struct!(FaceCache {
    surface,
    edges,
    points,
    triangles,
    info,
});
cadpad_kernel::snapshot_struct!(BrepCache {
    mass,
    faces,
    edges,
    fingerprint,
    solids,
    shells,
});

/// Stores the exact properties with the solid, so a reused part skips
/// integration and tessellation too.
impl Snapshot for BrepShape {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        let Self {
            feature_id,
            topology,
            root,
            faces,
            edges,
            face_roles,
            cache,
        } = self;
        feature_id.write(out)?;
        topology.write(out)?;
        root.write(out)?;
        faces.write(out)?;
        edges.write(out)?;
        face_roles.write(out)?;
        cache.get()?.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            feature_id: Snapshot::read(input)?,
            topology: Snapshot::read(input)?,
            root: Snapshot::read(input)?,
            faces: Snapshot::read(input)?,
            edges: Snapshot::read(input)?,
            face_roles: Snapshot::read(input)?,
            cache: OnceLock::from(BrepCache::read(input)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principal_axis_picks_dominant_component() {
        assert_eq!(principal_axis([0.1, -0.9, 0.2]), Axis::NegY);
        assert_eq!(principal_axis([0.0, 0.0, 1.0]), Axis::Z);
    }

    #[test]
    fn intermediate_booleans_defer_exact_caches_until_a_geometric_query() {
        let box_shape = |feature_id: &str, min: [f64; 3], max: [f64; 3]| {
            crate::primitives::Shape::Box(crate::geometry::BoxShape {
                min,
                max,
                feature_id: feature_id.to_owned(),
            })
        };
        let base = crate::brep_build::to_brep(&box_shape(
            "base",
            [0.0, 0.0, 0.0],
            [10.0, 10.0, 10.0],
        ))
        .unwrap();
        let top = crate::brep_build::to_brep(&box_shape(
            "top",
            [0.0, 0.0, 5.0],
            [10.0, 10.0, 15.0],
        ))
        .unwrap();
        let first = brep_boolean_intermediate(
            &base,
            &top,
            cadpad_kernel::boolean::BooleanOp::Cut,
            "top",
        )
        .unwrap();
        assert!(first.cache.get().is_none());

        let left = crate::brep_build::to_brep(&box_shape(
            "left",
            [0.0, 0.0, 0.0],
            [5.0, 10.0, 10.0],
        ))
        .unwrap();
        let second = brep_boolean_intermediate(
            &first,
            &left,
            cadpad_kernel::boolean::BooleanOp::Cut,
            "left",
        )
        .unwrap();
        assert!(second.cache.get().is_none());
        assert!((second.volume() - 250.0).abs() < 1.0e-9);
        assert!(second.cache.get().is_some());
    }

    #[test]
    fn circle_support_respects_arc_range() {
        let circle = cadpad_kernel::curves::Circle::with_x_axis(
            Point3::ORIGIN,
            Direction3::Z,
            Direction3::X,
            2.0,
        )
        .expect("circle");
        let mut scratch = Topology::new();
        let vertex = scratch.add_vertex(Point3::ORIGIN);
        let edge = EdgeCache {
            occurrence: vertex,
            curve: CurveGeom::Circle(circle),
            range: (0.0, 1.0),
            start: pt(circle.eval(0.0)),
            end: pt(circle.eval(1.0)),
            info: edge_info_for(
                &CurveGeom::Circle(circle),
                (0.0, 1.0),
                pt(circle.eval(0.0)),
                pt(circle.eval(1.0)),
                2.0,
            ),
        };
        // +x extreme is at t = 0 (inside the range).
        assert!((curve_support(&edge, [1.0, 0.0, 0.0]) - 2.0).abs() < 1.0e-12);
        // -x extreme (t = pi) is outside [0, 1]; the arc endpoint wins.
        let value = curve_support(&edge, [-1.0, 0.0, 0.0]);
        assert!((value - (-2.0 * 0.0f64.cos()).max(-2.0 * 1.0f64.cos())).abs() < 1.0e-12);
    }
}
