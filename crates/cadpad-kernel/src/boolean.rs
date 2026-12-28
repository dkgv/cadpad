//! BRep boolean operations (M5.2–M5.6).
//!
//! Implements general planar-face BRep booleans (`Fuse`, `Cut`, `Common`)
//! over [`Topology`] solids:
//!
//! - **M5.2**: Two-level BVH (`spatial::Bvh`) face–face and edge–face
//!   candidate discovery with F2 tolerance expansion.
//! - **M5.3**: Surface–surface intersection (`intersect_surfaces`), curve
//!   clipping to trimmed face domains, shared vertex merging within F2
//!   tolerance, and single-pass edge splitting reused across adjacent faces.
//! - **M5.4**: 2D parameter-space planar arrangement splitting into oriented
//!   fragments with hole nesting.
//! - **M5.5**: Connected-region grouping, interior sampling with
//!   [`Classifier`] (T7), flood-fill classification (`IN`/`OUT`/`ON`), and
//!   second-sample verification (`BOOLEAN_CLASSIFICATION_AMBIGUOUS` on conflict).
//! - **M5.6**: Boolean selection table, sewing with [`Stitcher`] (T8) into
//!   shells/solids with void assignment, and validation with
//!   [`ValidityChecker`] (T5).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

static BOOLEAN_VALIDATION_ENABLED: AtomicBool = AtomicBool::new(true);

/// Controls intermediate validation while a worker chains booleans. Callers
/// must validate the final result before publishing.
pub fn set_boolean_validation_enabled(enabled: bool) -> bool {
    BOOLEAN_VALIDATION_ENABLED.swap(enabled, Ordering::Relaxed)
}

pub fn validate_boolean_result(
    topology: &crate::topology::Topology,
    root: crate::topology::Shape,
) -> Result<(), BooleanError> {
    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    let pcurves = topology.validity_pcurves();
    let members = topology.kind(root.id()) == Some(ShapeKind::Compound);
    let strict = ValidityChecker::with_pcurves(topology, &pcurves)
        .with_tolerance(tol)
        .validate_members(members);
    let Err(error) = strict else {
        return Ok(());
    };
    // A boolean that only succeeded on the coarse retry rung produced its
    // result at that tolerance; the final check accepts what the boolean
    // itself accepted, and reports the strict failure otherwise.
    if ValidityChecker::with_pcurves(topology, &pcurves)
        .with_tolerance(COARSE_BOOLEAN_TOLERANCE_MM)
        .validate_members(members)
        .is_ok()
    {
        return Ok(());
    }
    Err(error.into())
}

static BOOLEAN_EXTRACT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_FIT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_AABB_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_BOUNDS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_EXTRACT_FIT_COUNT: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_INTERSECTION_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_ROOTS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_PAIRS_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_CANON_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_SPLIT_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_CLASSIFY_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_STITCH_NANOS: AtomicU64 = AtomicU64::new(0);
static BOOLEAN_VALIDATION_NANOS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub struct BooleanStageTimes {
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
    pub validation_ns: u128,
}

/// Returns accumulated stage nanoseconds since the last call and resets the
/// counters. Atomic counters aggregate parallel deferred compound conversions
/// performed by the worker.
pub fn take_boolean_stage_times() -> BooleanStageTimes {
    BooleanStageTimes {
        extract_ns: BOOLEAN_EXTRACT_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_fit_ns: BOOLEAN_EXTRACT_FIT_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_aabb_ns: BOOLEAN_EXTRACT_AABB_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_bounds_ns: BOOLEAN_EXTRACT_BOUNDS_NANOS.swap(0, Ordering::Relaxed) as u128,
        extract_fit_count: BOOLEAN_EXTRACT_FIT_COUNT.swap(0, Ordering::Relaxed),
        intersection_ns: BOOLEAN_INTERSECTION_NANOS.swap(0, Ordering::Relaxed) as u128,
        roots_ns: BOOLEAN_ROOTS_NANOS.swap(0, Ordering::Relaxed) as u128,
        pairs_ns: BOOLEAN_PAIRS_NANOS.swap(0, Ordering::Relaxed) as u128,
        canon_ns: BOOLEAN_CANON_NANOS.swap(0, Ordering::Relaxed) as u128,
        split_ns: BOOLEAN_SPLIT_NANOS.swap(0, Ordering::Relaxed) as u128,
        classification_ns: BOOLEAN_CLASSIFY_NANOS.swap(0, Ordering::Relaxed) as u128,
        stitching_ns: BOOLEAN_STITCH_NANOS.swap(0, Ordering::Relaxed) as u128,
        validation_ns: BOOLEAN_VALIDATION_NANOS.swap(0, Ordering::Relaxed) as u128,
    }
}

fn record_stage_nanos(counter: &AtomicU64, nanos: u128) {
    counter.fetch_add(nanos.min(u64::MAX as u128) as u64, Ordering::Relaxed);
}

fn record_stitch_nanos(nanos: u128) {
    record_stage_nanos(&BOOLEAN_STITCH_NANOS, nanos);
}

fn record_validation_nanos(nanos: u128) {
    record_stage_nanos(&BOOLEAN_VALIDATION_NANOS, nanos);
}

use crate::boolean_geom::{
    BoundedSurf, WCurve, WSurf, CurveSamples, crossing_cylinder_curves, curve_curve_points_sampled, curve_surface_roots,
    fit_pcurve, refit_intersection_curve, uv_tol,
};
use crate::classification::{ClassificationError, Classifier, PointClass};
use crate::curves::Line;
use crate::geom::{
    CurveGeom, SurfaceGeom, curve_handle, edge_curve_geom, face_surface_geom, surface_handle,
};
use crate::intersection::{
    AnalyticCurve, AnalyticSurface, GeneralSurfaceIntersection, SurfaceOverlap,
    SurfaceSurfaceIntersection, intersect_general_surfaces, intersect_surfaces,
};
use crate::math::{Aabb2, Aabb3, Direction3, Point2, Point3, Transform3, Vector2, Vector3};
use crate::meshing::{Deflection, mesh_planar_polygon};
use crate::predicates::{PointLocation, point_in_polygon};
use crate::spatial::{Bvh, expand_aabb};
use crate::stitching::{EdgeFragment, FaceFragment, StitchError, Stitcher};
use crate::surfaces::{ParameterCurve, Plane};
use crate::tolerance::{
    ANGULAR_TOLERANCE_RAD, CONE_AXIS_CLEARANCE_MM, CONFUSION_TOLERANCE_MM,
    MAX_ENTITY_TOLERANCE_MM, NEAR_COPLANAR_MAX_SINE, RAY_GRAZING_COSINE_TOLERANCE,
    SPATIAL_GRID_MIN_CELL_MM, UV_VERTEX_MATCH,
};
use crate::topology::{
    Orientation, PlanarSurface, Shape, ShapeId, ShapeKind, SurfaceHandle, Topology,
    TopologyError,
};
use crate::validity::{ValidityChecker, ValidityFailure};

/// Boolean coordinate tolerance scale. Legacy millimetre coordinates can
/// produce sub-micron sliver edges at near-coincident boundaries; merging
/// vertices within this small multiple of F2 confusion keeps those boolean
/// results topologically closed while staying well inside the accumulated
/// entity tolerance growth policy.
const BOOLEAN_TOLERANCE_FACTOR: f64 = 16.0;
/// Last-resort curved boolean tolerance: above the UV arrangement's node
/// merge distance ([`uv_tol`]), so no node merges vertices the 3D vertex map
/// keeps apart.
const COARSE_BOOLEAN_TOLERANCE_MM: f64 = CONFUSION_TOLERANCE_MM * 200.0;

/// Supported boolean operations on solids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BooleanOp {
    /// Union (`A ∪ B`).
    Fuse,
    /// Difference (`A \ B`).
    Cut,
    /// Intersection (`A ∩ B`).
    Common,
}

impl BooleanOp {
    /// Stable lower-case name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fuse => "fuse",
            Self::Cut => "cut",
            Self::Common => "common",
        }
    }
}

/// Errors returned by the BRep boolean pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum BooleanError {
    /// Underlying topology error.
    Topology(TopologyError),
    /// Sewing / stitching failure (T8).
    Stitch(StitchError),
    /// Point-in-solid classification failure (T7).
    Classification(ClassificationError),
    /// Validity check failure (T5).
    Validity(ValidityFailure),
    /// Two interior samples on the same connected region disagreed, or ray
    /// classification was ambiguous.
    AmbiguousClassification {
        /// Human-readable detail.
        detail: String,
    },
    /// Input shape contained no faces or was not a solid/shell.
    EmptyInput(ShapeId),
    /// A face had a non-planar or missing supporting surface.
    UnsupportedSurface(ShapeId),
}

impl BooleanError {
    /// Machine-readable error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Topology(_) => "BOOLEAN_TOPOLOGY_ERROR",
            Self::Stitch(_) => "BOOLEAN_STITCH_ERROR",
            Self::Classification(_) => "BOOLEAN_CLASSIFICATION_ERROR",
            Self::Validity(_) => "BOOLEAN_VALIDITY_ERROR",
            Self::AmbiguousClassification { .. } => "BOOLEAN_CLASSIFICATION_AMBIGUOUS",
            Self::EmptyInput(_) => "BOOLEAN_EMPTY_INPUT",
            Self::UnsupportedSurface(_) => "BOOLEAN_UNSUPPORTED_SURFACE",
        }
    }
}

impl fmt::Display for BooleanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Topology(err) => write!(f, "{}: {}", self.code(), err),
            Self::Stitch(err) => write!(f, "{}: {}", self.code(), err),
            Self::Classification(err) => write!(f, "{}: {}", self.code(), err),
            Self::Validity(err) => write!(f, "{}: {}", self.code(), err),
            Self::AmbiguousClassification { detail } => write!(f, "{}: {}", self.code(), detail),
            Self::EmptyInput(id) => write!(f, "{}: shape {:?} has no faces", self.code(), id),
            Self::UnsupportedSurface(id) => {
                write!(f, "{}: face {:?} is not planar", self.code(), id)
            }
        }
    }
}

impl std::error::Error for BooleanError {}

impl From<TopologyError> for BooleanError {
    fn from(value: TopologyError) -> Self {
        Self::Topology(value)
    }
}

impl From<StitchError> for BooleanError {
    fn from(value: StitchError) -> Self {
        Self::Stitch(value)
    }
}

impl From<ClassificationError> for BooleanError {
    fn from(value: ClassificationError) -> Self {
        Self::Classification(value)
    }
}

impl From<ValidityFailure> for BooleanError {
    fn from(value: ValidityFailure) -> Self {
        Self::Validity(value)
    }
}

/// Output of [`boolean_solids`].
#[derive(Clone, Debug)]
pub struct BooleanResult {
    /// Clean resulting topology arena with G7 pcurves attached.
    pub topology: Topology,
    /// Primary result shape (`Solid` for 1 solid, `Compound` for >1 solids,
    /// `None` when empty).
    pub shape: Option<Shape>,
    /// Resulting solids (0, 1, or more).
    pub solids: Vec<Shape>,
    /// All closed shells (outer and void).
    pub shells: Vec<Shape>,
    /// Provenance of every face in `topology` reachable from `shape`, in
    /// output traversal order (D3 / M5.7). Every output face has exactly one
    /// entry. Callers map persistent roles through this.
    pub face_origins: Vec<FaceOrigin>,
}

/// Which input of a boolean an output face came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BooleanOperand {
    /// First operand (`solid_a`, or the batch-cut target).
    A,
    /// Second operand (`solid_b`), or batch-cut tool `index`.
    B { index: usize },
}

/// Provenance of one output face of a boolean (M5.7 history record).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaceOrigin {
    /// Face record in [`BooleanResult::topology`].
    pub face: ShapeId,
    /// Operand the face was cut from.
    pub operand: BooleanOperand,
    /// Face record in the input topology the fragment lies on.
    pub source_face: ShapeId,
    /// True when the fragment's orientation is reversed relative to the
    /// source face (cut tool faces bounding the removed material).
    pub reversed: bool,
}

/// Strategy controlling intersection discovery and fragment classification
/// in [`boolean_solids_with_strategy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BooleanStrategy {
    /// Standard M5.2–M5.6 pipeline: exact BVH + SSI + global `Classifier` (T7).
    Global,
    /// P10 (Liang et al. 2025): cluster fragments around cut edges, build
    /// intersection segment graph, classify locally from dihedral orientation,
    /// and fall back to global `Classifier` for ambiguous/disconnected regions.
    LocalClassification,
    /// P11: coarse face tessellation, triangle–triangle intersection seeding,
    /// Newton projection onto exact surfaces, and conservative fallback to
    /// exact SSI when unresolved.
    MeshSeeded,
}

/// Default tool-count threshold at which [`boolean_batch_cut`] switches from
/// sequential [`boolean_solids`] calls to single-pass batched splitting and
/// classification.
///
/// Calibrated from the P6 crossover benchmark in `docs/kernel-experiments/P6.md`.
pub const DEFAULT_BATCH_CROSSOVER_THRESHOLD: usize = 3;

/// Policy controlling sequential vs. batched execution in [`boolean_batch_cut`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchPolicy {
    /// Minimum number of tools required to engage single-pass batched execution.
    pub crossover_threshold: usize,
}

impl BatchPolicy {
    /// Force sequential pairwise booleans (for benchmarking / A–B comparison).
    pub const SEQUENTIAL: Self = Self {
        crossover_threshold: usize::MAX,
    };

    /// Force single-pass batched execution whenever `tools.len() >= 2`.
    pub const BATCHED: Self = Self {
        crossover_threshold: 2,
    };
}

impl Default for BatchPolicy {
    fn default() -> Self {
        Self {
            crossover_threshold: DEFAULT_BATCH_CROSSOVER_THRESHOLD,
        }
    }
}

/// Execute a boolean operation (`Fuse`, `Cut`, or `Common`) on two solids
/// in `topo` using [`BooleanStrategy::Global`].
pub fn boolean_solids(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
) -> Result<BooleanResult, BooleanError> {
    boolean_solids_with_strategy(topo, solid_a, solid_b, op, BooleanStrategy::Global)
}

/// Execute a boolean operation (`Fuse`, `Cut`, or `Common`) on two solids
/// in `topo` using the specified [`BooleanStrategy`].
pub fn boolean_solids_with_strategy(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
    strategy: BooleanStrategy,
) -> Result<BooleanResult, BooleanError> {
    if matches!(op, BooleanOp::Cut | BooleanOp::Common)
        && let (Some(aabb_a), Some(aabb_b)) =
            (shape_aabb(topo, solid_a), shape_aabb(topo, solid_b))
        && !aabb_interiors_overlap(aabb_a, aabb_b)
    {
        return if op == BooleanOp::Cut {
            passthrough_with_origins(topo, solid_a, BooleanOperand::A)
        } else {
            Ok(empty_boolean_result())
        };
    }
    if let Some(result) = boolean_compound_operands(topo, solid_a, solid_b, op, strategy)? {
        return Ok(result);
    }
    if !solid_is_planar(topo, solid_a) || !solid_is_planar(topo, solid_b) {
        return boolean_solids_curved(topo, solid_a, solid_b, op);
    }

    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    let mut vmap = SharedVertexMap::new(tol);

    let mut solid_a_data = extract_solid_data(topo, solid_a, &mut vmap, tol)?;
    let mut solid_b_data = extract_solid_data(topo, solid_b, &mut vmap, tol)?;

    // M5.2: Two-level BVH candidate discovery (face-face and edge-face).
    let face_boxes_a: Vec<Aabb3> = solid_a_data.faces.iter().map(|f| f.aabb).collect();
    let face_boxes_b: Vec<Aabb3> = solid_b_data.faces.iter().map(|f| f.aabb).collect();

    let bvh_faces_a = Bvh::build_with_tolerance(&face_boxes_a, tol);
    let bvh_faces_b = Bvh::build_with_tolerance(&face_boxes_b, tol);

    let mut face_pairs = Vec::new();
    for (fa_idx, fa) in solid_a_data.faces.iter().enumerate() {
        let candidates = bvh_faces_b.query_box(expand_aabb(fa.aabb, tol));
        for fb_idx in candidates {
            face_pairs.push((fa_idx, fb_idx));
        }
    }

    // Also discover edge-face candidates so any vertex/edge touching a face
    // interior is registered in the shared vertex map.
    imprint_edge_points_between_solids(
        &solid_a_data,
        &solid_b_data,
        &bvh_faces_a,
        &bvh_faces_b,
        &mut vmap,
        tol,
    );

    // M5.3: Surface-surface intersection and clipping to trimmed face domains.
    let mut imprints_a: Vec<Vec<(usize, usize)>> = vec![Vec::new(); solid_a_data.faces.len()];
    let mut imprints_b: Vec<Vec<(usize, usize)>> = vec![Vec::new(); solid_b_data.faces.len()];

    match strategy {
        BooleanStrategy::Global | BooleanStrategy::LocalClassification => {
            intersect_face_pairs_exact(
                &solid_a_data,
                &solid_b_data,
                &face_pairs,
                &mut imprints_a,
                &mut imprints_b,
                &mut vmap,
                tol,
            );
        }
        BooleanStrategy::MeshSeeded => {
            intersect_face_pairs_mesh_seeded(
                &solid_a_data,
                &solid_b_data,
                &face_pairs,
                &mut imprints_a,
                &mut imprints_b,
                &mut vmap,
                tol,
            );
        }
    }

    // M5.3: Split existing edges once and reuse across adjacent faces.
    split_solid_edges(&mut solid_a_data, &vmap, tol);
    split_solid_edges(&mut solid_b_data, &vmap, tol);

    // M5.4: Split each face in parameter space into oriented fragments.
    let frags_a = split_solid_faces(&solid_a_data, &imprints_a, &mut vmap, tol)?;
    let frags_b = split_solid_faces(&solid_b_data, &imprints_b, &mut vmap, tol)?;

    // M5.5 / P10: Classify fragments against the partner solid.
    let (classes_a, classes_b) = match strategy {
        BooleanStrategy::LocalClassification => {
            let classes_a = classify_fragments_local(
                &frags_a,
                &solid_a_data.faces,
                &solid_b_data.faces,
                topo,
                solid_b,
                &solid_b_data,
                &vmap,
                tol,
            )?;
            let classes_b = classify_fragments_local(
                &frags_b,
                &solid_b_data.faces,
                &solid_a_data.faces,
                topo,
                solid_a,
                &solid_a_data,
                &vmap,
                tol,
            )?;
            (classes_a, classes_b)
        }
        BooleanStrategy::Global | BooleanStrategy::MeshSeeded => {
            let (cls_topo_b, cls_solid_b) = if has_non_identity_placement(topo, solid_b) {
                let (t, s) = build_world_solid_for_classifier(&solid_b_data, &vmap)?;
                (Some(t), s)
            } else {
                (None, solid_b)
            };
            let classifier_b =
                Classifier::new(cls_topo_b.as_ref().unwrap_or(topo)).with_tolerance(tol);
            let classes_a = classify_fragments(
                &frags_a,
                &solid_a_data.faces,
                &solid_b_data.faces,
                cls_solid_b,
                &classifier_b,
                &vmap,
                tol,
            )?;

            let (cls_topo_a, cls_solid_a) = if has_non_identity_placement(topo, solid_a) {
                let (t, s) = build_world_solid_for_classifier(&solid_a_data, &vmap)?;
                (Some(t), s)
            } else {
                (None, solid_a)
            };
            let classifier_a =
                Classifier::new(cls_topo_a.as_ref().unwrap_or(topo)).with_tolerance(tol);
            let classes_b = classify_fragments(
                &frags_b,
                &solid_b_data.faces,
                &solid_a_data.faces,
                cls_solid_a,
                &classifier_a,
                &vmap,
                tol,
            )?;
            (classes_a, classes_b)
        }
    };

    // M5.6: Apply boolean selection table.
    let mut selected: Vec<FaceFragment> = Vec::new();
    let mut sources = Vec::new();
    for (frag, &cls) in frags_a.iter().zip(&classes_a) {
        let keep = match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        };
        if keep {
            sources.push((BooleanOperand::A, solid_a_data.faces[frag.face_idx].source_face, false));
            selected.push(build_face_fragment(
                frag,
                &solid_a_data.faces[frag.face_idx],
                false,
                &vmap,
            ));
        }
    }
    for (frag, &cls) in frags_b.iter().zip(&classes_b) {
        let (keep, reverse) = match op {
            BooleanOp::Fuse => (matches!(cls, FragClass::Out), false),
            BooleanOp::Cut => (matches!(cls, FragClass::In), true),
            BooleanOp::Common => (matches!(cls, FragClass::In), false),
        };
        if keep {
            sources.push((
                BooleanOperand::B { index: 0 },
                solid_b_data.faces[frag.face_idx].source_face,
                reverse,
            ));
            selected.push(build_face_fragment(
                frag,
                &solid_b_data.faces[frag.face_idx],
                reverse,
                &vmap,
            ));
        }
    }

    stitch_with_sources(selected, tol, &sources)
}

// ---------------------------------------------------------------------------
// Shared vertex map (M5.3)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SharedVertexMap {
    points: Vec<Point3>,
    tol: f64,
    /// Points by grid cell of side `2 * tol`, so a lookup reads the 27
    /// cells around a point instead of every point.
    cells: crate::fast_hash::FastMap<(i64, i64, i64), Vec<usize>>,
}

impl SharedVertexMap {
    fn new(tol: f64) -> Self {
        Self {
            points: Vec::new(),
            tol,
            cells: crate::fast_hash::FastMap::default(),
        }
    }

    fn cell(&self, point: Point3) -> (i64, i64, i64) {
        let side = self.tol.max(SPATIAL_GRID_MIN_CELL_MM) * 2.0;
        (
            (point.x / side).floor() as i64,
            (point.y / side).floor() as i64,
            (point.z / side).floor() as i64,
        )
    }

    /// The first point inserted within `tol` of `point`, or a new one.
    fn insert(&mut self, point: Point3) -> usize {
        let (x, y, z) = self.cell(point);
        let mut found: Option<usize> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &idx in self.cells.get(&(x + dx, y + dy, z + dz)).into_iter().flatten() {
                        if found.is_none_or(|f| idx < f)
                            && self.points[idx].distance(point) <= self.tol
                        {
                            found = Some(idx);
                        }
                    }
                }
            }
        }
        if let Some(idx) = found {
            return idx;
        }
        let idx = self.points.len();
        self.points.push(point);
        self.cells.entry((x, y, z)).or_default().push(idx);
        idx
    }

    fn point(&self, idx: usize) -> Point3 {
        self.points[idx]
    }
}

// ---------------------------------------------------------------------------
// Solid extraction
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct EdgeRecord {
    v0: usize,
    v1: usize,
    aabb: Aabb3,
    sub_edges: Vec<(usize, usize)>,
}

#[derive(Clone, Debug)]
struct FaceRecord {
    /// Face record in the input topology.
    source_face: ShapeId,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    normal: Vector3,
    plane: Plane,
    /// Loops of `(edge_idx, forward_in_loop)`. First is outer, rest are holes.
    loops: Vec<Vec<(usize, bool)>>,
    outer_2d: Vec<Point2>,
    holes_2d: Vec<Vec<Point2>>,
    aabb: Aabb3,
}

impl FaceRecord {
    fn project(&self, p: Point3) -> Point2 {
        let d = p - self.origin;
        Point2::new(d.dot(self.u_axis), d.dot(self.v_axis))
    }

    fn lift(&self, uv: Point2) -> Point3 {
        self.origin + self.u_axis * uv.x + self.v_axis * uv.y
    }

    fn contains_point_2d(&self, uv: Point2, _tol: f64) -> bool {
        if point_in_polygon(&self.outer_2d, uv) == PointLocation::Outside {
            return false;
        }
        for hole in &self.holes_2d {
            if point_in_polygon(hole, uv) == PointLocation::Inside {
                return false;
            }
        }
        true
    }

    fn strictly_contains_point_2d(&self, uv: Point2, _tol: f64) -> bool {
        if point_in_polygon(&self.outer_2d, uv) != PointLocation::Inside {
            return false;
        }
        for hole in &self.holes_2d {
            if point_in_polygon(hole, uv) != PointLocation::Outside {
                return false;
            }
        }
        true
    }
}

struct SolidData {
    edges: Vec<EdgeRecord>,
    faces: Vec<FaceRecord>,
}

fn empty_boolean_result() -> BooleanResult {
    BooleanResult {
        topology: Topology::new(),
        shape: None,
        solids: Vec::new(),
        shells: Vec::new(),
        face_origins: Vec::new(),
    }
}

/// Flatten a compound occurrence into leaf occurrences with their composed
/// placements and orientations. Non-compound leaves are kept as-is.
fn compound_operand_children(topo: &Topology, root: Shape) -> Vec<Shape> {
    fn flatten(
        topo: &Topology,
        shape: Shape,
        parent_placement: Transform3,
        parent_orientation: Orientation,
        out: &mut Vec<Shape>,
    ) {
        let placement = parent_placement.compose(shape.placement());
        let orientation = parent_orientation.compose(shape.orientation());
        if matches!(topo.kind(shape.id()), Some(ShapeKind::Compound))
            && let Some(children) = topo.compound_children(shape)
            && !children.is_empty()
        {
            for &child in children {
                flatten(topo, child, placement, orientation, out);
            }
            return;
        }
        out.push(Shape::new(shape.id(), orientation, placement));
    }

    let mut children = Vec::new();
    flatten(
        topo,
        root,
        Transform3::IDENTITY,
        Orientation::Forward,
        &mut children,
    );
    children
}

/// Execute a compound boolean by distributing the operation over the
/// compound's separate solids. Each component keeps its own closed topology,
/// so touching or overlapping components never share stitched edges.
fn boolean_compound_operands(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
    strategy: BooleanStrategy,
) -> Result<Option<BooleanResult>, BooleanError> {
    let a_compound = matches!(topo.kind(solid_a.id()), Some(ShapeKind::Compound));
    let b_compound = matches!(topo.kind(solid_b.id()), Some(ShapeKind::Compound));
    if op == BooleanOp::Fuse && !a_compound {
        return Ok(None);
    }
    if !matches!(op, BooleanOp::Cut | BooleanOp::Common | BooleanOp::Fuse) {
        return Ok(None);
    }
    if !a_compound && !b_compound {
        return Ok(None);
    }
    if a_compound && op == BooleanOp::Fuse {
        return fuse_into_compound(topo, solid_a, solid_b, strategy).map(Some);
    }
    if a_compound {
        let children = compound_operand_children(topo, solid_a);
        if children.is_empty() {
            return Err(BooleanError::EmptyInput(solid_a.id()));
        }
        let mut results = Vec::with_capacity(children.len());
        for child in children {
            results.push(boolean_solids_with_strategy(
                topo, child, solid_b, op, strategy,
            )?);
        }
        return combine_boolean_results(results).map(Some);
    }
    if op == BooleanOp::Fuse {
        return Ok(None);
    }
    let children = compound_operand_children(topo, solid_b);
    if children.is_empty() {
        return Err(BooleanError::EmptyInput(solid_b.id()));
    }
    match op {
        BooleanOp::Cut => boolean_batch_cut_with_policy(
            topo,
            solid_a,
            &children,
            BooleanOp::Cut,
            BatchPolicy::SEQUENTIAL,
        )
        .map(Some),
        BooleanOp::Common => {
            let mut results = Vec::with_capacity(children.len());
            for child in children {
                results.push(boolean_solids_with_strategy(
                    topo, solid_a, child, op, strategy,
                )?);
            }
            combine_boolean_results(results).map(Some)
        }
        BooleanOp::Fuse => Ok(None),
    }
}

/// Fuse `tool` into a compound: unlike cut and common, a union does not
/// distribute over the compound's components (each would carry its own copy
/// of the tool). Components clear of the tool pass through unchanged; the
/// tool is fused once, together with every component it may touch.
fn fuse_into_compound(
    topo: &Topology,
    compound: Shape,
    tool: Shape,
    strategy: BooleanStrategy,
) -> Result<BooleanResult, BooleanError> {
    let children = compound_operand_children(topo, compound);
    if children.is_empty() {
        return Err(BooleanError::EmptyInput(compound.id()));
    }
    let tool_aabb = shape_aabb(topo, tool);
    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    let mut results = Vec::with_capacity(children.len() + 1);
    let mut touching = Vec::new();
    for child in children {
        // Without bounds (e.g. a sphere), assume contact.
        let clear = match (tool_aabb, shape_aabb(topo, child)) {
            (Some(a), Some(b)) => {
                let apart = |lo_a: f64, hi_a: f64, lo_b: f64, hi_b: f64| lo_a > hi_b + tol || lo_b > hi_a + tol;
                apart(a.min.x, a.max.x, b.min.x, b.max.x)
                    || apart(a.min.y, a.max.y, b.min.y, b.max.y)
                    || apart(a.min.z, a.max.z, b.min.z, b.max.z)
            }
            _ => false,
        };
        if clear {
            results.push(passthrough_with_origins(topo, child, BooleanOperand::A)?);
        } else {
            touching.push(child);
        }
    }
    // The compound's own component stays operand A and the tool operand B,
    // as in a plain fuse, so origins read the same and the boolean sees the
    // operands in the order it handles everywhere else.
    let Some((&first, rest)) = touching.split_first() else {
        results.push(passthrough_with_origins(topo, tool, BooleanOperand::B { index: 0 })?);
        return combine_boolean_results(results);
    };
    let mut merged = boolean_solids_with_strategy(topo, first, tool, BooleanOp::Fuse, strategy)?;
    for &child in rest {
        let Some(root) = merged.shape else {
            merged = passthrough_with_origins(topo, child, BooleanOperand::A)?;
            continue;
        };
        let mut topology = merged.topology.clone();
        let appended = topology.append(topo, child);
        let offset = appended.id().raw() - child.id().raw();
        let step = boolean_solids_with_strategy(&topology, root, appended, BooleanOp::Fuse, strategy)?;
        // Re-express the step's origins in the caller's topology: faces of
        // the running union inherit that union's origins; faces of the newly
        // fused component are that component's own (operand A) faces.
        let previous: BTreeMap<ShapeId, FaceOrigin> =
            merged.face_origins.iter().map(|origin| (origin.face, *origin)).collect();
        let face_origins = step
            .face_origins
            .iter()
            .filter_map(|origin| match origin.operand {
                BooleanOperand::A => previous.get(&origin.source_face).map(|source| FaceOrigin {
                    face: origin.face,
                    reversed: origin.reversed != source.reversed,
                    ..*source
                }),
                BooleanOperand::B { .. } => Some(FaceOrigin {
                    face: origin.face,
                    operand: BooleanOperand::A,
                    source_face: ShapeId::from_raw(origin.source_face.raw() - offset),
                    reversed: origin.reversed,
                }),
            })
            .collect();
        merged = BooleanResult { face_origins, ..step };
    }
    results.push(merged);
    combine_boolean_results(results)
}

/// [`passthrough_boolean_result`] with every face reported as an unchanged
/// fragment of itself on `operand`, so persistent face roles survive.
fn passthrough_with_origins(
    topo: &Topology,
    shape: Shape,
    operand: BooleanOperand,
) -> Result<BooleanResult, BooleanError> {
    let mut result = passthrough_boolean_result(topo, shape)?;
    result.face_origins = extracted_face_origins(topo, shape, operand);
    Ok(result)
}

/// Identity origins for [`Topology::extract_subshape`], which renumbers the
/// reachable records densely in ascending original id order.
fn extracted_face_origins(topo: &Topology, shape: Shape, operand: BooleanOperand) -> Vec<FaceOrigin> {
    let Some(traversal) = topo.traverse(shape) else {
        return Vec::new();
    };
    let mut ids: Vec<ShapeId> = traversal
        .vertices
        .iter()
        .chain(&traversal.edges)
        .chain(&traversal.wires)
        .chain(&traversal.faces)
        .chain(&traversal.shells)
        .chain(&traversal.solids)
        .chain(&traversal.compounds)
        .copied()
        .collect();
    ids.sort_unstable();
    traversal
        .faces
        .iter()
        .filter_map(|face| {
            let index = ids.binary_search(face).ok()?;
            Some(FaceOrigin {
                face: ShapeId::from_raw(index as u32),
                operand,
                source_face: *face,
                reversed: false,
            })
        })
        .collect()
}

/// Merge independent boolean results into one compound result, preserving
/// each solid and shell as its own closed component.
fn combine_boolean_results(results: Vec<BooleanResult>) -> Result<BooleanResult, BooleanError> {
    let mut topology = Topology::new();
    let mut shapes = Vec::new();
    let mut solids = Vec::new();
    let mut shells = Vec::new();
    let mut face_origins = Vec::new();
    for result in results {
        let Some(root) = result.shape else {
            continue;
        };
        let original_root = root.id();
        let appended_root = topology.append(&result.topology, root);
        let remap = |id: ShapeId| {
            Topology::append_offset(original_root, appended_root.id(), id)
        };
        for &solid in &result.solids {
            solids.push(Shape::new(
                remap(solid.id()),
                solid.orientation(),
                solid.placement(),
            ));
        }
        for &shell in &result.shells {
            shells.push(Shape::new(
                remap(shell.id()),
                shell.orientation(),
                shell.placement(),
            ));
        }
        for origin in &result.face_origins {
            let mut origin = *origin;
            origin.face = remap(origin.face);
            face_origins.push(origin);
        }
        if result.solids.is_empty() {
            shapes.push(appended_root);
        } else {
            shapes.extend(result.solids.iter().map(|&solid| {
                Shape::new(remap(solid.id()), solid.orientation(), solid.placement())
            }));
        }
    }
    if shapes.is_empty() {
        return Ok(empty_boolean_result());
    }
    let shape = if shapes.len() == 1 {
        Some(shapes[0])
    } else {
        Some(topology.add_compound(&shapes)?)
    };
    Ok(BooleanResult {
        topology,
        shape,
        solids,
        shells,
        face_origins,
    })
}

/// True when the interiors of two axis-aligned boxes overlap with positive
/// volume. Touching faces, edges or corners do not count.
fn aabb_interiors_overlap(a: Aabb3, b: Aabb3) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let threshold = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    (a.max.x.min(b.max.x) - a.min.x.max(b.min.x)) > threshold
        && (a.max.y.min(b.max.y) - a.min.y.max(b.min.y)) > threshold
        && (a.max.z.min(b.max.z) - a.min.z.max(b.min.z)) > threshold
}

