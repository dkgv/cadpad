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

use crate::boolean_geom::{
    BoundedSurf, WCurve, WSurf, curve_curve_points, curve_surface_roots, fit_pcurve,
    refit_intersection_curve, uv_tol,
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
use crate::math::{Aabb3, Direction3, Point2, Point3, Transform3, Vector2, Vector3};
use crate::meshing::{Deflection, mesh_planar_polygon};
use crate::predicates::{PointLocation, point_in_polygon};
use crate::spatial::{Bvh, expand_aabb};
use crate::stitching::{EdgeFragment, FaceFragment, StitchError, Stitcher};
use crate::surfaces::{ParameterCurve, Plane};
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, RAY_GRAZING_COSINE_TOLERANCE};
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
            passthrough_boolean_result(topo, solid_a)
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
    for (frag, &cls) in frags_a.iter().zip(&classes_a) {
        let keep = match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        };
        if keep {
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
            selected.push(build_face_fragment(
                frag,
                &solid_b_data.faces[frag.face_idx],
                reverse,
                &vmap,
            ));
        }
    }

    stitch_and_validate_selected(selected, tol)
}

// ---------------------------------------------------------------------------
// Shared vertex map (M5.3)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SharedVertexMap {
    points: Vec<Point3>,
    tol: f64,
}

impl SharedVertexMap {
    fn new(tol: f64) -> Self {
        Self {
            points: Vec::new(),
            tol,
        }
    }