/// Conservative boundary AABB for a shape occurrence. Returns `None` when a
/// face type could extend beyond its boundary loops (sphere, torus, NURBS) or
/// when geometry cannot be read, so callers fall back to the full pipeline.
fn shape_aabb(topo: &Topology, shape: Shape) -> Option<Aabb3> {
    let mut faces = Vec::new();
    collect_faces_with_placement(
        topo,
        shape,
        Transform3::IDENTITY,
        Orientation::Forward,
        &mut faces,
    );
    if faces.is_empty() {
        return None;
    }
    let mut aabb = Aabb3::empty();
    let mut any = false;
    for face in faces {
        match face_surface_geom(topo, face) {
            Some(SurfaceGeom::Plane(_) | SurfaceGeom::Cylinder(_) | SurfaceGeom::Cone(_)) => {}
            _ => return None,
        }
        let mut wires = Vec::new();
        wires.push(topo.face_outer_wire(face)?);
        if let Some(inners) = topo.face_inner_wires(face) {
            wires.extend_from_slice(inners);
        }
        for wire in wires {
            let wire_placement = face.placement().compose(wire.placement());
            let edges = topo.wire_edges(wire)?;
            for &edge in edges {
                let edge_placement = wire_placement.compose(edge.placement());
                let geom = edge_curve_geom(topo, edge)?;
                let range = topo.edge_parameter_range(edge)?;
                let curve = WCurve::new(geom).transformed(&edge_placement);
                let edge_aabb = curve.aabb(range.0, range.1);
                if !edge_aabb.is_empty() {
                    aabb.include_aabb(edge_aabb);
                    any = true;
                }
            }
        }
    }
    if any { Some(aabb) } else { None }
}

fn collect_solids_shells(
    topo: &Topology,
    shape: Shape,
    solids: &mut Vec<Shape>,
    shells: &mut Vec<Shape>,
) {
    match topo.kind(shape.id()) {
        Some(ShapeKind::Solid) => {
            solids.push(shape);
            if let Some(solid_shells) = topo.solid_shells(shape) {
                for &shell in solid_shells {
                    shells.push(Shape::new(
                        shell.id(),
                        shape.orientation().compose(shell.orientation()),
                        shape.placement().compose(shell.placement()),
                    ));
                }
            }
        }
        Some(ShapeKind::Shell) => shells.push(shape),
        Some(ShapeKind::Compound) => {
            if let Some(children) = topo.compound_children(shape) {
                for &child in children {
                    collect_solids_shells(
                        topo,
                        Shape::new(
                            child.id(),
                            shape.orientation().compose(child.orientation()),
                            shape.placement().compose(child.placement()),
                        ),
                        solids,
                        shells,
                    );
                }
            }
        }
        _ => {}
    }
}

/// Copy a shape unchanged into a fresh result topology (used when a Cut tool
/// lies completely outside the operand's interior).
fn passthrough_boolean_result(
    topo: &Topology,
    shape: Shape,
) -> Result<BooleanResult, BooleanError> {
    let (topology, root) = topo
        .extract_subshape(shape)
        .ok_or(BooleanError::EmptyInput(shape.id()))?;
    let mut solids = Vec::new();
    let mut shells = Vec::new();
    collect_solids_shells(&topology, root, &mut solids, &mut shells);
    Ok(BooleanResult {
        topology,
        shape: Some(root),
        solids,
        shells,
        face_origins: Vec::new(),
    })
}