    fn insert(&mut self, point: Point3) -> usize {
        for (idx, existing) in self.points.iter().enumerate() {
            if existing.distance(point) <= self.tol {
                return idx;
            }
        }
        let idx = self.points.len();
        self.points.push(point);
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
    if !matches!(op, BooleanOp::Cut | BooleanOp::Common) {
        return Ok(None);
    }
    let a_compound = matches!(topo.kind(solid_a.id()), Some(ShapeKind::Compound));
    let b_compound = matches!(topo.kind(solid_b.id()), Some(ShapeKind::Compound));
    if !a_compound && !b_compound {
        return Ok(None);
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
            if denom.abs() <= ANGULAR_TOLERANCE_RAD * (e.length() * d2_len_sq.sqrt()).max(1.0) {
                // Parallel / collinear: project endpoints onto line parameter.
                let dist = (diff.x * d2.y - diff.y * d2.x).abs() / d2_len_sq.sqrt();
                if dist <= tol * 4.0 {
                    ts.push((diff.x * d2.x + diff.y * d2.y) / d2_len_sq);
                    let diff_b = b - o2;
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
        if face.contains_point_2d(mid_uv, tol) {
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
        let sample = samples.first().copied();
        let cycle = Cycle {
            verts,
            pts_2d,
            area,
            sample,
        };
        if area > 0.0 {
            if let Some(pt) = cycle.sample {
                if face.strictly_contains_point_2d(pt, tol) {
                    ccw_cycles.push(cycle);
                }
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

    let mut cand_ys = Vec::new();
    for pair in ys.windows(2) {
        if pair[1] - pair[0] > tol {
            cand_ys.push(0.5 * (pair[0] + pair[1]));
            cand_ys.push(pair[0] + 0.31 * (pair[1] - pair[0]));
            cand_ys.push(pair[0] + 0.69 * (pair[1] - pair[0]));
        }
    }

    let mut samples = Vec::new();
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
                    if samples.len() >= 2 {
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
            // Find the coinciding face on `other_faces` to distinguish ON_SAME vs ON_OPPOSITE.
            for other in other_faces {
                if (point - other.origin).dot(other.normal).abs() <= tol * 4.0 {
                    let uv = other.project(point);
                    if other.contains_point_2d(uv, tol) {
                        let dot = face_normal.dot(other.normal);
                        return if dot >= 0.0 {
                            Ok(FragClass::OnSame)
                        } else {
                            Ok(FragClass::OnOpposite)
                        };
                    }
                }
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

fn stitch_and_validate_selected(
    selected: Vec<FaceFragment>,
    tol: f64,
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

    let stitch_result = Stitcher::new().with_tolerance(tol).stitch_solids(&selected)?;
    let mut out_topo = stitch_result.topology;
    let solids = stitch_result.solids;
    let shells = stitch_result.shells;

    let pcurves = out_topo.validity_pcurves();
    ValidityChecker::with_pcurves(&out_topo, &pcurves)
        .with_tolerance(tol)
        .validate()?;

    let shape = match solids.len() {
        0 => None,
        1 => Some(solids[0]),
        _ => Some(out_topo.add_compound(&solids)?),
    };

    Ok(BooleanResult {
        topology: out_topo,
        shape,
        solids,
        shells,
        // TODO(kernel-wire B): populate from fragment provenance.
        face_origins: Vec::new(),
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
    match intersect_surfaces(
        &AnalyticSurface::Plane(fa.plane),
        &AnalyticSurface::Plane(fb.plane),
    ) {
        SurfaceSurfaceIntersection::Curve(AnalyticCurve::Line(line)) => {
            let iv_a = clip_line_to_face(&line, fa, tol);
            let iv_b = clip_line_to_face(&line, fb, tol);
            let common = intersect_intervals(&iv_a, &iv_b, tol);
            for (t0, t1) in common {
                if t1 - t0 <= tol {
                    continue;
                }
                let v0 = vmap.insert(line.point_at(t0));
                let v1 = vmap.insert(line.point_at(t1));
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
        if cross.length() <= ANGULAR_TOLERANCE_RAD {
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
        return stitch_and_validate_selected(frags, tol);
    }

    if tools.len() == 1 {
        return boolean_solids(topo, target_solid, tools[0], op);
    }

    // Sequential path below crossover threshold (for Cut and Fuse where
    // sequential folding is exact: (A \ T0) \ T1 = A \ (T0 ∪ T1)).
    if tools.len() < policy.crossover_threshold && op != BooleanOp::Common {
        let mut acc = boolean_solids(topo, target_solid, tools[0], op)?;
        for &tool in &tools[1..] {
            let Some(acc_shape) = acc.shape else {
                if op == BooleanOp::Cut {
                    return Ok(acc);
                }
                // Fuse with empty accumulator: copy remaining tools.
                let mut vmap = SharedVertexMap::new(tol);
                let t_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
                let (t_topo, t_shape) = build_world_solid_for_classifier(&t_data, &vmap)?;
                acc = boolean_batch_cut_with_policy(&t_topo, t_shape, &[], op, policy)?;
                continue;
            };
            let mut merged_topo = acc.topology;
            let mut vmap = SharedVertexMap::new(tol);
            let tool_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
            let tool_shape_in_merged = add_solid_data_to_topology(&mut merged_topo, &tool_data, &vmap)?;
            acc = boolean_solids(&merged_topo, acc_shape, tool_shape_in_merged, op)?;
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
    let mut skipped_fuse_frags: Vec<FaceFragment> = Vec::new();

    for &tool in tools {
        let t_data = extract_solid_data(topo, tool, &mut vmap, tol)?;
        let t_aabb = solid_aabb(&t_data);
        if !crate::spatial::aabb_overlap(expand_aabb(target_aabb, tol), expand_aabb(t_aabb, tol)) {
            if op == BooleanOp::Fuse {
                // Disjoint tool in Fuse: may still overlap other tools, so keep in active_tools.
                active_tools.push(t_data);
                active_tool_aabbs.push(t_aabb);
                active_tool_shapes.push(tool);
            }
            // For Cut and Common, a tool disjoint from target cannot affect the result.
            continue;
        }
        active_tools.push(t_data);
        active_tool_aabbs.push(t_aabb);
        active_tool_shapes.push(tool);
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
    selected.append(&mut skipped_fuse_frags);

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

    stitch_and_validate_selected(selected, tol)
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

#[derive(Clone)]
struct CFace {
    surf: WSurf,
    handle: SurfaceHandle,
    reversed: bool,
    aabb: Aabb3,
    uv_bounds: ((f64, f64), (f64, f64)),
    loops: Vec<Vec<CFaceEdgeUse>>,
    outer_uv: Vec<Point2>,
    holes_uv: Vec<Vec<Point2>>,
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
        let Some(uv) = self.surf.inverse(p) else {
            return false;
        };
        if self.surf.eval(uv).distance(p) > tol * 8.0 {
            return false;
        }
        self.contains_uv(uv)
    }

    fn center_uv(&self) -> Point2 {
        let ((u0, u1), (v0, v1)) = self.uv_bounds;
        Point2::new(0.5 * (u0 + u1), 0.5 * (v0 + v1))
    }
}

struct CSolid {
    edges: Vec<CEdge>,
    faces: Vec<CFace>,
}

fn boolean_solids_curved(
    topo: &Topology,
    solid_a: Shape,
    solid_b: Shape,
    op: BooleanOp,
) -> Result<BooleanResult, BooleanError> {
    let tol = CONFUSION_TOLERANCE_MM * BOOLEAN_TOLERANCE_FACTOR;
    let mut vmap = SharedVertexMap::new(tol);

    let mut sa = extract_curved_solid(topo, solid_a, &mut vmap, tol)?;
    let mut sb = extract_curved_solid(topo, solid_b, &mut vmap, tol)?;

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

    // Edge-face roots so vertices/edges piercing or touching a face split cleanly.
    for edge in &mut sa.edges {
        for fb_idx in bvh_b.query_box(expand_aabb(edge.aabb, tol)) {
            let fb = &sb.faces[fb_idx];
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
            for t in curve_surface_roots(&edge.curve, edge.t0, edge.t1, &fa.surf) {
                let p = edge.curve.eval(t);
                if fa.contains_point_3d(p, tol) {
                    vmap.insert(p);
                    edge.split_params.push(t);
                }
            }
        }
    }

    let mut imprints_a: Vec<Vec<CImprint>> = vec![Vec::new(); sa.faces.len()];
    let mut imprints_b: Vec<Vec<CImprint>> = vec![Vec::new(); sb.faces.len()];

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

    split_curved_edges(&mut sa, &vmap, tol);
    split_curved_edges(&mut sb, &vmap, tol);

    let frags_a = split_curved_solid_faces(&sa, &imprints_a, &mut vmap, tol)?;
    let frags_b = split_curved_solid_faces(&sb, &imprints_b, &mut vmap, tol)?;

    let classes_a = classify_curved_fragments(&frags_a, &sa, &sb, solid_b, tol)?;
    let classes_b = classify_curved_fragments(&frags_b, &sb, &sa, solid_a, tol)?;

    let mut selected: Vec<FaceFragment> = Vec::new();
    for (frag, &cls) in frags_a.iter().zip(&classes_a) {
        let keep = match op {
            BooleanOp::Fuse => matches!(cls, FragClass::Out | FragClass::OnSame),
            BooleanOp::Cut => matches!(cls, FragClass::Out | FragClass::OnOpposite),
            BooleanOp::Common => matches!(cls, FragClass::In | FragClass::OnSame),
        };
        if keep {
            selected.push(build_curved_face_fragment(frag, &sa.faces[frag.face_idx], false, tol));
        }
    }
    for (frag, &cls) in frags_b.iter().zip(&classes_b) {
        let (keep, reverse) = match op {
            BooleanOp::Fuse => (matches!(cls, FragClass::Out), false),
            BooleanOp::Cut => (matches!(cls, FragClass::In), true),
            BooleanOp::Common => (matches!(cls, FragClass::In), false),
        };
        if keep {
            selected.push(build_curved_face_fragment(
                frag,
                &sb.faces[frag.face_idx],
                reverse,
                tol,
            ));
        }
    }

    stitch_and_validate_selected(selected, tol)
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
                    let p0 = wcurve.eval(t0);
                    let p1 = wcurve.eval(t1);
                    let v0 = vmap.insert(p0);
                    let v1 = vmap.insert(p1);
                    let mid = wcurve.eval(0.5 * (t0 + t1));
                    let existing = edges.iter().position(|e| {
                        ((e.v0 == v0 && e.v1 == v1) || (e.v0 == v1 && e.v1 == v0))
                            && e.curve.eval(0.5 * (e.t0 + e.t1)).distance(mid) <= tol * 4.0
                    });
                    if let Some(idx) = existing {
                        edge_by_shape.insert(edge.id(), idx);
                        idx
                    } else {
                        let idx = edges.len();
                        let aabb = wcurve.aabb(t0, t1);
                        edges.push(CEdge {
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
                let stored_pc = face_pcurves
                    .iter()
                    .rev()
                    .filter(|b| b.edge == edge.id())
                    .find(|b| b.orientation == Some(effective_orient))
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
                    let pc_fwd = fit_pcurve(&surf, &wcurve, t0, t1, start_hint)
                        .ok_or(BooleanError::UnsupportedSurface(face.id()))?;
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

                for i in 0..16 {
                    let s = i as f64 / 15.0;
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
                    edges.push(CEdge {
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

        let (aabb, uv_bounds) = compute_curved_face_bounds(&surf, &outer_uv, tol);
        faces.push(CFace {
            surf,
            handle,
            reversed,
            aabb,
            uv_bounds,
            loops,
            outer_uv,
            holes_uv,
        });
    }

    Ok(CSolid { edges, faces })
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
    let mut aabb = Aabb3::empty();
    for &uv in outer_uv {
        u_min = u_min.min(uv.x);
        u_max = u_max.max(uv.x);
        v_min = v_min.min(uv.y);
        v_max = v_max.max(uv.y);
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
    (
        expand_aabb(aabb, max_step * 0.5 + tol),
        ((u_min, u_max), (v_min, v_max)),
    )
}

#[allow(clippy::too_many_arguments)]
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
    if use_general {
        let ba = BoundedSurf {
            surf: &fa_surf,
            domain: sa.faces[fa_idx].uv_bounds,
        };
        let bb = BoundedSurf {
            surf: &fb_surf,
            domain: sb.faces[fb_idx].uv_bounds,
        };
        match intersect_general_surfaces(&ba, &bb) {
            GeneralSurfaceIntersection::Empty
            | GeneralSurfaceIntersection::TangentPoint(_) => return,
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
        for &e_idx in &fa_edge_indices {
            let e = &mut sa.edges[e_idx];
            for (ti, te) in curve_curve_points(&ic, t_min, t_max, &e.curve, e.t0, e.t1) {
                vmap.insert(ic.eval(ti));
                params.push(ti);
                e.split_params.push(te);
            }
        }
        for &e_idx in &fb_edge_indices {
            let e = &mut sb.edges[e_idx];
            for (ti, te) in curve_curve_points(&ic, t_min, t_max, &e.curve, e.t0, e.t1) {
                vmap.insert(ic.eval(ti));
                params.push(ti);
                e.split_params.push(te);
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
                dedup.sort_by(|a, b| a.total_cmp(b));
            }
            for i in 0..dedup.len() {
                let ta = dedup[i];
                let tb = if i + 1 < dedup.len() {
                    dedup[i + 1]
                } else {
                    dedup[0] + period
                };
                let tm = 0.5 * (ta + tb);
                let pm = ic.eval(tm);
                if sa.faces[fa_idx].contains_point_3d(pm, tol)
                    && sb.faces[fb_idx].contains_point_3d(pm, tol)
                {
                    let va = vmap.insert(ic.eval(ta));
                    let vb = vmap.insert(ic.eval(tb));
                    let imp = CImprint {
                        curve: ic.clone(),
                        t0: ta,
                        t1: tb,
                        v0: va,
                        v1: vb,
                    };
                    imprints_a.push(imp.clone());
                    imprints_b.push(imp);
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
                    let va = vmap.insert(ic.eval(ta));
                    let vb = vmap.insert(ic.eval(tb));
                    let imp = CImprint {
                        curve: ic.clone(),
                        t0: ta,
                        t1: tb,
                        v0: va,
                        v1: vb,
                    };
                    imprints_a.push(imp.clone());
                    imprints_b.push(imp);
                }
            }
        }
    }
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
            let guess = |s: f64| {
                let y = (2.0 * s - 1.0) * y_max;
                let x = y * y / (4.0 * p.focal_parameter);
                p.vertex + p.axis.as_vector() * x + p.y_axis() * y
            };
            let bsp = refit_intersection_curve(&guess, s1, s2, false)?;
            Some((WCurve::new(CurveGeom::BSpline(bsp)), 0.0, 1.0, false))
        }
        AnalyticCurve::Hyperbola(h) => {
            let diag = box_ab.min.distance(box_ab.max).max(1.0);
            let u_max = ((diag / h.semi_transverse).max(1.0)).acosh().max(1.0);
            let guess = |s: f64| {
                let u = (2.0 * s - 1.0) * u_max;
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
        let (t0, t1) = (sa.edges[ea_idx].t0, sa.edges[ea_idx].t1);
        let mut params = vec![t0, t1];
        for &eb_idx in &fb_edges {
            let eb = &mut sb.edges[eb_idx];
            for (ta, tb) in curve_curve_points(&ea_curve, t0, t1, &eb.curve, eb.t0, eb.t1) {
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
        let (t0, t1) = (sb.edges[eb_idx].t0, sb.edges[eb_idx].t1);
        let mut params = vec![t0, t1];
        for &ea_idx in &fa_edges {
            let ea = &sa.edges[ea_idx];
            for (tb, _ta) in curve_curve_points(&eb_curve, t0, t1, &ea.curve, ea.t0, ea.t1) {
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
        for &t in &edge.split_params {
            if t > lo && t < hi {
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
            if dup {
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
    _tol: f64,
) -> Result<Vec<CFrag>, BooleanError> {
    let utol = uv_tol();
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
    let insert_node = |nodes: &mut Vec<(Point2, usize)>, uv: Point2, v_idx: usize| -> usize {
        for (idx, (p, _)) in nodes.iter().enumerate() {
            if p.distance(uv) <= utol {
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

    let mut hes: Vec<HalfEdge> = Vec::with_capacity(items.len() * 2);
    for item in items {
        let uv0 = item.pcurve.eval_normalized(0.0);
        let uv1 = item.pcurve.eval_normalized(1.0);
        let n0 = insert_node(&mut nodes, uv0, item.v0);
        let n1 = insert_node(&mut nodes, uv1, item.v1);
        if n0 == n1 && item.degenerate_pole {
            continue;
        }
        let mut pts_fwd = Vec::with_capacity(16);
        for i in 0..16 {
            pts_fwd.push(item.pcurve.eval_normalized(i as f64 / 15.0));
        }
        let pts_rev: Vec<Point2> = pts_fwd.iter().copied().rev().collect();
        let dep_fwd = departure_angle(&pts_fwd);
        let dep_rev = departure_angle(&pts_rev);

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
        let samples = interior_samples_2d(&frag.outer_uv, &frag.holes_uv, utol);
        if let Some(sample) = samples.first()
            && point_in_face_uv_strict(face, *sample)
        {
            kept.push(frag);
        }
    }

    Ok(kept)
}

fn departure_angle(pts: &[Point2]) -> f64 {
    let p0 = pts[0];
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

fn classify_point_in_curved_solid(
    solid: &CSolid,
    point: Point3,
    tol: f64,
) -> Result<PointClass, BooleanError> {
    if solid.faces.is_empty() {
        return Ok(PointClass::Outside);
    }
    let mut overall = solid.faces[0].aabb;
    for face in &solid.faces {
        if face.contains_point_3d(point, tol) {
            return Ok(PointClass::Boundary);
        }
        overall = overall.union(face.aabb);
    }
    let expanded = expand_aabb(overall, tol * 4.0);
    if !expanded.contains_point(point) {
        return Ok(PointClass::Outside);
    }
    let diag = overall.min.distance(overall.max).max(1.0);
    let max_t = point.distance(overall.center().unwrap_or(point)) + diag * 2.0 + 10.0;
    let raw_dirs = [
        Vector3::new(1.0, 0.37, 0.23),
        Vector3::new(0.29, 1.0, 0.41),
        Vector3::new(0.19, 0.31, 1.0),
        Vector3::new(0.73, -0.41, 0.54),
        Vector3::new(-0.51, 0.67, -0.53),
    ];
    for raw in raw_dirs {
        let Some(dir) = raw.normalize() else {
            continue;
        };
        let ray = WCurve::new(CurveGeom::Line(Line::new(point, dir)));
        let mut hits: Vec<f64> = Vec::new();
        let mut ambiguous = false;
        'faces: for face in &solid.faces {
            for t in ray_surface_roots(point, dir, tol, max_t, &face.surf) {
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
                            if un.as_vector().dot(dir.as_vector()).abs() < RAY_GRAZING_COSINE_TOLERANCE {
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
        if ambiguous {
            continue;
        }
        return Ok(if hits.len() % 2 == 1 {
            PointClass::Inside
        } else {
            PointClass::Outside
        });
    }
    Err(BooleanError::AmbiguousClassification {
        detail: "curved solid ray classification remained ambiguous".to_string(),
    })
}

fn classify_curved_fragments(
    frags: &[CFrag],
    own_solid: &CSolid,
    partner_solid: &CSolid,
    _partner_shape: Shape,
    tol: f64,
) -> Result<Vec<FragClass>, BooleanError> {
    let mut out = Vec::with_capacity(frags.len());
    for frag in frags {
        let face = &own_solid.faces[frag.face_idx];
        let samples = interior_samples_2d(&frag.outer_uv, &frag.holes_uv, uv_tol());
        if samples.is_empty() {
            return Err(BooleanError::AmbiguousClassification {
                detail: "no interior sample for curved face fragment".to_string(),
            });
        }
        let mut cls_list = Vec::with_capacity(samples.len());
        for &uv in &samples {
            let p3 = face.surf.eval(uv);
            let c = classify_point_in_curved_solid(partner_solid, p3, tol)?;
            let fc = match c {
                PointClass::Inside => FragClass::In,
                PointClass::Outside => FragClass::Out,
                PointClass::Boundary => {
                    let mut n_own = face.surf.normal(uv).unwrap_or(Vector3::Z);
                    if face.reversed {
                        n_own = -n_own;
                    }
                    let mut matched = FragClass::OnSame;
                    for pface in &partner_solid.faces {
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
            cls_list.push(fc);
        }
        if cls_list.len() >= 2 && cls_list[0] != cls_list[1] {
            return Err(BooleanError::AmbiguousClassification {
                detail: "curved fragment interior samples disagreed".to_string(),
            });
        }
        out.push(cls_list[0]);
    }
    Ok(out)
}

fn build_curved_face_fragment(
    frag: &CFrag,
    face: &CFace,
    _reverse: bool,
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
        edges.push(EdgeFragment::with_range(handle, (lo, hi)).with_pcurve(pc_fwd));
    }
    FaceFragment::new(Arc::clone(&face.handle), edges)
}