fn extract_solid_data(
    topo: &Topology,
    root: Shape,
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Result<SolidData, BooleanError> {
    let mut face_occurrences: Vec<Shape> = Vec::new();
    collect_faces_with_placement(topo, root, Transform3::IDENTITY, Orientation::Forward, &mut face_occurrences);
    if face_occurrences.is_empty() {
        return Err(BooleanError::EmptyInput(root.id()));
    }

    let mut edges: Vec<EdgeRecord> = Vec::new();
    let mut edge_lookup: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut faces: Vec<FaceRecord> = Vec::with_capacity(face_occurrences.len());

    for face in face_occurrences {
        let outer = topo
            .face_outer_wire(face)
            .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
        let mut wire_list = vec![outer];
        if let Some(inners) = topo.face_inner_wires(face) {
            wire_list.extend_from_slice(inners);
        }

        let mut all_loop_pts = Vec::new();
        let mut raw_loops: Vec<Vec<Point3>> = Vec::with_capacity(wire_list.len());
        for wire in &wire_list {
            let pts = extract_wire_vertices(topo, *wire, face.placement(), face.orientation())
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            if pts.len() < 3 {
                return Err(BooleanError::UnsupportedSurface(face.id()));
            }
            all_loop_pts.extend_from_slice(&pts);
            raw_loops.push(pts);
        }

        let (origin, u_axis, v_axis, normal) =
            extract_face_frame(topo, face, &raw_loops[0], tol)?;

        // Verify planarity of all boundary vertices.
        let plane_tol = tol * 4.0;
        for pt in &all_loop_pts {
            if ((*pt - origin).dot(normal)).abs() > plane_tol {
                return Err(BooleanError::UnsupportedSurface(face.id()));
            }
        }

        let dir_n = Direction3::new(normal)
            .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
        let dir_u = Direction3::new(u_axis)
            .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
        let plane = Plane::with_x_axis(origin, dir_n, dir_u)
            .unwrap_or_else(|| Plane::new(origin, dir_n));

        let project_pt = |p: Point3| {
            let d = p - origin;
            Point2::new(d.dot(u_axis), d.dot(v_axis))
        };
        let mut outer_2d = Vec::new();
        let mut holes_2d = Vec::new();

        let mut aabb = Aabb3::empty();
        let mut loops = Vec::with_capacity(raw_loops.len());
        for (loop_idx, pts) in raw_loops.into_iter().enumerate() {
            let mut pts_2d = Vec::with_capacity(pts.len());
            let mut loop_edges = Vec::with_capacity(pts.len());
            for i in 0..pts.len() {
                let p0 = pts[i];
                let p1 = pts[(i + 1) % pts.len()];
                aabb.include_point(p0);
                let v0 = vmap.insert(p0);
                let v1 = vmap.insert(p1);
                if v0 == v1 {
                    continue;
                }
                pts_2d.push(project_pt(vmap.point(v0)));
                let key = if v0 < v1 { (v0, v1) } else { (v1, v0) };
                let (edge_idx, forward) = if let Some(&idx) = edge_lookup.get(&key) {
                    (idx, edges[idx].v0 == v0)
                } else {
                    let idx = edges.len();
                    let mut e_aabb = Aabb3::empty();
                    e_aabb.include_point(vmap.point(v0));
                    e_aabb.include_point(vmap.point(v1));
                    edges.push(EdgeRecord {
                        v0,
                        v1,
                        aabb: e_aabb,
                        sub_edges: vec![(v0, v1)],
                    });
                    edge_lookup.insert(key, idx);
                    (idx, true)
                };
                loop_edges.push((edge_idx, forward));
            }
            if loop_idx == 0 {
                outer_2d = pts_2d;
            } else {
                holes_2d.push(pts_2d);
            }
            loops.push(loop_edges);
        }

        faces.push(FaceRecord {
            source_face: face.id(),
            origin,
            u_axis,
            v_axis,
            normal,
            plane,
            loops,
            outer_2d,
            holes_2d,
            aabb,
        });
    }

    Ok(SolidData { edges, faces })
}

fn collect_faces_with_placement(
    topo: &Topology,
    shape: Shape,
    parent_placement: Transform3,
    parent_orient: Orientation,
    out: &mut Vec<Shape>,
) {
    let placement = parent_placement.compose(shape.placement());
    let orient = parent_orient.compose(shape.orientation());
    match topo.kind(shape.id()) {
        Some(ShapeKind::Face) => {
            out.push(Shape::new(shape.id(), orient, placement));
        }
        Some(ShapeKind::Shell) => {
            if let Some(faces) = topo.shell_faces(shape) {
                for &f in faces {
                    collect_faces_with_placement(topo, f, placement, orient, out);
                }
            }
        }
        Some(ShapeKind::Solid) => {
            if let Some(shells) = topo.solid_shells(shape) {
                for &s in shells {
                    collect_faces_with_placement(topo, s, placement, orient, out);
                }
            }
        }
        Some(ShapeKind::Compound) => {
            if let Some(children) = topo.compound_children(shape) {
                for &c in children {
                    collect_faces_with_placement(topo, c, placement, orient, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_wire_vertices(
    topo: &Topology,
    wire: Shape,
    face_placement: Transform3,
    face_orient: Orientation,
) -> Option<Vec<Point3>> {
    let edges = topo.wire_edges(wire)?;
    let effective_wire_orient = face_orient.compose(wire.orientation());
    let wire_placement = face_placement.compose(wire.placement());
    let mut pts = Vec::with_capacity(edges.len());
    let ordered: Vec<Shape> = if effective_wire_orient.is_reversed() {
        edges
            .iter()
            .rev()
            .map(|e| e.with_orientation(effective_wire_orient.compose(e.orientation())))
            .collect()
    } else {
        edges
            .iter()
            .map(|e| e.with_orientation(effective_wire_orient.compose(e.orientation())))
            .collect()
    };

    for edge in ordered {
        let curve = topo.edge_curve(edge)?;
        let range = topo.edge_parameter_range(edge)?;
        let placement = wire_placement.compose(edge.placement());
        let p = if edge.orientation().is_reversed() {
            placement.transform_point(curve.point_at(range.1))
        } else {
            placement.transform_point(curve.point_at(range.0))
        };
        pts.push(p);
    }
    Some(pts)
}

fn extract_face_frame(
    topo: &Topology,
    face: Shape,
    outer_pts: &[Point3],
    tol: f64,
) -> Result<(Point3, Vector3, Vector3, Vector3), BooleanError> {
    if let Some(surface) = topo.face_surface(face) {
        if let Some(local_n) = surface.normal_at(0.0, 0.0) {
            let mut normal = face.placement().transform_vector(local_n);
            if face.orientation().is_reversed() {
                normal = -normal;
            }
            if let Some(dir_n) = normal.normalize() {
                let n = dir_n.as_vector();
                let origin = face.placement().transform_point(surface.point_at(0.0, 0.0));
                let raw_u = if face.orientation().is_reversed() {
                    face.placement().transform_point(surface.point_at(0.0, 1.0)) - origin
                } else {
                    face.placement().transform_point(surface.point_at(1.0, 0.0)) - origin
                };
                let u_proj = raw_u - n * raw_u.dot(n);
                let u_axis = if let Some(du) = u_proj.normalize() {
                    du.as_vector()
                } else {
                    let p = Plane::new(origin, dir_n);
                    p.x_axis.as_vector()
                };
                let v_axis = n.cross(u_axis);
                return Ok((origin, u_axis, v_axis, n));
            }
        }
    }

    let poly_surf = PlanarSurface::from_polygon(outer_pts)
        .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
    let mut n = poly_surf.normal();
    if n.length() <= tol {
        return Err(BooleanError::UnsupportedSurface(face.id()));
    }
    if face.orientation().is_reversed() {
        n = -n;
    }
    Ok((
        poly_surf.origin(),
        poly_surf.u_axis(),
        n.cross(poly_surf.u_axis()),
        n,
    ))
}

// ---------------------------------------------------------------------------
// M5.3: Clipping, imprinting & edge splitting
// ---------------------------------------------------------------------------

fn imprint_edge_point_on_face(
    point: Point3,
    face: &FaceRecord,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    if (point - face.origin).dot(face.normal).abs() > tol * 4.0 {
        return;
    }
    let uv = face.project(point);
    if face.contains_point_2d(uv, tol) {
        let _ = vmap.insert(point);
    }
}

fn clip_line_to_face(line: &Line, face: &FaceRecord, tol: f64) -> Vec<(f64, f64)> {
    let o2 = face.project(line.origin);
    let d3 = line.direction.as_vector();
    let d2 = Vector2::new(d3.dot(face.u_axis), d3.dot(face.v_axis));
    let d2_len_sq = d2.x * d2.x + d2.y * d2.y;
    if d2_len_sq <= ANGULAR_TOLERANCE_RAD * ANGULAR_TOLERANCE_RAD {
        return Vec::new();
    }

    let mut ts = Vec::new();
    let collect_poly_hits = |poly: &[Point2], ts: &mut Vec<f64>| {
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            let e = b - a;
            let denom = d2.x * e.y - d2.y * e.x;
            let diff = a - o2;
            let diff_b = b - o2;
            let line_dist = |d: Vector2| (d.x * d2.y - d.y * d2.x).abs() / d2_len_sq.sqrt();
            // An edge whose both endpoints lie within tolerance of the line
            // runs along it: its crossing point would be ill-conditioned (and
            // land anywhere along the edge), so take its endpoints instead.
            let along = line_dist(diff) <= tol && line_dist(diff_b) <= tol;
            if along
                || denom.abs() <= ANGULAR_TOLERANCE_RAD * (e.length() * d2_len_sq.sqrt()).max(1.0)
            {
                // Parallel / collinear: project endpoints onto line parameter.
                let dist = line_dist(diff);
                if dist <= tol * 4.0 {
                    ts.push((diff.x * d2.x + diff.y * d2.y) / d2_len_sq);
                    ts.push((diff_b.x * d2.x + diff_b.y * d2.y) / d2_len_sq);
                }
            } else {
                let t = (diff.x * e.y - diff.y * e.x) / denom;
                let s = (diff.x * d2.y - diff.y * d2.x) / denom;
                let e_len = e.length().max(1.0);
                if s >= -tol / e_len && s <= 1.0 + tol / e_len {
                    ts.push(t);
                }
            }
        }
    };

    collect_poly_hits(&face.outer_2d, &mut ts);
    for hole in &face.holes_2d {
        collect_poly_hits(hole, &mut ts);
    }
    if ts.is_empty() {
        return Vec::new();
    }

    ts.sort_by(|a, b| a.total_cmp(b));
    let mut dedup: Vec<f64> = Vec::with_capacity(ts.len());
    for t in ts {
        if let Some(&last) = dedup.last() {
            if (t - last).abs() <= tol {
                continue;
            }
        }
        dedup.push(t);
    }

    let mut intervals: Vec<(f64, f64)> = Vec::new();
    for pair in dedup.windows(2) {
        let t0 = pair[0];
        let t1 = pair[1];
        if t1 - t0 <= tol {
            continue;
        }
        let mid_uv = o2 + d2 * (0.5 * (t0 + t1));
        // A span that runs along the face boundary has its midpoint within
        // `tol` of that boundary, on either side; it still bounds the face.
        if face.contains_point_2d(mid_uv, tol) || face_boundary_distance_2d(face, mid_uv) <= tol {
            if let Some(last) = intervals.last_mut() {
                if (t0 - last.1).abs() <= tol {
                    last.1 = t1;
                    continue;
                }
            }
            intervals.push((t0, t1));
        }
    }
    intervals
}

/// Distance in the face's parameter plane from `uv` to its nearest boundary
/// segment (outer loop or holes).
fn face_boundary_distance_2d(face: &FaceRecord, uv: Point2) -> f64 {
    let mut best = f64::INFINITY;
    for poly in std::iter::once(&face.outer_2d).chain(face.holes_2d.iter()) {
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            let ab = b - a;
            let len_sq = ab.x * ab.x + ab.y * ab.y;
            let ap = uv - a;
            let s = if len_sq > 0.0 {
                ((ap.x * ab.x + ap.y * ab.y) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dx = ap.x - s * ab.x;
            let dy = ap.y - s * ab.y;
            best = best.min((dx * dx + dy * dy).sqrt());
        }
    }
    best
}

fn intersect_intervals(a: &[(f64, f64)], b: &[(f64, f64)], tol: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(a0, a1) in a {
        for &(b0, b1) in b {
            let lo = a0.max(b0);
            let hi = a1.min(b1);
            if hi - lo > tol {
                out.push((lo, hi));
            }
        }
    }
    out
}

fn imprint_coplanar_edges(
    src: &FaceRecord,
    src_edges: &[EdgeRecord],
    dst: &FaceRecord,
    imprints: &mut Vec<(usize, usize)>,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    for loop_edges in &src.loops {
        for &(edge_idx, _) in loop_edges {
            let e = &src_edges[edge_idx];
            let p0 = vmap.point(e.v0);
            let p1 = vmap.point(e.v1);
            let Some(dir) = (p1 - p0).normalize() else {
                continue;
            };
            let seg_len = p0.distance(p1);
            let line = Line::new(p0, dir);
            let iv_dst = clip_line_to_face(&line, dst, tol);
            let iv_seg = [(0.0, seg_len)];
            for (t0, t1) in intersect_intervals(&iv_dst, &iv_seg, tol) {
                if t1 - t0 <= tol {
                    continue;
                }
                let v0 = vmap.insert(line.point_at(t0));
                let v1 = vmap.insert(line.point_at(t1));
                if v0 != v1 {
                    imprints.push((v0, v1));
                }
            }
        }
    }
}

fn split_solid_edges(solid: &mut SolidData, vmap: &SharedVertexMap, tol: f64) {
    for edge in &mut solid.edges {
        let p0 = vmap.point(edge.v0);
        let p1 = vmap.point(edge.v1);
        let dir = p1 - p0;
        let len_sq = dir.length_squared();
        if len_sq <= tol * tol {
            continue;
        }
        let len = len_sq.sqrt();
        let e_aabb = expand_aabb(edge.aabb, tol);

        let mut splits: Vec<(f64, usize)> = Vec::new();
        for (vid, &pt) in vmap.points.iter().enumerate() {
            if vid == edge.v0 || vid == edge.v1 {
                continue;
            }
            if !e_aabb.contains_point(pt) {
                continue;
            }
            let offset = pt - p0;
            let s = offset.dot(dir) / len_sq;
            if s <= tol / len || s >= 1.0 - tol / len {
                continue;
            }
            let proj = p0 + dir * s;
            if proj.distance(pt) <= tol {
                splits.push((s, vid));
            }
        }

        if splits.is_empty() {
            edge.sub_edges = vec![(edge.v0, edge.v1)];
            continue;
        }

        splits.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut chain = Vec::with_capacity(splits.len() + 1);
        let mut prev = edge.v0;
        for (_, vid) in splits {
            if vid != prev && vid != edge.v1 {
                chain.push((prev, vid));
                prev = vid;
            }
        }
        if prev != edge.v1 {
            chain.push((prev, edge.v1));
        }
        edge.sub_edges = chain;
    }
}

// ---------------------------------------------------------------------------
// M5.4: 2D parameter-space face splitting
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FaceFrag {
    face_idx: usize,
    outer_verts: Vec<usize>,
    hole_verts: Vec<Vec<usize>>,
    /// Undirected edges `(min(a,b), max(a,b))` that came from intersection
    /// imprints with the other solid.
    barrier_edges: BTreeSet<(usize, usize)>,
}

fn split_solid_faces(
    solid: &SolidData,
    imprints: &[Vec<(usize, usize)>],
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Result<Vec<FaceFrag>, BooleanError> {
    let mut out = Vec::new();
    for (face_idx, face) in solid.faces.iter().enumerate() {
        let mut segs: Vec<(usize, usize, bool)> = Vec::new();
        for loop_edges in &face.loops {
            for &(edge_idx, forward) in loop_edges {
                let subs = &solid.edges[edge_idx].sub_edges;
                if forward {
                    for &(a, b) in subs {
                        segs.push((a, b, false));
                    }
                } else {
                    for &(a, b) in subs.iter().rev() {
                        segs.push((b, a, false));
                    }
                }
            }
        }

        let face_imprints = &imprints[face_idx];
        if face_imprints.is_empty() {
            let mut loop_verts: Vec<Vec<usize>> = Vec::with_capacity(face.loops.len());
            for loop_edges in &face.loops {
                let mut verts = Vec::new();
                for &(edge_idx, forward) in loop_edges {
                    let subs = &solid.edges[edge_idx].sub_edges;
                    if forward {
                        for &(a, _) in subs {
                            verts.push(a);
                        }
                    } else {
                        for &(_, b) in subs.iter().rev() {
                            verts.push(b);
                        }
                    }
                }
                loop_verts.push(verts);
            }
            out.push(FaceFrag {
                face_idx,
                outer_verts: loop_verts.remove(0),
                hole_verts: loop_verts,
                barrier_edges: BTreeSet::new(),
            });
            continue;
        }

        for &(a, b) in face_imprints {
            segs.push((a, b, true));
        }

        let frags = split_face_arrangement(face_idx, face, segs, vmap, tol);
        out.extend(frags);
    }
    Ok(out)
}

fn canonical_edge_key(a: usize, b: usize) -> (usize, usize) {
    if a < b { (a, b) } else { (b, a) }
}

fn split_face_arrangement(
    face_idx: usize,
    face: &FaceRecord,
    raw_segs: Vec<(usize, usize, bool)>,
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Vec<FaceFrag> {
    // Step 1: Compute pairwise 2D segment intersections and split segments.
    let segs: Vec<(usize, usize, bool)> = raw_segs
        .into_iter()
        .filter(|&(a, b, _)| a != b)
        .collect();

    // Collect all crossing points.
    let mut split_points_per_seg: Vec<Vec<(f64, usize)>> = vec![Vec::new(); segs.len()];
    for i in 0..segs.len() {
        let a0 = face.project(vmap.point(segs[i].0));
        let a1 = face.project(vmap.point(segs[i].1));
        for j in (i + 1)..segs.len() {
            let b0 = face.project(vmap.point(segs[j].0));
            let b1 = face.project(vmap.point(segs[j].1));
            if let Some((sa, sb, uv)) = segment_intersection_2d(a0, a1, b0, b1, tol) {
                let p3 = face.lift(uv);
                let vid = vmap.insert(p3);
                if sa > tol / a0.distance(a1).max(1.0)
                    && sa < 1.0 - tol / a0.distance(a1).max(1.0)
                    && vid != segs[i].0
                    && vid != segs[i].1
                {
                    split_points_per_seg[i].push((sa, vid));
                }
                if sb > tol / b0.distance(b1).max(1.0)
                    && sb < 1.0 - tol / b0.distance(b1).max(1.0)
                    && vid != segs[j].0
                    && vid != segs[j].1
                {
                    split_points_per_seg[j].push((sb, vid));
                }
            }
        }
    }

    // Also split segments at any existing vertex lying strictly on their interior.
    let mut all_verts = BTreeSet::new();
    for &(a, b, _) in &segs {
        all_verts.insert(a);
        all_verts.insert(b);
    }
    for (i, &(va, vb, _)) in segs.iter().enumerate() {
        let p0 = face.project(vmap.point(va));
        let p1 = face.project(vmap.point(vb));
        let d = p1 - p0;
        let len_sq = d.x * d.x + d.y * d.y;
        if len_sq <= tol * tol {
            continue;
        }
        let len = len_sq.sqrt();
        for &vid in &all_verts {
            if vid == va || vid == vb {
                continue;
            }
            let pv = face.project(vmap.point(vid));
            let s = ((pv.x - p0.x) * d.x + (pv.y - p0.y) * d.y) / len_sq;
            if s > tol / len && s < 1.0 - tol / len {
                let proj = p0 + d * s;
                if proj.distance(pv) <= tol {
                    split_points_per_seg[i].push((s, vid));
                }
            }
        }
    }

    // Materialize split segments and deduplicate undirected edges.
    let mut edge_map: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    for (i, &(va, vb, is_barrier)) in segs.iter().enumerate() {
        let mut splits = std::mem::take(&mut split_points_per_seg[i]);
        splits.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut prev = va;
        for (_, vid) in splits {
            if vid != prev && vid != vb {
                let key = canonical_edge_key(prev, vid);
                let entry = edge_map.entry(key).or_insert(false);
                *entry = *entry || is_barrier;
                prev = vid;
            }
        }
        if prev != vb {
            let key = canonical_edge_key(prev, vb);
            let entry = edge_map.entry(key).or_insert(false);
            *entry = *entry || is_barrier;
        }
    }

    // Step 2: Prune degree-1 spurs iteratively.
    loop {
        let mut deg: BTreeMap<usize, usize> = BTreeMap::new();
        for &(a, b) in edge_map.keys() {
            *deg.entry(a).or_insert(0) += 1;
            *deg.entry(b).or_insert(0) += 1;
        }
        let spurs: Vec<(usize, usize)> = edge_map
            .keys()
            .copied()
            .filter(|&(a, b)| deg[&a] < 2 || deg[&b] < 2)
            .collect();
        if spurs.is_empty() {
            break;
        }
        for key in spurs {
            edge_map.remove(&key);
        }
    }

    if edge_map.is_empty() {
        return Vec::new();
    }

    // Step 3: Build half-edges and extract minimal cycles.
    #[derive(Clone, Copy)]
    struct HalfEdge {
        from: usize,
        to: usize,
        angle: f64,
    }

    let mut half_edges: Vec<HalfEdge> = Vec::with_capacity(edge_map.len() * 2);
    let mut outgoing: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut he_lookup: BTreeMap<(usize, usize), usize> = BTreeMap::new();

    for &(a, b) in edge_map.keys() {
        let pa = face.project(vmap.point(a));
        let pb = face.project(vmap.point(b));
        let ang_ab = (pb.y - pa.y).atan2(pb.x - pa.x);
        let ang_ba = (pa.y - pb.y).atan2(pa.x - pb.x);

        let id_ab = half_edges.len();
        half_edges.push(HalfEdge {
            from: a,
            to: b,
            angle: ang_ab,
        });
        let id_ba = half_edges.len();
        half_edges.push(HalfEdge {
            from: b,
            to: a,
            angle: ang_ba,
        });
        outgoing.entry(a).or_default().push(id_ab);
        outgoing.entry(b).or_default().push(id_ba);
        he_lookup.insert((a, b), id_ab);
        he_lookup.insert((b, a), id_ba);
    }

    // Sort outgoing half-edges at each vertex CCW by angle.
    let mut next_he = vec![0usize; half_edges.len()];
    for list in outgoing.values_mut() {
        list.sort_by(|&i, &j| half_edges[i].angle.total_cmp(&half_edges[j].angle));
    }

    for (h_idx, he) in half_edges.iter().enumerate() {
        let twin = he_lookup[&(he.to, he.from)];
        let list = &outgoing[&he.to];
        let pos = list.iter().position(|&id| id == twin).unwrap();
        let next_pos = (pos + list.len() - 1) % list.len();
        next_he[h_idx] = list[next_pos];
    }

    struct Cycle {
        verts: Vec<usize>,
        pts_2d: Vec<Point2>,
        area: f64,
        sample: Option<Point2>,
    }

    let mut visited = vec![false; half_edges.len()];
    let mut ccw_cycles: Vec<Cycle> = Vec::new();
    let mut cw_cycles: Vec<Cycle> = Vec::new();

    for start in 0..half_edges.len() {
        if visited[start] {
            continue;
        }
        let mut cur = start;
        let mut verts = Vec::new();
        let mut guard = 0usize;
        while !visited[cur] && guard <= half_edges.len() {
            visited[cur] = true;
            verts.push(half_edges[cur].from);
            cur = next_he[cur];
            guard += 1;
        }
        if cur != start || verts.len() < 3 {
            continue;
        }
        let pts_2d: Vec<Point2> = verts
            .iter()
            .map(|&v| face.project(vmap.point(v)))
            .collect();
        let area = polygon_signed_area_2d(&pts_2d);
        if area.abs() <= tol * tol {
            continue;
        }
        let samples = interior_samples_2d(&pts_2d, &[], tol);
        // A region bounded by the face's outer loop also covers the face's
        // existing holes, so its samples may all fall in holes. Sample it
        // with those holes excluded: a region of material still yields a
        // point inside the face, while a region that is itself an earlier
        // hole yields none.
        let inside = (area > 0.0)
            .then(|| {
                interior_samples_2d(&pts_2d, &face.holes_2d, tol)
                    .into_iter()
                    .chain(samples.iter().copied())
                    .find(|&pt| face.strictly_contains_point_2d(pt, tol))
            })
            .flatten();
        let sample = inside.or_else(|| samples.first().copied());
        let cycle = Cycle {
            verts,
            pts_2d,
            area,
            sample,
        };
        if area > 0.0 {
            if inside.is_some() {
                ccw_cycles.push(cycle);
            }
        } else {
            cw_cycles.push(cycle);
        }
    }

    // Step 4: Assign each CW hole cycle to the smallest CCW cycle that strictly contains it,
    // ignoring CW cycles nested inside a larger CW hole of the same parent.
    let mut candidate_holes: Vec<(usize, usize)> = Vec::new();
    for (cw_idx, cw) in cw_cycles.iter().enumerate() {
        let Some(test_pt) = cw.sample else {
            continue;
        };
        let cw_area = cw.area.abs();
        let mut best_parent: Option<(usize, f64)> = None;
        for (idx, ccw) in ccw_cycles.iter().enumerate() {
            let area_tol = tol * (ccw.area.abs() + cw_area).max(1.0);
            if ccw.area <= cw_area + area_tol {
                continue;
            }
            if point_in_polygon(&ccw.pts_2d, test_pt) == PointLocation::Inside {
                if best_parent.map_or(true, |(_, best_a)| ccw.area < best_a) {
                    best_parent = Some((idx, ccw.area));
                }
            }
        }
        if let Some((parent_idx, _)) = best_parent {
            candidate_holes.push((cw_idx, parent_idx));
        }
    }

    let mut holes_for_ccw: Vec<Vec<Vec<usize>>> = vec![Vec::new(); ccw_cycles.len()];
    for &(cw_idx, parent_idx) in &candidate_holes {
        let cw = &cw_cycles[cw_idx];
        let Some(test_pt) = cw.sample else {
            continue;
        };
        let cw_area = cw.area.abs();
        let nested_in_sibling_hole = candidate_holes.iter().any(|&(other_idx, other_parent)| {
            other_idx != cw_idx
                && other_parent == parent_idx
                && cw_cycles[other_idx].area.abs()
                    > cw_area + tol * (cw_area + cw_cycles[other_idx].area.abs()).max(1.0)
                && point_in_polygon(&cw_cycles[other_idx].pts_2d, test_pt) == PointLocation::Inside
        });
        if !nested_in_sibling_hole {
            holes_for_ccw[parent_idx].push(cw.verts.clone());
        }
    }

    let mut barrier_edges = BTreeSet::new();
    for (&key, &is_barrier) in &edge_map {
        if is_barrier {
            barrier_edges.insert(key);
        }
    }

    let mut frags = Vec::with_capacity(ccw_cycles.len());
    for (ccw, holes) in ccw_cycles.into_iter().zip(holes_for_ccw) {
        if !holes.is_empty() {
            let holes_2d: Vec<Vec<Point2>> = holes
                .iter()
                .map(|verts| {
                    verts
                        .iter()
                        .map(|&v| face.project(vmap.point(v)))
                        .collect()
                })
                .collect();
            if interior_samples_2d(&ccw.pts_2d, &holes_2d, tol).is_empty() {
                continue;
            }
        }
        frags.push(FaceFrag {
            face_idx,
            outer_verts: ccw.verts,
            hole_verts: holes,
            barrier_edges: barrier_edges.clone(),
        });
    }
    frags
}

fn segment_intersection_2d(
    a0: Point2,
    a1: Point2,
    b0: Point2,
    b1: Point2,
    tol: f64,
) -> Option<(f64, f64, Point2)> {
    let da = a1 - a0;
    let db = b1 - b0;
    let denom = da.x * db.y - da.y * db.x;
    let scale = (da.length() * db.length()).max(1.0);
    if denom.abs() <= ANGULAR_TOLERANCE_RAD * scale {
        return None;
    }
    let diff = b0 - a0;
    let sa = (diff.x * db.y - diff.y * db.x) / denom;
    let sb = (diff.x * da.y - diff.y * da.x) / denom;
    let ta = tol / da.length().max(1.0);
    let tb = tol / db.length().max(1.0);
    if sa >= -ta && sa <= 1.0 + ta && sb >= -tb && sb <= 1.0 + tb {
        let sa_c = sa.clamp(0.0, 1.0);
        let sb_c = sb.clamp(0.0, 1.0);
        let pt = a0 + da * sa_c;
        Some((sa_c, sb_c, pt))
    } else {
        None
    }
}

fn polygon_signed_area_2d(pts: &[Point2]) -> f64 {
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum
}

/// Find up to two guaranteed-strictly-interior 2D sample points for a trimmed
/// polygon (outer CCW, holes CW) via horizontal scanline intervals.
fn interior_samples_2d(outer: &[Point2], holes: &[Vec<Point2>], tol: f64) -> Vec<Point2> {
    scanline_samples(outer, holes, tol, false)
}

fn scanline_samples(
    outer: &[Point2],
    holes: &[Vec<Point2>],
    tol: f64,
    curved: bool,
) -> Vec<Point2> {
    let mut ys: Vec<f64> = outer.iter().map(|p| p.y).collect();
    for hole in holes {
        ys.extend(hole.iter().map(|p| p.y));
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    let Some(&y_min) = ys.first() else {
        return Vec::new();
    };
    let Some(&y_max) = ys.last() else {
        return Vec::new();
    };
    if y_max - y_min <= tol {
        return Vec::new();
    }

    // Start inside the largest clear band between vertex heights so samples
    // stay well away from near-horizontal edges and sharp extrema.
    let mut cand_ys = Vec::new();
    if let Some(band) = ys
        .windows(2)
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        && band[1] - band[0] > tol
    {
        cand_ys.push(0.5 * (band[0] + band[1]));
    }
    for pair in ys.windows(2) {
        if pair[1] - pair[0] > tol {
            cand_ys.push(0.5 * (pair[0] + pair[1]));
            cand_ys.push(pair[0] + 0.31 * (pair[1] - pair[0]));
            cand_ys.push(pair[0] + 0.69 * (pair[1] - pair[0]));
        }
    }

    let mut samples = Vec::new();
    // Seed with the polygon centroid when it lies in the material region.
    // Scanline bands below can start close to a sharp extremum, where the
    // coarse polygon approximation of a nearby hole is unreliable. Planar
    // booleans keep the original scanline-only contract.
    if curved {
        // Measured from one of its own vertices: far from the origin, the
        // rounding error of absolute coordinates is larger than a sliver.
        let base = outer[0];
        let mut twice_area = 0.0;
        let mut cx = 0.0;
        let mut cy = 0.0;
        for i in 0..outer.len() {
            let a = outer[i] - base;
            let b = outer[(i + 1) % outer.len()] - base;
            let cross = a.x * b.y - b.x * a.y;
            twice_area += cross;
            cx += (a.x + b.x) * cross;
            cy += (a.y + b.y) * cross;
        }
        if twice_area.abs() > tol * tol {
            let centroid = Point2::new(
                base.x + cx / (3.0 * twice_area),
                base.y + cy / (3.0 * twice_area),
            );
            if point_in_polygon(outer, centroid) == PointLocation::Inside
                && holes
                    .iter()
                    .all(|h| point_in_polygon(h, centroid) == PointLocation::Outside)
            {
                samples.push(centroid);
            }
        }
    }
    for y in cand_ys {
        let mut xs = Vec::new();
        let mut collect_xs = |poly: &[Point2]| {
            for i in 0..poly.len() {
                let a = poly[i];
                let b = poly[(i + 1) % poly.len()];
                if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                    let t = (y - a.y) / (b.y - a.y);
                    xs.push(a.x + t * (b.x - a.x));
                }
            }
        };
        collect_xs(outer);
        for hole in holes {
            collect_xs(hole);
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            let x0 = pair[0];
            let x1 = pair[1];
            if x1 - x0 <= tol * 4.0 {
                continue;
            }
            for &frac in &[0.37, 0.63] {
                let pt = Point2::new(x0 + frac * (x1 - x0), y);
                if point_in_polygon(outer, pt) == PointLocation::Inside
                    && holes
                        .iter()
                        .all(|h| point_in_polygon(h, pt) == PointLocation::Outside)
                {
                    samples.push(pt);
                    if samples.len() >= if curved { 3 } else { 2 } {
                        return samples;
                    }
                }
            }
        }
    }
    samples
}

// ---------------------------------------------------------------------------
// M5.5: Connected region grouping, classification & flood-fill
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FragClass {
    In,
    Out,
    OnSame,
    OnOpposite,
}

fn classify_fragments(
    frags: &[FaceFrag],
    faces: &[FaceRecord],
    other_faces: &[FaceRecord],
    other_solid: Shape,
    classifier: &Classifier<'_>,
    vmap: &SharedVertexMap,
    tol: f64,
) -> Result<Vec<FragClass>, BooleanError> {
    if frags.is_empty() {
        return Ok(Vec::new());
    }

    // Build edge -> fragment adjacency for non-barrier edges.
    let mut edge_to_frags: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (f_idx, frag) in frags.iter().enumerate() {
        let mut add_loop = |verts: &[usize]| {
            for i in 0..verts.len() {
                let a = verts[i];
                let b = verts[(i + 1) % verts.len()];
                let key = canonical_edge_key(a, b);
                if !frag.barrier_edges.contains(&key) {
                    edge_to_frags.entry(key).or_default().push(f_idx);
                }
            }
        };
        add_loop(&frag.outer_verts);
        for hole in &frag.hole_verts {
            add_loop(hole);
        }
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); frags.len()];
    for list in edge_to_frags.values() {
        if list.len() == 2 {
            let a = list[0];
            let b = list[1];
            if a != b {
                adj[a].push(b);
                adj[b].push(a);
            }
        }
    }

    let mut classes: Vec<Option<FragClass>> = vec![None; frags.len()];
    for start in 0..frags.len() {
        if classes[start].is_some() {
            continue;
        }
        // Gather connected component via BFS.
        let mut comp = Vec::new();
        let mut queue = VecDeque::new();
        let mut seen = BTreeSet::new();
        seen.insert(start);
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            for &v in &adj[u] {
                if seen.insert(v) {
                    queue.push_back(v);
                }
            }
        }

        // Find a fragment in the component that yields two interior samples.
        let mut classified = None;
        for &f_idx in &comp {
            let frag = &frags[f_idx];
            let face = &faces[frag.face_idx];
            let outer_2d: Vec<Point2> = frag
                .outer_verts
                .iter()
                .map(|&v| face.project(vmap.point(v)))
                .collect();
            let holes_2d: Vec<Vec<Point2>> = frag
                .hole_verts
                .iter()
                .map(|h| h.iter().map(|&v| face.project(vmap.point(v))).collect())
                .collect();
            let samples = interior_samples_2d(&outer_2d, &holes_2d, tol);
            if samples.is_empty() {
                continue;
            }
            let p1 = face.lift(samples[0]);
            let c1 = classify_sample(p1, face.normal, other_faces, other_solid, classifier, tol)?;
            if samples.len() >= 2 {
                let p2 = face.lift(samples[1]);
                let c2 =
                    classify_sample(p2, face.normal, other_faces, other_solid, classifier, tol)?;
                if c1 != c2 {
                    return Err(BooleanError::AmbiguousClassification {
                        detail: format!(
                            "interior samples disagreed on fragment {}: {:?} vs {:?}",
                            f_idx, c1, c2
                        ),
                    });
                }
            }
            classified = Some(c1);
            break;
        }

        let cls = classified.ok_or_else(|| BooleanError::AmbiguousClassification {
            detail: "unable to obtain interior sample for connected region".to_string(),
        })?;
        for f_idx in comp {
            classes[f_idx] = Some(cls);
        }
    }

    Ok(classes.into_iter().map(|c| c.unwrap()).collect())
}

fn classify_sample(
    point: Point3,
    face_normal: Vector3,
    other_faces: &[FaceRecord],
    other_solid: Shape,
    classifier: &Classifier<'_>,
    tol: f64,
) -> Result<FragClass, BooleanError> {
    let pc = classifier
        .classify_point_in_solid(other_solid, point)
        .map_err(|err| match err {
            ClassificationError::AmbiguousRay => BooleanError::AmbiguousClassification {
                detail: "ray classification remained ambiguous".to_string(),
            },
            other => BooleanError::Classification(other),
        })?;
    match pc {
        PointClass::Inside => Ok(FragClass::In),
        PointClass::Outside => Ok(FragClass::Out),
        PointClass::Boundary => {
            // Find the coinciding (near-coplanar) face on `other_faces` to
            // distinguish ON_SAME vs ON_OPPOSITE. Do not match perpendicular
            // partner walls that a sample happens to graze near a split edge.
            let mut best: Option<(f64, f64)> = None;
            for other in other_faces {
                let dist = (point - other.origin).dot(other.normal).abs();
                if dist <= tol * 4.0 {
                    let uv = other.project(point);
                    if other.contains_point_2d(uv, tol)
                        && face_normal.cross(other.normal).length() <= NEAR_COPLANAR_MAX_SINE
                        && best.is_none_or(|(best_dist, _)| dist < best_dist)
                    {
                        best = Some((dist, face_normal.dot(other.normal)));
                    }
                }
            }
            if let Some((_, dot)) = best {
                return if dot >= 0.0 {
                    Ok(FragClass::OnSame)
                } else {
                    Ok(FragClass::OnOpposite)
                };
            }
            Err(BooleanError::AmbiguousClassification {
                detail: "boundary sample did not match any face of partner solid".to_string(),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// M5.6: FaceFragment construction for Stitcher
// ---------------------------------------------------------------------------

fn build_face_fragment(
    frag: &FaceFrag,
    face: &FaceRecord,
    reverse: bool,
    vmap: &SharedVertexMap,
) -> FaceFragment {
    let (origin, u_axis, v_axis) = if reverse {
        (face.origin, face.v_axis, face.u_axis)
    } else {
        (face.origin, face.u_axis, face.v_axis)
    };
    let surface: SurfaceHandle =
        Arc::new(PlanarSurface::new(origin, u_axis, v_axis).expect("valid planar surface"));
    let project_uv = |p: Point3| {
        let d = p - origin;
        Point2::new(d.dot(u_axis), d.dot(v_axis))
    };

    let mut edges = Vec::new();
    let mut push_loop = |verts: &[usize], reverse_loop: bool| {
        if reverse_loop {
            for i in (0..verts.len()).rev() {
                let a = verts[(i + 1) % verts.len()];
                let b = verts[i];
                let pa = vmap.point(a);
                let pb = vmap.point(b);
                let pc = ParameterCurve::line(project_uv(pa), project_uv(pb));
                edges.push(EdgeFragment::line(pa, pb).with_pcurve(pc));
            }
        } else {
            for i in 0..verts.len() {
                let a = verts[i];
                let b = verts[(i + 1) % verts.len()];
                let pa = vmap.point(a);
                let pb = vmap.point(b);
                let pc = ParameterCurve::line(project_uv(pa), project_uv(pb));
                edges.push(EdgeFragment::line(pa, pb).with_pcurve(pc));
            }
        }
    };

    push_loop(&frag.outer_verts, reverse);
    for hole in &frag.hole_verts {
        push_loop(hole, reverse);
    }

    FaceFragment::new(surface, edges)
}

fn has_non_identity_placement(topo: &Topology, shape: Shape) -> bool {
    if shape.placement() != Transform3::IDENTITY {
        return true;
    }
    match topo.kind(shape.id()) {
        Some(ShapeKind::Shell) => topo
            .shell_faces(shape)
            .map_or(false, |faces| faces.iter().any(|&f| has_non_identity_placement(topo, f))),
        Some(ShapeKind::Solid) => topo
            .solid_shells(shape)
            .map_or(false, |shells| shells.iter().any(|&s| has_non_identity_placement(topo, s))),
        Some(ShapeKind::Compound) => topo
            .compound_children(shape)
            .map_or(false, |children| children.iter().any(|&c| has_non_identity_placement(topo, c))),
        _ => false,
    }
}

fn build_world_solid_for_classifier(
    solid: &SolidData,
    vmap: &SharedVertexMap,
) -> Result<(Topology, Shape), BooleanError> {
    let mut topo = Topology::new();
    let mut faces = Vec::with_capacity(solid.faces.len());
    for face in &solid.faces {
        let outer: Vec<Point3> = face.loops[0]
            .iter()
            .map(|&(e_idx, fwd)| {
                let e = &solid.edges[e_idx];
                vmap.point(if fwd { e.v0 } else { e.v1 })
            })
            .collect();
        let holes: Vec<Vec<Point3>> = face.loops[1..]
            .iter()
            .map(|lp| {
                lp.iter()
                    .map(|&(e_idx, fwd)| {
                        let e = &solid.edges[e_idx];
                        vmap.point(if fwd { e.v0 } else { e.v1 })
                    })
                    .collect()
            })
            .collect();
        let hole_refs: Vec<&[Point3]> = holes.iter().map(|h| h.as_slice()).collect();
        faces.push(topo.add_polygon_face_with_holes(&outer, &hole_refs)?);
    }
    let shell = topo.add_shell(&faces)?;
    let out_solid = topo.add_solid(&[shell])?;
    Ok((topo, out_solid))
}

// ---------------------------------------------------------------------------
// Shared helpers for strategy dispatch (M5.9 / P10 / P11) & batching (M5.8 / P6)
// ---------------------------------------------------------------------------

fn stitch_with_sources(
    selected: Vec<FaceFragment>,
    tol: f64,
    sources: &[(BooleanOperand, ShapeId, bool)],
) -> Result<BooleanResult, BooleanError> {
    if selected.is_empty() {
        return Ok(BooleanResult {
            topology: Topology::new(),
            shape: None,
            solids: Vec::new(),
            shells: Vec::new(),
            face_origins: Vec::new(),
        });
    }

    let stitch_started = Instant::now();
    // Final shell traversal may reorder and flip the selected fragments.
    let mut face_origins = Vec::with_capacity(sources.len());
    let stitch_result = Stitcher::new().with_tolerance(tol).stitch_solids_with_history(
        &selected,
        |index, face, flipped| {
            if let Some(&(operand, source_face, reversed)) = sources.get(index) {
                face_origins.push(FaceOrigin {
                    face, operand, source_face, reversed: reversed ^ flipped,
                });
            }
        },
    )?;
    record_stitch_nanos(stitch_started.elapsed().as_nanos());
    let mut out_topo = stitch_result.topology;
    let solids = stitch_result.solids;
    let shells = stitch_result.shells;

    let shape = match solids.len() {
        0 => None,
        1 => Some(solids[0]),
        _ => Some(out_topo.add_compound(&solids)?),
    };
    if BOOLEAN_VALIDATION_ENABLED.load(Ordering::Relaxed)
        && shape.is_some()
    {
        let validation_started = Instant::now();
        let pcurves = out_topo.validity_pcurves();
        ValidityChecker::with_pcurves(&out_topo, &pcurves)
            .with_tolerance(tol)
            .validate()?;
        record_validation_nanos(validation_started.elapsed().as_nanos());
    }

    Ok(BooleanResult {
        topology: out_topo,
        shape,
        solids,
        shells,
        face_origins,
    })
}

fn imprint_edge_points_between_solids(
    solid_a: &SolidData,
    solid_b: &SolidData,
    bvh_faces_a: &Bvh,
    bvh_faces_b: &Bvh,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    for edge in &solid_a.edges {
        let candidates = bvh_faces_b.query_box(expand_aabb(edge.aabb, tol));
        if !candidates.is_empty() {
            let p0 = vmap.point(edge.v0);
            let p1 = vmap.point(edge.v1);
            for fb_idx in candidates {
                imprint_edge_point_on_face(p0, &solid_b.faces[fb_idx], vmap, tol);
                imprint_edge_point_on_face(p1, &solid_b.faces[fb_idx], vmap, tol);
            }
        }
    }
    for edge in &solid_b.edges {
        let candidates = bvh_faces_a.query_box(expand_aabb(edge.aabb, tol));
        if !candidates.is_empty() {
            let p0 = vmap.point(edge.v0);
            let p1 = vmap.point(edge.v1);
            for fa_idx in candidates {
                imprint_edge_point_on_face(p0, &solid_a.faces[fa_idx], vmap, tol);
                imprint_edge_point_on_face(p1, &solid_a.faces[fa_idx], vmap, tol);
            }
        }
    }
}

/// Sorted, de-duplicated vmap vertex ids on the boundary loops of `face`.
fn face_boundary_vertices(face: &FaceRecord, edges: &[EdgeRecord]) -> Vec<usize> {
    let mut out = Vec::new();
    for loop_edges in &face.loops {
        for &(edge_idx, _) in loop_edges {
            let e = &edges[edge_idx];
            out.push(e.v0);
            out.push(e.v1);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// True when the two planar faces are nearly parallel and every boundary
/// vertex of each lies within `tol` of the other's plane. Bounded by the faces'
/// own extents (not the unbounded planes), so a genuinely shallow wedge is not
/// treated as coincident.
fn faces_nearly_coplanar(
    fa: &FaceRecord,
    edges_a: &[EdgeRecord],
    fb: &FaceRecord,
    edges_b: &[EdgeRecord],
    vmap: &SharedVertexMap,
    tol: f64,
) -> bool {
    if fa.normal.cross(fb.normal).length() > NEAR_COPLANAR_MAX_SINE {
        return false;
    }
    let within = |face: &FaceRecord, other: &FaceRecord, other_edges: &[EdgeRecord]| {
        face_boundary_vertices(other, other_edges)
            .into_iter()
            .all(|v| (vmap.point(v) - face.origin).dot(face.normal).abs() <= tol)
    };
    within(fb, fa, edges_a) && within(fa, fb, edges_b)
}

fn snap_to_boundary_vertex(
    point: Point3,
    candidates: &[usize],
    fa: &FaceRecord,
    fb: &FaceRecord,
    vmap: &SharedVertexMap,
    tol: f64,
    radius: f64,
) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for &v in candidates {
        let q = vmap.point(v);
        let d = q.distance(point);
        if d > radius {
            continue;
        }
        if (q - fa.origin).dot(fa.normal).abs() > tol || (q - fb.origin).dot(fb.normal).abs() > tol
        {
            continue;
        }
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, v));
        }
    }
    best.map(|(_, v)| v)
}

fn intersect_face_pair_exact(
    fa: &FaceRecord,
    edges_a: &[EdgeRecord],
    fb: &FaceRecord,
    edges_b: &[EdgeRecord],
    imprints_a: &mut Vec<(usize, usize)>,
    imprints_b: &mut Vec<(usize, usize)>,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    if faces_nearly_coplanar(fa, edges_a, fb, edges_b, vmap, tol) {
        imprint_coplanar_edges(fb, edges_b, fa, imprints_a, vmap, tol);
        imprint_coplanar_edges(fa, edges_a, fb, imprints_b, vmap, tol);
        return;
    }
    match intersect_surfaces(
        &AnalyticSurface::Plane(fa.plane),
        &AnalyticSurface::Plane(fb.plane),
    ) {
        SurfaceSurfaceIntersection::Curve(AnalyticCurve::Line(line)) => {
            let iv_a = clip_line_to_face(&line, fa, tol);
            let iv_b = clip_line_to_face(&line, fb, tol);
            let common = intersect_intervals(&iv_a, &iv_b, tol);
            if common.is_empty() {
                return;
            }
            // A clipped endpoint is where the line leaves a face through a
            // boundary edge. When the line grazes that edge (in 3D or within
            // the face), an existing vertex that lies within `tol` of both
            // planes can sit far beyond `tol` from the computed endpoint along
            // the line. Snap to such a vertex up to the largest entity
            // tolerance instead of creating a sub-tolerance sliver edge.
            let snap_radius = MAX_ENTITY_TOLERANCE_MM;
            let mut candidates = face_boundary_vertices(fa, edges_a);
            candidates.extend(face_boundary_vertices(fb, edges_b));
            candidates.sort_unstable();
            candidates.dedup();
            for (t0, t1) in common {
                if t1 - t0 <= tol {
                    continue;
                }
                let p0 = line.point_at(t0);
                let p1 = line.point_at(t1);
                let s0 = snap_to_boundary_vertex(p0, &candidates, fa, fb, vmap, tol, snap_radius);
                let s1 = snap_to_boundary_vertex(p1, &candidates, fa, fb, vmap, tol, snap_radius);
                let v0 = s0.unwrap_or_else(|| vmap.insert(p0));
                let v1 = s1.unwrap_or_else(|| vmap.insert(p1));
                if v0 != v1 {
                    imprints_a.push((v0, v1));
                    imprints_b.push((v0, v1));
                }
            }
        }
        SurfaceSurfaceIntersection::Overlap(SurfaceOverlap::CoincidentPlanes) => {
            imprint_coplanar_edges(fb, edges_b, fa, imprints_a, vmap, tol);
            imprint_coplanar_edges(fa, edges_a, fb, imprints_b, vmap, tol);
        }
        _ => {}
    }
}

fn intersect_face_pairs_exact(
    solid_a: &SolidData,
    solid_b: &SolidData,
    face_pairs: &[(usize, usize)],
    imprints_a: &mut [Vec<(usize, usize)>],
    imprints_b: &mut [Vec<(usize, usize)>],
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    for &(fa_idx, fb_idx) in face_pairs {
        intersect_face_pair_exact(
            &solid_a.faces[fa_idx],
            &solid_a.edges,
            &solid_b.faces[fb_idx],
            &solid_b.edges,
            &mut imprints_a[fa_idx],
            &mut imprints_b[fb_idx],
            vmap,
            tol,
        );
    }
}

// ---------------------------------------------------------------------------
// P11: MeshSeeded intersection discovery + Newton refinement + exact fallback
// ---------------------------------------------------------------------------

struct FaceTriMesh {
    tris: Vec<([Point3; 3], Aabb3)>,
}

fn tessellate_face_coarse(face: &FaceRecord) -> FaceTriMesh {
    let outer_3d: Vec<Point3> = face.outer_2d.iter().map(|&uv| face.lift(uv)).collect();
    let holes_3d: Vec<Vec<Point3>> = face
        .holes_2d
        .iter()
        .map(|h| h.iter().map(|&uv| face.lift(uv)).collect())
        .collect();
    let hole_refs: Vec<&[Point3]> = holes_3d.iter().map(|h| h.as_slice()).collect();
    // Coarse deflection for seed discovery (exact surfaces are used for refinement).
    let mesh = mesh_planar_polygon(&outer_3d, &hole_refs, Deflection::new(1.0, 0.5));
    let mut tris = Vec::with_capacity(mesh.triangles.len());
    for tri in &mesh.triangles {
        let p0 = mesh.vertices[tri[0] as usize];
        let p1 = mesh.vertices[tri[1] as usize];
        let p2 = mesh.vertices[tri[2] as usize];
        let mut aabb = Aabb3::empty();
        aabb.include_point(p0);
        aabb.include_point(p1);
        aabb.include_point(p2);
        tris.push(([p0, p1, p2], aabb));
    }
    FaceTriMesh { tris }
}

fn tri_plane_clip_interval(
    tri: &[Point3; 3],
    plane_origin: Point3,
    plane_normal: Vector3,
    line_origin: Point3,
    line_dir: Vector3,
    tol: f64,
) -> Option<(f64, f64)> {
    let d = [
        (tri[0] - plane_origin).dot(plane_normal),
        (tri[1] - plane_origin).dot(plane_normal),
        (tri[2] - plane_origin).dot(plane_normal),
    ];
    let mut ts = Vec::with_capacity(4);
    for i in 0..3 {
        let j = (i + 1) % 3;
        let di = d[i];
        let dj = d[j];
        if di.abs() <= tol {
            ts.push((tri[i] - line_origin).dot(line_dir));
        }
        if (di > tol && dj < -tol) || (di < -tol && dj > tol) {
            let s = di / (di - dj);
            let pt = tri[i] + (tri[j] - tri[i]) * s;
            ts.push((pt - line_origin).dot(line_dir));
        }
    }
    if ts.is_empty() {
        return None;
    }
    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    for t in ts {
        t_min = t_min.min(t);
        t_max = t_max.max(t);
    }
    if t_max - t_min <= tol {
        None
    } else {
        Some((t_min, t_max))
    }
}

fn triangle_triangle_seed_segment(
    tri_a: &[Point3; 3],
    tri_b: &[Point3; 3],
    fa: &FaceRecord,
    fb: &FaceRecord,
    tol: f64,
) -> Option<(Point3, Point3)> {
    let cross = fa.normal.cross(fb.normal);
    let cross_len = cross.length();
    if cross_len <= ANGULAR_TOLERANCE_RAD {
        return None;
    }
    let line_dir = cross / cross_len;
    // Any point on the intersection line suffices as origin for parameter projection.
    let line_origin = Point3::ORIGIN;
    let (a0, a1) = tri_plane_clip_interval(tri_a, fb.origin, fb.normal, line_origin, line_dir, tol)?;
    let (b0, b1) = tri_plane_clip_interval(tri_b, fa.origin, fa.normal, line_origin, line_dir, tol)?;
    let lo = a0.max(b0);
    let hi = a1.min(b1);
    if hi - lo <= tol {
        return None;
    }
    // Reconstruct 3D seed points by projecting the midpoint of the triangle plane
    // intersection onto the two planes.
    let p_lo = line_origin + line_dir * lo;
    let p_hi = line_origin + line_dir * hi;
    let p0 = refine_point_to_plane_pair(p_lo, fa, fb, tol)?;
    let p1 = refine_point_to_plane_pair(p_hi, fa, fb, tol)?;
    // Restore the exact parameter along line_dir after Newton projection.
    let q0 = p0 + line_dir * (lo - (p0 - line_origin).dot(line_dir));
    let q1 = p1 + line_dir * (hi - (p1 - line_origin).dot(line_dir));
    Some((q0, q1))
}

/// Newton projection of a 3D seed point onto the intersection of two exact
/// planar surfaces (`n_a · (p - o_a) = 0`, `n_b · (p - o_b) = 0`).
fn refine_point_to_plane_pair(
    mut p: Point3,
    fa: &FaceRecord,
    fb: &FaceRecord,
    tol: f64,
) -> Option<Point3> {
    let n1 = fa.normal;
    let n2 = fb.normal;
    let n12 = n1.dot(n2);
    let det = 1.0 - n12 * n12;
    if det.abs() <= ANGULAR_TOLERANCE_RAD {
        return None;
    }
    for _ in 0..8 {
        let r1 = (p - fa.origin).dot(n1);
        let r2 = (p - fb.origin).dot(n2);
        if r1.abs() <= tol && r2.abs() <= tol {
            return Some(p);
        }
        // Minimum-norm Newton step: Δp = -α n1 - β n2.
        let alpha = (r1 - n12 * r2) / det;
        let beta = (r2 - n12 * r1) / det;
        p = p - n1 * alpha - n2 * beta;
    }
    let r1 = (p - fa.origin).dot(n1);
    let r2 = (p - fb.origin).dot(n2);
    if r1.abs() <= tol * 4.0 && r2.abs() <= tol * 4.0 {
        Some(p)
    } else {
        None
    }
}

fn intersect_face_pairs_mesh_seeded(
    solid_a: &SolidData,
    solid_b: &SolidData,
    face_pairs: &[(usize, usize)],
    imprints_a: &mut [Vec<(usize, usize)>],
    imprints_b: &mut [Vec<(usize, usize)>],
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    let meshes_a: Vec<FaceTriMesh> = solid_a.faces.iter().map(tessellate_face_coarse).collect();
    let meshes_b: Vec<FaceTriMesh> = solid_b.faces.iter().map(tessellate_face_coarse).collect();

    for &(fa_idx, fb_idx) in face_pairs {
        let fa = &solid_a.faces[fa_idx];
        let fb = &solid_b.faces[fb_idx];

        // Coplanar pairs always use exact coplanar edge imprinting.
        let cross = fa.normal.cross(fb.normal);
        if cross.length() <= ANGULAR_TOLERANCE_RAD
            || faces_nearly_coplanar(fa, &solid_a.edges, fb, &solid_b.edges, vmap, tol)
        {
            intersect_face_pair_exact(
                fa,
                &solid_a.edges,
                fb,
                &solid_b.edges,
                &mut imprints_a[fa_idx],
                &mut imprints_b[fb_idx],
                vmap,
                tol,
            );
            continue;
        }

        let ma = &meshes_a[fa_idx];
        let mb = &meshes_b[fb_idx];
        let mut seed_segs: Vec<(Point3, Point3)> = Vec::new();
        for (tri_a, box_a) in &ma.tris {
            let exp_a = expand_aabb(*box_a, tol);
            for (tri_b, box_b) in &mb.tris {
                if !crate::spatial::aabb_overlap(exp_a, expand_aabb(*box_b, tol)) {
                    continue;
                }
                if let Some(seg) = triangle_triangle_seed_segment(tri_a, tri_b, fa, fb, tol) {
                    seed_segs.push(seg);
                }
            }
        }

        if seed_segs.is_empty() {
            // Conservative fallback (P11 rule): never infer absence of an exact
            // intersection solely from a mesh miss.
            intersect_face_pair_exact(
                fa,
                &solid_a.edges,
                fb,
                &solid_b.edges,
                &mut imprints_a[fa_idx],
                &mut imprints_b[fb_idx],
                vmap,
                tol,
            );
            continue;
        }

        // Merge collinear seed intervals along the exact intersection line and
        // verify Newton-projected endpoints lie inside both trimmed faces.
        let Some(dir) = cross.normalize() else {
            intersect_face_pair_exact(
                fa,
                &solid_a.edges,
                fb,
                &solid_b.edges,
                &mut imprints_a[fa_idx],
                &mut imprints_b[fb_idx],
                vmap,
                tol,
            );
            continue;
        };
        let Some(origin) = refine_point_to_plane_pair(seed_segs[0].0, fa, fb, tol) else {
            intersect_face_pair_exact(
                fa,
                &solid_a.edges,
                fb,
                &solid_b.edges,
                &mut imprints_a[fa_idx],
                &mut imprints_b[fb_idx],
                vmap,
                tol,
            );
            continue;
        };

        let dvec = dir.as_vector();
        let mut intervals: Vec<(f64, f64)> = seed_segs
            .iter()
            .filter_map(|&(p0, p1)| {
                let t0 = (p0 - origin).dot(dvec);
                let t1 = (p1 - origin).dot(dvec);
                let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
                if hi - lo > tol { Some((lo, hi)) } else { None }
            })
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (lo, hi) in intervals {
            if let Some(last) = merged.last_mut() {
                if lo <= last.1 + tol {
                    last.1 = last.1.max(hi);
                    continue;
                }
            }
            merged.push((lo, hi));
        }

        let mut imprinted_any = false;
        for (t0, t1) in merged {
            let p0 = origin + dvec * t0;
            let p1 = origin + dvec * t1;
            let mid = origin + dvec * (0.5 * (t0 + t1));
            if fa.contains_point_2d(fa.project(mid), tol)
                && fb.contains_point_2d(fb.project(mid), tol)
            {
                let v0 = vmap.insert(p0);
                let v1 = vmap.insert(p1);
                if v0 != v1 {
                    imprints_a[fa_idx].push((v0, v1));
                    imprints_b[fb_idx].push((v0, v1));
                    imprinted_any = true;
                }
            }
        }

        if !imprinted_any {
            intersect_face_pair_exact(
                fa,
                &solid_a.edges,
                fb,
                &solid_b.edges,
                &mut imprints_a[fa_idx],
                &mut imprints_b[fb_idx],
                vmap,
                tol,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// P10: Local classification around cut edges (Liang et al. 2025)
// ---------------------------------------------------------------------------

fn build_fragment_components(frags: &[FaceFrag]) -> Vec<Vec<usize>> {
    let mut edge_to_frags: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (f_idx, frag) in frags.iter().enumerate() {
        let mut add_loop = |verts: &[usize]| {
            for i in 0..verts.len() {
                let a = verts[i];
                let b = verts[(i + 1) % verts.len()];
                let key = canonical_edge_key(a, b);
                if !frag.barrier_edges.contains(&key) {
                    edge_to_frags.entry(key).or_default().push(f_idx);
                }
            }
        };
        add_loop(&frag.outer_verts);
        for hole in &frag.hole_verts {
            add_loop(hole);
        }
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); frags.len()];
    for list in edge_to_frags.values() {
        if list.len() == 2 {
            let a = list[0];
            let b = list[1];
            if a != b {
                adj[a].push(b);
                adj[b].push(a);
            }
        }
    }

    let mut visited = vec![false; frags.len()];
    let mut components = Vec::new();
    for start in 0..frags.len() {
        if visited[start] {
            continue;
        }
        let mut comp = Vec::new();
        let mut queue = VecDeque::new();
        visited[start] = true;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            for &v in &adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    queue.push_back(v);
                }
            }
        }
        components.push(comp);
    }
    components
}

fn try_local_cut_edge_classification(
    comp: &[usize],
    frags: &[FaceFrag],
    faces: &[FaceRecord],
    other_faces: &[FaceRecord],
    vmap: &SharedVertexMap,
    tol: f64,
) -> Option<FragClass> {
    let mut vote: Option<FragClass> = None;

    for &f_idx in comp {
        let frag = &frags[f_idx];
        if frag.barrier_edges.is_empty() {
            continue;
        }
        let face = &faces[frag.face_idx];

        let mut check_loop = |verts: &[usize]| -> Result<(), ()> {
            for i in 0..verts.len() {
                let a = verts[i];
                let b = verts[(i + 1) % verts.len()];
                let key = canonical_edge_key(a, b);
                if !frag.barrier_edges.contains(&key) {
                    continue;
                }
                let pa = face.project(vmap.point(a));
                let pb = face.project(vmap.point(b));
                let d2 = pb - pa;
                let len = d2.length();
                if len <= tol {
                    continue;
                }
                // Both outer (CCW) and hole (CW) loops keep the fragment interior on
                // the left of the directed edge `pa -> pb`: `(-dy, dx)`.
                let inward_2d = Vector2::new(-d2.y / len, d2.x / len);
                let inward_3d = face.u_axis * inward_2d.x + face.v_axis * inward_2d.y;
                let pa3 = vmap.point(a);
                let pb3 = vmap.point(b);
                let mid = pa3 + (pb3 - pa3) * 0.5;

                // Find partner faces containing `mid`. Only classify locally when `mid`
                // lies strictly in the interior of a single non-coplanar partner face.
                let mut partner_hits: Vec<&FaceRecord> = Vec::new();
                for other in other_faces {
                    if (mid - other.origin).dot(other.normal).abs() <= tol * 4.0 {
                        let uv = other.project(mid);
                        if other.contains_point_2d(uv, tol) {
                            partner_hits.push(other);
                        }
                    }
                }
                if partner_hits.len() != 1 {
                    return Err(());
                }
                let partner = partner_hits[0];
                if face.normal.cross(partner.normal).length() <= ANGULAR_TOLERANCE_RAD {
                    return Err(());
                }
                let dot = inward_3d.dot(partner.normal);
                let edge_cls = if dot > ANGULAR_TOLERANCE_RAD {
                    FragClass::Out
                } else if dot < -ANGULAR_TOLERANCE_RAD {
                    FragClass::In
                } else {
                    return Err(());
                };
                match vote {
                    None => vote = Some(edge_cls),
                    Some(prev) if prev != edge_cls => return Err(()),
                    Some(_) => {}
                }
            }
            Ok(())
        };

        if check_loop(&frag.outer_verts).is_err() {
            return None;
        }
        for hole in &frag.hole_verts {
            if check_loop(hole).is_err() {
                return None;
            }
        }
    }

    vote
}

fn classify_component_global(
    comp: &[usize],
    frags: &[FaceFrag],
    faces: &[FaceRecord],
    other_faces: &[FaceRecord],
    other_solid: Shape,
    classifier: &Classifier<'_>,
    vmap: &SharedVertexMap,
    tol: f64,
) -> Result<FragClass, BooleanError> {
    for &f_idx in comp {
        let frag = &frags[f_idx];
        let face = &faces[frag.face_idx];
        let outer_2d: Vec<Point2> = frag
            .outer_verts
            .iter()
            .map(|&v| face.project(vmap.point(v)))
            .collect();
        let holes_2d: Vec<Vec<Point2>> = frag
            .hole_verts
            .iter()
            .map(|h| h.iter().map(|&v| face.project(vmap.point(v))).collect())
            .collect();
        let samples = interior_samples_2d(&outer_2d, &holes_2d, tol);
        if samples.is_empty() {
            continue;
        }
        let p1 = face.lift(samples[0]);
        let c1 = classify_sample(p1, face.normal, other_faces, other_solid, classifier, tol)?;
        if samples.len() >= 2 {
            let p2 = face.lift(samples[1]);
            let c2 = classify_sample(p2, face.normal, other_faces, other_solid, classifier, tol)?;
            if c1 != c2 {
                return Err(BooleanError::AmbiguousClassification {
                    detail: format!(
                        "interior samples disagreed on fragment {}: {:?} vs {:?}",
                        f_idx, c1, c2
                    ),
                });
            }
        }
        return Ok(c1);
    }

    Err(BooleanError::AmbiguousClassification {
        detail: "unable to obtain interior sample for connected region".to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn classify_fragments_local(
    frags: &[FaceFrag],
    faces: &[FaceRecord],
    other_faces: &[FaceRecord],
    topo: &Topology,
    other_shape: Shape,
    other_solid_data: &SolidData,
    vmap: &SharedVertexMap,
    tol: f64,
) -> Result<Vec<FragClass>, BooleanError> {
    if frags.is_empty() {
        return Ok(Vec::new());
    }

    let components = build_fragment_components(frags);
    let mut classes: Vec<Option<FragClass>> = vec![None; frags.len()];
    let mut lazy_classifier: Option<(Option<Topology>, Shape)> = None;

    for comp in components {
        let cls = if let Some(local_cls) =
            try_local_cut_edge_classification(&comp, frags, faces, other_faces, vmap, tol)
        {
            local_cls
        } else {
            if lazy_classifier.is_none() {
                let (cls_topo, cls_solid) = if has_non_identity_placement(topo, other_shape) {
                    let (t, s) = build_world_solid_for_classifier(other_solid_data, vmap)?;
                    (Some(t), s)
                } else {
                    (None, other_shape)
                };
                lazy_classifier = Some((cls_topo, cls_solid));
            }
            let (cls_topo, cls_solid) = lazy_classifier.as_ref().unwrap();
            let classifier =
                Classifier::new(cls_topo.as_ref().unwrap_or(topo)).with_tolerance(tol);
            classify_component_global(
                &comp,
                frags,
                faces,
                other_faces,
                *cls_solid,
                &classifier,
                vmap,
                tol,
            )?
        };
        for f_idx in comp {
            classes[f_idx] = Some(cls);
        }
    }

    Ok(classes.into_iter().map(|c| c.unwrap()).collect())
}

// ---------------------------------------------------------------------------
// M5.8 / P6: Batched multi-tool boolean (`boolean_batch_cut`)
// ---------------------------------------------------------------------------

/// Execute a batched boolean operation between `target_solid` and the union
/// of `tools` (`target <op> (∪ tools)`), using [`BatchPolicy::default`].
///
/// When `tools.len() < BatchPolicy::default().crossover_threshold`, dispatches
/// sequentially through [`boolean_solids`]. Otherwise, partitions independent /
/// disjoint tool groups via `Bvh`, collects target–tool and within-group
/// tool–tool intersections, splits each affected face once, and classifies
/// fragments against the union of cutters.
pub fn boolean_batch_cut(
    topo: &Topology,
    target_solid: Shape,
    tools: &[Shape],
    op: BooleanOp,
) -> Result<BooleanResult, BooleanError> {
    boolean_batch_cut_with_policy(topo, target_solid, tools, op, BatchPolicy::default())
}

/// Execute [`boolean_batch_cut`] with an explicit [`BatchPolicy`].
pub fn boolean_batch_cut_with_policy(
    topo: &Topology,
    target_solid: Shape,
    tools: &[Shape],
    op: BooleanOp,
    policy: BatchPolicy,
) -> Result<BooleanResult, BooleanError> {
    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    if tools.is_empty() {
        if op == BooleanOp::Common {
            return Ok(BooleanResult {
                topology: Topology::new(),
                shape: None,
                solids: Vec::new(),
                shells: Vec::new(),
                face_origins: Vec::new(),
            });
        }
        let mut vmap = SharedVertexMap::new(tol);
        let data = extract_solid_data(topo, target_solid, &mut vmap, tol)?;
        let frags: Vec<FaceFragment> = data
            .faces
            .iter()
            .enumerate()
            .map(|(face_idx, face)| {
                let outer_verts = face.loops[0]
                    .iter()
                    .map(|&(e_idx, fwd)| {
                        let e = &data.edges[e_idx];
                        if fwd { e.v0 } else { e.v1 }
                    })
                    .collect();
                let hole_verts = face.loops[1..]
                    .iter()
                    .map(|lp| {
                        lp.iter()
                            .map(|&(e_idx, fwd)| {
                                let e = &data.edges[e_idx];
                                if fwd { e.v0 } else { e.v1 }
                            })
                            .collect()
                    })
                    .collect();
                let frag = FaceFrag {
                    face_idx,
                    outer_verts,
                    hole_verts,
                    barrier_edges: BTreeSet::new(),
                };
                build_face_fragment(&frag, face, false, &vmap)
            })
            .collect();
        let sources: Vec<_> =
            data.faces.iter().map(|face| (BooleanOperand::A, face.source_face, false)).collect();
        return stitch_with_sources(frags, tol, &sources);
    }

    if tools.len() == 1 {
        return boolean_solids(topo, target_solid, tools[0], op);
    }

    // Sequential path below crossover threshold (for Cut and Fuse where
    // sequential folding is exact: (A \ T0) \ T1 = A \ (T0 ∪ T1)).
    if tools.len() < policy.crossover_threshold && op != BooleanOp::Common {
        let mut acc = boolean_solids(topo, target_solid, tools[0], op)?;
        for (index, &tool) in tools.iter().enumerate().skip(1) {
            let operand = BooleanOperand::B { index };
            let Some(acc_shape) = acc.shape else {
                if op == BooleanOp::Cut {
                    return Ok(acc);
                }
                // Fuse with empty accumulator: copy remaining tools.
                let mut vmap = SharedVertexMap::new(tol);
                let t_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
                let (t_topo, t_shape) = build_world_solid_for_classifier(&t_data, &vmap)?;
                acc = boolean_batch_cut_with_policy(&t_topo, t_shape, &[], op, policy)?;
                let origins = rebuilt_face_origins(&t_topo, t_shape, &t_data, operand);
                acc.face_origins = chain_face_origins(&acc.face_origins, &origins, &BTreeMap::new());
                continue;
            };
            let previous: BTreeMap<ShapeId, FaceOrigin> =
                acc.face_origins.iter().map(|origin| (origin.face, *origin)).collect();
            let mut merged_topo = acc.topology;
            let mut vmap = SharedVertexMap::new(tol);
            let tool_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
            let tool_shape_in_merged = add_solid_data_to_topology(&mut merged_topo, &tool_data, &vmap)?;
            let tool_origins =
                rebuilt_face_origins(&merged_topo, tool_shape_in_merged, &tool_data, operand);
            acc = boolean_solids(&merged_topo, acc_shape, tool_shape_in_merged, op)?;
            acc.face_origins = chain_face_origins(&acc.face_origins, &previous, &tool_origins);
        }
        return Ok(acc);
    }

    // Batched single-pass path (P6).
    let mut vmap = SharedVertexMap::new(tol);
    let mut target_data = extract_solid_data(topo, target_solid, &mut vmap, tol)?;
    let target_aabb = solid_aabb(&target_data);

    let mut active_tools: Vec<SolidData> = Vec::with_capacity(tools.len());
    let mut active_tool_aabbs: Vec<Aabb3> = Vec::with_capacity(tools.len());
    let mut active_tool_shapes: Vec<Shape> = Vec::with_capacity(tools.len());
    let mut active_tool_indices: Vec<usize> = Vec::with_capacity(tools.len());

    for (tool_index, &tool) in tools.iter().enumerate() {
        let t_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
        let t_aabb = solid_aabb(&t_data);
        if !crate::spatial::aabb_overlap(expand_aabb(target_aabb, tol), expand_aabb(t_aabb, tol)) {
            if op == BooleanOp::Fuse {
                // Disjoint tool in Fuse: may still overlap other tools, so keep in active_tools.
                active_tools.push(t_data);
                active_tool_aabbs.push(t_aabb);
                active_tool_shapes.push(tool);
                active_tool_indices.push(tool_index);
            }
            // For Cut and Common, a tool disjoint from target cannot affect the result.
            continue;
        }
        active_tools.push(t_data);
        active_tool_aabbs.push(t_aabb);
        active_tool_shapes.push(tool);
        active_tool_indices.push(tool_index);
    }

    if active_tools.is_empty() {
        return boolean_batch_cut_with_policy(topo, target_solid, &[], op, policy);
    }

    // Partition independent / disjoint tool groups via BVH conservative overlap bounds.
    let bvh_tools = Bvh::build_with_tolerance(&active_tool_aabbs, tol);
    let tool_groups = partition_tool_groups(&active_tool_aabbs, &bvh_tools, tol);

    let target_face_boxes: Vec<Aabb3> = target_data.faces.iter().map(|f| f.aabb).collect();
    let bvh_target_faces = Bvh::build_with_tolerance(&target_face_boxes, tol);
    let bvh_tool_faces: Vec<Bvh> = active_tools
        .iter()
        .map(|td| {
            let boxes: Vec<Aabb3> = td.faces.iter().map(|f| f.aabb).collect();
            Bvh::build_with_tolerance(&boxes, tol)
        })
        .collect();

    let mut imprints_target: Vec<Vec<(usize, usize)>> = vec![Vec::new(); target_data.faces.len()];
    let mut imprints_tools: Vec<Vec<Vec<(usize, usize)>>> = active_tools
        .iter()
        .map(|td| vec![Vec::new(); td.faces.len()])
        .collect();

    // 1) Collect all target-tool intersections.
    for (t_idx, t_data) in active_tools.iter().enumerate() {
        if !crate::spatial::aabb_overlap(
            expand_aabb(target_aabb, tol),
            expand_aabb(active_tool_aabbs[t_idx], tol),
        ) {
            continue;
        }
        imprint_edge_points_between_solids(
            &target_data,
            t_data,
            &bvh_target_faces,
            &bvh_tool_faces[t_idx],
            &mut vmap,
            tol,
        );
        for (fa_idx, fa) in target_data.faces.iter().enumerate() {
            let candidates = bvh_tool_faces[t_idx].query_box(expand_aabb(fa.aabb, tol));
            for fb_idx in candidates {
                intersect_face_pair_exact(
                    fa,
                    &target_data.edges,
                    &t_data.faces[fb_idx],
                    &t_data.edges,
                    &mut imprints_target[fa_idx],
                    &mut imprints_tools[t_idx][fb_idx],
                    &mut vmap,
                    tol,
                );
            }
        }
    }

    // 2) Collect within-group tool-tool intersections (disjoint groups skip this).
    for group in &tool_groups {
        for a_pos in 0..group.len() {
            let i = group[a_pos];
            for b_pos in (a_pos + 1)..group.len() {
                let j = group[b_pos];
                if !crate::spatial::aabb_overlap(
                    expand_aabb(active_tool_aabbs[i], tol),
                    expand_aabb(active_tool_aabbs[j], tol),
                ) {
                    continue;
                }
                imprint_edge_points_between_solids(
                    &active_tools[i],
                    &active_tools[j],
                    &bvh_tool_faces[i],
                    &bvh_tool_faces[j],
                    &mut vmap,
                    tol,
                );
                for (fa_idx, fa) in active_tools[i].faces.iter().enumerate() {
                    let candidates = bvh_tool_faces[j].query_box(expand_aabb(fa.aabb, tol));
                    for fb_idx in candidates {
                        let (left, right) = imprints_tools.split_at_mut(j);
                        intersect_face_pair_exact(
                            fa,
                            &active_tools[i].edges,
                            &active_tools[j].faces[fb_idx],
                            &active_tools[j].edges,
                            &mut left[i][fa_idx],
                            &mut right[0][fb_idx],
                            &mut vmap,
                            tol,
                        );
                    }
                }
            }
        }
    }

    // 3) Split each affected target face and tool face once.
    split_solid_edges(&mut target_data, &vmap, tol);
    let frags_target = split_solid_faces(&target_data, &imprints_target, &mut vmap, tol)?;

    let mut frags_tools = Vec::with_capacity(active_tools.len());
    for (t_idx, t_data) in active_tools.iter_mut().enumerate() {
        split_solid_edges(t_data, &vmap, tol);
        frags_tools.push(split_solid_faces(t_data, &imprints_tools[t_idx], &mut vmap, tol)?);
    }

    // 4) Build classifiers for target and each active tool.
    let (cls_topo_target, cls_solid_target) = if has_non_identity_placement(topo, target_solid) {
        let (t, s) = build_world_solid_for_classifier(&target_data, &vmap)?;
        (Some(t), s)
    } else {
        (None, target_solid)
    };
    let classifier_target =
        Classifier::new(cls_topo_target.as_ref().unwrap_or(topo)).with_tolerance(tol);

    let mut tool_classifiers: Vec<(Option<Topology>, Shape)> = Vec::with_capacity(active_tools.len());
    for (t_idx, &t_shape) in active_tool_shapes.iter().enumerate() {
        if has_non_identity_placement(topo, t_shape) {
            let (t, s) = build_world_solid_for_classifier(&active_tools[t_idx], &vmap)?;
            tool_classifiers.push((Some(t), s));
        } else {
            tool_classifiers.push((None, t_shape));
        }
    }

    // 5) Classify target fragments against the union of cutters (via BVH lookup).
    let mut selected: Vec<FaceFragment> = Vec::new();
    let mut sources = Vec::new();

    let target_comps = build_fragment_components(&frags_target);
    for comp in target_comps {
        let cls = classify_target_component_against_union(
            &comp,
            &frags_target,
            &target_data.faces,
            &active_tools,
            &tool_classifiers,
            topo,
            &bvh_tools,
            &vmap,
            tol,
        )?;
        let keep = match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        };
        if keep {
            for f_idx in comp {
                let frag = &frags_target[f_idx];
                sources.push((BooleanOperand::A, target_data.faces[frag.face_idx].source_face, false));
                selected.push(build_face_fragment(
                    frag,
                    &target_data.faces[frag.face_idx],
                    false,
                    &vmap,
                ));
            }
        }
    }

    // 6) Classify each tool's fragments against target and sibling tools in its group.
    for (t_idx, frags_t) in frags_tools.iter().enumerate() {
        let comps = build_fragment_components(frags_t);
        for comp in comps {
            let Some((cls_vs_target, inside_other_tool)) = classify_tool_component(
                t_idx,
                &comp,
                frags_t,
                &active_tools,
                &target_data.faces,
                cls_solid_target,
                &classifier_target,
                &tool_classifiers,
                topo,
                &bvh_tools,
                &vmap,
                tol,
            )?
            else {
                continue;
            };
            if inside_other_tool {
                continue;
            }
            let (keep, reverse) = match op {
                BooleanOp::Fuse => (matches!(cls_vs_target, FragClass::Out), false),
                BooleanOp::Cut => (matches!(cls_vs_target, FragClass::In), true),
                BooleanOp::Common => (matches!(cls_vs_target, FragClass::In), false),
            };
            if keep {
                for f_idx in comp {
                    let frag = &frags_t[f_idx];
                    sources.push((
                        BooleanOperand::B { index: active_tool_indices[t_idx] },
                        active_tools[t_idx].faces[frag.face_idx].source_face,
                        reverse,
                    ));
                    selected.push(build_face_fragment(
                        frag,
                        &active_tools[t_idx].faces[frag.face_idx],
                        reverse,
                        &vmap,
                    ));
                }
            }
        }
    }

    stitch_with_sources(selected, tol, &sources)
}

/// Origins of a solid rebuilt from `data`, whose faces are added in order.
fn rebuilt_face_origins(
    topo: &Topology,
    shape: Shape,
    data: &SolidData,
    operand: BooleanOperand,
) -> BTreeMap<ShapeId, FaceOrigin> {
    let mut faces = Vec::with_capacity(data.faces.len());
    collect_faces_with_placement(topo, shape, Transform3::IDENTITY, Orientation::Forward, &mut faces);
    faces
        .iter()
        .zip(&data.faces)
        .map(|(face, record)| {
            let face = face.id();
            (face, FaceOrigin { face, operand, source_face: record.source_face, reversed: false })
        })
        .collect()
}

/// Re-express one step's origins in the caller's topology through the origins
/// of that step's own operands.
fn chain_face_origins(
    step: &[FaceOrigin],
    a: &BTreeMap<ShapeId, FaceOrigin>,
    b: &BTreeMap<ShapeId, FaceOrigin>,
) -> Vec<FaceOrigin> {
    step.iter()
        .filter_map(|origin| {
            let source = match origin.operand {
                BooleanOperand::A => a.get(&origin.source_face),
                BooleanOperand::B { .. } => b.get(&origin.source_face),
            }?;
            Some(FaceOrigin {
                face: origin.face,
                reversed: origin.reversed != source.reversed,
                ..*source
            })
        })
        .collect()
}

fn solid_aabb(solid: &SolidData) -> Aabb3 {
    let mut aabb = Aabb3::empty();
    for f in &solid.faces {
        aabb.include_aabb(f.aabb);
    }
    aabb
}

fn partition_tool_groups(aabbs: &[Aabb3], bvh: &Bvh, tol: f64) -> Vec<Vec<usize>> {
    let n = aabbs.len();
    let mut visited = vec![false; n];
    let mut groups = Vec::new();
    for start in 0..n {
        if visited[start] {
            continue;
        }
        let mut group = Vec::new();
        let mut queue = VecDeque::new();
        visited[start] = true;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            group.push(u);
            for v in bvh.query_box(expand_aabb(aabbs[u], tol)) {
                if !visited[v] {
                    visited[v] = true;
                    queue.push_back(v);
                }
            }
        }
        group.sort_unstable();
        groups.push(group);
    }
    groups
}

fn point_aabb(pt: Point3) -> Aabb3 {
    let mut aabb = Aabb3::empty();
    aabb.include_point(pt);
    aabb
}

#[allow(clippy::too_many_arguments)]
fn classify_sample_against_union(
    point: Point3,
    face_normal: Vector3,
    tools: &[SolidData],
    tool_classifiers: &[(Option<Topology>, Shape)],
    topo: &Topology,
    bvh_tools: &Bvh,
    tol: f64,
) -> Result<FragClass, BooleanError> {
    let candidates = bvh_tools.query_box(expand_aabb(point_aabb(point), tol));
    let mut saw_on_same = false;
    let mut saw_on_opposite = false;

    for t_idx in candidates {
        let (cls_topo, cls_solid) = &tool_classifiers[t_idx];
        let classifier = Classifier::new(cls_topo.as_ref().unwrap_or(topo)).with_tolerance(tol);
        let cls = classify_sample(
            point,
            face_normal,
            &tools[t_idx].faces,
            *cls_solid,
            &classifier,
            tol,
        )?;
        match cls {
            FragClass::In => return Ok(FragClass::In),
            FragClass::OnSame => saw_on_same = true,
            FragClass::OnOpposite => saw_on_opposite = true,
            FragClass::Out => {}
        }
    }

    if saw_on_same {
        Ok(FragClass::OnSame)
    } else if saw_on_opposite {
        Ok(FragClass::OnOpposite)
    } else {
        Ok(FragClass::Out)
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_target_component_against_union(
    comp: &[usize],
    frags: &[FaceFrag],
    faces: &[FaceRecord],
    tools: &[SolidData],
    tool_classifiers: &[(Option<Topology>, Shape)],
    topo: &Topology,
    bvh_tools: &Bvh,
    vmap: &SharedVertexMap,
    tol: f64,
) -> Result<FragClass, BooleanError> {
    for &f_idx in comp {
        let frag = &frags[f_idx];
        let face = &faces[frag.face_idx];
        let outer_2d: Vec<Point2> = frag
            .outer_verts
            .iter()
            .map(|&v| face.project(vmap.point(v)))
            .collect();
        let holes_2d: Vec<Vec<Point2>> = frag
            .hole_verts
            .iter()
            .map(|h| h.iter().map(|&v| face.project(vmap.point(v))).collect())
            .collect();
        let samples = interior_samples_2d(&outer_2d, &holes_2d, tol);
        if samples.is_empty() {
            continue;
        }
        let p1 = face.lift(samples[0]);
        let c1 = classify_sample_against_union(
            p1,
            face.normal,
            tools,
            tool_classifiers,
            topo,
            bvh_tools,
            tol,
        )?;
        if samples.len() >= 2 {
            let p2 = face.lift(samples[1]);
            let c2 = classify_sample_against_union(
                p2,
                face.normal,
                tools,
                tool_classifiers,
                topo,
                bvh_tools,
                tol,
            )?;
            if c1 != c2 {
                return Err(BooleanError::AmbiguousClassification {
                    detail: format!(
                        "interior samples disagreed on target fragment {}: {:?} vs {:?}",
                        f_idx, c1, c2
                    ),
                });
            }
        }
        return Ok(c1);
    }

    Err(BooleanError::AmbiguousClassification {
        detail: "unable to obtain interior sample for target region".to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn classify_tool_component(
    tool_idx: usize,
    comp: &[usize],
    frags: &[FaceFrag],
    tools: &[SolidData],
    target_faces: &[FaceRecord],
    cls_solid_target: Shape,
    classifier_target: &Classifier<'_>,
    tool_classifiers: &[(Option<Topology>, Shape)],
    topo: &Topology,
    bvh_tools: &Bvh,
    vmap: &SharedVertexMap,
    tol: f64,
) -> Result<Option<(FragClass, bool)>, BooleanError> {
    let faces = &tools[tool_idx].faces;
    for &f_idx in comp {
        let frag = &frags[f_idx];
        let face = &faces[frag.face_idx];
        let outer_2d: Vec<Point2> = frag
            .outer_verts
            .iter()
            .map(|&v| face.project(vmap.point(v)))
            .collect();
        let holes_2d: Vec<Vec<Point2>> = frag
            .hole_verts
            .iter()
            .map(|h| h.iter().map(|&v| face.project(vmap.point(v))).collect())
            .collect();
        let samples = interior_samples_2d(&outer_2d, &holes_2d, tol);
        if samples.is_empty() {
            continue;
        }

        let eval_sample = |pt: Point3| -> Result<(FragClass, bool), BooleanError> {
            let c_target = classify_sample(
                pt,
                face.normal,
                target_faces,
                cls_solid_target,
                classifier_target,
                tol,
            )?;
            let mut suppressed = false;
            let candidates = bvh_tools.query_box(expand_aabb(point_aabb(pt), tol));
            for other_idx in candidates {
                if other_idx == tool_idx {
                    continue;
                }
                let (cls_topo, cls_solid) = &tool_classifiers[other_idx];
                let classifier =
                    Classifier::new(cls_topo.as_ref().unwrap_or(topo)).with_tolerance(tol);
                let c_other = classify_sample(
                    pt,
                    face.normal,
                    &tools[other_idx].faces,
                    *cls_solid,
                    &classifier,
                    tol,
                )?;
                match c_other {
                    FragClass::In | FragClass::OnOpposite => {
                        suppressed = true;
                        break;
                    }
                    FragClass::OnSame if other_idx < tool_idx => {
                        suppressed = true;
                        break;
                    }
                    _ => {}
                }
            }
            Ok((c_target, suppressed))
        };

        let r1 = eval_sample(face.lift(samples[0]))?;
        if samples.len() >= 2 {
            let r2 = eval_sample(face.lift(samples[1]))?;
            if r1 != r2 {
                return Err(BooleanError::AmbiguousClassification {
                    detail: format!(
                        "interior samples disagreed on tool {} fragment {}: {:?} vs {:?}",
                        tool_idx, f_idx, r1, r2
                    ),
                });
            }
        }
        return Ok(Some(r1));
    }

    Err(BooleanError::AmbiguousClassification {
        detail: format!("unable to obtain interior sample for tool {} region", tool_idx),
    })
}

fn add_solid_data_to_topology(
    topo: &mut Topology,
    solid: &SolidData,
    vmap: &SharedVertexMap,
) -> Result<Shape, BooleanError> {
    let mut faces = Vec::with_capacity(solid.faces.len());
    for face in &solid.faces {
        let outer: Vec<Point3> = face.loops[0]
            .iter()
            .map(|&(e_idx, fwd)| {
                let e = &solid.edges[e_idx];
                vmap.point(if fwd { e.v0 } else { e.v1 })
            })
            .collect();
        let holes: Vec<Vec<Point3>> = face.loops[1..]
            .iter()
            .map(|lp| {
                lp.iter()
                    .map(|&(e_idx, fwd)| {
                        let e = &solid.edges[e_idx];
                        vmap.point(if fwd { e.v0 } else { e.v1 })
                    })
                    .collect()
            })
            .collect();
        let hole_refs: Vec<&[Point3]> = holes.iter().map(|h| h.as_slice()).collect();
        faces.push(topo.add_polygon_face_with_holes(&outer, &hole_refs)?);
    }
    let shell = topo.add_shell(&faces)?;
    Ok(topo.add_solid(&[shell])?)
}

// ---------------------------------------------------------------------------
// General (curved-surface) boolean pipeline
// ---------------------------------------------------------------------------

fn solid_is_planar(topo: &Topology, root: Shape) -> bool {
    let mut faces = Vec::new();
    collect_faces_with_placement(
        topo,
        root,
        Transform3::IDENTITY,
        Orientation::Forward,
        &mut faces,
    );
    for face in faces {
        if let Some(geom) = face_surface_geom(topo, face) {
            if !matches!(geom, SurfaceGeom::Plane(_)) {
                return false;
            }
        }
        let mut wires = Vec::new();
        if let Some(outer) = topo.face_outer_wire(face) {
            wires.push(outer);
        }
        if let Some(inners) = topo.face_inner_wires(face) {
            wires.extend_from_slice(inners);
        }
        for wire in wires {
            let Some(edges) = topo.wire_edges(wire) else {
                continue;
            };
            for &edge in edges {
                if let Some(cgeom) = edge_curve_geom(topo, edge) {
                    if !matches!(cgeom, CurveGeom::Segment { .. } | CurveGeom::Line(_)) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

#[derive(Clone, Debug)]
struct CEdge {
    v0: usize,
    v1: usize,
    curve: WCurve,
    t0: f64,
    t1: f64,
    aabb: Aabb3,
    /// Of `curve` over `t0..t1`, which never change.
    samples: CurveSamples,
    split_params: Vec<f64>,
    sub_edges: Vec<(usize, usize, f64, f64)>,
}

#[derive(Clone, Debug)]
struct CFaceEdgeUse {
    edge_idx: usize,
    forward: bool,
    pcurve: ParameterCurve,
    degenerate_pole: bool,
}

#[derive(Clone, Debug)]
struct CImprint {
    curve: WCurve,
    t0: f64,
    t1: f64,
    v0: usize,
    v1: usize,
}

/// Chords per curved trim edge in a planar face's trim polygons (at least).
const TRIM_CHORDS: usize = 64;

#[derive(Clone)]
struct CFace {
    disk: Option<(Point3, f64)>,
    source_face: ShapeId,
    surf: WSurf,
    handle: SurfaceHandle,
    reversed: bool,
    aabb: Aabb3,
    uv_bounds: ((f64, f64), (f64, f64)),
    loops: Vec<Vec<CFaceEdgeUse>>,
    outer_uv: Vec<Point2>,
    holes_uv: Vec<Vec<Point2>>,
    /// Largest distance between a curved trim edge and the chords of it in
    /// `outer_uv`/`holes_uv`; computed on first use.
    trim_sagitta: std::sync::OnceLock<f64>,
    /// Chords of the curved trim pcurves, as `trim_sagitta` measures them,
    /// with their joint bounds; computed on first use.
    curved_trim_chords: std::sync::OnceLock<(Aabb2, Vec<(Point2, Point2)>)>,
    /// Shared start and end of every non-degenerate edge use's pcurve, in
    /// loop order; computed on first use.
    trim_ends: std::sync::OnceLock<Vec<(Point2, Point2)>>,
}

impl CFace {
    fn contains_uv(&self, uv: Point2) -> bool {
        let mut u_shifts = [0.0f64; 3];
        let mut v_shifts = [0.0f64; 3];
        let nu = if let Some(p) = self.surf.period_u() {
            u_shifts = [-p, 0.0, p];
            3
        } else {
            1
        };
        let nv = if let Some(p) = self.surf.period_v() {
            v_shifts = [-p, 0.0, p];
            3
        } else {
            1
        };
        for &du in &u_shifts[..nu] {
            for &dv in &v_shifts[..nv] {
                let cand = Point2::new(uv.x + du, uv.y + dv);
                if point_in_polygon(&self.outer_uv, cand) == PointLocation::Outside {
                    continue;
                }
                let in_hole = self
                    .holes_uv
                    .iter()
                    .any(|h| point_in_polygon(h, cand) == PointLocation::Inside);
                if !in_hole {
                    return true;
                }
            }
        }
        false
    }

    fn contains_point_3d(&self, p: Point3, tol: f64) -> bool {
        if self.surf.signed_distance(p).abs() > tol * 8.0 {
            return false;
        }
        // A full disk is tested exactly at any tolerance: its sampled UV
        // polygon cuts off a band along the rim as deep as the chord sagitta,
        // far beyond tolerance, where real contacts with the rim can lie.
        if let Some((center, radius)) = self.disk {
            return p.distance(center) <= radius + tol;
        }
        let Some(uv) = self.surf.inverse(p) else {
            return false;
        };
        if self.surf.eval(uv).distance(p) > tol * 8.0 {
            return false;
        }
        let sagitta = if self.surf.is_plane() { self.trim_sagitta() } else { 0.0 };
        let inside = if sagitta > tol && self.near_curved_trim(uv, 2.0 * sagitta + tol) {
            self.contains_uv_on_trim_curves(uv, tol)
        } else {
            self.contains_uv(uv)
        };
        if inside {
            return true;
        }
        // The UV trim polygons use chords of the sampled boundary curves, so
        // a point exactly on a curved trim can lie just outside the chords.
        // Treat it as contained when it is within tolerance of a trim curve.
        self.boundary_within(p, uv, tol * 8.0)
    }

    /// Upper bound of the trim polygons' chord sagitta (they hold at least
    /// 64 chords per curved edge).
    fn trim_sagitta(&self) -> f64 {
        *self.trim_sagitta.get_or_init(|| {
            let mut sagitta: f64 = 0.0;
            for edge_use in self.loops.iter().flatten() {
                if edge_use.degenerate_pole
                    || matches!(edge_use.pcurve, ParameterCurve::Line { .. })
                {
                    continue;
                }
                let pcurve = &edge_use.pcurve;
                let mut a = pcurve.eval_normalized(0.0);
                for i in 1..=TRIM_CHORDS {
                    let s = i as f64 / TRIM_CHORDS as f64;
                    let b = pcurve.eval_normalized(s);
                    let m = pcurve.eval_normalized(s - 0.5 / TRIM_CHORDS as f64);
                    let (dx, dy) = (b.x - a.x, b.y - a.y);
                    let length = (dx * dx + dy * dy).sqrt();
                    let offset = if length > 0.0 {
                        ((m.x - a.x) * dy - (m.y - a.y) * dx).abs() / length
                    } else {
                        m.distance(a)
                    };
                    sagitta = sagitta.max(offset);
                    a = b;
                }
            }
            sagitta
        })
    }

    /// Whether `uv` lies within `reach` of a chord of a curved trim: only
    /// there can the chord polygons misjudge containment.
    fn near_curved_trim(&self, uv: Point2, reach: f64) -> bool {
        let (bounds, chords) = self.curved_trim_chords.get_or_init(|| {
            let mut bounds = Aabb2::from_points(std::iter::empty());
            let mut chords = Vec::new();
            for edge_use in self.loops.iter().flatten() {
                if edge_use.degenerate_pole
                    || matches!(edge_use.pcurve, ParameterCurve::Line { .. })
                {
                    continue;
                }
                let mut a = edge_use.pcurve.eval_normalized(0.0);
                bounds.include_point(a);
                for i in 1..=TRIM_CHORDS {
                    let b = edge_use.pcurve.eval_normalized(i as f64 / TRIM_CHORDS as f64);
                    bounds.include_point(b);
                    chords.push((a, b));
                    a = b;
                }
            }
            (bounds, chords)
        });
        if chords.is_empty()
            || uv.x < bounds.min.x - reach
            || uv.x > bounds.max.x + reach
            || uv.y < bounds.min.y - reach
            || uv.y > bounds.max.y + reach
        {
            return false;
        }
        chords.iter().any(|&(a, b)| {
            if uv.x < a.x.min(b.x) - reach
                || uv.x > a.x.max(b.x) + reach
                || uv.y < a.y.min(b.y) - reach
                || uv.y > a.y.max(b.y) + reach
            {
                return false;
            }
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let length_squared = dx * dx + dy * dy;
            let t = if length_squared > 0.0 {
                (((uv.x - a.x) * dx + (uv.y - a.y) * dy) / length_squared).clamp(0.0, 1.0)
            } else {
                0.0
            };
            uv.distance(Point2::new(a.x + t * dx, a.y + t * dy)) <= reach
        })
    }

    /// Even-odd containment against the trim pcurves themselves, for a
    /// non-periodic (planar) face. `outer_uv` holds only 64 chords per curved
    /// edge, so a point between a long arc and its chords is misjudged by up
    /// to the chord sagitta (about 0.01 mm on a 10 mm rim). Here each chord
    /// that comes near the ray is subdivided until it is within `tol` of its
    /// curve, so the answer is exact to tolerance.
    fn contains_uv_on_trim_curves(&self, uv: Point2, tol: f64) -> bool {
        // A crossing of the ray from `uv` towards +u by the chord `a`-`b`.
        let crosses = |a: Point2, b: Point2| {
            (a.y > uv.y) != (b.y > uv.y)
                && a.x + (uv.y - a.y) / (b.y - a.y) * (b.x - a.x) > uv.x
        };
        fn refined(
            pcurve: &ParameterCurve,
            (s0, a): (f64, Point2),
            (s1, b): (f64, Point2),
            uv: Point2,
            tol: f64,
            depth: u32,
            crosses: &dyn Fn(Point2, Point2) -> bool,
        ) -> usize {
            let sm = 0.5 * (s0 + s1);
            let m = pcurve.eval_normalized(sm);
            // Twice the midpoint's offset from the chord bounds the bulge of
            // a smooth span; spans clear of the ray by more cannot change.
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let length = (dx * dx + dy * dy).sqrt();
            let bulge = if length > 0.0 {
                ((m.x - a.x) * dy - (m.y - a.y) * dx).abs() / length
            } else {
                m.distance(a)
            };
            let reach = 2.0 * bulge + tol;
            let clear = a.y.min(b.y) - reach > uv.y
                || a.y.max(b.y) + reach < uv.y
                || a.x.max(b.x) + reach < uv.x;
            if clear || bulge <= tol || depth >= 24 {
                return usize::from(crosses(a, b));
            }
            refined(pcurve, (s0, a), (sm, m), uv, tol, depth + 1, crosses)
                + refined(pcurve, (sm, m), (s1, b), uv, tol, depth + 1, crosses)
        }
        // The half-open crossing rule counts a ray through a vertex once only
        // if both spans meeting there end at the very same point. Evaluated
        // pcurve ends differ in the last bits (a full circle's end is not
        // bitwise its start), so every span end is replaced by the first
        // end seen at that vertex. Pcurves run along their edge, not the
        // use, so ends are matched by position rather than by order.
        let ends = self.trim_ends.get_or_init(|| {
            let mut vertices: Vec<Point2> = Vec::new();
            let mut vertex = |point: Point2| -> Point2 {
                if let Some(known) = vertices.iter().find(|v| v.distance(point) <= UV_VERTEX_MATCH)
                {
                    return *known;
                }
                vertices.push(point);
                point
            };
            self.loops
                .iter()
                .flatten()
                .filter(|edge_use| !edge_use.degenerate_pole)
                .map(|edge_use| match &edge_use.pcurve {
                    ParameterCurve::Line { start, end } => (vertex(*start), vertex(*end)),
                    pcurve => {
                        let start = vertex(pcurve.eval_normalized(0.0));
                        (start, vertex(pcurve.eval_normalized(1.0)))
                    }
                })
                .collect()
        });
        let mut crossings = 0usize;
        let uses = self.loops.iter().flatten().filter(|edge_use| !edge_use.degenerate_pole);
        for (edge_use, &(start, end)) in uses.zip(ends) {
            let pcurve = &edge_use.pcurve;
            if matches!(pcurve, ParameterCurve::Line { .. }) {
                crossings += usize::from(crosses(start, end));
                continue;
            }
            let mut previous = (0.0, start);
            for i in 1..=TRIM_CHORDS {
                let s = i as f64 / TRIM_CHORDS as f64;
                let next = (s, if i == TRIM_CHORDS { end } else { pcurve.eval_normalized(s) });
                crossings += refined(pcurve, previous, next, uv, tol, 0, &crosses);
                previous = next;
            }
        }
        crossings % 2 == 1
    }

    fn boundary_within_3d(&self, point: Point3, tolerance: f64) -> bool {
        self.surf
            .inverse(point)
            .is_some_and(|uv| self.boundary_within(point, uv, tolerance))
    }

    fn boundary_within(&self, point: Point3, uv: Point2, tolerance: f64) -> bool {
        let u_shifts: Vec<f64> = match self.surf.period_u() {
            Some(period) => vec![-period, 0.0, period],
            None => vec![0.0],
        };
        let v_shifts: Vec<f64> = match self.surf.period_v() {
            Some(period) => vec![-period, 0.0, period],
            None => vec![0.0],
        };
        let distance_2d = |a: Point2, b: Point2| -> f64 { a.distance(b) };
        // Plane parameters are distances, so a trim whose control points all
        // lie farther than `tolerance` from the point cannot come within it.
        // `uv` is the foot of `point`, never farther from the trim than the
        // point itself. Doubling covers rounding.
        // A cylinder's `v` is an axial distance, so that alone rules out too.
        let isometric = self.surf.is_plane();
        let axial = isometric || matches!(self.surf.geom, SurfaceGeom::Cylinder(_));
        let reach = tolerance * 2.0;
        for uses in &self.loops {
            for edge_use in uses {
                if edge_use.degenerate_pole {
                    continue;
                }
                let pc = &edge_use.pcurve;
                for &du in &u_shifts {
                    for &dv in &v_shifts {
                        let target = Point2::new(uv.x + du, uv.y + dv);
                        let (du_gap, dv_gap) = control_box_gap(pc, target);
                        if (isometric && du_gap > reach) || (axial && dv_gap > reach) {
                            continue;
                        }
                        let best_s = match pc {
                            ParameterCurve::Line { start, end } => {
                                let dx = end.x - start.x;
                                let dy = end.y - start.y;
                                let length_squared = dx * dx + dy * dy;
                                if length_squared <= f64::EPSILON {
                                    0.0
                                } else {
                                    (((target.x - start.x) * dx + (target.y - start.y) * dy)
                                        / length_squared)
                                        .clamp(0.0, 1.0)
                                }
                            }
                            _ => {
                                let count = 32usize;
                                let mut best_s = 0.0;
                                let mut best = f64::INFINITY;
                                for index in 0..=count {
                                    let s = index as f64 / count as f64;
                                    let d = distance_2d(pc.eval_normalized(s), target);
                                    if d < best {
                                        best = d;
                                        best_s = s;
                                    }
                                }
                                let mut lo = (best_s - 1.0 / count as f64).max(0.0);
                                let mut hi = (best_s + 1.0 / count as f64).min(1.0);
                                for _ in 0..32 {
                                    let mid1 = lo + (hi - lo) / 3.0;
                                    let mid2 = hi - (hi - lo) / 3.0;
                                    if distance_2d(pc.eval_normalized(mid1), target)
                                        <= distance_2d(pc.eval_normalized(mid2), target)
                                    {
                                        hi = mid2;
                                    } else {
                                        lo = mid1;
                                    }
                                }
                                0.5 * (lo + hi)
                            }
                        };
                        let boundary_uv = pc.eval_normalized(best_s);
                        if self.surf.eval(boundary_uv).distance(point) <= tolerance {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn center_uv(&self) -> Point2 {
        let ((u0, u1), (v0, v1)) = self.uv_bounds;
        Point2::new(0.5 * (u0 + u1), 0.5 * (v0 + v1))
    }
}

struct CSolid {
    edges: Vec<CEdge>,
    faces: Vec<CFace>,
    aabb: Aabb3,
    /// Bounding-box hierarchy over `faces`, built on first use by the point
    /// classifier.
    face_index: std::sync::OnceLock<FaceIndex>,
    /// Axis of the first helical face (or of a lone cylinder's), used to
    /// cast a radial ray; computed on first use.
    radial_axis: std::sync::OnceLock<Option<(Point3, Vector3)>>,
}

/// Solids with at most this many faces are scanned face by face: the
/// hierarchy only pays off on finely faceted solids such as ruled lofts.
const FACE_INDEX_MIN_FACES: usize = 64;

/// A binary tree of face bounding boxes, split at the median of the longest
/// axis, for the classifier's point and ray queries. Queries return face
/// indices in increasing order, so callers see faces in the same order as a
/// plain scan.
struct FaceIndex {
    nodes: Vec<FaceIndexNode>,
    order: Vec<usize>,
}

struct FaceIndexNode {
    aabb: Aabb3,
    /// Range of `order` under this node.
    start: usize,
    end: usize,
    /// Child nodes; `None` for a leaf.
    children: Option<(usize, usize)>,
}

impl FaceIndex {
    const LEAF_SIZE: usize = 8;

    fn new(faces: &[CFace]) -> Self {
        let mut index = FaceIndex { nodes: Vec::new(), order: (0..faces.len()).collect() };
        if !faces.is_empty() {
            index.build(faces, 0, faces.len());
        }
        index
    }

    fn build(&mut self, faces: &[CFace], start: usize, end: usize) -> usize {
        let mut aabb = Aabb3::empty();
        for &face in &self.order[start..end] {
            aabb.include_point(faces[face].aabb.min);
            aabb.include_point(faces[face].aabb.max);
        }
        let node = self.nodes.len();
        self.nodes.push(FaceIndexNode { aabb, start, end, children: None });
        if end - start <= Self::LEAF_SIZE {
            return node;
        }
        let extent = aabb.max - aabb.min;
        let center = |face: usize| -> f64 {
            let b = &faces[face].aabb;
            if extent.x >= extent.y && extent.x >= extent.z {
                b.min.x + b.max.x
            } else if extent.y >= extent.z {
                b.min.y + b.max.y
            } else {
                b.min.z + b.max.z
            }
        };
        let middle = start + (end - start) / 2;
        self.order[start..end]
            .select_nth_unstable_by(middle - start, |&a, &b| center(a).total_cmp(&center(b)));
        let left = self.build(faces, start, middle);
        let right = self.build(faces, middle, end);
        self.nodes[node].children = Some((left, right));
        node
    }

    /// Faces whose box, grown by `pad`, passes `hit`, in increasing order.
    fn query(&self, pad: f64, hit: impl Fn(Aabb3) -> bool) -> Vec<usize> {
        let mut out = Vec::new();
        if self.nodes.is_empty() {
            return out;
        }
        let mut stack = vec![0usize];
        while let Some(node) = stack.pop() {
            let node = &self.nodes[node];
            if !hit(expand_aabb(node.aabb, pad)) {
                continue;
            }
            match node.children {
                Some((left, right)) => {
                    stack.push(left);
                    stack.push(right);
                }
                None => out.extend_from_slice(&self.order[node.start..node.end]),
            }
        }
        out.sort_unstable();
        out
    }
}

impl CSolid {
    fn new(edges: Vec<CEdge>, faces: Vec<CFace>, aabb: Aabb3) -> Self {
        CSolid {
            edges,
            faces,
            aabb,
            face_index: std::sync::OnceLock::new(),
            radial_axis: std::sync::OnceLock::new(),
        }
    }

    /// Faces whose box, grown by `pad`, may contain `point`, in index order.
    fn faces_near_point(&self, point: Point3, pad: f64) -> Vec<usize> {
        if self.faces.len() <= FACE_INDEX_MIN_FACES {
            return (0..self.faces.len()).collect();
        }
        let index = self.face_index.get_or_init(|| FaceIndex::new(&self.faces));
        index
            .query(pad, |aabb| aabb.contains_point(point))
            .into_iter()
            .filter(|&face| expand_aabb(self.faces[face].aabb, pad).contains_point(point))
            .collect()
    }

    /// Faces whose box, grown by `pad`, the ray from `origin` along `dir`
    /// may meet before `max_t`, in index order.
    fn faces_along_ray(&self, origin: Point3, dir: Direction3, pad: f64, max_t: f64) -> Vec<usize> {
        if self.faces.len() <= FACE_INDEX_MIN_FACES {
            return (0..self.faces.len()).collect();
        }
        let index = self.face_index.get_or_init(|| FaceIndex::new(&self.faces));
        index
            .query(pad, |aabb| ray_intersects_aabb(origin, dir, aabb, -pad, max_t))
            .into_iter()
            .filter(|&face| {
                ray_intersects_aabb(origin, dir, expand_aabb(self.faces[face].aabb, pad), -pad, max_t)
            })
            .collect()
    }

    fn radial_axis(&self) -> Option<(Point3, Vector3)> {
        *self.radial_axis.get_or_init(|| {
            self.faces.iter().find_map(|f| match &f.surf.geom {
                SurfaceGeom::Helical(h) => Some((h.axis.origin, h.axis.direction.as_vector())),
                SurfaceGeom::Cylinder(c) if self.faces.len() == 3 => {
                    Some((c.origin, c.axis.as_vector()))
                }
                _ => None,
            })
        })
    }
}

/// Whether `edge` runs within `tol` of `surf` along its whole length. Such an
/// edge does not pierce the surface: every sample is a root of its distance,
/// so root finding would split it at sampling noise. Its contact with the
/// face is imprinted by the face-face intersection instead.
fn edge_lies_on_surface(edge: &CEdge, surf: &WSurf, tol: f64) -> bool {
    const SAMPLES: usize = 8;
    (0..=SAMPLES).all(|i| {
        let t = edge.t0 + (edge.t1 - edge.t0) * i as f64 / SAMPLES as f64;
        surf.signed_distance(edge.curve.eval(t)).abs() <= tol
    })
}

fn boolean_solids_curved(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
) -> Result<BooleanResult, BooleanError> {
    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    match boolean_solids_curved_at_tolerance(topo, solid_a, solid_b, op, tol) {
        Err(err @ BooleanError::Stitch(_))
            if matches!(err, BooleanError::Stitch(StitchError::OpenLoop { .. }))
                || matches!(err, BooleanError::Stitch(StitchError::DanglingBoundary { .. })) =>
        {
            // A short intersection can collapse in UV while its 3D endpoints
            // remain distinct. Recompute the splits at kernel precision so
            // the edges and their pcurves agree before stitching.
            let precise = if op == BooleanOp::Cut
                || matches!(err, BooleanError::Stitch(StitchError::OpenLoop { .. }))
            {
                boolean_solids_curved_at_tolerance(topo, solid_a, solid_b, op, CONFUSION_TOLERANCE_MM)
            } else {
                Err(err.clone())
            };
            precise
                .or_else(|_| {
                    boolean_solids_curved_at_tolerance(
                        topo,
                        solid_a,
                        solid_b,
                        op,
                        COARSE_BOOLEAN_TOLERANCE_MM,
                    )
                })
                .map_err(|_| err)
        }
        result => result,
    }
}

fn boolean_solids_curved_at_tolerance(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
    tol: f64,
) -> Result<BooleanResult, BooleanError> {
    let mut vmap = SharedVertexMap::new(tol);

    let extract_started = Instant::now();
    let mut sa = extract_curved_solid(topo, solid_a, &mut vmap, tol)?;
    let mut sb = extract_curved_solid(topo, solid_b, &mut vmap, tol)?;
    record_stage_nanos(&BOOLEAN_EXTRACT_NANOS, extract_started.elapsed().as_nanos());

    let intersection_started = Instant::now();
    let boxes_a: Vec<Aabb3> = sa.faces.iter().map(|f| f.aabb).collect();
    let boxes_b: Vec<Aabb3> = sb.faces.iter().map(|f| f.aabb).collect();
    let bvh_a = Bvh::build_with_tolerance(&boxes_a, tol);
    let bvh_b = Bvh::build_with_tolerance(&boxes_b, tol);

    let mut face_pairs = Vec::new();
    for (fa_idx, fa) in sa.faces.iter().enumerate() {
        for fb_idx in bvh_b.query_box(expand_aabb(fa.aabb, tol)) {
            face_pairs.push((fa_idx, fb_idx));
        }
    }

    let roots_started = Instant::now();
    // Edge-face roots so vertices/edges piercing or touching a face split cleanly.
    for edge in &mut sa.edges {
        for fb_idx in bvh_b.query_box(expand_aabb(edge.aabb, tol)) {
            let fb = &sb.faces[fb_idx];
            if edge_lies_on_surface(edge, &fb.surf, tol) {
                continue;
            }
            for t in curve_surface_roots(&edge.curve, edge.t0, edge.t1, &fb.surf) {
                let p = edge.curve.eval(t);
                if fb.contains_point_3d(p, tol) {
                    vmap.insert(p);
                    edge.split_params.push(t);
                }
            }
        }
    }
    for edge in &mut sb.edges {
        for fa_idx in bvh_a.query_box(expand_aabb(edge.aabb, tol)) {
            let fa = &sa.faces[fa_idx];
            if edge_lies_on_surface(edge, &fa.surf, tol) {
                continue;
            }
            for t in curve_surface_roots(&edge.curve, edge.t0, edge.t1, &fa.surf) {
                let p = edge.curve.eval(t);
                if fa.contains_point_3d(p, tol) {
                    vmap.insert(p);
                    edge.split_params.push(t);
                }
            }
        }
    }

    record_stage_nanos(&BOOLEAN_ROOTS_NANOS, roots_started.elapsed().as_nanos());
    let mut imprints_a: Vec<Vec<CImprint>> = vec![Vec::new(); sa.faces.len()];
    let mut imprints_b: Vec<Vec<CImprint>> = vec![Vec::new(); sb.faces.len()];
    let pairs_started = Instant::now();

    // Prefer original boundary curves from coplanar faces over refitted
    // intersections of their neighbours with the same plane.
    face_pairs.sort_by_key(|&(a, b)| {
        !matches!((&sa.faces[a].surf.geom, &sb.faces[b].surf.geom),
            (SurfaceGeom::Plane(pa), SurfaceGeom::Plane(pb))
            if pa.normal.cross(pb.normal).length() <= ANGULAR_TOLERANCE_RAD
                && sa.faces[a].surf.signed_distance(pb.origin).abs() <= tol)
    });
    for &(fa_idx, fb_idx) in &face_pairs {
        intersect_curved_face_pair(
            &mut sa,
            &mut sb,
            fa_idx,
            fb_idx,
            &mut imprints_a[fa_idx],
            &mut imprints_b[fb_idx],
            &mut vmap,
            tol,
        );
    }

    record_stage_nanos(&BOOLEAN_PAIRS_NANOS, pairs_started.elapsed().as_nanos());
    let canon_started = Instant::now();
    canonicalize_curved_contacts(&mut sa, &mut sb, &mut imprints_a, &mut imprints_b, &mut vmap, tol);
    record_stage_nanos(&BOOLEAN_CANON_NANOS, canon_started.elapsed().as_nanos());
    if std::env::var_os("CADPAD_DEBUG_IMPRINTS").is_some() {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::debug_log("cadpad_amb.log")) {
            use std::io::Write;
            for (label, solid, imprints) in [("A", &sa, &imprints_a), ("B", &sb, &imprints_b)] {
                for (fi, face) in solid.faces.iter().enumerate() {
                    let surf = match &face.surf.geom {
                        SurfaceGeom::Plane(_) => "plane",
                        SurfaceGeom::Cylinder(_) => "cylinder",
                        SurfaceGeom::Cone(_) => "cone",
                        SurfaceGeom::Sphere(_) => "sphere",
                        SurfaceGeom::Torus(_) => "torus",
                        SurfaceGeom::Nurbs(_) => "nurbs",
                        SurfaceGeom::Helical(_) => "helical",
                    };
                    let _ = writeln!(f, "{label} face{fi} {surf} imprints={}", imprints[fi].len());
                    for imp in &imprints[fi] {
                        let p0 = imp.curve.eval(imp.t0);
                        let pm = imp.curve.eval(0.5 * (imp.t0 + imp.t1));
                        let p1 = imp.curve.eval(imp.t1);
                        let kind = match imp.curve.geom {
                            CurveGeom::Segment { .. } | CurveGeom::Line(_) => "line",
                            CurveGeom::Circle(_) => "circle",
                            CurveGeom::Arc(_) => "arc",
                            CurveGeom::Ellipse(_) => "ellipse",
                            CurveGeom::Bezier(_) => "bezier",
                            CurveGeom::BSpline(_) => "bspline",
                            CurveGeom::Helix(_) => "helix",
                        };
                        let _ = writeln!(f, "  {kind} t=({:.3},{:.3}) p0=({:.3},{:.3},{:.3}) pm=({:.3},{:.3},{:.3}) p1=({:.3},{:.3},{:.3})", imp.t0, imp.t1, p0.x,p0.y,p0.z, pm.x,pm.y,pm.z, p1.x,p1.y,p1.z);
                    }
                }
            }
        }
    }
    record_stage_nanos(&BOOLEAN_INTERSECTION_NANOS, intersection_started.elapsed().as_nanos());
    let split_started = Instant::now();
    split_curved_edges(&mut sa, &vmap, tol);
    split_curved_edges(&mut sb, &vmap, tol);

    let frags_a = split_curved_solid_faces(&sa, &imprints_a, &mut vmap, tol)?;
    let frags_b = split_curved_solid_faces(&sb, &imprints_b, &mut vmap, tol)?;
    record_stage_nanos(&BOOLEAN_SPLIT_NANOS, split_started.elapsed().as_nanos());

    let classify_started = Instant::now();
    let classify_a = || classify_curved_fragments(&frags_a, &sa, &sb, op, false, tol);
    let classify_b = || classify_curved_fragments(&frags_b, &sb, &sa, op, true, tol);
    let (classes_a, classes_b) = if frags_a.len() + frags_b.len() >= 64
        && !cfg!(target_family = "wasm")
    {
        std::thread::scope(|scope| {
            let b = scope.spawn(classify_b);
            (classify_a(), b.join().unwrap())
        })
    } else {
        (classify_a(), classify_b())
    };
    let (classes_a, classes_b) = (classes_a?, classes_b?);
    record_stage_nanos(&BOOLEAN_CLASSIFY_NANOS, classify_started.elapsed().as_nanos());
    if std::env::var_os("CADPAD_DEBUG_FRAGS").is_some() {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::debug_log("cadpad_amb.log")) {
            use std::io::Write;
            let targets = [
                Point3::new(25.99735, -2.14667, 52.60996),
                Point3::new(26.4, -2.11725, 51.83549),
                Point3::new(3.5, 0.0, -5.0),
                Point3::new(0.0, 3.5, -5.0),
            ];
            for (label, frags, classes) in [("A", &frags_a, &classes_a), ("B", &frags_b, &classes_b)] {
                for (frag, cls) in frags.iter().zip(classes.iter()) {
                    let matches = true;
                    if matches {
                        let _ = writeln!(f, "FRAG {label} face{} class={cls:?} outer={} holes={}", frag.face_idx, frag.outer.len(), frag.holes.len());
                        for edge in frag.outer.iter().chain(frag.holes.iter().flatten()) {
                            let a = edge.curve.eval(edge.t0);
                            let b = edge.curve.eval(edge.t1);
                            let _ = writeln!(f, "  edge dir={} a=({:.4},{:.4},{:.4}) b=({:.4},{:.4},{:.4})", if edge.forward { "F" } else { "R" }, a.x,a.y,a.z,b.x,b.y,b.z);
                        }
                    }
                }
            }
        }
    }

    let mut selected: Vec<FaceFragment> = Vec::new();
    let mut sources = Vec::new();
    for (frag, &cls) in frags_a.iter().zip(&classes_a) {
        let keep = match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        };
        if keep {
            sources.push((BooleanOperand::A, sa.faces[frag.face_idx].source_face, false));
            selected.push(build_curved_face_fragment(frag, &sa.faces[frag.face_idx], false, &vmap, tol));
        }
    }
    for (frag, &cls) in frags_b.iter().zip(&classes_b) {
        let (keep, reverse) = match op {
            BooleanOp::Fuse => (matches!(cls, FragClass::Out), false),
            BooleanOp::Cut => (matches!(cls, FragClass::In), true),
            BooleanOp::Common => (matches!(cls, FragClass::In), false),
        };
        if keep {
            sources.push((BooleanOperand::B { index: 0 }, sb.faces[frag.face_idx].source_face, reverse));
            selected.push(build_curved_face_fragment(
                frag,
                &sb.faces[frag.face_idx],
                reverse,
                &vmap,
                tol,
            ));
        }
    }

    stitch_with_sources(selected, tol, &sources)
}

fn extract_curved_solid(
    topo: &Topology,
    root: Shape,
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Result<CSolid, BooleanError> {
    let mut face_occurrences = Vec::new();
    collect_faces_with_placement(
        topo,
        root,
        Transform3::IDENTITY,
        Orientation::Forward,
        &mut face_occurrences,
    );
    if face_occurrences.is_empty() {
        return Err(BooleanError::EmptyInput(root.id()));
    }

    let mut edges: Vec<CEdge> = Vec::new();
    let mut edges_by_ends: crate::fast_hash::FastMap<(usize, usize), Vec<usize>> =
        crate::fast_hash::FastMap::default();
    let mut edge_by_shape: BTreeMap<ShapeId, usize> = BTreeMap::new();
    let mut faces: Vec<CFace> = Vec::with_capacity(face_occurrences.len());

    for face in face_occurrences {
        let outer = topo
            .face_outer_wire(face)
            .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
        let mut wire_list = vec![outer];
        if let Some(inners) = topo.face_inner_wires(face) {
            wire_list.extend_from_slice(inners);
        }

        let geom = if let Some(g) = face_surface_geom(topo, face) {
            g
        } else {
            let pts = extract_wire_vertices(topo, outer, face.placement(), face.orientation())
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            let (origin, u_axis, _v_axis, normal) = extract_face_frame(topo, face, &pts, tol)?;
            let dir_n = Direction3::new(normal)
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            let dir_u = Direction3::new(u_axis)
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            let plane = Plane::with_x_axis(origin, dir_n, dir_u)
                .unwrap_or_else(|| Plane::new(origin, dir_n));
            SurfaceGeom::Plane(plane)
        };

        let surf = WSurf::new(geom).transformed(&face.placement());
        let handle = surface_handle(surf.geom.clone());
        let reversed = face.orientation().is_reversed();

        let mut loops: Vec<Vec<CFaceEdgeUse>> = Vec::with_capacity(wire_list.len());
        let mut outer_uv = Vec::new();
        let mut holes_uv = Vec::new();

        for (wire_idx, wire) in wire_list.iter().enumerate() {
            let wire_edges = topo
                .wire_edges(*wire)
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            let effective_wire_orient = face.orientation().compose(wire.orientation());
            let wire_placement = face.placement().compose(wire.placement());
            let mut ordered: Vec<(Shape, Orientation)> = Vec::with_capacity(wire_edges.len());
            if effective_wire_orient.is_reversed() {
                for edge in wire_edges.iter().rev() {
                    ordered.push((*edge, effective_wire_orient.compose(edge.orientation())));
                }
            } else {
                for edge in wire_edges {
                    ordered.push((*edge, effective_wire_orient.compose(edge.orientation())));
                }
            }

            let mut loop_uses: Vec<CFaceEdgeUse> = Vec::new();
            let mut loop_uv_pts: Vec<Point2> = Vec::new();
            let face_pcurves = topo.face_pcurves(face.id());

            // Special case: sphere represented by [seam, seam.reversed()] without pcurves.
            let is_two_edge_sphere = matches!(surf.geom, SurfaceGeom::Sphere(_))
                && ordered.len() == 2
                && ordered[0].0.id() == ordered[1].0.id();

            let mut prev_uv: Option<Point2> = None;
            for (use_pos, &(edge, effective_orient)) in ordered.iter().enumerate() {
                let placement = wire_placement.compose(edge.placement());
            let (t0, t1) = topo
                .edge_parameter_range(edge)
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
            let cgeom = edge_curve_geom(topo, edge)
                .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
                let wcurve = WCurve::new(cgeom).transformed(&placement);

                let edge_idx = if let Some(&idx) = edge_by_shape.get(&edge.id()) {
                    idx
                } else {
                    // An edge's ends are its topological vertices. A result
                    // accepted at the coarse tolerance can leave a curve
                    // ending a little off its vertex; taking the curve's end
                    // instead would split that shared vertex in two at a
                    // finer tolerance and open the loops through it.
                    let curve_ends = (wcurve.eval(t0), wcurve.eval(t1));
                    let (p0, p1) = topo
                        .edge_vertices(edge.with_orientation(Orientation::Forward))
                        .and_then(|(start, end)| {
                            Some((
                                placement.transform_point(topo.vertex_point(start)?),
                                placement.transform_point(topo.vertex_point(end)?),
                            ))
                        })
                        .filter(|(start, end)| {
                            start.distance(curve_ends.0) <= COARSE_BOOLEAN_TOLERANCE_MM
                                && end.distance(curve_ends.1) <= COARSE_BOOLEAN_TOLERANCE_MM
                        })
                        .unwrap_or(curve_ends);
                    let v0 = vmap.insert(p0);
                    let v1 = vmap.insert(p1);
                    let mid = wcurve.eval(0.5 * (t0 + t1));
                    // The first edge between the same two vertices along the
                    // same curve; `edges_by_ends` lists them in edge order.
                    let existing = edges_by_ends
                        .get(&(v0.min(v1), v0.max(v1)))
                        .into_iter()
                        .flatten()
                        .copied()
                        .find(|&idx| {
                            let e: &CEdge = &edges[idx];
                            e.curve.eval(0.5 * (e.t0 + e.t1)).distance(mid) <= tol * 4.0
                        });
                    if let Some(idx) = existing {
                        edge_by_shape.insert(edge.id(), idx);
                        idx
                    } else {
                        let idx = edges.len();
                        edges_by_ends.entry((v0.min(v1), v0.max(v1))).or_default().push(idx);
                        let aabb_started = Instant::now();
                        let aabb = wcurve.aabb(t0, t1);
                        record_stage_nanos(&BOOLEAN_EXTRACT_AABB_NANOS, aabb_started.elapsed().as_nanos());
                        edges.push(CEdge {
                        samples: CurveSamples::new(),
                            v0,
                            v1,
                            curve: wcurve.clone(),
                            t0,
                            t1,
                            aabb,
                            split_params: Vec::new(),
                            sub_edges: Vec::new(),
                        });
                        edge_by_shape.insert(edge.id(), idx);
                        idx
                    }
                };

                let forward = !effective_orient.is_reversed();
                // A seam's two bindings are keyed by the edge's direction in
                // its wire, without the face's own orientation. Including it
                // would swap the seam sides of every reversed face (any hole
                // wall) and break the winding of its trim polygon.
                let binding_orient = wire.orientation().compose(edge.orientation());
                let stored_pc = face_pcurves
                    .iter()
                    .rev()
                    .filter(|b| b.edge == edge.id())
                    .find(|b| b.orientation == Some(binding_orient))
                    .or_else(|| {
                        face_pcurves
                            .iter()
                            .rev()
                            .filter(|b| b.edge == edge.id())
                            .find(|b| b.orientation.is_none())
                    })
                    .or_else(|| face_pcurves.iter().rev().find(|b| b.edge == edge.id()))
                    .map(|b| b.pcurve.clone());

                let pcurve = if let Some(pc) = stored_pc {
                    pc
                } else if is_two_edge_sphere {
                    let u_const = if use_pos == 0 { 0.0 } else { TAU };
                    ParameterCurve::line(
                        Point2::new(u_const, -FRAC_PI_2),
                        Point2::new(u_const, FRAC_PI_2),
                    )
                } else {
                    let start_hint = prev_uv.map(|h| {
                        let p_start = wcurve.eval(if forward { t0 } else { t1 });
                        surf.inverse(p_start)
                            .map_or(h, |uv| surf.unwrap_near(uv, h))
                    });
                    let fit_started = Instant::now();
                    let pc_fwd = fit_pcurve(&surf, &wcurve, t0, t1, start_hint)
                        .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
                    BOOLEAN_EXTRACT_FIT_COUNT.fetch_add(1, Ordering::Relaxed);
                    record_stage_nanos(&BOOLEAN_EXTRACT_FIT_NANOS, fit_started.elapsed().as_nanos());
                    if forward {
                        pc_fwd
                    } else {
                        // Re-anchor so the reversed traversal ends near `start_hint` if needed.
                        let s_end = pc_fwd.eval_normalized(1.0);
                        if let Some(h) = prev_uv {
                            let shifted = surf.unwrap_near(s_end, h);
                            let delta = Vector2::new(shifted.x - s_end.x, shifted.y - s_end.y);
                            if delta.x != 0.0 || delta.y != 0.0 {
                                shift_pcurve(&pc_fwd, delta)
                            } else {
                                pc_fwd
                            }
                        } else {
                            pc_fwd
                        }
                    }
                };

                let end_uv = pcurve.eval_normalized(if forward { 1.0 } else { 0.0 });
                prev_uv = Some(end_uv);

                let segments = if surf.is_plane()
                    && !matches!(
                        wcurve.geom,
                        CurveGeom::Segment { .. } | CurveGeom::Line(_)
                    )
                {
                    wcurve.sample_count(t0, t1).max(64)
                } else {
                    15
                };
                for i in 0..=segments {
                    let s = i as f64 / segments as f64;
                    let s = if forward { s } else { 1.0 - s };
                    let uv = pcurve.eval_normalized(s);
                    if loop_uv_pts.last().is_none_or(|p| p.distance(uv) > uv_tol()) {
                        loop_uv_pts.push(uv);
                    }
                }

                loop_uses.push(CFaceEdgeUse {
                    edge_idx,
                    forward,
                    pcurve,
                    degenerate_pole: false,
                });

                if is_two_edge_sphere {
                    let pole_v = if use_pos == 0 { FRAC_PI_2 } else { -FRAC_PI_2 };
                    let (u_a, u_b) = if use_pos == 0 { (0.0, TAU) } else { (TAU, 0.0) };
                    let pole_pt = surf.eval(Point2::new(0.0, pole_v));
                    let pv = vmap.insert(pole_pt);
                    let p_edge_idx = edges.len();
                    edges_by_ends.entry((pv, pv)).or_default().push(p_edge_idx);
                    edges.push(CEdge {
                        samples: CurveSamples::new(),
                        v0: pv,
                        v1: pv,
                        curve: WCurve::new(CurveGeom::Segment {
                            start: pole_pt,
                            end: pole_pt,
                        }),
                        t0: 0.0,
                        t1: 1.0,
                        aabb: expand_aabb(Aabb3::from_points([pole_pt]), tol),
                        split_params: Vec::new(),
                        sub_edges: vec![(pv, pv, 0.0, 1.0)],
                    });
                    let pole_pc = ParameterCurve::line(
                        Point2::new(u_a, pole_v),
                        Point2::new(u_b, pole_v),
                    );
                    loop_uses.push(CFaceEdgeUse {
                        edge_idx: p_edge_idx,
                        forward: true,
                        pcurve: pole_pc,
                        degenerate_pole: true,
                    });
                }
            }

            if loop_uv_pts.len() > 1
                && loop_uv_pts[0].distance(*loop_uv_pts.last().unwrap()) <= uv_tol()
            {
                loop_uv_pts.pop();
            }

            // Ensure outer loop is CCW in UV and inner loops are CW in UV.
            let area = polygon_signed_area_2d(&loop_uv_pts);
            if (wire_idx == 0 && area < 0.0) || (wire_idx > 0 && area > 0.0) {
                loop_uv_pts.reverse();
                loop_uses.reverse();
                for u in &mut loop_uses {
                    u.forward = !u.forward;
                }
            }

            if wire_idx == 0 {
                outer_uv = loop_uv_pts;
            } else {
                holes_uv.push(loop_uv_pts);
            }
            loops.push(loop_uses);
        }

        let bounds_started = Instant::now();
        let (aabb, uv_bounds) = compute_curved_face_bounds(&surf, &outer_uv, tol);
        record_stage_nanos(&BOOLEAN_EXTRACT_BOUNDS_NANOS, bounds_started.elapsed().as_nanos());
        // Chords of a sampled circular trim exclude a strip at the rim.
        // Cache the exact disk for point classification near the boundary.
        let disk = if matches!(surf.geom, SurfaceGeom::Plane(_))
            && loops.len() == 1
            && let Some(first) = loops[0].first()
            && let CurveGeom::Circle(c) = &edges[first.edge_idx].curve.geom
            && loops[0].iter().all(|edge| {
                matches!(&edges[edge.edge_idx].curve.geom, CurveGeom::Circle(other)
                    if other.center.distance(c.center) <= tol && (other.radius - c.radius).abs() <= tol)
            })
        {
            Some((c.center, c.radius))
        } else {
            None
        };
        faces.push(CFace {
            disk,
            source_face: face.id(),
            surf,
            handle,
            reversed,
            aabb,
            uv_bounds,
            loops,
            outer_uv,
            holes_uv,
            trim_sagitta: std::sync::OnceLock::new(),
            curved_trim_chords: std::sync::OnceLock::new(),
            trim_ends: std::sync::OnceLock::new(),
        });
    }

    let mut aabb = faces[0].aabb;
    for face in &faces[1..] {
        aabb = aabb.union(face.aabb);
    }
    Ok(CSolid::new(edges, faces, aabb))
}

fn shift_pcurve(pc: &ParameterCurve, delta: Vector2) -> ParameterCurve {
    match pc {
        ParameterCurve::Line { start, end } => ParameterCurve::Line {
            start: Point2::new(start.x + delta.x, start.y + delta.y),
            end: Point2::new(end.x + delta.x, end.y + delta.y),
        },
        ParameterCurve::Bezier { control_points } => ParameterCurve::Bezier {
            control_points: control_points
                .iter()
                .map(|p| Point2::new(p.x + delta.x, p.y + delta.y))
                .collect(),
        },
        ParameterCurve::BSpline {
            degree,
            knots,
            control_points,
        } => ParameterCurve::BSpline {
            degree: *degree,
            knots: knots.clone(),
            control_points: control_points
                .iter()
                .map(|p| Point2::new(p.x + delta.x, p.y + delta.y))
                .collect(),
        },
    }
}

fn compute_curved_face_bounds(
    surf: &WSurf,
    outer_uv: &[Point2],
    tol: f64,
) -> (Aabb3, ((f64, f64), (f64, f64))) {
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &uv in outer_uv {
        u_min = u_min.min(uv.x);
        u_max = u_max.max(uv.x);
        v_min = v_min.min(uv.y);
        v_max = v_max.max(uv.y);
    }
    let uv_bounds = ((u_min, u_max), (v_min, v_max));
    if matches!(surf.geom, SurfaceGeom::Plane(_)) {
        let mut aabb = Aabb3::empty();
        for &uv in outer_uv {
            aabb.include_point(surf.eval(uv));
        }
        let p00 = surf.eval(Point2::new(u_min, v_min));
        let p10 = surf.eval(Point2::new(u_max, v_min));
        let p01 = surf.eval(Point2::new(u_min, v_max));
        let max_step = p10
            .distance(p00)
            .max(p01.distance(p00))
            / 16.0;
        return (expand_aabb(aabb, max_step * 0.5 + tol), uv_bounds);
    }
    if let SurfaceGeom::Helical(h) = &surf.geom {
        let [[x0, y0], [x1, y1]] = h.profile;
        let r_max = (h.radius + x0).abs().max((h.radius + x1).abs());
        let axis = h.axis.direction.as_vector();
        let p0 = h.axis.origin + axis * (u_min + y0.min(y1));
        let p1 = h.axis.origin + axis * (u_max + y0.max(y1));
        let ex = r_max * (1.0 - axis.x * axis.x).max(0.0).sqrt();
        let ey = r_max * (1.0 - axis.y * axis.y).max(0.0).sqrt();
        let ez = r_max * (1.0 - axis.z * axis.z).max(0.0).sqrt();
        let aabb = Aabb3 {
            min: Point3::new(p0.x.min(p1.x) - ex, p0.y.min(p1.y) - ey, p0.z.min(p1.z) - ez),
            max: Point3::new(p0.x.max(p1.x) + ex, p0.y.max(p1.y) + ey, p0.z.max(p1.z) + ez),
        };
        return (expand_aabb(aabb, tol), uv_bounds);
    }
    let mut aabb = Aabb3::empty();
    for &uv in outer_uv {
        aabb.include_point(surf.eval(uv));
    }
    let grid = 16usize;
    let mut max_step = 0.0f64;
    for iu in 0..=grid {
        let u = u_min + (u_max - u_min) * (iu as f64) / (grid as f64);
        let mut prev: Option<Point3> = None;
        for iv in 0..=grid {
            let v = v_min + (v_max - v_min) * (iv as f64) / (grid as f64);
            let uv = Point2::new(u, v);
            let p = surf.eval(uv);
            if point_in_polygon(outer_uv, uv) != PointLocation::Outside {
                aabb.include_point(p);
            }
            if let Some(q) = prev {
                max_step = max_step.max(p.distance(q));
            }
            prev = Some(p);
        }
    }
    (expand_aabb(aabb, max_step * 0.5 + tol), uv_bounds)
}

/// For a plane parallel to the screw axis, solve r cos(theta) = distance
/// on each turn. The generic marcher can miss entire disconnected branches.
fn longitudinal_sections(
    face: &CFace,
    plane: &WSurf,
    tol: f64,
) -> Option<Vec<(WCurve, f64, f64, bool)>> {
    let (SurfaceGeom::Helical(h), SurfaceGeom::Plane(p)) = (&face.surf.geom, &plane.geom) else {
        return None;
    };
    let axis = h.axis.direction.as_vector();
    let mut normal = p.normal.as_vector();
    if normal.dot(axis).abs() > ANGULAR_TOLERANCE_RAD {
        return None;
    }
    let signed = (p.origin - h.axis.origin).dot(normal);
    if signed < 0.0 {
        normal = -normal;
    }
    let d = signed.abs();
    let [[x0, _], [x1, _]] = h.profile;
    let r0 = h.radius + x0;
    let r1 = h.radius + x1;
    let max = r0.max(r1);
    let min = r0.min(r1);
    if d > max + tol {
        return Some(vec![]);
    }
    if d <= tol || (max - d).abs() <= tol || (min - d).abs() <= tol {
        return None;
    }
    let phase = normal
        .dot(h.axis.direction.cross(h.x_axis))
        .atan2(normal.dot(h.x_axis.as_vector()));
    let rate = TAU * h.handedness / h.lead;
    let outer = (d / max).acos();
    let inner = (d / min).min(1.0).acos();
    let (lo, hi) = face.uv_bounds.0;
    let mut result = Vec::new();
    let mut center = phase / rate;
    center += ((lo - outer / rate.abs() - center) / h.lead).ceil() * h.lead;
    while center <= hi + outer / rate.abs() {
        let axial = |a: f64| center + a / rate.abs();
        if (r1 - r0).abs() <= tol {
            for u in [axial(-outer), axial(outer)] {
                if u < lo || u > hi {
                    continue;
                }
                let start = face.surf.eval(Point2::new(u, 0.0));
                let end = face.surf.eval(Point2::new(u, 1.0));
                result.push((
                    WCurve::new(CurveGeom::Segment { start, end }),
                    0.0,
                    1.0,
                    false,
                ));
            }
        } else {
            let arcs = if inner == 0.0 {
                vec![(-outer, outer)]
            } else {
                vec![(-outer, -inner), (inner, outer)]
            };
            for (a, b) in arcs {
                let start = axial(a).max(lo);
                let end = axial(b).min(hi);
                if start >= end {
                    continue;
                }
                let eval = |t: f64| {
                    let u = start + (end - start) * t;
                    let angle = rate * (u - center);
                    let radius = d / angle.cos();
                    let uv = Point2::new(u, (radius - r0) / (r1 - r0));
                    let (du, dv) = face.surf.derivs(uv);
                    (
                        face.surf.eval(uv),
                        (du + dv * (radius * rate * angle.tan() / (r1 - r0))) * (end - start),
                    )
                };
                let mut n = 8;
                loop {
                    let (pts, tangents): (Vec<_>, Vec<_>) =
                        (0..=n).map(|i| eval(i as f64 / n as f64)).unzip();
                    let curve = WCurve::new(CurveGeom::BSpline(
                        crate::boolean_geom::hermite_bspline_3d(&pts, &tangents)?,
                    ));
                    if (0..n).all(|i| {
                        let t = (i as f64 + 0.5) / n as f64;
                        curve.eval(t).distance(eval(t).0) <= CONFUSION_TOLERANCE_MM * 0.25
                    }) {
                        result.push((curve, 0.0, 1.0, false));
                        break;
                    }
                    if n >= 256 {
                        return None;
                    }
                    n *= 2;
                }
            }
        }
        if center + h.lead <= center {
            return None;
        }
        center += h.lead;
    }
    Some(result)
}

fn snap_curved_imprint_endpoint(
    point: Point3,
    solids: [(&mut CSolid, &[usize]); 2],
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Point3 {
    let snap_tolerance = tol * 8.0;
    let mut best: Option<(f64, Point3)> = None;
    for (solid, indices) in solids {
        for &edge_idx in indices {
            let edge = &mut solid.edges[edge_idx];
            let expanded = expand_aabb(edge.aabb, snap_tolerance);
            if point.x < expanded.min.x
                || point.x > expanded.max.x
                || point.y < expanded.min.y
                || point.y > expanded.max.y
                || point.z < expanded.min.z
                || point.z > expanded.max.z
            {
                continue;
            }
            let (te, distance) = edge.curve.closest_param(point, edge.t0, edge.t1);
            if distance <= snap_tolerance {
                let lo = edge.t0.min(edge.t1);
                let hi = edge.t0.max(edge.t1);
                // Prefer an existing split parameter on this edge when it is
                // already close, so two near-tangent intersections cannot
                // create a sliver arc between almost identical parameters.
                let mut chosen = te;
                let mut snapped = edge.curve.eval(te);
                let mut reused = false;
                // Likewise an end of the edge within snapping distance is the
                // contact itself: splitting just inside it would leave an
                // edge shorter than any tolerance the stitch can resolve.
                for end in [edge.t0, edge.t1] {
                    let candidate = edge.curve.eval(end);
                    if !reused && candidate.distance(point) <= snap_tolerance {
                        chosen = end;
                        let vertex = vmap.insert(candidate);
                        snapped = vmap.point(vertex);
                        reused = true;
                    }
                }
                for &existing in &edge.split_params {
                    if reused {
                        break;
                    }
                    if existing < lo || existing > hi {
                        continue;
                    }
                    let candidate = edge.curve.eval(existing);
                    if candidate.distance(point) <= snap_tolerance {
                        chosen = existing;
                        snapped = candidate;
                        reused = true;
                        break;
                    }
                }
                if !reused && te > lo + tol && te < hi - tol {
                    edge.split_params.push(chosen);
                    vmap.insert(snapped);
                } else if reused && chosen != edge.t0 && chosen != edge.t1 {
                    vmap.insert(snapped);
                }
                let _ = chosen;
                if best.is_none_or(|(best_d, _)| distance < best_d) {
                    best = Some((distance, snapped));
                }
            }
        }
    }
    best.map(|(_, snapped)| snapped).unwrap_or(point)
}

#[allow(clippy::too_many_arguments)]
/// When a multi-turn helical face is intersected with another surface (e.g. a
/// transverse cylinder), restrict the helical `u` domain to contiguous
/// intervals whose bounding slice can actually touch the partner surface. This
/// prevents the general marcher's fixed initial grid from stepping over a
/// short branch on one turn while wasting work on non-intersecting middle turns.
fn helical_overlap_u_windows(
    h: &crate::surfaces::HelicalSurface,
    u_bounds: (f64, f64),
    other: &WSurf,
    other_aabb: Aabb3,
    tol: f64,
) -> Vec<(f64, f64)> {
    let (u0, u1) = u_bounds;
    let span = u1 - u0;
    if !(span > h.lead) {
        return vec![u_bounds];
    }
    let [[x0, y0], [x1, y1]] = h.profile;
    let r_max = (h.radius + x0).abs().max((h.radius + x1).abs());
    let y_lo = y0.min(y1);
    let y_hi = y0.max(y1);
    let axis = h.axis.direction.as_vector();
    let ex = r_max * (1.0 - axis.x * axis.x).max(0.0).sqrt();
    let ey = r_max * (1.0 - axis.y * axis.y).max(0.0).sqrt();
    let ez = r_max * (1.0 - axis.z * axis.z).max(0.0).sqrt();

    let step = (h.lead * 0.125).max(tol * 16.0);
    let n = ((span / step).ceil() as usize).clamp(4, 4096);
    let mut windows: Vec<(f64, f64)> = Vec::new();
    let mut active_start: Option<f64> = None;

    let slice_may_hit = |ua: f64, ub: f64| -> bool {
        let p0 = h.axis.origin + axis * (ua + y_lo);
        let p1 = h.axis.origin + axis * (ub + y_hi);
        let slice_box = Aabb3 {
            min: Point3::new(p0.x.min(p1.x) - ex, p0.y.min(p1.y) - ey, p0.z.min(p1.z) - ez),
            max: Point3::new(p0.x.max(p1.x) + ex, p0.y.max(p1.y) + ey, p0.z.max(p1.z) + ez),
        };
        let b = expand_aabb(other_aabb, tol);
        if slice_box.min.x > b.max.x
            || slice_box.max.x < b.min.x
            || slice_box.min.y > b.max.y
            || slice_box.max.y < b.min.y
            || slice_box.min.z > b.max.z
            || slice_box.max.z < b.min.z
        {
            return false;
        }
        // For a cylinder, check whether the slice's distance range to the
        // cylinder axis straddles the cylinder radius.
        if let SurfaceGeom::Cylinder(c) = &other.geom {
            let ca = c.axis.as_vector();
            if axis.cross(ca).length() > ANGULAR_TOLERANCE_RAD {
                let mut d_min = f64::INFINITY;
                let mut d_max = 0.0_f64;
                // Sample rulings across [ua, ub]; at fixed u the helical patch
                // is a single straight segment from (r0, y0) to (r1, y1).
                let rad_x = h.x_axis.as_vector();
                let rad_y = axis.cross(rad_x);
                let rate = TAU * h.handedness / h.lead;
                let sub = 2usize;
                for i in 0..=sub {
                    let u = ua + (ub - ua) * i as f64 / sub as f64;
                    let a = rate * u;
                    let rd = rad_x * a.cos() + rad_y * a.sin();
                    for (rx, y) in [(x0, y0), (x1, y1)] {
                        let p = h.axis.origin + axis * (u + y) + rd * (h.radius + rx);
                        let v = p - c.origin;
                        let perp = v - ca * v.dot(ca);
                        let d = perp.length();
                        d_min = d_min.min(d);
                        d_max = d_max.max(d);
                    }
                }
                // Maximum distance from any point on the helical strip over
                // a sub-interval of length du to its nearest sampled ruling.
                let du = (ub - ua) / sub as f64;
                let d_ang = (rate * du * 0.5).abs();
                let pad = (r_max * d_ang).hypot(du * 0.5) + tol;
                if d_max + pad < c.radius || d_min - pad > c.radius {
                    return false;
                }
            }
        }
        true
    };

    for i in 0..n {
        let ua = u0 + span * i as f64 / n as f64;
        let ub = u0 + span * (i + 1) as f64 / n as f64;
        if slice_may_hit(ua, ub) {
            active_start.get_or_insert(ua);
        } else if let Some(s) = active_start.take() {
            windows.push((s, ua));
        }
    }
    if let Some(s) = active_start {
        windows.push((s, u1));
    }
    windows
}

type DomainPair = (((f64, f64), (f64, f64)), ((f64, f64), (f64, f64)));

fn helical_general_domain_pairs(
    fa_surf: &WSurf,
    dom_a: ((f64, f64), (f64, f64)),
    aabb_a: Aabb3,
    fb_surf: &WSurf,
    dom_b: ((f64, f64), (f64, f64)),
    aabb_b: Aabb3,
    tol: f64,
) -> Vec<DomainPair> {
    // Extend a cylinder's angular domain slightly past its trim so a short
    // branch entering near a trim edge marches cleanly across the full partner
    // face; `intersect_curved_face_pair` trims the resulting curve against both
    // faces' exact boundaries.
    let pad_cyl = |surf: &WSurf, dom: ((f64, f64), (f64, f64))| -> ((f64, f64), (f64, f64)) {
        if matches!(surf.geom, SurfaceGeom::Cylinder(_)) {
            let ((u0, u1), v) = dom;
            let pad = 0.25;
            if u1 - u0 + 2.0 * pad < TAU {
                return ((u0 - pad, u1 + pad), v);
            }
        }
        dom
    };
    if let SurfaceGeom::Helical(h) = &fa_surf.geom {
        if !matches!(fb_surf.geom, SurfaceGeom::Helical(_)) {
            let dom_b = pad_cyl(fb_surf, dom_b);
            return helical_overlap_u_windows(h, dom_a.0, fb_surf, aabb_b, tol)
                .into_iter()
                .map(|u| ((u, dom_a.1), dom_b))
                .collect();
        }
    }
    if let SurfaceGeom::Helical(h) = &fb_surf.geom {
        if !matches!(fa_surf.geom, SurfaceGeom::Helical(_)) {
            let dom_a = pad_cyl(fa_surf, dom_a);
            return helical_overlap_u_windows(h, dom_b.0, fa_surf, aabb_a, tol)
                .into_iter()
                .map(|u| (dom_a, (u, dom_b.1)))
                .collect();
        }
    }
    vec![(dom_a, dom_b)]
}

fn intersect_curved_face_pair(
    sa: &mut CSolid,
    sb: &mut CSolid,
    fa_idx: usize,
    fb_idx: usize,
    imprints_a: &mut Vec<CImprint>,
    imprints_b: &mut Vec<CImprint>,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    let fa_surf = sa.faces[fa_idx].surf.clone();
    let fb_surf = sb.faces[fb_idx].surf.clone();
    // A transverse plane is affine in a helical face's UV coordinates.
    // If it only touches the trim, an adjacent coplanar cap already supplied
    // the boundary. Refitting it would introduce a second parametrization.
    let cap_contact = |solid: &CSolid, face: &CFace, plane: &WSurf| {
        let (SurfaceGeom::Helical(h), SurfaceGeom::Plane(p)) = (&face.surf.geom, &plane.geom)
        else {
            return false;
        };
        if h.axis.direction.cross(p.normal).length() > ANGULAR_TOLERANCE_RAD {
            return false;
        }
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for &uv in &face.outer_uv {
            let d = plane.signed_distance(face.surf.eval(uv));
            min = min.min(d);
            max = max.max(d);
        }
        (min.abs() <= tol || max.abs() <= tol)
            && solid.faces.iter().any(|other| {
                matches!(&other.surf.geom, SurfaceGeom::Plane(q)
                if q.normal.cross(p.normal).length() <= ANGULAR_TOLERANCE_RAD
                    && plane.signed_distance(q.origin).abs() <= tol)
                    && other.loops.iter().flatten().any(|edge| {
                        face.loops
                            .iter()
                            .flatten()
                            .any(|e| e.edge_idx == edge.edge_idx)
                    })
            })
    };
    if cap_contact(sa, &sa.faces[fa_idx], &fb_surf) || cap_contact(sb, &sb.faces[fb_idx], &fa_surf)
    {
        return;
    }
    let box_ab = Aabb3 {
        min: Point3::new(
            sa.faces[fa_idx].aabb.min.x.max(sb.faces[fb_idx].aabb.min.x) - tol * 10.0,
            sa.faces[fa_idx].aabb.min.y.max(sb.faces[fb_idx].aabb.min.y) - tol * 10.0,
            sa.faces[fa_idx].aabb.min.z.max(sb.faces[fb_idx].aabb.min.z) - tol * 10.0,
        ),
        max: Point3::new(
            sa.faces[fa_idx].aabb.max.x.min(sb.faces[fb_idx].aabb.max.x) + tol * 10.0,
            sa.faces[fa_idx].aabb.max.y.min(sb.faces[fb_idx].aabb.max.y) + tol * 10.0,
            sa.faces[fa_idx].aabb.max.z.min(sb.faces[fb_idx].aabb.max.z) + tol * 10.0,
        ),
    };

    let mut curves: Vec<(WCurve, f64, f64, bool)> = Vec::new();
    let mut is_overlap = false;

    let mut use_general = true;
    if let (Some(a_an), Some(b_an)) = (fa_surf.geom.analytic(), fb_surf.geom.analytic()) {
        match intersect_surfaces(&a_an, &b_an) {
            SurfaceSurfaceIntersection::Empty
            | SurfaceSurfaceIntersection::TangentPoint(_)
            | SurfaceSurfaceIntersection::DegeneratePoint(_) => return,
            SurfaceSurfaceIntersection::Unsupported => {
                use_general = true;
            }
            SurfaceSurfaceIntersection::Overlap(_) => {
                is_overlap = true;
                use_general = false;
            }
            SurfaceSurfaceIntersection::Curve(ac) => {
                if let Some(c) = analytic_curve_to_wcurve(ac, &fa_surf, &fb_surf, &box_ab) {
                    curves.push(c);
                }
                use_general = false;
            }
            SurfaceSurfaceIntersection::Curves(cs) => {
                for ac in cs {
                    if let Some(c) = analytic_curve_to_wcurve(ac, &fa_surf, &fb_surf, &box_ab) {
                        curves.push(c);
                    }
                }
                use_general = false;
            }
            SurfaceSurfaceIntersection::TangentCurve(curve) => {
                if let Some(c) = analytic_curve_to_wcurve(curve, &fa_surf, &fb_surf, &box_ab) {
                    curves.push(c);
                }
                use_general = false;
            }
            SurfaceSurfaceIntersection::DegenerateLines(lines) => {
                for l in lines {
                    if let Some(c) = analytic_curve_to_wcurve(
                        AnalyticCurve::Line(l),
                        &fa_surf,
                        &fb_surf,
                        &box_ab,
                    ) {
                        curves.push(c);
                    }
                }
                use_general = false;
            }
        }
    }
    // A coaxial cylinder fixes the radius and hence the ruling parameter.
    // Leave coincident walls and contacts on trim boundaries to the general solver.
    let pair = match (&fa_surf.geom, &fb_surf.geom) {
        (SurfaceGeom::Helical(h), SurfaceGeom::Cylinder(c)) => {
            Some((h, c, sa.faces[fa_idx].uv_bounds))
        }
        (SurfaceGeom::Cylinder(c), SurfaceGeom::Helical(h)) => {
            Some((h, c, sb.faces[fb_idx].uv_bounds))
        }
        _ => None,
    };
    if let Some((h, c, ((u0, u1), (v0, v1)))) = pair {
        let axis = h.axis.direction.as_vector();
        if axis.cross(c.axis.as_vector()).length() * (h.height + c.radius) < tol * 0.01
            && (h.axis.origin - c.origin)
                .cross(c.axis.as_vector())
                .length()
                < tol * 0.01
        {
            let [[x0, y0], [x1, y1]] = h.profile;
            let x = c.radius - h.radius;
            if x < x0.min(x1) - tol || x > x0.max(x1) + tol {
                return;
            }
            if (x1 - x0).abs() > tol {
                let ruling = (x - x0) / (x1 - x0);
                if ruling < v0 - tol || ruling > v1 + tol {
                    return;
                }
            }
            if (x1 - x0).abs() <= tol {
                // The helical wall has constant radius and coincides with the
                // cylinder; the general marcher would fabricate dense seams.
                use_general = false;
            } else {
                let v = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
                let origin = h.axis.origin + axis * (y0 + (y1 - y0) * v);
                let pitch = h.handedness * h.lead;
                if let Some(helix) = crate::curves::Helix::with_x_axis(
                    crate::math::Axis3::new(origin, h.axis.direction),
                    h.x_axis,
                    c.radius,
                    pitch,
                ) {
                    let start = std::f64::consts::TAU * u0 / pitch;
                    let end = std::f64::consts::TAU * u1 / pitch;
                    curves.push((
                        WCurve::new(CurveGeom::Helix(helix)),
                        end.min(start),
                        end.max(start),
                        false,
                    ));
                    use_general = false;
                }
            }
        }
    }
    // A transverse plane cuts a helical patch along its profile edges: a
    // constant-radius edge gives a circular arc, while a slanted edge gives
    // the exact curve `u = z - y(v)` on the surface. Keeping this closed form
    // covers every turn and avoids general-surface marcher misses.
    for (face, other) in [(&sa.faces[fa_idx], &fb_surf), (&sb.faces[fb_idx], &fa_surf)] {
        if let (SurfaceGeom::Helical(h), SurfaceGeom::Plane(p)) = (&face.surf.geom, &other.geom)
            && h.axis.direction.cross(p.normal).length() <= ANGULAR_TOLERANCE_RAD
        {
            let axis = h.axis.direction.as_vector();
            let z = (p.origin - h.axis.origin).dot(axis);
            let [[x0, y0], [x1, y1]] = h.profile;
            let ((u_lo, u_hi), (v_lo, v_hi)) = face.uv_bounds;
            let v_lo = v_lo.max(0.0);
            let v_hi = v_hi.min(1.0);
            if x0 == x1 {
                let a = z - y0;
                let b = z - y1;
                let lo = a.min(b).max(u_lo);
                let hi = a.max(b).min(u_hi);
                if hi < lo {
                    return;
                }
                if hi > lo
                    && let Some(circle) = crate::curves::Circle::with_x_axis(
                        h.axis.origin + axis * z,
                        h.axis.direction,
                        h.x_axis,
                        h.radius + x0,
                    )
                {
                    let rate = TAU * h.handedness / h.lead;
                    let (t0, t1) = (lo * rate, hi * rate);
                    curves.push((
                        WCurve::new(CurveGeom::Circle(circle)),
                        t0.min(t1),
                        t0.max(t1),
                        false,
                    ));
                }
            } else {
                let dy = y1 - y0;
                if dy.abs() <= tol {
                    let u = z - y0;
                    if u >= u_lo - tol && u <= u_hi + tol && v_hi - v_lo > tol {
                        let start = face.surf.eval(Point2::new(u, v_lo));
                        let end = face.surf.eval(Point2::new(u, v_hi));
                        if start.distance(end) > tol {
                            curves.push((
                                WCurve::new(CurveGeom::Segment { start, end }),
                                0.0,
                                1.0,
                                false,
                            ));
                        }
                    }
                } else {
                    let v_a = (z - y0 - u_lo) / dy;
                    let v_b = (z - y0 - u_hi) / dy;
                    let start = v_lo.max(v_a.min(v_b));
                    let end = v_hi.min(v_a.max(v_b));
                    if end > start + tol {
                        let eval = |t: f64| {
                            let v = start + (end - start) * t;
                            let u = z - y0 - dy * v;
                            let uv = Point2::new(u, v);
                            let (du, dv) = face.surf.derivs(uv);
                            (
                                face.surf.eval(uv),
                                (du * -dy + dv) * (end - start),
                            )
                        };
                        let mut n = 8;
                        loop {
                            let (pts, tangents): (Vec<_>, Vec<_>) =
                                (0..=n).map(|i| eval(i as f64 / n as f64)).unzip();
                            if let Some(bspline) =
                                crate::boolean_geom::hermite_bspline_3d(&pts, &tangents)
                            {
                                let curve = WCurve::new(CurveGeom::BSpline(bspline));
                                if (0..n).all(|i| {
                                    let t = (i as f64 + 0.5) / n as f64;
                                    curve.eval(t).distance(eval(t).0) <= tol * 0.25
                                }) {
                                    curves.push((curve, 0.0, 1.0, false));
                                    break;
                                }
                            }
                            if n >= 256 {
                                break;
                            }
                            n *= 2;
                        }
                    }
                }
            }
            use_general = false;
        }
    }
    if use_general
        && let Some(sections) = parallel_cylinder_cone_curves(&fa_surf, &fb_surf, &box_ab)
            .or_else(|| parallel_cylinder_cone_curves(&fb_surf, &fa_surf, &box_ab))
    {
        curves = sections;
        use_general = false;
    }
    if use_general && let Some(sections) = crossing_cylinder_curves(&fa_surf, &fb_surf) {
        curves = sections
            .into_iter()
            .map(|curve| {
                let (t0, t1) = crate::curves::Curve::domain(&curve);
                (WCurve::new(CurveGeom::BSpline(curve)), t0, t1, true)
            })
            .collect();
        use_general = false;
    }
    if use_general
        && let Some(sections) = longitudinal_sections(&sa.faces[fa_idx], &fb_surf, tol)
            .or_else(|| longitudinal_sections(&sb.faces[fb_idx], &fa_surf, tol))
    {
        curves = sections;
        use_general = false;
    }
    if use_general {
        let general_pairs = helical_general_domain_pairs(
            &fa_surf,
            sa.faces[fa_idx].uv_bounds,
            sa.faces[fa_idx].aabb,
            &fb_surf,
            sb.faces[fb_idx].uv_bounds,
            sb.faces[fb_idx].aabb,
            tol,
        );
        for (dom_a, dom_b) in general_pairs {
            let ba = BoundedSurf {
                surf: &fa_surf,
                domain: dom_a,
            };
            let bb = BoundedSurf {
                surf: &fb_surf,
                domain: dom_b,
            };
            match intersect_general_surfaces(&ba, &bb) {
                GeneralSurfaceIntersection::Empty
                | GeneralSurfaceIntersection::TangentPoint(_) => {}
                GeneralSurfaceIntersection::Overlap(_) => {
                    is_overlap = true;
                }
                GeneralSurfaceIntersection::Branches(branches) => {
                    for br in branches {
                        let (t0, t1) = crate::curves::Curve::domain(&br.curve);
                        curves.push((WCurve::new(CurveGeom::BSpline(br.curve)), t0, t1, br.is_closed));
                    }
                }
                GeneralSurfaceIntersection::TangentCurve { branch, .. } => {
                    let (t0, t1) = crate::curves::Curve::domain(&branch.curve);
                    curves.push((
                        WCurve::new(CurveGeom::BSpline(branch.curve)),
                        t0,
                        t1,
                        branch.is_closed,
                    ));
                }
            }
        }
        if !is_overlap && curves.is_empty() {
            return;
        }
    }

    if is_overlap {
        imprint_curved_overlap(sa, sb, fa_idx, fb_idx, imprints_a, imprints_b, vmap, tol);
        return;
    }

    let fa_edge_indices: Vec<usize> = sa.faces[fa_idx]
        .loops
        .iter()
        .flatten()
        .filter(|u| !u.degenerate_pole)
        .map(|u| u.edge_idx)
        .collect();
    let fb_edge_indices: Vec<usize> = sb.faces[fb_idx]
        .loops
        .iter()
        .flatten()
        .filter(|u| !u.degenerate_pole)
        .map(|u| u.edge_idx)
        .collect();

    for (ic, t_min, t_max, is_closed) in curves {
        let mut params: Vec<f64> = Vec::new();
        let ic_samples = CurveSamples::new();
        let hull = match &ic.geom {
            CurveGeom::BSpline(c) => Some(Aabb3::from_points(c.control_points().iter().copied())),
            CurveGeom::Segment { start, end } => Some(Aabb3::from_points([*start, *end])),
            _ => Some(ic.aabb(t_min, t_max)),
        };
        let misses = |edge: &CEdge| {
            hull.is_some_and(|b| {
                let a = expand_aabb(edge.aabb, tol);
                a.min.x > b.max.x
                    || a.max.x < b.min.x
                    || a.min.y > b.max.y
                    || a.max.y < b.min.y
                    || a.min.z > b.max.z
                    || a.max.z < b.min.z
            })
        };
        // The curve lies on both surfaces, so an edge can only cross it where
        // the edge meets the partner surface. A straight edge strictly on one
        // side of a plane, or strictly inside a cylinder (convex), never does.
        let clear_of = |edge: &CEdge, partner: &WSurf| {
            let CurveGeom::Segment { .. } = &edge.curve.geom else {
                return false;
            };
            let margin = tol * 64.0;
            let d0 = partner.signed_distance(edge.curve.eval(edge.t0));
            let d1 = partner.signed_distance(edge.curve.eval(edge.t1));
            match &partner.geom {
                SurfaceGeom::Plane(_) => d0.min(d1) > margin || d0.max(d1) < -margin,
                SurfaceGeom::Cylinder(_) => d0.max(d1) < -margin,
                _ => false,
            }
        };
        // The intersection curve lies on both surfaces but may run past
        // either face's trim. Where it crosses an edge of one face, the
        // crossing is a vertex of the result only if it is on the other face
        // as well; otherwise it would split an edge that its partner face
        // never splits, leaving a dangling boundary after stitching.
        // When the intersection curve and a boundary edge share the same circle,
        // `curve_curve_points` reports no transverse crossings; split the
        // intersection curve at the edge's endpoints (such as a cylinder seam)
        // so both faces share identical arc fragments.
        let split_coincident_circle =
            |ic: &WCurve, t_min: f64, t_max: f64, edge: &CEdge, partner: &CFace, params: &mut Vec<f64>, vmap: &mut SharedVertexMap| {
                let (CurveGeom::Circle(c1), CurveGeom::Circle(c2)) = (&ic.geom, &edge.curve.geom) else {
                    return;
                };
                if c1.center.distance(c2.center) > tol
                    || (c1.radius - c2.radius).abs() > tol
                    || c1.normal.cross(c2.normal).length() > ANGULAR_TOLERANCE_RAD
                {
                    return;
                }
                for et in [edge.t0, edge.t1] {
                    let pt = edge.curve.eval(et);
                    let (ti, dist) = ic.closest_param(pt, t_min, t_max);
                    if dist <= tol
                        && ti > t_min
                        && ti < t_max
                        && partner.contains_point_3d(pt, tol)
                    {
                        vmap.insert(pt);
                        params.push(ti);
                    }
                }
            };
        for &e_idx in &fa_edge_indices {
            if misses(&sa.edges[e_idx]) || clear_of(&sa.edges[e_idx], &fb_surf) {
                continue;
            }
            split_coincident_circle(&ic, t_min, t_max, &sa.edges[e_idx], &sb.faces[fb_idx], &mut params, vmap);
            let crossings = {
                let e = &sa.edges[e_idx];
                curve_curve_points_sampled(
                    (&ic, t_min, t_max, &ic_samples),
                    (&e.curve, e.t0, e.t1, &e.samples),
                )
            };
            for (ti, te) in crossings {
                let point = ic.eval(ti);
                if !sb.faces[fb_idx].contains_point_3d(point, tol) {
                    continue;
                }
                vmap.insert(point);
                params.push(ti);
                sa.edges[e_idx].split_params.push(te);
            }
        }
        for &e_idx in &fb_edge_indices {
            if misses(&sb.edges[e_idx]) || clear_of(&sb.edges[e_idx], &fa_surf) {
                continue;
            }
            split_coincident_circle(&ic, t_min, t_max, &sb.edges[e_idx], &sa.faces[fa_idx], &mut params, vmap);
            let crossings = {
                let e = &sb.edges[e_idx];
                curve_curve_points_sampled(
                    (&ic, t_min, t_max, &ic_samples),
                    (&e.curve, e.t0, e.t1, &e.samples),
                )
            };
            for (ti, te) in crossings {
                let point = ic.eval(ti);
                if !sa.faces[fa_idx].contains_point_3d(point, tol) {
                    continue;
                }
                vmap.insert(point);
                params.push(ti);
                sb.edges[e_idx].split_params.push(te);
            }
        }
        // An edge of either face lying along a straight intersection ends
        // there: its endpoints are vertices of the result. They are also
        // crossings of the line by the adjacent edges, but those meet it
        // exactly at their own endpoints, where a crossing test can miss
        // them and let the imprint run on past the face.
        if let CurveGeom::Line(line) = &ic.geom {
            let on_line = |point: Point3| {
                (point - line.origin).cross(line.direction.as_vector()).length() <= tol
            };
            let along = |point: Point3| (point - line.origin).dot(line.direction.as_vector());
            for (edges, own, other) in [
                (&fa_edge_indices, &*sa, &sb.faces[fb_idx]),
                (&fb_edge_indices, &*sb, &sa.faces[fa_idx]),
            ] {
                for &e_idx in edges {
                    let edge = &own.edges[e_idx];
                    if !matches!(edge.curve.geom, CurveGeom::Segment { .. } | CurveGeom::Line(_)) {
                        continue;
                    }
                    let ends = [edge.curve.eval(edge.t0), edge.curve.eval(edge.t1)];
                    if !ends.iter().all(|&point| on_line(point)) {
                        continue;
                    }
                    for point in ends {
                        let t = along(point);
                        if t >= t_min - tol && t <= t_max + tol && other.contains_point_3d(point, tol) {
                            vmap.insert(point);
                            params.push(t.clamp(t_min, t_max));
                        }
                    }
                }
            }
        }
        if is_closed {
            let period = t_max - t_min;
            for p in &mut params {
                let mut x = (*p - t_min).rem_euclid(period) + t_min;
                if (x - t_max).abs() <= ANGULAR_TOLERANCE_RAD {
                    x = t_min;
                }
                *p = x;
            }
            // A closed spline is not periodic: evaluating past `t_max` clamps
            // to the end point. Always split at its closing point, so no
            // piece wraps across it.
            let clamped = matches!(ic.geom, CurveGeom::BSpline(_) | CurveGeom::Bezier(_));
            if clamped {
                params.push(t_min);
                let point = ic.eval(t_min);
                if sa.faces[fa_idx].contains_point_3d(point, tol)
                    && sb.faces[fb_idx].contains_point_3d(point, tol)
                {
                    vmap.insert(point);
                }
            }
            params.sort_by(|a, b| a.total_cmp(b));
            let mut dedup: Vec<f64> = Vec::new();
            for t in params {
                if dedup
                    .last()
                    .is_none_or(|&prev| ic.eval(t).distance(ic.eval(prev)) > tol)
                {
                    dedup.push(t);
                }
            }
            if dedup.len() >= 2
                && ic.eval(dedup[0]).distance(ic.eval(*dedup.last().unwrap())) <= tol
            {
                dedup.pop();
            }
            if dedup.is_empty() {
                dedup.push(t_min);
                dedup.push(t_min + 0.5 * period);
            } else if dedup.len() == 1 {
                let mid = (dedup[0] + 0.5 * period - t_min).rem_euclid(period) + t_min;
                dedup.push(mid);
                // A synthetic opposite vertex on a closed intersection also
                // splits any coincident boundary circle on both operands.
                let point = ic.eval(mid);
                for (solid, edges) in [(&mut *sa, &fa_edge_indices), (&mut *sb, &fb_edge_indices)] {
                    for &index in edges {
                        let edge = &mut solid.edges[index];
                        if let CurveGeom::Circle(c) = &edge.curve.geom {
                            let delta = point - c.center;
                            let angle =
                                delta.dot(c.y_axis()).atan2(delta.dot(c.x_axis.as_vector()));
                            let lo = edge.t0.min(edge.t1);
                            let t = lo + (angle - lo).rem_euclid(TAU);
                            if t < edge.t0.max(edge.t1) && edge.curve.eval(t).distance(point) <= tol
                            {
                                edge.split_params.push(t);
                                vmap.insert(point);
                            }
                        }
                    }
                }
                dedup.sort_by(|a, b| a.total_cmp(b));
            }
            for i in 0..dedup.len() {
                let ta = dedup[i];
                let tb = if i + 1 < dedup.len() {
                    dedup[i + 1]
                } else if clamped {
                    // `dedup[0]` is `t_min`; end exactly, free of rounding.
                    t_max
                } else {
                    dedup[0] + period
                };
                let tm = 0.5 * (ta + tb);
                let pm = ic.eval(tm);
                if sa.faces[fa_idx].contains_point_3d(pm, tol)
                    && sb.faces[fb_idx].contains_point_3d(pm, tol)
                {
                    let pa = snap_curved_imprint_endpoint(
                        ic.eval(ta),
                        [(sa, &fa_edge_indices), (sb, &fb_edge_indices)],
                        vmap,
                        tol,
                    );
                    let pb = snap_curved_imprint_endpoint(
                        ic.eval(tb),
                        [(sa, &fa_edge_indices), (sb, &fb_edge_indices)],
                        vmap,
                        tol,
                    );
                    let (curve, ct0, ct1) = if matches!(ic.geom, CurveGeom::Line(_)) {
                        (
                            WCurve::new(CurveGeom::Segment {
                                start: pa,
                                end: pb,
                            }),
                            0.0,
                            1.0,
                        )
                    } else {
                        (ic.clone(), ta, tb)
                    };
                    let va = vmap.insert(pa);
                    let vb = vmap.insert(pb);
                    let imp = CImprint {
                        curve,
                        t0: ct0,
                        t1: ct1,
                        v0: va,
                        v1: vb,
                    };
                    let skip_a = matches!(sa.faces[fa_idx].surf.geom, SurfaceGeom::Helical(_))
                        && sa.faces[fa_idx].boundary_within_3d(pm, tol * 8.0);
                    let skip_b = matches!(sb.faces[fb_idx].surf.geom, SurfaceGeom::Helical(_))
                        && sb.faces[fb_idx].boundary_within_3d(pm, tol * 8.0);
                    if !skip_a {
                        imprints_a.push(imp.clone());
                    }
                    if !skip_b {
                        imprints_b.push(imp);
                    }
                }
            }
        } else {
            params.push(t_min);
            params.push(t_max);
            params.sort_by(|a, b| a.total_cmp(b));
            let mut dedup: Vec<f64> = Vec::new();
            for t in params {
                if dedup
                    .last()
                    .is_none_or(|&prev| ic.eval(t).distance(ic.eval(prev)) > tol)
                {
                    dedup.push(t);
                }
            }
            for w in dedup.windows(2) {
                let (ta, tb) = (w[0], w[1]);
                let tm = 0.5 * (ta + tb);
                let pm = ic.eval(tm);
                if sa.faces[fa_idx].contains_point_3d(pm, tol)
                    && sb.faces[fb_idx].contains_point_3d(pm, tol)
                {
                    let pa = snap_curved_imprint_endpoint(
                        ic.eval(ta),
                        [(sa, &fa_edge_indices), (sb, &fb_edge_indices)],
                        vmap,
                        tol,
                    );
                    let pb = snap_curved_imprint_endpoint(
                        ic.eval(tb),
                        [(sa, &fa_edge_indices), (sb, &fb_edge_indices)],
                        vmap,
                        tol,
                    );
                    let va = vmap.insert(pa);
                    let vb = vmap.insert(pb);
                    let imp = CImprint {
                        curve: ic.clone(),
                        t0: ta,
                        t1: tb,
                        v0: va,
                        v1: vb,
                    };
                    let skip_a = matches!(sa.faces[fa_idx].surf.geom, SurfaceGeom::Helical(_))
                        && sa.faces[fa_idx].boundary_within_3d(pm, tol * 8.0);
                    let skip_b = matches!(sb.faces[fb_idx].surf.geom, SurfaceGeom::Helical(_))
                        && sb.faces[fb_idx].boundary_within_3d(pm, tol * 8.0);
                    if !skip_a {
                        imprints_a.push(imp.clone());
                    }
                    if !skip_b {
                        imprints_b.push(imp);
                    }
                }
            }
        }
    }
}

/// Intersection of a cylinder and a cone whose axes are parallel but apart,
/// within `bounds`. Each cylinder ruling meets the cone's nappe once, at the
/// height fixed by the ruling's distance from the cone axis, so the curve is
/// exact as a function of the cylinder angle; each run of angles inside
/// `bounds` is interpolated densely. `None` when the surfaces are not of
/// this kind or the cylinder passes through the cone's axis.
fn parallel_cylinder_cone_curves(
    first: &WSurf,
    second: &WSurf,
    bounds: &Aabb3,
) -> Option<Vec<(WCurve, f64, f64, bool)>> {
    let (SurfaceGeom::Cylinder(cylinder), SurfaceGeom::Cone(cone)) = (&first.geom, &second.geom) else {
        return None;
    };
    let a = cylinder.axis.as_vector();
    let k = cone.axis.as_vector();
    if a.cross(k).length() > ANGULAR_TOLERANCE_RAD {
        return None;
    }
    let tan_half = cone.half_angle.tan();
    if !(tan_half > 0.0 && tan_half.is_finite()) {
        return None;
    }
    let offset = cone.apex - cylinder.origin;
    if (offset - a * offset.dot(a)).length() <= CONFUSION_TOLERANCE_MM {
        return None; // coaxial: the analytic solver's circle
    }
    let x = cylinder.x_axis.as_vector();
    let y = a.cross(x);
    let along = a.dot(k);
    let point_at = |phi: f64| -> Option<Point3> {
        let base = cylinder.origin + (x * phi.cos() + y * phi.sin()) * cylinder.radius;
        let w = base - cone.apex;
        let rho = (w - k * w.dot(k)).length();
        if rho <= CONE_AXIS_CLEARANCE_MM {
            return None;
        }
        Some(base + a * ((rho / tan_half - w.dot(k)) / along))
    };
    let inside = |p: Point3| {
        p.x >= bounds.min.x
            && p.x <= bounds.max.x
            && p.y >= bounds.min.y
            && p.y <= bounds.max.y
            && p.z >= bounds.min.z
            && p.z <= bounds.max.z
    };
    const SCAN: usize = 2048;
    let step = TAU / SCAN as f64;
    let mut flags = Vec::with_capacity(SCAN);
    for i in 0..SCAN {
        flags.push(inside(point_at(step * i as f64)?));
    }
    let mut curves = Vec::new();
    if flags.iter().all(|&f| f) {
        const CLOSED: usize = 1024;
        let mut points: Vec<Point3> = Vec::with_capacity(CLOSED + 1);
        for i in 0..=CLOSED {
            points.push(point_at(TAU * i as f64 / CLOSED as f64)?);
        }
        let curve = crate::fitting::interpolate_bspline(&points, 3)?;
        let (t0, t1) = crate::curves::Curve::domain(&curve);
        curves.push((WCurve::new(CurveGeom::BSpline(curve)), t0, t1, true));
        return Some(curves);
    }
    // Runs of consecutive inside samples, rotated to start after an outside one.
    let Some(start) = flags.iter().position(|&f| !f) else {
        return Some(curves);
    };
    let mut index = 0;
    while index < SCAN {
        let i = (start + index) % SCAN;
        if !flags[i] {
            index += 1;
            continue;
        }
        let first_in = start + index;
        while index < SCAN && flags[(start + index) % SCAN] {
            index += 1;
        }
        let last_in = start + index - 1;
        // Reach one scan step past the run so its ends cross the trims.
        let (phi0, phi1) = (step * (first_in as f64 - 1.0), step * (last_in as f64 + 1.0));
        const RUN: usize = 96;
        let mut points = Vec::with_capacity(RUN + 1);
        for j in 0..=RUN {
            points.push(point_at(phi0 + (phi1 - phi0) * j as f64 / RUN as f64)?);
        }
        let curve = crate::fitting::interpolate_bspline(&points, 3)?;
        let (t0, t1) = crate::curves::Curve::domain(&curve);
        curves.push((WCurve::new(CurveGeom::BSpline(curve)), t0, t1, false));
    }
    Some(curves)
}

fn analytic_curve_to_wcurve(
    ac: AnalyticCurve,
    s1: &WSurf,
    s2: &WSurf,
    box_ab: &Aabb3,
) -> Option<(WCurve, f64, f64, bool)> {
    match ac {
        AnalyticCurve::Line(l) => {
            let (t_min, t_max) = line_aabb_range(&l, box_ab)?;
            Some((WCurve::new(CurveGeom::Line(l)), t_min, t_max, false))
        }
        AnalyticCurve::Circle(c) => Some((WCurve::new(CurveGeom::Circle(c)), 0.0, TAU, true)),
        AnalyticCurve::Ellipse(e) => Some((WCurve::new(CurveGeom::Ellipse(e)), 0.0, TAU, true)),
        AnalyticCurve::Parabola(p) => {
            let diag = box_ab.min.distance(box_ab.max).max(1.0);
            let y_max = (4.0 * p.focal_parameter * diag).sqrt().max(diag);
            // The overlap box can lie far from the vertex: cover its
            // projection onto the parabola's y axis, along which the curve
            // is a graph, as well as the vertex neighbourhood.
            let y_axis = Line::new(p.vertex, p.y_axis().normalize()?);
            let (y_lo, y_hi) = line_aabb_range(&y_axis, box_ab)
                .map_or((-y_max, y_max), |(lo, hi)| (lo.min(-y_max), hi.max(y_max)));
            let guess = |s: f64| {
                let y = y_lo + s * (y_hi - y_lo);
                let x = y * y / (4.0 * p.focal_parameter);
                p.vertex + p.axis.as_vector() * x + p.y_axis() * y
            };
            let bsp = refit_intersection_curve(&guess, s1, s2, false)?;
            Some((WCurve::new(CurveGeom::BSpline(bsp)), 0.0, 1.0, false))
        }
        AnalyticCurve::Hyperbola(h) => {
            // The overlap box can lie far from the hyperbola vertex.
            // Project its corners onto the conjugate axis, where b*sinh(u)
            // is monotone, to cover the full branch inside the box.
            let axis = Line::new(h.center, h.y_axis().normalize()?);
            let (y_min, y_max) = line_aabb_range(&axis, box_ab)?;
            let diag = box_ab.min.distance(box_ab.max).max(1.0);
            let span = (diag / h.semi_transverse).max(1.0).acosh().max(1.0);
            let u_min = (y_min / h.semi_conjugate).asinh().min(-span);
            let u_max = (y_max / h.semi_conjugate).asinh().max(span);
            let guess = |s: f64| {
                let u = u_min + s * (u_max - u_min);
                h.center
                    + h.x_axis.as_vector() * (h.semi_transverse * u.cosh())
                    + h.y_axis() * (h.semi_conjugate * u.sinh())
            };
            let bsp = refit_intersection_curve(&guess, s1, s2, false)?;
            Some((WCurve::new(CurveGeom::BSpline(bsp)), 0.0, 1.0, false))
        }
    }
}

fn line_aabb_range(l: &Line, aabb: &Aabb3) -> Option<(f64, f64)> {
    let corners = [
        Point3::new(aabb.min.x, aabb.min.y, aabb.min.z),
        Point3::new(aabb.max.x, aabb.min.y, aabb.min.z),
        Point3::new(aabb.min.x, aabb.max.y, aabb.min.z),
        Point3::new(aabb.max.x, aabb.max.y, aabb.min.z),
        Point3::new(aabb.min.x, aabb.min.y, aabb.max.z),
        Point3::new(aabb.max.x, aabb.min.y, aabb.max.z),
        Point3::new(aabb.min.x, aabb.max.y, aabb.max.z),
        Point3::new(aabb.max.x, aabb.max.y, aabb.max.z),
    ];
    let dir = l.direction.as_vector();
    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    for c in corners {
        let t = (c - l.origin).dot(dir);
        t_min = t_min.min(t);
        t_max = t_max.max(t);
    }
    if t_max > t_min {
        Some((t_min, t_max))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn imprint_curved_overlap(
    sa: &mut CSolid,
    sb: &mut CSolid,
    fa_idx: usize,
    fb_idx: usize,
    imprints_a: &mut Vec<CImprint>,
    imprints_b: &mut Vec<CImprint>,
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    let fa_edges: Vec<usize> = sa.faces[fa_idx]
        .loops
        .iter()
        .flatten()
        .filter(|u| !u.degenerate_pole)
        .map(|u| u.edge_idx)
        .collect();
    let fb_edges: Vec<usize> = sb.faces[fb_idx]
        .loops
        .iter()
        .flatten()
        .filter(|u| !u.degenerate_pole)
        .map(|u| u.edge_idx)
        .collect();

    // Split boundary edges where they cross each other, and imprint edges of A
    // onto B (and vice versa) where they lie inside the partner face.
    for &ea_idx in &fa_edges {
        let ea_curve = sa.edges[ea_idx].curve.clone();
        let ea_samples = sa.edges[ea_idx].samples.clone();
        let (t0, t1) = (sa.edges[ea_idx].t0, sa.edges[ea_idx].t1);
        let mut params = vec![t0, t1];
        let (elo, ehi) = (t0.min(t1), t0.max(t1));
        for &t in &sa.edges[ea_idx].split_params {
            if t > elo && t < ehi {
                params.push(t);
            }
        }
        for &eb_idx in &fb_edges {
            let eb = &mut sb.edges[eb_idx];
            for (ta, tb) in curve_curve_points_sampled(
                (&ea_curve, t0, t1, &ea_samples),
                (&eb.curve, eb.t0, eb.t1, &eb.samples),
            ) {
                vmap.insert(ea_curve.eval(ta));
                params.push(ta);
                sa.edges[ea_idx].split_params.push(ta);
                eb.split_params.push(tb);
            }
        }
        params.sort_by(|a, b| a.total_cmp(b));
        let mut dedup: Vec<f64> = Vec::new();
        for t in params {
            if dedup
                .last()
                .is_none_or(|&prev| ea_curve.eval(t).distance(ea_curve.eval(prev)) > tol)
            {
                dedup.push(t);
            }
        }
        for w in dedup.windows(2) {
            let (ta, tb) = (w[0], w[1]);
            let pm = ea_curve.eval(0.5 * (ta + tb));
            if sb.faces[fb_idx].contains_point_3d(pm, tol) {
                let va = vmap.insert(ea_curve.eval(ta));
                let vb = vmap.insert(ea_curve.eval(tb));
                imprints_b.push(CImprint {
                    curve: ea_curve.clone(),
                    t0: ta,
                    t1: tb,
                    v0: va,
                    v1: vb,
                });
            }
        }
    }

    for &eb_idx in &fb_edges {
        let eb_curve = sb.edges[eb_idx].curve.clone();
        let eb_samples = sb.edges[eb_idx].samples.clone();
        let (t0, t1) = (sb.edges[eb_idx].t0, sb.edges[eb_idx].t1);
        let mut params = vec![t0, t1];
        let (elo, ehi) = (t0.min(t1), t0.max(t1));
        for &t in &sb.edges[eb_idx].split_params {
            if t > elo && t < ehi {
                params.push(t);
            }
        }
        for &ea_idx in &fa_edges {
            let ea = &sa.edges[ea_idx];
            for (tb, _ta) in curve_curve_points_sampled(
                (&eb_curve, t0, t1, &eb_samples),
                (&ea.curve, ea.t0, ea.t1, &ea.samples),
            ) {
                params.push(tb);
            }
        }
        params.sort_by(|a, b| a.total_cmp(b));
        let mut dedup: Vec<f64> = Vec::new();
        for t in params {
            if dedup
                .last()
                .is_none_or(|&prev| eb_curve.eval(t).distance(eb_curve.eval(prev)) > tol)
            {
                dedup.push(t);
            }
        }
        for w in dedup.windows(2) {
            let (ta, tb) = (w[0], w[1]);
            let pm = eb_curve.eval(0.5 * (ta + tb));
            if sa.faces[fa_idx].contains_point_3d(pm, tol) {
                let va = vmap.insert(eb_curve.eval(ta));
                let vb = vmap.insert(eb_curve.eval(tb));
                imprints_a.push(CImprint {
                    curve: eb_curve.clone(),
                    t0: ta,
                    t1: tb,
                    v0: va,
                    v1: vb,
                });
            }
        }
    }
}

fn canonicalize_curved_contacts(
    sa: &mut CSolid,
    sb: &mut CSolid,
    imprints_a: &mut [Vec<CImprint>],
    imprints_b: &mut [Vec<CImprint>],
    vmap: &mut SharedVertexMap,
    tol: f64,
) {
    let snap_tol = tol * 8.0;
    // Gather every split parameter point on both solids, then cluster nearby
    // contacts. Near-tangent intersections can yield several mathematically
    // distinct but numerically coincident points on adjacent edges; snapping
    // them to one medoid keeps every fragment wire closed without relaxing
    // the geometric tolerance.
    let mut entries: Vec<(usize, usize, f64, Point3)> = Vec::new();
    for (solid_idx, solid) in [&*sa, &*sb].into_iter().enumerate() {
        for (edge_idx, edge) in solid.edges.iter().enumerate() {
            let lo = edge.t0.min(edge.t1);
            let hi = edge.t0.max(edge.t1);
            for &t in &edge.split_params {
                if t > lo && t < hi {
                    entries.push((solid_idx, edge_idx, t, edge.curve.eval(t)));
                }
            }
        }
    }
    let mut cluster_of: Vec<Option<usize>> = vec![None; entries.len()];
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for idx in 0..entries.len() {
        if cluster_of[idx].is_some() {
            continue;
        }
        let cluster_idx = clusters.len();
        let mut members = Vec::new();
        let mut stack = vec![idx];
        cluster_of[idx] = Some(cluster_idx);
        while let Some(current) = stack.pop() {
            members.push(current);
            for other in 0..entries.len() {
                if cluster_of[other].is_some() {
                    continue;
                }
                if entries[current].3.distance(entries[other].3) <= snap_tol {
                    cluster_of[other] = Some(cluster_idx);
                    stack.push(other);
                }
            }
        }
        clusters.push(members);
    }
    let mut canonical: Vec<Point3> = Vec::with_capacity(clusters.len());
    let mut cluster_rep: Vec<Option<Point3>> = vec![None; entries.len()];
    for members in &clusters {
        let representative = members
            .iter()
            .map(|&candidate| {
                let point = entries[candidate].3;
                let total: f64 = members
                    .iter()
                    .map(|&other| point.distance(entries[other].3))
                    .sum();
                (total, point)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, point)| point)
            .unwrap_or(Point3::ORIGIN);
        canonical.push(representative);
        for &member in members {
            cluster_rep[member] = Some(representative);
        }
    }
    for (solid_idx, solid) in [&mut *sa, &mut *sb].into_iter().enumerate() {
        for (edge_idx, edge) in solid.edges.iter_mut().enumerate() {
            let lo = edge.t0.min(edge.t1);
            let hi = edge.t0.max(edge.t1);
            let mut params: Vec<f64> = Vec::new();
            for (entry_idx, entry) in entries.iter().enumerate() {
                if entry.0 != solid_idx || entry.1 != edge_idx {
                    continue;
                }
                let target = cluster_rep[entry_idx].unwrap_or(entry.3);
                let (parameter, _) = edge.curve.closest_param(target, edge.t0, edge.t1);
                let parameter = parameter.clamp(lo, hi);
                let point = edge.curve.eval(parameter);
                if params
                    .iter()
                    .any(|prev| edge.curve.eval(*prev).distance(point) <= snap_tol)
                {
                    continue;
                }
                params.push(parameter);
            }
            params.sort_by(|a, b| a.total_cmp(b));
            edge.split_params = params;
        }
    }
    let snap_point = |point: Point3, canonical: &[Point3]| -> Point3 {
        let mut best: Option<(f64, Point3)> = None;
        for &candidate in canonical {
            let distance = candidate.distance(point);
            if distance <= snap_tol && best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, candidate));
            }
        }
        best.map(|(_, p)| p).unwrap_or(point)
    };
    for imprints in [&mut *imprints_a, &mut *imprints_b] {
        for list in imprints {
            for imp in list {
                let straight = matches!(
                    imp.curve.geom,
                    CurveGeom::Segment { .. } | CurveGeom::Line(_)
                );
                if !straight {
                    continue;
                }
                let p0 = imp.curve.eval(imp.t0);
                let p1 = imp.curve.eval(imp.t1);
                let s0 = snap_point(p0, &canonical);
                let s1 = snap_point(p1, &canonical);
                if s0 != p0 || s1 != p1 {
                    imp.curve = WCurve::new(CurveGeom::Segment { start: s0, end: s1 });
                    imp.t0 = 0.0;
                    imp.t1 = 1.0;
                    imp.v0 = vmap.insert(s0);
                    imp.v1 = vmap.insert(s1);
                }
            }
        }
    }
}

fn split_curved_edges(solid: &mut CSolid, vmap: &SharedVertexMap, tol: f64) {
    for edge in &mut solid.edges {
        if edge.sub_edges.len() == 1 && edge.v0 == edge.v1 {
            // Degenerate pole edge: already populated.
            continue;
        }
        let (lo, hi) = if edge.t0 <= edge.t1 {
            (edge.t0, edge.t1)
        } else {
            (edge.t1, edge.t0)
        };
        let mut params: Vec<f64> = Vec::with_capacity(edge.split_params.len() + 2);
        params.push(edge.t0);
        // On the coarse rung a split within snapping distance of an end is
        // that end, as intersections that close are snapped onto the end
        // vertex: splitting there would leave a stub with a free end.
        let (end0, end1) = (edge.curve.eval(edge.t0), edge.curve.eval(edge.t1));
        let near_end = |t: f64| {
            tol >= COARSE_BOOLEAN_TOLERANCE_MM && {
                let p = edge.curve.eval(t);
                p.distance(end0) <= 8.0 * tol || p.distance(end1) <= 8.0 * tol
            }
        };
        for &t in &edge.split_params {
            if t > lo && t < hi && !near_end(t) {
                params.push(t);
            }
        }
        params.push(edge.t1);
        if edge.t0 <= edge.t1 {
            params.sort_by(|a, b| a.total_cmp(b));
        } else {
            params.sort_by(|a, b| b.total_cmp(a));
        }

        let mut dedup: Vec<f64> = Vec::new();
        for t in params {
            if dedup
                .last()
                .is_none_or(|&prev| edge.curve.eval(t).distance(edge.curve.eval(prev)) > tol)
            {
                dedup.push(t);
            }
        }
        if dedup.len() < 2 {
            edge.sub_edges = vec![(edge.v0, edge.v1, edge.t0, edge.t1)];
            continue;
        }
        // Snap last parameter to t1 if close.
        let last_idx = dedup.len() - 1;
        dedup[last_idx] = edge.t1;

        let mut subs = Vec::with_capacity(dedup.len() - 1);
        for w in dedup.windows(2) {
            let (ta, tb) = (w[0], w[1]);
            let va = if (ta - edge.t0).abs() <= f64::EPSILON {
                edge.v0
            } else {
                find_nearest_vmap_vertex(vmap, edge.curve.eval(ta), tol)
            };
            let vb = if (tb - edge.t1).abs() <= f64::EPSILON {
                edge.v1
            } else {
                find_nearest_vmap_vertex(vmap, edge.curve.eval(tb), tol)
            };
            subs.push((va, vb, ta, tb));
        }
        edge.sub_edges = subs;
    }
}

fn find_nearest_vmap_vertex(vmap: &SharedVertexMap, p: Point3, tol: f64) -> usize {
    for (idx, &q) in vmap.points.iter().enumerate() {
        if q.distance(p) <= tol {
            return idx;
        }
    }
    0
}

#[derive(Clone)]
struct CFragEdge {
    v0: usize,
    v1: usize,
    curve: WCurve,
    t0: f64,
    t1: f64,
    pcurve: ParameterCurve,
    forward: bool,
    degenerate_pole: bool,
}

#[derive(Clone)]
struct CFrag {
    face_idx: usize,
    outer: Vec<CFragEdge>,
    holes: Vec<Vec<CFragEdge>>,
    outer_uv: Vec<Point2>,
    holes_uv: Vec<Vec<Point2>>,
}

struct UvEdgeItem {
    v0: usize,
    v1: usize,
    curve: WCurve,
    t0: f64,
    t1: f64,
    pcurve: ParameterCurve,
    degenerate_pole: bool,
}

fn split_curved_solid_faces(
    solid: &CSolid,
    imprints: &[Vec<CImprint>],
    vmap: &mut SharedVertexMap,
    tol: f64,
) -> Result<Vec<CFrag>, BooleanError> {
    let mut out = Vec::new();
    for (face_idx, face) in solid.faces.iter().enumerate() {
        let simple = imprints[face_idx].is_empty()
            && !face.loops.is_empty()
            && face.loops.iter().flatten().all(|edge_use| {
                !edge_use.degenerate_pole
                    && solid.edges[edge_use.edge_idx].sub_edges.len() <= 1
            });
        if simple {
            let mut frag_loops: Vec<Vec<CFragEdge>> = Vec::with_capacity(face.loops.len());
            let mut valid = true;
            for lp in &face.loops {
                let mut edges = Vec::with_capacity(lp.len());
                for edge_use in lp {
                    let e = &solid.edges[edge_use.edge_idx];
                    let (v0, v1, t0, t1, pcurve) = if edge_use.forward {
                        (e.v0, e.v1, e.t0, e.t1, edge_use.pcurve.clone())
                    } else {
                        (
                            e.v1,
                            e.v0,
                            e.t1,
                            e.t0,
                            reverse_param_curve(&edge_use.pcurve),
                        )
                    };
                    edges.push(CFragEdge {
                        v0,
                        v1,
                        curve: e.curve.clone(),
                        t0,
                        t1,
                        pcurve,
                        forward: true,
                        degenerate_pole: false,
                    });
                }
                if edges.is_empty() {
                    valid = false;
                    break;
                }
                frag_loops.push(edges);
            }
            if valid && !frag_loops.is_empty() {
                let outer = frag_loops.remove(0);
                out.push(CFrag {
                    face_idx,
                    outer,
                    holes: frag_loops,
                    outer_uv: face.outer_uv.clone(),
                    holes_uv: face.holes_uv.clone(),
                });
                continue;
            }
        }
        let mut items: Vec<UvEdgeItem> = Vec::new();

        for lp in &face.loops {
            for edge_use in lp {
                let e = &solid.edges[edge_use.edge_idx];
                if edge_use.degenerate_pole {
                    items.push(UvEdgeItem {
                        v0: e.v0,
                        v1: e.v1,
                        curve: e.curve.clone(),
                        t0: e.t0,
                        t1: e.t1,
                        pcurve: edge_use.pcurve.clone(),
                        degenerate_pole: true,
                    });
                    continue;
                }
                let span = e.t1 - e.t0;
                if e.sub_edges.len() <= 1 {
                    let (v0, v1, st0, st1, pc) = if edge_use.forward {
                        (e.v0, e.v1, e.t0, e.t1, edge_use.pcurve.clone())
                    } else {
                        (e.v1, e.v0, e.t1, e.t0, reverse_param_curve(&edge_use.pcurve))
                    };
                    items.push(UvEdgeItem {
                        v0,
                        v1,
                        curve: e.curve.clone(),
                        t0: st0,
                        t1: st1,
                        pcurve: pc,
                        degenerate_pole: false,
                    });
                } else {
                    let sub_iter: Vec<_> = if edge_use.forward {
                        e.sub_edges.iter().copied().collect()
                    } else {
                        e.sub_edges.iter().rev().copied().collect()
                    };
                    for (sv0, sv1, st0, st1) in sub_iter {
                        let s0 = if span.abs() > f64::EPSILON {
                            (st0 - e.t0) / span
                        } else {
                            0.0
                        };
                        let s1 = if span.abs() > f64::EPSILON {
                            (st1 - e.t0) / span
                        } else {
                            1.0
                        };
                        let sub_pc_fwd = sub_param_curve(&edge_use.pcurve, &face.surf, &e.curve, st0, st1, s0, s1);
                        let (v0, v1, t0, t1, pc) = if edge_use.forward {
                            (sv0, sv1, st0, st1, sub_pc_fwd)
                        } else {
                            (sv1, sv0, st1, st0, reverse_param_curve(&sub_pc_fwd))
                        };
                        items.push(UvEdgeItem {
                            v0,
                            v1,
                            curve: e.curve.clone(),
                            t0,
                            t1,
                            pcurve: pc,
                            degenerate_pole: false,
                        });
                    }
                }
            }
        }

        let center = face.center_uv();
        for imp in &imprints[face_idx] {
            let Some(mut pc) = fit_pcurve(&face.surf, &imp.curve, imp.t0, imp.t1, Some(center))
            else {
                continue;
            };
            // Ensure midpoint of pcurve lands in face's periodic sheet if possible.
            let mid_uv = pc.eval_normalized(0.5);
            if !point_in_face_uv_strict(face, mid_uv) {
                if let Some(shifted) = shift_pcurve_into_face(face, &pc) {
                    pc = shifted;
                }
            }
            // Skip imprints that coincide with an existing boundary edge.
            let p_mid = imp.curve.eval(0.5 * (imp.t0 + imp.t1));
            let dup = items.iter().any(|it| {
                !it.degenerate_pole
                    && ((it.v0 == imp.v0 && it.v1 == imp.v1)
                        || (it.v0 == imp.v1 && it.v1 == imp.v0))
                    && it.curve.eval(0.5 * (it.t0 + it.t1)).distance(p_mid) <= tol * 4.0
            });
            if dup || imprint_runs_along_items(imp, &items, tol) {
                continue;
            }
            items.push(UvEdgeItem {
                v0: imp.v0,
                v1: imp.v1,
                curve: imp.curve.clone(),
                t0: imp.t0,
                t1: imp.t1,
                pcurve: pc,
                degenerate_pole: false,
            });
        }

        let frags = split_curved_face_arrangement(face_idx, face, items, vmap, tol)?;
        out.extend(frags);
    }
    Ok(out)
}

/// True when every interior sample of `imp` lies on one of `items` (the
/// face's boundary sub-edges and imprints already accepted). Catches an
/// imprint that retraces an existing edge whose subdivision differs from the
/// imprint's own endpoints, e.g. a contact circle that coincides with a
/// cylinder rim already split at the seam and at edge-face roots. Adding such
/// an imprint would duplicate boundary geometry and leave a zero-area region.
fn imprint_runs_along_items(imp: &CImprint, items: &[UvEdgeItem], tol: f64) -> bool {
    const SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
    SAMPLES.iter().all(|&s| {
        let p = imp.curve.eval(imp.t0 + s * (imp.t1 - imp.t0));
        items.iter().any(|it| {
            !it.degenerate_pole
                && !it.curve.hull_clear_of(p, tol * 8.0)
                && it.curve.closest_param(p, it.t0, it.t1).1 <= tol * 4.0
        })
    })
}

/// [`point_in_face_uv_strict`], but on a planar face a point within the
/// chord sagitta of a curved trim is judged against the trim curves
/// themselves: a sliver between an arc and a chord across it lies wholly in
/// that band, and the chords alone would cut it off the face.
fn point_in_face_uv_trimmed(face: &CFace, uv: Point2, tol: f64) -> bool {
    if face.surf.is_plane() {
        let sagitta = face.trim_sagitta();
        if sagitta > tol && face.near_curved_trim(uv, 2.0 * sagitta + tol) {
            return face.contains_uv_on_trim_curves(uv, tol);
        }
    }
    point_in_face_uv_strict(face, uv)
}

fn point_in_face_uv_strict(face: &CFace, uv: Point2) -> bool {
    point_in_polygon(&face.outer_uv, uv) != PointLocation::Outside
        && !face
            .holes_uv
            .iter()
            .any(|h| point_in_polygon(h, uv) == PointLocation::Inside)
}

fn shift_pcurve_into_face(face: &CFace, pc: &ParameterCurve) -> Option<ParameterCurve> {
    let mid = pc.eval_normalized(0.5);
    let u_shifts: [f64; 3] = match face.surf.period_u() {
        Some(p) => [-p, 0.0, p],
        None => [0.0, 0.0, 0.0],
    };
    let v_shifts: [f64; 3] = match face.surf.period_v() {
        Some(p) => [-p, 0.0, p],
        None => [0.0, 0.0, 0.0],
    };
    let nu = if face.surf.period_u().is_some() { 3 } else { 1 };
    let nv = if face.surf.period_v().is_some() { 3 } else { 1 };
    for &du in &u_shifts[..nu] {
        for &dv in &v_shifts[..nv] {
            let cand = Point2::new(mid.x + du, mid.y + dv);
            if point_in_face_uv_strict(face, cand) {
                return Some(shift_pcurve(pc, Vector2::new(du, dv)));
            }
        }
    }
    None
}

fn sub_param_curve(
    pc: &ParameterCurve,
    surf: &WSurf,
    curve: &WCurve,
    st0: f64,
    st1: f64,
    s0: f64,
    s1: f64,
) -> ParameterCurve {
    match pc {
        ParameterCurve::Line { start, end } => {
            let p0 = Point2::new(
                start.x + (end.x - start.x) * s0,
                start.y + (end.y - start.y) * s0,
            );
            let p1 = Point2::new(
                start.x + (end.x - start.x) * s1,
                start.y + (end.y - start.y) * s1,
            );
            ParameterCurve::line(p0, p1)
        }
        _ => {
            let hint = pc.eval_normalized(s0);
            fit_pcurve(surf, curve, st0, st1, Some(hint))
                .unwrap_or_else(|| ParameterCurve::line(hint, pc.eval_normalized(s1)))
        }
    }
}

fn reverse_param_curve(pc: &ParameterCurve) -> ParameterCurve {
    match pc {
        ParameterCurve::Line { start, end } => ParameterCurve::Line {
            start: *end,
            end: *start,
        },
        ParameterCurve::Bezier { control_points } => ParameterCurve::Bezier {
            control_points: control_points.iter().copied().rev().collect(),
        },
        ParameterCurve::BSpline {
            degree,
            knots,
            control_points,
        } => {
            let k_min = knots.first().copied().unwrap_or(0.0);
            let k_max = knots.last().copied().unwrap_or(1.0);
            ParameterCurve::BSpline {
                degree: *degree,
                knots: knots.iter().rev().map(|&k| k_min + k_max - k).collect(),
                control_points: control_points.iter().copied().rev().collect(),
            }
        }
    }
}

fn split_curved_face_arrangement(
    face_idx: usize,
    face: &CFace,
    mut items: Vec<UvEdgeItem>,
    _vmap: &mut SharedVertexMap,
    tol: f64,
) -> Result<Vec<CFrag>, BooleanError> {
    let utol = arrangement_tolerance(tol);
    // On surfaces with singular parameter lines (e.g. sphere poles v = ±π/2),
    // split degenerate pole edges at every `u` where another edge touches the pole
    // so the UV arrangement graph is fully connected.
    let (sig_lo, sig_hi) = face.surf.singular_v();
    if sig_lo.is_some() || sig_hi.is_some() {
        let mut pole_us_lo = Vec::new();
        let mut pole_us_hi = Vec::new();
        for it in &items {
            if it.degenerate_pole {
                continue;
            }
            for s in [0.0, 1.0] {
                let uv = it.pcurve.eval_normalized(s);
                if let Some(v_lo) = sig_lo {
                    if (uv.y - v_lo).abs() <= utol {
                        pole_us_lo.push(uv.x);
                    }
                }
                if let Some(v_hi) = sig_hi {
                    if (uv.y - v_hi).abs() <= utol {
                        pole_us_hi.push(uv.x);
                    }
                }
            }
        }
        let mut new_items = Vec::with_capacity(items.len());
        for it in items {
            if !it.degenerate_pole {
                new_items.push(it);
                continue;
            }
            let uv0 = it.pcurve.eval_normalized(0.0);
            let uv1 = it.pcurve.eval_normalized(1.0);
            let (u_min, u_max) = (uv0.x.min(uv1.x), uv0.x.max(uv1.x));
            let is_lo = sig_lo.is_some_and(|v| (uv0.y - v).abs() <= utol);
            let extra_us = if is_lo { &pole_us_lo } else { &pole_us_hi };
            let mut us = vec![uv0.x, uv1.x];
            for &u in extra_us {
                if u > u_min + utol && u < u_max - utol {
                    us.push(u);
                }
            }
            if uv0.x <= uv1.x {
                us.sort_by(|a, b| a.total_cmp(b));
            } else {
                us.sort_by(|a, b| b.total_cmp(a));
            }
            us.dedup_by(|a, b| (*a - *b).abs() <= utol);
            if us.len() < 2 {
                new_items.push(it);
                continue;
            }
            for w in us.windows(2) {
                new_items.push(UvEdgeItem {
                    v0: it.v0,
                    v1: it.v1,
                    curve: it.curve.clone(),
                    t0: it.t0,
                    t1: it.t1,
                    pcurve: ParameterCurve::line(Point2::new(w[0], uv0.y), Point2::new(w[1], uv0.y)),
                    degenerate_pole: true,
                });
            }
        }
        items = new_items;
    }

    let mut nodes: Vec<(Point2, usize)> = Vec::new();
    // Ends already merged into one shared vertex (within `tol` in 3D) are one
    // node even when their uv positions differ by more than `utol`, as they
    // can at the coarse tolerance; the bound keeps seam copies of a vertex
    // (a whole period apart) distinct.
    let same_vertex_tol = utol.max(2.0 * tol);
    let insert_node = |nodes: &mut Vec<(Point2, usize)>, uv: Point2, v_idx: usize| -> usize {
        for (idx, (p, v)) in nodes.iter().enumerate() {
            let d = p.distance(uv);
            if d <= utol || (*v == v_idx && d <= same_vertex_tol) {
                return idx;
            }
        }
        let idx = nodes.len();
        nodes.push((uv, v_idx));
        idx
    };

    struct HalfEdge {
        origin: usize,
        dest: usize,
        twin: usize,
        dep_angle: f64,
        uv_pts: Vec<Point2>,
        edge: CFragEdge,
        next: Option<usize>,
        visited: bool,
    }

    let sample_count = 64usize;
    let mut placed: Vec<(UvEdgeItem, usize, usize, Vec<Point2>)> = Vec::with_capacity(items.len());
    for item in items {
        let uv0 = item.pcurve.eval_normalized(0.0);
        let uv1 = item.pcurve.eval_normalized(1.0);
        let n0 = insert_node(&mut nodes, uv0, item.v0);
        let n1 = insert_node(&mut nodes, uv1, item.v1);
        if n0 == n1 && item.degenerate_pole {
            continue;
        }
        let mut pts_fwd = Vec::with_capacity(sample_count);
        for i in 0..sample_count {
            pts_fwd.push(item.pcurve.eval_normalized(i as f64 / (sample_count - 1) as f64));
        }
        // Preserve the local tangent ordering where a shallow cut leaves
        // a short arc next to an almost parallel straight edge, or a straight
        // edge leaves a long arc at a grazing angle: the departure angle is
        // taken from the first sample, which must lie close to the vertex.
        if !matches!(item.curve.geom, CurveGeom::Segment { .. } | CurveGeom::Line(_)) {
            let step = 1.0 / ((sample_count - 1) * 32) as f64;
            pts_fwd.insert(1, item.pcurve.eval_normalized(step));
            pts_fwd.insert(sample_count, item.pcurve.eval_normalized(1.0 - step));
        }
        // Near-duplicate split parameters on a curved edge can collapse to a
        // zero-extent UV segment after node merging. Keep true closed loops
        // (whose samples spread away from the start), but drop collapsed
        // slivers so they cannot corrupt the face cycle walk.
        if n0 == n1
            && pts_fwd
                .iter()
                .all(|p| p.distance(uv0) <= utol)
        {
            continue;
        }
        placed.push((item, n0, n1, pts_fwd));
    }
    // An imprint chain that ends inside the face (a tangential contact that
    // leaves the face again at a single point) separates nothing. Walking it
    // would leave a slit in the face loop, so prune dead ends repeatedly.
    // Closed boundary loops never have a dead end and are unaffected.
    loop {
        let mut degree = vec![0usize; nodes.len()];
        for (_, n0, n1, _) in &placed {
            degree[*n0] += 1;
            degree[*n1] += 1;
        }
        let before = placed.len();
        placed.retain(|(item, n0, n1, _)| {
            item.degenerate_pole || n0 == n1 || (degree[*n0] > 1 && degree[*n1] > 1)
        });
        if placed.len() == before {
            break;
        }
    }

    let mut hes: Vec<HalfEdge> = Vec::with_capacity(placed.len() * 2);
    for (item, n0, n1, pts_fwd) in placed {
        let pts_rev: Vec<Point2> = pts_fwd.iter().copied().rev().collect();
        let dep_fwd = departure_angle_from(nodes[n0].0, &pts_fwd);
        let dep_rev = departure_angle_from(nodes[n1].0, &pts_rev);

        let idx_fwd = hes.len();
        let idx_rev = idx_fwd + 1;
        hes.push(HalfEdge {
            origin: n0,
            dest: n1,
            twin: idx_rev,
            dep_angle: dep_fwd,
            uv_pts: pts_fwd,
            edge: CFragEdge {
                v0: item.v0,
                v1: item.v1,
                curve: item.curve.clone(),
                t0: item.t0,
                t1: item.t1,
                pcurve: item.pcurve.clone(),
                forward: true,
                degenerate_pole: item.degenerate_pole,
            },
            next: None,
            visited: false,
        });
        hes.push(HalfEdge {
            origin: n1,
            dest: n0,
            twin: idx_fwd,
            dep_angle: dep_rev,
            uv_pts: pts_rev,
            edge: CFragEdge {
                v0: item.v0,
                v1: item.v1,
                curve: item.curve,
                t0: item.t0,
                t1: item.t1,
                pcurve: item.pcurve,
                forward: false,
                degenerate_pole: item.degenerate_pole,
            },
            next: None,
            visited: false,
        });
    }

    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (idx, he) in hes.iter().enumerate() {
        outgoing[he.origin].push(idx);
    }
    for list in &mut outgoing {
        list.sort_by(|&a, &b| hes[a].dep_angle.total_cmp(&hes[b].dep_angle));
    }
    for i in 0..hes.len() {
        let v = hes[i].dest;
        let twin = hes[i].twin;
        let out_list = &outgoing[v];
        if out_list.is_empty() {
            continue;
        }
        if let Some(pos) = out_list.iter().position(|&x| x == twin) {
            let next_pos = if pos == 0 { out_list.len() - 1 } else { pos - 1 };
            hes[i].next = Some(out_list[next_pos]);
        }
    }

    let mut pos_cycles: Vec<(Vec<CFragEdge>, Vec<Point2>, f64)> = Vec::new();
    let mut neg_cycles: Vec<(Vec<CFragEdge>, Vec<Point2>, f64)> = Vec::new();

    for start in 0..hes.len() {
        if hes[start].visited {
            continue;
        }
        let mut cycle_edges = Vec::new();
        let mut cycle_uv = Vec::new();
        let mut cur = start;
        let mut ok = true;
        for _ in 0..=hes.len() {
            if hes[cur].visited {
                ok = cur == start && !cycle_edges.is_empty();
                break;
            }
            hes[cur].visited = true;
            cycle_edges.push(hes[cur].edge.clone());
            for &uv in &hes[cur].uv_pts[..hes[cur].uv_pts.len() - 1] {
                if cycle_uv.last().is_none_or(|p: &Point2| p.distance(uv) > utol) {
                    cycle_uv.push(uv);
                }
            }
            match hes[cur].next {
                Some(nxt) => cur = nxt,
                None => {
                    ok = false;
                    break;
                }
            }
            if cur == start {
                break;
            }
        }
        if !ok || cycle_uv.len() < 3 {
            continue;
        }
        let area = polygon_signed_area_2d(&cycle_uv);
        if area.abs() <= utol * utol {
            continue;
        }
        if area > 0.0 {
            pos_cycles.push((cycle_edges, cycle_uv, area));
        } else {
            neg_cycles.push((cycle_edges, cycle_uv, area));
        }
    }

    let mut frags: Vec<CFrag> = pos_cycles
        .into_iter()
        .map(|(outer, outer_uv, _)| CFrag {
            face_idx,
            outer,
            holes: Vec::new(),
            outer_uv,
            holes_uv: Vec::new(),
        })
        .collect();

    // Assign interior CW hole cycles to their smallest strictly enclosing CCW
    // fragment. The twin CCW cycle of the hole itself has equal area and must
    // not swallow its own hole boundary.
    for (hole_edges, hole_uv, _) in neg_cycles {
        let Some(test_pt) = interior_samples_2d(&hole_uv, &[], utol)
            .first()
            .copied()
        else {
            continue;
        };
        let hole_area = polygon_signed_area_2d(&hole_uv).abs();
        let mut best: Option<(usize, f64)> = None;
        for (idx, frag) in frags.iter().enumerate() {
            let area = polygon_signed_area_2d(&frag.outer_uv);
            if area <= hole_area + utol {
                continue;
            }
            if point_in_polygon(&frag.outer_uv, test_pt) == PointLocation::Inside
                && best.is_none_or(|(_, best_a)| area < best_a)
            {
                best = Some((idx, area));
            }
        }
        if let Some((idx, _)) = best {
            frags[idx].holes.push(hole_edges);
            frags[idx].holes_uv.push(hole_uv);
        }
    }

    // The arrangement also yields the positive cycles that bound the original
    // face's inner loops (the hole disks). Those regions are outside the face
    // domain and must not become independent fragments.
    let mut kept = Vec::with_capacity(frags.len());
    for frag in frags {
        let samples = curved_samples(face, &frag, utol);
        if let Some(sample) = samples.first()
            && point_in_face_uv_trimmed(face, *sample, utol)
        {
            kept.push(frag);
        }
    }

    Ok(kept)
}

fn arrangement_tolerance(tol: f64) -> f64 {
    if tol <= CONFUSION_TOLERANCE_MM { tol } else { uv_tol() }
}

fn curved_samples(face: &CFace, frag: &CFrag, tol: f64) -> Vec<Point2> {
    let samples = scanline_samples(&frag.outer_uv, &frag.holes_uv, tol, true);
    if samples
        .first()
        .is_some_and(|p| point_in_face_uv_strict(face, *p))
    {
        return samples;
    }
    let _ = face;
    samples
}

fn departure_angle_from(p0: Point2, pts: &[Point2]) -> f64 {
    for &p in &pts[1..] {
        let dx = p.x - p0.x;
        let dy = p.y - p0.y;
        if dx * dx + dy * dy > uv_tol() * uv_tol() {
            return dy.atan2(dx);
        }
    }
    let last = *pts.last().unwrap_or(&p0);
    (last.y - p0.y).atan2(last.x - p0.x)
}

fn ray_surface_roots(
    origin: Point3,
    dir: Direction3,
    tol: f64,
    max_t: f64,
    surf: &WSurf,
) -> Vec<f64> {
    use crate::intersection::CurveSurfaceIntersection;
    let line = Line::new(origin, dir);
    let mut ts = Vec::new();
    let collect = |res: CurveSurfaceIntersection, ts: &mut Vec<f64>| {
        if let CurveSurfaceIntersection::Points(hits) = res {
            for hit in hits {
                if hit.curve_param > tol && hit.curve_param <= max_t {
                    ts.push(hit.curve_param);
                }
            }
        }
    };
    match &surf.geom {
        SurfaceGeom::Plane(p) => collect(crate::intersection::intersect_line_plane(&line, p), &mut ts),
        SurfaceGeom::Cylinder(c) => {
            collect(crate::intersection::intersect_line_cylinder(&line, c), &mut ts)
        }
        SurfaceGeom::Sphere(s) => collect(crate::intersection::intersect_line_sphere(&line, s), &mut ts),
        _ => {
            let ray = WCurve::new(CurveGeom::Line(line));
            for t in curve_surface_roots(&ray, tol, max_t, surf) {
                if t > tol && t <= max_t {
                    ts.push(t);
                }
            }
        }
    }
    ts
}

// An outward radial ray holds the axial coordinate and angle fixed.
// Every turn therefore reduces to a straight segment in the profile plane.
fn radial_hits(
    s: &crate::surfaces::HelicalSurface,
    point: Point3,
    dir: Direction3,
    tol: f64,
) -> Option<Vec<f64>> {
    let axis = s.axis.direction.as_vector();
    let delta = point - s.axis.origin;
    let z = delta.dot(axis);
    let radial = delta - axis * z;
    let rho = radial.length();
    if rho <= tol
        || (radial.normalize()?.as_vector() - dir.as_vector()).length() > ANGULAR_TOLERANCE_RAD
    {
        return None;
    }
    let angle = radial
        .dot(s.axis.direction.cross(s.x_axis))
        .atan2(radial.dot(s.x_axis.as_vector()));
    let base = s.handedness * angle * s.lead / std::f64::consts::TAU;
    let [[r0, z0], [r1, z1]] = s.profile;
    let lo = (z - z0.max(z1)).max(0.0) - tol;
    let hi = (z - z0.min(z1)).min(s.height) + tol;
    if (hi - lo) / s.lead > 1024.0 {
        return None;
    }
    let mut hits = Vec::new();
    let mut u = base + ((lo - base) / s.lead).ceil() * s.lead;
    while u <= hi {
        if (z1 - z0).abs() <= tol {
            return None;
        }
        let v = (z - u - z0) / (z1 - z0);
        let t = s.radius + r0 + (r1 - r0) * v - rho;
        if t > tol {
            if u <= tol
                || u >= s.height - tol
                || (z - u - z0).abs() <= tol
                || (z - u - z1).abs() <= tol
            {
                return None;
            }
            if (0.0..=1.0).contains(&v) {
                hits.push(t);
            }
        }
        if u + s.lead <= u {
            return None;
        }
        u += s.lead;
    }
    Some(hits)
}

fn ray_intersects_aabb(
    origin: Point3,
    direction: Direction3,
    aabb: Aabb3,
    min_t: f64,
    max_t: f64,
) -> bool {
    let dir = direction.as_vector();
    let mut t_min = min_t;
    let mut t_max = max_t;
    for (origin_component, dir_component, low, high) in [
        (origin.x, dir.x, aabb.min.x, aabb.max.x),
        (origin.y, dir.y, aabb.min.y, aabb.max.y),
        (origin.z, dir.z, aabb.min.z, aabb.max.z),
    ] {
        if dir_component.abs() <= f64::EPSILON {
            if origin_component < low || origin_component > high {
                return false;
            }
            continue;
        }
        let t0 = (low - origin_component) / dir_component;
        let t1 = (high - origin_component) / dir_component;
        let (near, far) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        t_min = t_min.max(near);
        t_max = t_max.min(far);
        if t_min > t_max {
            return false;
        }
    }
    true
}

fn classify_point_in_curved_solid(
    solid: &CSolid,
    point: Point3,
    tol: f64,
) -> Result<PointClass, BooleanError> {
    if solid.faces.is_empty() {
        return Ok(PointClass::Outside);
    }
    let overall = solid.aabb;
    let expanded = expand_aabb(overall, tol * 4.0);
    if !expanded.contains_point(point) {
        return Ok(PointClass::Outside);
    }
    for face_idx in solid.faces_near_point(point, tol * 8.0) {
        let face = &solid.faces[face_idx];
        if let Some((center, radius)) = face.disk
            && face.surf.signed_distance(point).abs() <= tol
            && point.distance(center) <= radius + tol
        {
            return Ok(PointClass::Boundary);
        }
        if expand_aabb(face.aabb, tol * 8.0).contains_point(point)
            // The broad contact band used for imprinting can cover a whole
            // sliver between two nearly coincident planes on a precise retry.
            && (tol > CONFUSION_TOLERANCE_MM
                || !matches!(face.surf.geom, SurfaceGeom::Plane(_))
                || face.surf.signed_distance(point).abs() <= tol)
            && face.contains_point_3d(point, tol)
        {
            return Ok(PointClass::Boundary);
        }
    }
    let diag = overall.min.distance(overall.max).max(1.0);
    let max_t = point.distance(overall.center().unwrap_or(point)) + diag * 2.0 + 10.0;
    let raw_dirs = [
        Vector3::new(1.0, 0.37, 0.23),
        Vector3::new(0.29, 1.0, 0.41),
        Vector3::new(0.19, 0.31, 1.0),
        Vector3::new(0.73, -0.41, 0.54),
        Vector3::new(-0.51, 0.67, -0.53),
        Vector3::new(-0.83, -0.29, 0.47),
        Vector3::new(0.43, -0.87, -0.23),
        Vector3::new(-0.17, 0.41, -0.89),
        Vector3::new(0.61, 0.71, -0.35),
        Vector3::new(-0.67, -0.63, -0.39),
        Vector3::new(0.11, 0.93, 0.35),
        Vector3::new(0.91, -0.13, -0.39),
    ];
    let radial = solid.radial_axis().map(|(origin, axis)| {
        let d = point - origin;
        d - axis * d.dot(axis)
    });
    let candidates = radial
        .into_iter()
        .map(|r| (true, r))
        .chain(raw_dirs.into_iter().map(|r| (false, r)));
    let mut inside_votes = 0usize;
    let mut outside_votes = 0usize;
    for (special, raw) in candidates {
        let Some(dir) = raw.normalize() else {
            continue;
        };
        let ray = WCurve::new(CurveGeom::Line(Line::new(point, dir)));
        let mut hits: Vec<f64> = Vec::new();
        let mut ambiguous = false;
        'faces: for face_idx in solid.faces_along_ray(point, dir, tol * 8.0, max_t) {
            let face = &solid.faces[face_idx];
            let roots = match &face.surf.geom {
                SurfaceGeom::Plane(plane)
                    if special && face.surf.signed_distance(point).abs() <= tol =>
                {
                    let in_plane_ray = plane
                        .normal
                        .as_vector()
                        .dot(dir.as_vector())
                        .abs()
                        <= ANGULAR_TOLERANCE_RAD;
                    if in_plane_ray
                        && ray_intersects_aabb(
                            point,
                            dir,
                            expand_aabb(face.aabb, tol),
                            tol,
                            max_t,
                        )
                    {
                        ambiguous = true;
                        break 'faces;
                    }
                    Vec::new()
                }
                SurfaceGeom::Helical(h) if special => {
                    let Some(ts) = radial_hits(h, point, dir, tol) else {
                        ambiguous = true;
                        break 'faces;
                    };
                    ts
                }
                _ => ray_surface_roots(point, dir, tol, max_t, &face.surf),
            };
            for t in roots {
                if t <= tol {
                    continue;
                }
                let p_hit = ray.eval(t);
                if !face.contains_point_3d(p_hit, tol) {
                    continue;
                }
                if let Some(uv) = face.surf.inverse(p_hit) {
                    if let Some(n) = face.surf.normal(uv) {
                        if let Some(un) = n.normalize() {
                            if un.as_vector().dot(dir.as_vector()).abs()
                                < RAY_GRAZING_COSINE_TOLERANCE
                            {
                                ambiguous = true;
                                break 'faces;
                            }
                        }
                    }
                }
                if hits.iter().any(|&prev| (prev - t).abs() <= tol * 20.0) {
                    ambiguous = true;
                    break 'faces;
                }
                hits.push(t);
            }
        }
        if std::env::var_os("CADPAD_DEBUG_CLASS").is_some()
            && point.distance(Point3::new(-17.75, -3.1832, 49.0)) < 0.1
        {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::debug_log("cadpad_amb.log")) {
                use std::io::Write;
                let _ = writeln!(f, " CLASS special={special} ambiguous={ambiguous} hits={} dir=({:.3},{:.3},{:.3})", hits.len(), raw.x, raw.y, raw.z);
            }
        }
        if ambiguous {
            continue;
        }
        let inside = hits.len() % 2 == 1;
        if special {
            return Ok(if inside {
                PointClass::Inside
            } else {
                PointClass::Outside
            });
        }
        if inside {
            inside_votes += 1;
        } else {
            outside_votes += 1;
        }
    }
    if inside_votes > outside_votes && inside_votes >= 2 {
        return Ok(PointClass::Inside);
    }
    if outside_votes > inside_votes && outside_votes >= 2 {
        return Ok(PointClass::Outside);
    }
    Err(BooleanError::AmbiguousClassification {
        detail: "curved solid ray classification remained ambiguous".to_string(),
    })
}

fn fragment_kept(cls: FragClass, op: BooleanOp, from_b: bool) -> bool {
    if from_b {
        match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out),
            BooleanOp::Cut => matches!(cls, FragClass::In),
            BooleanOp::Common => matches!(cls, FragClass::In),
        }
    } else {
        match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        }
    }
}

/// Gaps in `u` and `v` from `target` to the bounding box of a parameter
/// curve's control points, lower bounds of those to the curve itself (convex
/// hull property).
fn control_box_gap(curve: &ParameterCurve, target: Point2) -> (f64, f64) {
    let points = match curve {
        ParameterCurve::Line { start, end } => &[*start, *end][..],
        ParameterCurve::Bezier { control_points }
        | ParameterCurve::BSpline { control_points, .. } => control_points,
    };
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for point in points {
        min = [min[0].min(point.x), min[1].min(point.y)];
        max = [max[0].max(point.x), max[1].max(point.y)];
    }
    (
        (min[0] - target.x).max(target.x - max[0]).max(0.0),
        (min[1] - target.y).max(target.y - max[1]).max(0.0),
    )
}

fn classify_curved_fragments(
    frags: &[CFrag],
    own_solid: &CSolid,
    partner_solid: &CSolid,
    op: BooleanOp,
    from_b: bool,
    tol: f64,
) -> Result<Vec<FragClass>, BooleanError> {
    let mut out = Vec::with_capacity(frags.len());
    for frag in frags {
        let face = &own_solid.faces[frag.face_idx];
        let samples = curved_samples(face, frag, arrangement_tolerance(tol));
        if samples.is_empty() {
            return Err(BooleanError::AmbiguousClassification {
                detail: "no interior sample for curved face fragment".to_string(),
            });
        }
        let mut interior: Option<(FragClass, bool)> = None;
        let mut boundary: Option<(FragClass, bool)> = None;
        for &uv in &samples {
            let p3 = face.surf.eval(uv);
            let c = classify_point_in_curved_solid(partner_solid, p3, tol)?;
            if std::env::var_os("CADPAD_DEBUG_SAMPLES").is_some()
                && frag.face_idx == 0
                && matches!(face.surf.geom, SurfaceGeom::Cylinder(_))
            {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::debug_log("cadpad_amb.log")) {
                    use std::io::Write;
                    let _ = writeln!(f, " SAMPLE from_b={from_b} face0 outer={} p=({:.4},{:.4},{:.4}) uv=({:.4},{:.4}) class={c:?}", frag.outer.len(), p3.x,p3.y,p3.z, uv.x,uv.y);
                }
            }
            let fc = match c {
                PointClass::Inside => FragClass::In,
                PointClass::Outside => FragClass::Out,
                PointClass::Boundary => {
                    let mut n_own = face.surf.normal(uv).unwrap_or(Vector3::Z);
                    if face.reversed {
                        n_own = -n_own;
                    }
                    let mut matched = FragClass::OnSame;
                    for pface_idx in partner_solid.faces_near_point(p3, tol * 16.0) {
                        let pface = &partner_solid.faces[pface_idx];
                        if pface.contains_point_3d(p3, tol) {
                            if let Some(puv) = pface.surf.inverse(p3) {
                                let mut n_p = pface.surf.normal(puv).unwrap_or(Vector3::Z);
                                if pface.reversed {
                                    n_p = -n_p;
                                }
                                matched = if n_own.dot(n_p) >= 0.0 {
                                    FragClass::OnSame
                                } else {
                                    FragClass::OnOpposite
                                };
                                break;
                            }
                        }
                    }
                    matched
                }
            };
            let keep = fragment_kept(fc, op, from_b);
            let slot = match fc {
                FragClass::In | FragClass::Out => &mut interior,
                FragClass::OnSame | FragClass::OnOpposite => &mut boundary,
            };
            match slot {
                Some((_, first_keep)) if *first_keep != keep => {
                    return Err(BooleanError::AmbiguousClassification {
                        detail: "curved fragment interior samples disagreed".to_string(),
                    });
                }
                Some(_) => {}
                None => *slot = Some((fc, keep)),
            }
        }
        if let Some((cls, _)) = interior.or(boundary) {
            out.push(cls);
        } else {
            return Err(BooleanError::AmbiguousClassification {
                detail: "no interior sample for curved face fragment".to_string(),
            });
        }
    }
    Ok(out)
}

fn build_curved_face_fragment(
    frag: &CFrag,
    face: &CFace,
    _reverse: bool,
    vmap: &SharedVertexMap,
    tol: f64,
) -> FaceFragment {
    let mut edges = Vec::new();
    for e in frag.outer.iter().chain(frag.holes.iter().flatten()) {
        if e.degenerate_pole {
            continue;
        }
        let p0 = e.curve.eval(e.t0);
        let p1 = e.curve.eval(e.t1);
        let mid = e.curve.eval(0.5 * (e.t0 + e.t1));
        if p0.distance(p1) <= tol && mid.distance(p0) <= tol {
            continue;
        }
        let (lo, hi, pc_fwd) = if e.t0 <= e.t1 {
            (e.t0, e.t1, e.pcurve.clone())
        } else {
            (e.t1, e.t0, reverse_param_curve(&e.pcurve))
        };
        let handle = curve_handle(e.curve.geom.clone());
        let mut fragment = EdgeFragment::with_range(handle, (lo, hi)).with_pcurve(pc_fwd);
        // On the coarse rung, end the fragment at its shared vertices: a
        // curve accepted there earlier, or an intersection snapped onto a
        // nearby vertex, can stop short of its vertex by more than the
        // rung's tolerance, and the stitcher would split the vertex in two.
        // The stitcher snaps the curve onto these ends. Finer rungs keep
        // the curve ends, so they never mix such snaps with geometry
        // resolved finer than the snap.
        let (v_lo, v_hi) = if e.t0 <= e.t1 { (e.v0, e.v1) } else { (e.v1, e.v0) };
        let (vertex_lo, vertex_hi) = (vmap.point(v_lo), vmap.point(v_hi));
        let snap_limit = 8.0 * tol;
        if tol >= COARSE_BOOLEAN_TOLERANCE_MM
            && vertex_lo.distance(fragment.start) <= snap_limit
            && vertex_hi.distance(fragment.end) <= snap_limit
        {
            fragment.start = vertex_lo;
            fragment.end = vertex_hi;
        }
        // On a plane, tell the stitcher which way the loop runs (from `t0`
        // to `t1` on a forward use), so a hole touching the outer boundary
        // at one vertex is not joined to it running the wrong way. Periodic
        // faces keep the stitcher's own continuation by UV: their loops can
        // wrap the seam, where the fragment direction does not pick the
        // outer loop reliably; there the direction only breaks ties.
        let direction = if e.forward == (e.t0 <= e.t1) {
            Orientation::Forward
        } else {
            Orientation::Reversed
        };
        fragment = if face.surf.is_plane() {
            fragment.with_traversal(direction)
        } else {
            fragment.with_continuation(direction)
        };
        edges.push(fragment);
    }
    FaceFragment::new(Arc::clone(&face.handle), edges)
}

#[cfg(test)]
mod scanline_sample_tests {
    use super::*;

    #[test]
    fn a_sliver_far_from_the_origin_is_sampled_at_its_centroid() {
        // Offsets in millionths of a millimetre, as left where a corner almost
        // touches a circle.
        for (x, y) in [(16.0, 22.0), (-12.9443, -9.4046), (512.3, -871.9)] {
            let corners = [(0.0, 0.0), (70.0, 0.0), (0.0, 44.0)];
            let outer: Vec<_> = corners
                .iter()
                .map(|(dx, dy)| Point2::new(x + dx * 1e-6, y + dy * 1e-6))
                .collect();
            let samples = scanline_samples(&outer, &[], CONFUSION_TOLERANCE_MM, true);
            let expected = Point2::new(x + 70e-6 / 3.0, y + 44e-6 / 3.0);
            assert!(samples[0].distance(expected) < 1e-9, "{:?}", samples[0]);
        }
    }
}
