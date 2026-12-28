//! Display tessellation of arbitrary B-rep topology (R1 for general solids).
//!
//! Meshes every face reachable from a root shape against shared edge
//! samples, so adjacent faces have identical boundary vertex sequences and
//! closed solids produce watertight meshes. Planar faces are triangulated in
//! their plane; curved faces are triangulated in parameter space inside
//! their trimming loops (from G7 pcurves, or by inverting edge samples with
//! [`crate::geom::SurfaceGeom::inverse`] when a pcurve is absent) and refined
//! until the chordal and angular deflection hold in 3D. Periodic seams are
//! unwrapped. Placements and orientations of every occurrence are applied;
//! output coordinates are in the root's frame.
//!
//! # Algorithm
//!
//! 1. Faces and edges under the root are collected as occurrences (composed
//!    placement and orientation), sorted by record id and de-duplicated.
//! 2. Every edge occurrence is sampled exactly once with
//!    [`crate::analysis::sample_curve_with_policy`] and its samples are
//!    welded into a shared vertex pool; faces only ever reference these
//!    vertices on their boundaries (boundary edges are never split).
//! 3. For each face the trimming loops are assembled from the shared samples,
//!    mapped into `(u, v)` (surface inversion, steered by pcurves when
//!    present), unwrapped across periodic seams, and closed through poles
//!    (a degenerate boundary becomes a small notch so no zero-area triangle
//!    needs to be dropped).
//! 4. The trimmed domain is triangulated by ear clipping (holes are bridged),
//!    legalised to a constrained Delaunay triangulation with exact
//!    predicates, and refined by centroid insertion until the 3D chordal and
//!    angular deflection hold. Constraint edges are never flipped or split.
//!    On cylinders and cones the Delaunay criterion counts only the curved
//!    direction, which gives strips along the straight rulings.
//! 5. Triangles are wound by the surface normal and the face orientation.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{PI, TAU};

use crate::analysis::sample_curve_with_policy;
use crate::geom::{edge_curve_geom, CurveGeom, SurfaceGeom};
use crate::math::{Point2, Point3, Transform3, Vector3};
use crate::meshing::{Deflection, Mesh};
use crate::predicates::{incircle, orient2d, Sign};
use crate::surfaces::Plane;
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM};
use crate::topology::Curve as TopoCurve;
use crate::topology::{Orientation, Shape, ShapeId, ShapeKind, SurfaceHandle, Topology};

/// Upper bound on refinement points inserted into one face.
const MAX_REFINE_POINTS: usize = 1 << 19;
/// Weight of the straight direction in [`Tri2::weigh_by_ruling`] (2^-20).
const RULING_WEIGHT: f64 = 1.0 / 1_048_576.0;
/// Maximum number of halvings when sizing a pole notch.
const NOTCH_HALVINGS: usize = 48;
/// Recursion depth limits for sampling curves without typed geometry.
const HANDLE_MIN_DEPTH: usize = 3;
const HANDLE_MAX_DEPTH: usize = 16;

/// Tessellation of a topology root.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopologyMesh {
    /// Triangles, normals and edge polylines. `mesh.face_ids[i]` indexes
    /// [`TopologyMesh::faces`]; `mesh.edge_polylines` keys index
    /// [`TopologyMesh::edges`]. Triangles wind counter-clockwise seen from
    /// outside the material (honouring face orientation).
    pub mesh: Mesh,
    /// Face records in deterministic traversal order (T3).
    pub faces: Vec<ShapeId>,
    /// Edge records in deterministic traversal order (T3).
    pub edges: Vec<ShapeId>,
}

/// Failure to tessellate a face.
#[derive(Clone, Debug, PartialEq)]
pub enum BrepMeshError {
    /// The face has no surface handle or its surface has no typed geometry.
    MissingSurface(ShapeId),
    /// A trimming loop could not be mapped into the face's parameter space.
    BadTrim { face: ShapeId, reason: String },
    /// The root contains no faces.
    Empty,
}

impl std::fmt::Display for BrepMeshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSurface(id) => write!(f, "MESH_MISSING_SURFACE: face {id:?}"),
            Self::BadTrim { face, reason } => write!(f, "MESH_BAD_TRIM: face {face:?}: {reason}"),
            Self::Empty => write!(f, "MESH_EMPTY: no faces"),
        }
    }
}

impl std::error::Error for BrepMeshError {}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Tessellate every face under `root`.
pub fn mesh_topology(
    topology: &Topology,
    root: Shape,
    deflection: Deflection,
) -> Result<TopologyMesh, BrepMeshError> {
    let mut refine: BTreeMap<ShapeId, u32> = BTreeMap::new();
    loop {
        let result = mesh_with_refined_edges(topology, root, deflection, &refine);
        let Err(BrepMeshError::BadTrim { face, .. }) = &result else {
            return result;
        };
        // A chord can cross a nearby trim even within display deflection.
        // Refine the failing face's circular edges in the shared edge table
        // so both adjacent faces still use identical boundary vertices; each
        // retry halves their angular step, for trims that run micrometres
        // from an arc.
        let mut edges = Vec::new();
        collect(topology, Shape::new(*face, Orientation::Forward, Transform3::IDENTITY),
            &mut Vec::new(), &mut edges);
        let mut changed = false;
        for edge in edges {
            if matches!(edge_curve_geom(topology, edge), Some(CurveGeom::Circle(_))) {
                let level = refine.entry(edge.id()).or_insert(0);
                if *level < MAX_EDGE_REFINE_LEVEL {
                    *level += 1;
                    changed = true;
                }
            }
        }
        if !changed {
            return result;
        }
    }
}

/// Halvings of a refined edge's angular step, from 0.005 rad.
const MAX_EDGE_REFINE_LEVEL: u32 = 6;

fn mesh_with_refined_edges(
    topology: &Topology,
    root: Shape,
    deflection: Deflection,
    refine: &BTreeMap<ShapeId, u32>,
) -> Result<TopologyMesh, BrepMeshError> {
    if topology.kind(root.id()).is_none() {
        return Err(BrepMeshError::Empty);
    }
    // Mesh in the root's own frame and place the result afterwards, so a
    // rigid motion of the whole part cannot change refinement decisions
    // (identical triangles under any root placement, by construction).
    let root_placement = root.placement();
    let root = Shape::new(root.id(), root.orientation(), Transform3::IDENTITY);
    let mut face_occurrences = Vec::new();
    let mut edge_occurrences = Vec::new();
    collect(topology, root, &mut face_occurrences, &mut edge_occurrences);
    let faces = dedupe(face_occurrences, true);
    let edges = dedupe(edge_occurrences, false);
    if faces.is_empty() {
        return Err(BrepMeshError::Empty);
    }

    let mut pool = Pool::new();
    let mut table = EdgeTable::default();
    let mut mesh = Mesh::default();
    for (edge_index, edge) in edges.iter().enumerate() {
        let mut sampling = deflection;
        if let Some(&level) = refine.get(&edge.id()) {
            let step = 0.005 / f64::from(1u32 << (level.saturating_sub(1)));
            sampling.angular = sampling.angular.min(step);
        }
        let points = sample_forward(topology, edge.id(), edge.placement(), sampling);
        let verts: Vec<u32> = points.iter().map(|p| pool.add(*p)).collect();
        let mut polyline = verts.clone();
        if edge.orientation().is_reversed() {
            polyline.reverse();
        }
        polyline.dedup();
        mesh.edge_polylines.insert(edge_index as u32, polyline);
        let fractions = cumulative_fractions(&points);
        table
            .by_id
            .entry(edge.id())
            .or_default()
            .push(table.entries.len());
        table.entries.push(EdgeEntry {
            placement: edge.placement(),
            points,
            verts,
            fractions,
        });
    }

    for (face_index, face) in faces.iter().enumerate() {
        let triangles = mesh_face(topology, &table, &mut pool, *face, deflection)?;
        for triangle in triangles {
            mesh.triangles.push(triangle);
            mesh.face_ids.push(face_index as u32);
        }
    }
    mesh.vertices = pool
        .points
        .into_iter()
        .map(|p| root_placement.transform_point(p))
        .collect();
    mesh.recompute_normals();
    Ok(TopologyMesh {
        mesh,
        faces: faces.iter().map(|f| f.id()).collect(),
        edges: edges.iter().map(|e| e.id()).collect(),
    })
}

/// Sample one edge occurrence as a polyline in the root frame, using the same
/// policy `mesh_topology` uses for shared edges (display edge buffers, Q5).
pub fn sample_edge(topology: &Topology, edge: Shape, deflection: Deflection) -> Vec<Point3> {
    let mut points = sample_forward(topology, edge.id(), edge.placement(), deflection);
    if edge.orientation().is_reversed() {
        points.reverse();
    }
    points
}

// ---------------------------------------------------------------------------
// Occurrence collection
// ---------------------------------------------------------------------------

fn compose_child(parent: Shape, child: Shape) -> Shape {
    Shape::new(
        child.id(),
        parent.orientation().compose(child.orientation()),
        parent.placement().compose(child.placement()),
    )
}

fn collect(topology: &Topology, shape: Shape, faces: &mut Vec<Shape>, edges: &mut Vec<Shape>) {
    match topology.kind(shape.id()) {
        Some(ShapeKind::Edge) => edges.push(shape),
        Some(ShapeKind::Wire) => {
            if let Some(list) = topology.wire_edges(shape) {
                for edge in list {
                    collect(topology, compose_child(shape, *edge), faces, edges);
                }
            }
        }
        Some(ShapeKind::Face) => {
            faces.push(shape);
            if let Some(wire) = topology.face_outer_wire(shape) {
                collect(topology, compose_child(shape, wire), faces, edges);
            }
            if let Some(wires) = topology.face_inner_wires(shape) {
                for wire in wires {
                    collect(topology, compose_child(shape, *wire), faces, edges);
                }
            }
        }
        Some(ShapeKind::Shell) => {
            if let Some(list) = topology.shell_faces(shape) {
                for face in list {
                    collect(topology, compose_child(shape, *face), faces, edges);
                }
            }
        }
        Some(ShapeKind::Solid) => {
            if let Some(list) = topology.solid_shells(shape) {
                for shell in list {
                    collect(topology, compose_child(shape, *shell), faces, edges);
                }
            }
        }
        Some(ShapeKind::Compound) => {
            if let Some(list) = topology.compound_children(shape) {
                for child in list {
                    collect(topology, compose_child(shape, *child), faces, edges);
                }
            }
        }
        Some(ShapeKind::Vertex) | None => {}
    }
}

fn same_placement(a: Transform3, b: Transform3) -> bool {
    let (ma, mb) = (a.to_matrix(), b.to_matrix());
    for row in 0..3 {
        for col in 0..4 {
            let tolerance = if col == 3 {
                CONFUSION_TOLERANCE_MM
            } else {
                ANGULAR_TOLERANCE_RAD
            };
            if (ma[row][col] - mb[row][col]).abs() > tolerance {
                return false;
            }
        }
    }
    true
}

/// Sort occurrences by record id (stable, so traversal order breaks ties) and
/// drop exact repeats of the same record at the same placement.
fn dedupe(mut items: Vec<Shape>, by_orientation: bool) -> Vec<Shape> {
    items.sort_by_key(|shape| shape.id());
    let mut out: Vec<Shape> = Vec::with_capacity(items.len());
    let mut run_start = 0usize;
    for item in items {
        if out.get(run_start).map_or(true, |first| first.id() != item.id()) {
            run_start = out.len();
        }
        let duplicate = out[run_start..].iter().any(|other| {
            same_placement(other.placement(), item.placement())
                && (!by_orientation || other.orientation() == item.orientation())
        });
        if !duplicate {
            out.push(item);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Edge sampling
// ---------------------------------------------------------------------------

#[derive(Default)]
struct EdgeTable {
    entries: Vec<EdgeEntry>,
    by_id: BTreeMap<ShapeId, Vec<usize>>,
}

struct EdgeEntry {
    placement: Transform3,
    /// Samples in the record's forward direction, root frame.
    points: Vec<Point3>,
    /// Shared vertex indices of `points`.
    verts: Vec<u32>,
    /// Cumulative chord-length fraction of every sample in `[0, 1]`.
    fractions: Vec<f64>,
}

impl EdgeTable {
    fn find(&self, id: ShapeId, placement: Transform3) -> Option<usize> {
        self.by_id
            .get(&id)?
            .iter()
            .copied()
            .find(|&index| same_placement(self.entries[index].placement, placement))
    }
}

fn cumulative_fractions(points: &[Point3]) -> Vec<f64> {
    let count = points.len();
    let mut cumulative = vec![0.0f64; count];
    for index in 1..count {
        cumulative[index] = cumulative[index - 1] + points[index].distance(points[index - 1]);
    }
    let total = cumulative.last().copied().unwrap_or(0.0);
    if total > 0.0 {
        cumulative.iter().map(|c| c / total).collect()
    } else if count > 1 {
        (0..count).map(|j| j as f64 / (count - 1) as f64).collect()
    } else {
        cumulative
    }
}

/// Samples of an edge record in its forward direction, transformed by
/// `placement`. Empty when `id` is not an edge or has no usable curve.
fn sample_forward(
    topology: &Topology,
    id: ShapeId,
    placement: Transform3,
    deflection: Deflection,
) -> Vec<Point3> {
    let shape = Shape::new(id, Orientation::Forward, placement);
    let Some(range) = topology.edge_parameter_range(shape) else {
        return Vec::new();
    };
    let (linear, angular) = (deflection.linear, deflection.angular);
    let local: Vec<Point3> = match edge_curve_geom(topology, shape) {
        Some(CurveGeom::Segment { start, end }) => {
            let delta = end - start;
            vec![start + delta * range.0, start + delta * range.1]
        }
        Some(CurveGeom::Line(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::Circle(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::Arc(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::Ellipse(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::Bezier(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::BSpline(c)) => sample_curve_with_policy(&c, range, linear, angular),
        Some(CurveGeom::Helix(c)) => sample_curve_with_policy(&c, range, linear, angular),
        None => match topology.edge_curve(shape) {
            Some(handle) => sample_handle(handle.as_ref(), range, linear, angular),
            None => Vec::new(),
        },
    };
    let mut points: Vec<Point3> = local
        .into_iter()
        .map(|p| placement.transform_point(p))
        .collect();
    if !points.is_empty() {
        if let Some((start, end)) = topology.edge_endpoints(shape) {
            points[0] = start;
            if points.len() > 1 {
                *points.last_mut().unwrap() = end;
            }
        }
    }
    points
}

fn angle_between(a: Vector3, b: Vector3) -> f64 {
    let (la, lb) = (a.length(), b.length());
    if !(la > 0.0 && lb > 0.0) {
        return 0.0;
    }
    (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos()
}

fn point_segment_distance(p: Point3, a: Point3, b: Point3) -> f64 {
    let ab = b - a;
    let length_squared = ab.length_squared();
    if !(length_squared > 0.0) {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / length_squared).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Adaptive sampler for curve handles without typed geometry.
fn sample_handle(
    curve: &dyn TopoCurve,
    range: (f64, f64),
    linear: f64,
    angular: f64,
) -> Vec<Point3> {
    let (t0, t1) = range;
    if !(t0.is_finite() && t1.is_finite()) {
        return Vec::new();
    }
    let start = curve.point_at(t0);
    let mut out = vec![start];
    if t0 == t1 {
        return out;
    }
    let end = curve.point_at(t1);
    refine_handle(curve, (t0, start), (t1, end), linear, angular, 0, &mut out);
    out
}

/// Extra non-dyadic interior parameter fractions probed before a handle
/// segment is accepted.
const HANDLE_PROBE_FRACTIONS: [f64; 2] = [0.276_393_2, 0.723_606_8];

fn refine_handle(
    curve: &dyn TopoCurve,
    a: (f64, Point3),
    b: (f64, Point3),
    linear: f64,
    angular: f64,
    depth: usize,
    out: &mut Vec<Point3>,
) {
    let tm = 0.5 * (a.0 + b.0);
    let pm = curve.point_at(tm);
    let split = if depth >= HANDLE_MAX_DEPTH {
        false
    } else if depth < HANDLE_MIN_DEPTH {
        true
    } else {
        point_segment_distance(pm, a.1, b.1) > linear
            || angle_between(pm - a.1, b.1 - pm) > angular
            || HANDLE_PROBE_FRACTIONS.iter().any(|&f| {
                // Non-dyadic probes defeat aliasing on periodic curves whose
                // midpoint happens to lie on the chord.
                let p = curve.point_at(a.0 + f * (b.0 - a.0));
                point_segment_distance(p, a.1, b.1) > linear
            })
    };
    if split {
        refine_handle(curve, a, (tm, pm), linear, angular, depth + 1, out);
        refine_handle(curve, (tm, pm), b, linear, angular, depth + 1, out);
    } else {
        out.push(b.1);
    }
}

// ---------------------------------------------------------------------------
// Shared vertex pool
// ---------------------------------------------------------------------------

struct Pool {
    points: Vec<Point3>,
    cells: crate::fast_hash::FastMap<(i64, i64, i64), Vec<u32>>,
}

/// Pool cell size in weld distances. Few points lie within a weld distance of
/// a cell wall, so nearly every lookup reads a single cell.
const POOL_CELL_WELDS: f64 = 64.0;

impl Pool {
    fn new() -> Self {
        Self {
            points: Vec::new(),
            cells: crate::fast_hash::FastMap::default(),
        }
    }

    fn key(p: Point3) -> (i64, i64, i64) {
        let scale = CONFUSION_TOLERANCE_MM * POOL_CELL_WELDS;
        (
            (p.x / scale).floor() as i64,
            (p.y / scale).floor() as i64,
            (p.z / scale).floor() as i64,
        )
    }

    /// Add a point, welding it to the lowest-index existing point within the
    /// confusion tolerance.
    fn add(&mut self, p: Point3) -> u32 {
        let key = Self::key(p);
        // Slightly over the weld distance, so rounding cannot hide a cell.
        let reach = Vector3::new(1.0, 1.0, 1.0) * (CONFUSION_TOLERANCE_MM * 1.5);
        let low = Self::key(p - reach);
        let high = Self::key(p + reach);
        let mut best: Option<u32> = None;
        for x in low.0..=high.0 {
            for y in low.1..=high.1 {
                for z in low.2..=high.2 {
                    if let Some(indices) = self.cells.get(&(x, y, z)) {
                        for &index in indices {
                            if self.points[index as usize].distance(p) <= CONFUSION_TOLERANCE_MM
                                && best.map_or(true, |current| index < current)
                            {
                                best = Some(index);
                            }
                        }
                    }
                }
            }
        }
        if let Some(index) = best {
            return index;
        }
        let index = self.points.len() as u32;
        self.points.push(p);
        self.cells.entry(key).or_default().push(index);
        index
    }

    /// Append a face-private point without welding.
    fn push(&mut self, p: Point3) -> u32 {
        let index = self.points.len() as u32;
        self.points.push(p);
        index
    }
}

// ---------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------

struct Surf {
    geom: SurfaceGeom,
    place: Transform3,
    inv: Transform3,
    periodic: (bool, bool),
    domain: ((f64, f64), (f64, f64)),
    plane: bool,
}

impl Surf {
    fn world(&self, u: f64, v: f64) -> Point3 {
        self.place.transform_point(self.geom.eval(u, v))
    }

    fn normal(&self, u: f64, v: f64) -> Option<Vector3> {
        let n = self.place.transform_vector(self.geom.normal(u, v)?);
        n.is_finite().then_some(n)
    }

    fn local(&self, p: Point3) -> Point3 {
        self.inv.transform_point(p)
    }

    /// True when every `u` maps to the same point at this `v` (pole, apex).
    fn singular(&self, u: f64, v: f64) -> bool {
        self.periodic.0
            && self.geom.eval(u, v).distance(self.geom.eval(u + PI, v)) <= CONFUSION_TOLERANCE_MM
    }
}

fn planar_from_handle(handle: &SurfaceHandle) -> Option<SurfaceGeom> {
    let origin = handle.point_at(0.0, 0.0);
    let a = handle.point_at(1.0, 0.0) - origin;
    let b = handle.point_at(0.0, 1.0) - origin;
    let normal = a.cross(b).normalize()?;
    let x = a.normalize()?;
    for (u, v) in [(1.0, 1.0), (-1.0, 2.0), (2.0, -1.0), (3.0, 3.0)] {
        let offset = handle.point_at(u, v) - origin;
        if normal.as_vector().dot(offset).abs() > CONFUSION_TOLERANCE_MM {
            return None;
        }
    }
    Plane::with_x_axis(origin, normal, x).map(SurfaceGeom::Plane)
}

fn surface_for(topology: &Topology, face: Shape) -> Result<Surf, BrepMeshError> {
    let id = face.id();
    let handle = topology
        .face_surface(face)
        .ok_or(BrepMeshError::MissingSurface(id))?;
    let geom = handle
        .geom()
        .or_else(|| planar_from_handle(handle))
        .ok_or(BrepMeshError::MissingSurface(id))?;
    let place = face.placement();
    Ok(Surf {
        periodic: geom.periodic(),
        domain: geom.domain(),
        plane: matches!(geom, SurfaceGeom::Plane(_)),
        inv: place.inverse(),
        place,
        geom,
    })
}

// ---------------------------------------------------------------------------
// Trimming loops
// ---------------------------------------------------------------------------

struct LoopPt {
    idx: u32,
    pos: Point3,
    hint: Option<(f64, f64)>,
}

/// A parameter-space loop vertex tied to a shared mesh vertex.
#[derive(Clone)]
struct Node {
    uv: (f64, f64),
    idx: u32,
    pos: Point3,
}

/// Assemble a loop from shared edge samples, in traversal order with
/// consecutive duplicates removed.
fn build_loop(
    topology: &Topology,
    table: &EdgeTable,
    face: Shape,
    wire: Shape,
) -> Result<Vec<LoopPt>, String> {
    let edges = topology
        .wire_edges(wire)
        .ok_or_else(|| "face references a missing wire".to_string())?;
    let wire_place = face.placement().compose(wire.placement());
    let wire_reversed = wire.orientation().is_reversed();
    let count = edges.len();
    let mut seq: Vec<LoopPt> = Vec::new();
    for k in 0..count {
        let edge = if wire_reversed {
            edges[count - 1 - k]
        } else {
            edges[k]
        };
        let relative = wire.orientation().compose(edge.orientation());
        let place = wire_place.compose(edge.placement());
        let entry_index = table
            .find(edge.id(), place)
            .ok_or_else(|| "edge occurrence was not sampled".to_string())?;
        let entry = &table.entries[entry_index];
        let pcurve = topology.pcurve(face.id(), edge.id(), relative);
        let mut items: Vec<LoopPt> = (0..entry.verts.len())
            .map(|j| LoopPt {
                idx: entry.verts[j],
                pos: entry.points[j],
                hint: pcurve.map(|c| {
                    let p = c.eval_normalized(entry.fractions[j]);
                    (p.x, p.y)
                }),
            })
            .collect();
        if relative.is_reversed() {
            items.reverse();
        }
        let keep = items.len().saturating_sub(1);
        for item in items.into_iter().take(keep) {
            if seq.last().map(|last| last.idx) != Some(item.idx) {
                seq.push(item);
            }
        }
    }
    while seq.len() > 1 && seq.first().map(|f| f.idx) == seq.last().map(|l| l.idx) {
        seq.pop();
    }
    Ok(seq)
}

fn pole_side(surf: &Surf, v: f64) -> Result<(bool, f64), String> {
    let (low, high) = surf.domain.1;
    let top = (v - high).abs() < (v - low).abs();
    let snap = if top { high } else { low };
    if snap.is_finite() {
        Ok((top, snap))
    } else {
        Err("singular boundary point at an unbounded parameter".to_string())
    }
}

/// Notch vertex below (above for a bottom pole) a degenerate pole edge. The
/// pole edge `a -> b` becomes `a -> notch -> b`, so the zero-length boundary
/// never carries a triangle of its own.
#[allow(clippy::too_many_arguments)]
fn notch(
    surf: &Surf,
    pool: &mut Pool,
    deflection: Deflection,
    a_u: f64,
    b_u: f64,
    snap: f64,
    top: bool,
    gap: f64,
) -> Node {
    let um = 0.5 * (a_u + b_u);
    let sign = if top { -1.0 } else { 1.0 };
    let pole = surf.world(um, snap);
    let mut step = 0.5 * gap;
    for _ in 0..NOTCH_HALVINGS {
        let vp = snap + sign * step;
        let q = surf.world(um, vp);
        let mid = surf.world(um, snap + sign * 0.5 * step);
        let chord_ok = mid.distance(q.midpoint(pole)) <= deflection.linear;
        let angle_ok = match (surf.normal(um, snap), surf.normal(um, vp)) {
            (Some(n0), Some(n1)) => angle_between(n0, n1) <= deflection.angular,
            _ => true,
        };
        if chord_ok && angle_ok {
            break;
        }
        step *= 0.5;
    }
    let vp = snap + sign * step;
    let pos = surf.world(um, vp);
    let idx = pool.push(pos);
    Node {
        uv: (um, vp),
        idx,
        pos,
    }
}

/// Map a loop into a closed parameter-space polygon.
fn loop_nodes(
    surf: &Surf,
    pool: &mut Pool,
    pts: Vec<LoopPt>,
    deflection: Deflection,
) -> Result<Vec<Node>, String> {
    let n = pts.len();
    if n < 3 {
        return Err(format!("loop has only {n} distinct vertices"));
    }
    let (periodic_u, periodic_v) = surf.periodic;
    let mut uv: Vec<(f64, f64)> = Vec::with_capacity(n);
    let mut sing: Vec<bool> = Vec::with_capacity(n);
    for p in &pts {
        if !p.pos.is_finite() {
            return Err("non-finite edge sample".to_string());
        }
        let local = surf.local(p.pos);
        let mut c = match (surf.geom.inverse(local), p.hint) {
            (Some(c), _) => c,
            (None, Some(h)) => h,
            (None, None) => return Err("surface inversion failed".to_string()),
        };
        if !(c.0.is_finite() && c.1.is_finite()) {
            return Err("surface inversion returned a non-finite value".to_string());
        }
        let singular = surf.singular(c.0, c.1);
        if !singular {
            if let Some(h) = p.hint {
                if periodic_u {
                    c.0 += ((h.0 - c.0) / TAU).round() * TAU;
                }
                if periodic_v {
                    c.1 += ((h.1 - c.1) / TAU).round() * TAU;
                }
            }
        }
        uv.push(c);
        sing.push(singular);
    }
    let start = (0..n)
        .find(|&k| !sing[k])
        .ok_or_else(|| "loop consists only of singular points".to_string())?;
    let order: Vec<usize> = (0..n).map(|k| (start + k) % n).collect();

    // Continuity unwrapping across periodic parameters, skipping poles.
    let mut un: Vec<(f64, f64)> = vec![(0.0, 0.0); n];
    let mut previous: Option<(f64, f64)> = None;
    for (j, &k) in order.iter().enumerate() {
        if sing[k] {
            continue;
        }
        let mut c = uv[k];
        if let Some(p) = previous {
            if periodic_u {
                c.0 += ((p.0 - c.0) / TAU).round() * TAU;
            }
            if periodic_v {
                c.1 += ((p.1 - c.1) / TAU).round() * TAU;
            }
        }
        un[j] = c;
        previous = Some(c);
    }
    let first = un[0];
    let last = previous.unwrap_or(first);
    let winding_u = if periodic_u {
        ((last.0 - first.0) / TAU).round() as i32
    } else {
        0
    };
    let winding_v = if periodic_v {
        ((last.1 - first.1) / TAU).round() as i32
    } else {
        0
    };
    if winding_v != 0 {
        return Err("loop winds around a periodic v parameter without a seam".to_string());
    }

    let sing_positions: Vec<usize> = (0..n).filter(|&j| sing[order[j]]).collect();
    let mut poles: Vec<(bool, f64)> = Vec::with_capacity(sing_positions.len());
    for &j in &sing_positions {
        poles.push(pole_side(surf, uv[order[j]].1)?);
    }
    let default_signs: Vec<i32> = poles.iter().map(|(top, _)| if *top { -1 } else { 1 }).collect();
    let default_sum: i32 = default_signs.iter().sum();
    let mut signs = default_signs.clone();
    let mut virtual_pole: Option<(bool, f64)> = None;
    if sing_positions.is_empty() {
        if winding_u != 0 {
            if winding_u.abs() != 1 {
                return Err("loop winds around the periodic parameter more than once".to_string());
            }
            let top = winding_u > 0;
            let snap = if top { surf.domain.1 .1 } else { surf.domain.1 .0 };
            if !snap.is_finite() || !surf.singular(first.0, snap) {
                return Err(
                    "loop winds around the periodic parameter without a seam edge".to_string(),
                );
            }
            virtual_pole = Some((top, snap));
        }
    } else if winding_u + default_sum == 0 {
        // CCW convention: top poles step to lower u, bottom poles to higher u.
    } else if winding_u - default_sum == 0 {
        signs = default_signs.iter().map(|s| -s).collect();
    } else {
        return Err("loop does not close through its singular points".to_string());
    }

    let gap_to = |snap: f64| -> Option<f64> {
        let mut best: Option<f64> = None;
        for (j, &k) in order.iter().enumerate() {
            if sing[k] {
                continue;
            }
            let d = (un[j].1 - snap).abs();
            if d > 0.0 && best.map_or(true, |b| d < b) {
                best = Some(d);
            }
        }
        best
    };

    let mut out: Vec<Node> = Vec::with_capacity(n + 3 * sing_positions.len() + 4);
    let mut offset = 0.0f64;
    let mut pole_index = 0usize;
    for j in 0..n {
        let k = order[j];
        if !sing[k] {
            out.push(Node {
                uv: (un[j].0 + offset, un[j].1),
                idx: pts[k].idx,
                pos: pts[k].pos,
            });
            continue;
        }
        let (top, snap) = poles[pole_index];
        let sign = signs[pole_index];
        pole_index += 1;
        let previous_u = out.last().map(|node| node.uv.0).unwrap_or(0.0);
        let mut next = (j + 1) % n;
        while sing[order[next]] {
            next = (next + 1) % n;
        }
        let new_offset = offset + f64::from(sign) * TAU;
        let a_u = previous_u;
        let b_u = un[next].0 + new_offset;
        let gap = gap_to(snap).ok_or_else(|| "loop has no vertex off its pole".to_string())?;
        let middle = notch(surf, pool, deflection, a_u, b_u, snap, top, gap);
        out.push(Node {
            uv: (a_u, snap),
            idx: pts[k].idx,
            pos: pts[k].pos,
        });
        out.push(middle);
        out.push(Node {
            uv: (b_u, snap),
            idx: pts[k].idx,
            pos: pts[k].pos,
        });
        offset = new_offset;
    }
    if let Some((top, snap)) = virtual_pole {
        let head = out[0].clone();
        let closing_u = head.uv.0 + f64::from(winding_u) * TAU;
        let pole = surf.world(head.uv.0, snap);
        let pole_idx = pool.add(pole);
        let gap = gap_to(snap).ok_or_else(|| "loop has no vertex off its pole".to_string())?;
        let middle = notch(surf, pool, deflection, closing_u, head.uv.0, snap, top, gap);
        out.push(Node {
            uv: (closing_u, head.uv.1),
            idx: head.idx,
            pos: head.pos,
        });
        out.push(Node {
            uv: (closing_u, snap),
            idx: pole_idx,
            pos: pole,
        });
        out.push(middle);
        out.push(Node {
            uv: (head.uv.0, snap),
            idx: pole_idx,
            pos: pole,
        });
    }
    Ok(out)
}

fn point_in_uv_polygon(p: (f64, f64), polygon: &[Node]) -> bool {
    let mut inside = false;
    let count = polygon.len();
    let mut j = count - 1;
    for i in 0..count {
        let (xi, yi) = polygon[i].uv;
        let (xj, yj) = polygon[j].uv;
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Translate a hole loop by whole periods so it lies inside the outer loop.
fn shift_hole(outer: &[Node], hole: &mut [Node], periodic: (bool, bool)) -> bool {
    if !periodic.0 && !periodic.1 {
        return true;
    }
    let candidates: [i32; 5] = [0, 1, -1, 2, -2];
    let range_u: &[i32] = if periodic.0 { &candidates } else { &candidates[..1] };
    let range_v: &[i32] = if periodic.1 { &candidates } else { &candidates[..1] };
    let probe = hole[0].uv;
    for &ku in range_u {
        for &kv in range_v {
            let shifted = (
                probe.0 + f64::from(ku) * TAU,
                probe.1 + f64::from(kv) * TAU,
            );
            if point_in_uv_polygon(shifted, outer) {
                for node in hole.iter_mut() {
                    node.uv.0 += f64::from(ku) * TAU;
                    node.uv.1 += f64::from(kv) * TAU;
                }
                return true;
            }
        }
    }
    false
}

fn scaled_area(nodes: &[Node], su: f64, sv: f64) -> f64 {
    let count = nodes.len();
    let mut twice = 0.0;
    for i in 0..count {
        let (x0, y0) = (nodes[i].uv.0 * su, nodes[i].uv.1 * sv);
        let (x1, y1) = (
            nodes[(i + 1) % count].uv.0 * su,
            nodes[(i + 1) % count].uv.1 * sv,
        );
        twice += x0 * y1 - x1 * y0;
    }
    0.5 * twice
}

/// Local metric scale of `(u, v)` so parameter-space predicates approximate
/// 3D distances.
fn local_scales(surf: &Surf, nodes: &[Node]) -> (f64, f64) {
    if surf.plane {
        return (1.0, 1.0);
    }
    let (mut min_u, mut max_u) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_v, mut max_v) = (f64::INFINITY, f64::NEG_INFINITY);
    for node in nodes {
        min_u = min_u.min(node.uv.0);
        max_u = max_u.max(node.uv.0);
        min_v = min_v.min(node.uv.1);
        max_v = max_v.max(node.uv.1);
    }
    let (uc, vc) = (0.5 * (min_u + max_u), 0.5 * (min_v + max_v));
    let h = 1.0 / 1024.0;
    let su = surf.world(uc + h, vc).distance(surf.world(uc - h, vc)) / (2.0 * h);
    let sv = surf.world(uc, vc + h).distance(surf.world(uc, vc - h)) / (2.0 * h);
    let ok = |s: f64| s.is_finite() && s > CONFUSION_TOLERANCE_MM;
    (if ok(su) { su } else { 1.0 }, if ok(sv) { sv } else { 1.0 })
}

// ---------------------------------------------------------------------------
// Polygon triangulation (ear clipping with hole bridges)
// ---------------------------------------------------------------------------

fn in_cone(sc: &[Point2], prev: usize, v: usize, next: usize, d: Point2) -> bool {
    let (pp, pv, pn) = (sc[prev], sc[v], sc[next]);
    if orient2d(pp, pv, pn) == Sign::Positive {
        orient2d(pv, pn, d) == Sign::Positive && orient2d(pv, d, pp) == Sign::Positive
    } else {
        !(orient2d(pv, pp, d) != Sign::Negative && orient2d(pv, d, pn) != Sign::Negative)
    }
}

fn proper_cross(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    let (o1, o2) = (orient2d(a, b, c), orient2d(a, b, d));
    let (o3, o4) = (orient2d(c, d, a), orient2d(c, d, b));
    o1 != Sign::Zero && o2 != Sign::Zero && o1 != o2 && o3 != Sign::Zero && o4 != Sign::Zero && o3 != o4
}

fn strictly_between(a: Point2, b: Point2, w: Point2) -> bool {
    orient2d(a, b, w) == Sign::Zero
        && (w - a).dot(b - a) > 0.0
        && (w - b).dot(a - b) > 0.0
}

fn bridge_clear(
    sc: &[Point2],
    h: usize,
    v: usize,
    poly: &[usize],
    holes: &[Vec<usize>],
    remaining: &[usize],
) -> bool {
    let (ph, pv) = (sc[h], sc[v]);
    let ring_ok = |ring: &[usize]| -> bool {
        let count = ring.len();
        for i in 0..count {
            let (a, b) = (ring[i], ring[(i + 1) % count]);
            if a != h && a != v && strictly_between(ph, pv, sc[a]) {
                return false;
            }
            if a == h || a == v || b == h || b == v {
                continue;
            }
            if proper_cross(ph, pv, sc[a], sc[b]) {
                return false;
            }
        }
        true
    };
    if !ring_ok(poly) {
        return false;
    }
    remaining.iter().all(|&hole| ring_ok(&holes[hole]))
}

fn merge_holes(sc: &[Point2], mut poly: Vec<usize>, holes: &[Vec<usize>]) -> Result<Vec<usize>, String> {
    let max_x = |hole: &Vec<usize>| {
        hole.iter()
            .map(|&v| sc[v].x)
            .fold(f64::NEG_INFINITY, f64::max)
    };
    let mut order: Vec<usize> = (0..holes.len()).collect();
    order.sort_by(|&a, &b| {
        max_x(&holes[b])
            .partial_cmp(&max_x(&holes[a]))
            .unwrap_or(Ordering::Equal)
            .then(a.cmp(&b))
    });
    for (turn, &hole_index) in order.iter().enumerate() {
        let hole = &holes[hole_index];
        let hole_len = hole.len();
        let mut rightmost = 0usize;
        for (k, &v) in hole.iter().enumerate() {
            let best = sc[hole[rightmost]];
            if sc[v].x > best.x || (sc[v].x == best.x && sc[v].y < best.y) {
                rightmost = k;
            }
        }
        let hv = hole[rightmost];
        let hole_prev = hole[(rightmost + hole_len - 1) % hole_len];
        let hole_next = hole[(rightmost + 1) % hole_len];
        let mut candidates: Vec<(f64, usize)> = poly
            .iter()
            .enumerate()
            .map(|(pos, &v)| ((sc[v] - sc[hv]).length_squared(), pos))
            .collect();
        candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal).then(a.1.cmp(&b.1)));
        let mut chosen = None;
        for &(_, pos) in &candidates {
            let count = poly.len();
            let v = poly[pos];
            if v == hv {
                continue;
            }
            let (p_prev, p_next) = (poly[(pos + count - 1) % count], poly[(pos + 1) % count]);
            if !in_cone(sc, p_prev, v, p_next, sc[hv]) {
                continue;
            }
            if !in_cone(sc, hole_prev, hv, hole_next, sc[v]) {
                continue;
            }
            if !bridge_clear(sc, hv, v, &poly, holes, &order[turn..]) {
                continue;
            }
            chosen = Some(pos);
            break;
        }
        let pos = chosen.ok_or_else(|| "could not bridge a hole to the outer loop".to_string())?;
        let v = poly[pos];
        let mut merged = Vec::with_capacity(poly.len() + hole_len + 2);
        merged.extend_from_slice(&poly[..=pos]);
        for k in 0..hole_len {
            merged.push(hole[(rightmost + k) % hole_len]);
        }
        merged.push(hv);
        merged.push(v);
        merged.extend_from_slice(&poly[pos + 1..]);
        poly = merged;
    }
    Ok(poly)
}

fn is_ear(sc: &[Point2], poly: &[usize], prev: &[usize], next: &[usize], i: usize) -> bool {
    let (p, q) = (prev[i], next[i]);
    let (a, b, c) = (poly[p], poly[i], poly[q]);
    if a == b || b == c || a == c {
        return false;
    }
    let (pa, pb, pc) = (sc[a], sc[b], sc[c]);
    if orient2d(pa, pb, pc) != Sign::Positive {
        return false;
    }
    let min_x = pa.x.min(pb.x).min(pc.x);
    let max_x = pa.x.max(pb.x).max(pc.x);
    let min_y = pa.y.min(pb.y).min(pc.y);
    let max_y = pa.y.max(pb.y).max(pc.y);
    let mut j = next[q];
    while j != p {
        let w = poly[j];
        // A loop that touches itself at one point (a tangential contact)
        // repeats that point under another index. A copy of a corner does
        // not block the ear: it lies on the triangle, not inside it.
        let pw = sc[w];
        if w != a && w != b && w != c && pw != pa && pw != pb && pw != pc {
            if pw.x >= min_x
                && pw.x <= max_x
                && pw.y >= min_y
                && pw.y <= max_y
                && orient2d(pa, pb, pw) != Sign::Negative
                && orient2d(pb, pc, pw) != Sign::Negative
                && orient2d(pc, pa, pw) != Sign::Negative
            {
                return false;
            }
        }
        j = next[j];
    }
    true
}

fn ear_clip(sc: &[Point2], poly: &[usize]) -> Result<Vec<[usize; 3]>, String> {
    let n = poly.len();
    if n < 3 {
        return Err("polygon has fewer than three vertices".to_string());
    }
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1) % n).collect();
    let mut prev: Vec<usize> = (0..n).map(|i| (i + n - 1) % n).collect();
    let mut count = n;
    let mut current = 0usize;
    let mut triangles = Vec::with_capacity(n);
    while count > 3 {
        let mut found = None;
        let mut i = current;
        for _ in 0..count {
            if is_ear(sc, poly, &prev, &next, i) {
                found = Some(i);
                break;
            }
            i = next[i];
        }
        let Some(i) = found else {
            return Err("trimmed domain could not be triangulated (self-intersecting loops?)".to_string());
        };
        let (p, q) = (prev[i], next[i]);
        triangles.push([poly[p], poly[i], poly[q]]);
        next[p] = q;
        prev[q] = p;
        count -= 1;
        current = p;
    }
    let (a, b, c) = (current, next[current], next[next[current]]);
    match orient2d(sc[poly[a]], sc[poly[b]], sc[poly[c]]) {
        Sign::Positive => triangles.push([poly[a], poly[b], poly[c]]),
        Sign::Zero => {}
        Sign::Negative => return Err("trimmed domain has inconsistent loop orientation".to_string()),
    }
    Ok(triangles)
}

// ---------------------------------------------------------------------------
// Constrained Delaunay triangulation with deflection refinement
// ---------------------------------------------------------------------------

struct Tri2 {
    sc: Vec<Point2>,
    uv: Vec<(f64, f64)>,
    idx: Vec<u32>,
    pos: Vec<Point3>,
    tris: Vec<[usize; 3]>,
    alive: Vec<bool>,
    edge_tri: BTreeMap<(usize, usize), usize>,
    constraints: BTreeSet<(usize, usize)>,
    scale: (f64, f64),
    /// Straight rulings run along `v` (cylinder, cone).
    ruled: bool,
}

impl Tri2 {
    fn add_tri(&mut self, a: usize, b: usize, c: usize) -> usize {
        let id = self.tris.len();
        self.tris.push([a, b, c]);
        self.alive.push(true);
        self.edge_tri.insert((a, b), id);
        self.edge_tri.insert((b, c), id);
        self.edge_tri.insert((c, a), id);
        id
    }

    fn kill(&mut self, t: usize) {
        let [a, b, c] = self.tris[t];
        for key in [(a, b), (b, c), (c, a)] {
            if self.edge_tri.get(&key) == Some(&t) {
                self.edge_tri.remove(&key);
            }
        }
        self.alive[t] = false;
    }

    /// Measure triangle quality across the rulings only (cylinder, cone).
    ///
    /// A flat triangle on such a surface deviates from it by its extent in
    /// `u`; its extent along the straight rulings costs nothing. The Delaunay
    /// criterion minimises the error of interpolating the squared length, so
    /// with `v` weighted to nearly zero it minimises the chordal error, and
    /// the triangles become strips along the rulings. With equal weights it
    /// prefers compact triangles that span more `u` than the boundary does,
    /// which then need scattered refinement points and look crumpled.
    ///
    /// The weight is a power of two, so the exact orientation of every
    /// triangle is unchanged.
    fn weigh_by_ruling(&mut self) {
        for p in &mut self.sc {
            p.y *= RULING_WEIGHT;
        }
        self.scale.1 *= RULING_WEIGHT;
    }

    fn is_constraint(&self, a: usize, b: usize) -> bool {
        self.constraints.contains(&(a.min(b), a.max(b)))
    }

    fn third(&self, t: usize, a: usize, b: usize) -> usize {
        let [x, y, z] = self.tris[t];
        if x != a && x != b {
            x
        } else if y != a && y != b {
            y
        } else {
            z
        }
    }

    /// Lawson flips with exact predicates; constraint edges never flip.
    fn legalize(&mut self, mut stack: Vec<(usize, usize)>, fresh: &mut Vec<usize>) {
        while let Some((a, b)) = stack.pop() {
            if self.is_constraint(a, b) {
                continue;
            }
            let (Some(&t), Some(&t2)) = (self.edge_tri.get(&(a, b)), self.edge_tri.get(&(b, a))) else {
                continue;
            };
            let c = self.third(t, a, b);
            let d = self.third(t2, b, a);
            let (pa, pb, pc, pd) = (self.sc[a], self.sc[b], self.sc[c], self.sc[d]);
            if incircle(pa, pb, pc, pd) != Sign::Positive {
                continue;
            }
            if orient2d(pc, pa, pd) != Sign::Positive || orient2d(pc, pd, pb) != Sign::Positive {
                continue;
            }
            self.kill(t);
            self.kill(t2);
            let n1 = self.add_tri(c, a, d);
            let n2 = self.add_tri(c, d, b);
            fresh.push(n1);
            fresh.push(n2);
            stack.push((c, a));
            stack.push((a, d));
            stack.push((d, b));
            stack.push((b, c));
        }
    }

    /// Insert a vertex strictly inside triangle `t`.
    fn insert(&mut self, t: usize, p: Point2, idx: u32, pos: Point3, fresh: &mut Vec<usize>) {
        let [a, b, c] = self.tris[t];
        let id = self.sc.len();
        self.sc.push(p);
        self.uv.push((p.x / self.scale.0, p.y / self.scale.1));
        self.idx.push(idx);
        self.pos.push(pos);
        self.kill(t);
        let t1 = self.add_tri(a, b, id);
        let t2 = self.add_tri(b, c, id);
        let t3 = self.add_tri(c, a, id);
        fresh.push(t1);
        fresh.push(t2);
        fresh.push(t3);
        self.legalize(vec![(a, b), (b, c), (c, a)], fresh);
    }

    /// Distance of the flat-triangle point with barycentrics `bary` from the
    /// surface.
    fn sample_error(&self, bary: [f64; 3], tri: [usize; 3], surf: &Surf) -> f64 {
        let mix3 = |values: [Point3; 3]| -> Point3 {
            (values[0].to_vector() * bary[0]
                + values[1].to_vector() * bary[1]
                + values[2].to_vector() * bary[2])
                .to_point()
        };
        let flat = mix3([self.pos[tri[0]], self.pos[tri[1]], self.pos[tri[2]]]);
        let u = self.uv[tri[0]].0 * bary[0] + self.uv[tri[1]].0 * bary[1] + self.uv[tri[2]].0 * bary[2];
        let v = self.uv[tri[0]].1 * bary[0] + self.uv[tri[1]].1 * bary[1] + self.uv[tri[2]].1 * bary[2];
        // Parametric slip between the flat point and the surface point with
        // the same barycentric parameters. It exposes triangles that cover a
        // large parameter area with a small 3D footprint (periodic twins).
        let slip = surf.world(u, v).distance(flat);
        if !matches!(surf.geom, SurfaceGeom::Nurbs(_)) {
            let local = surf.local(flat);
            if let Some((nu, nv)) = surf.geom.inverse(local) {
                let nearest = local.distance(surf.geom.eval(nu, nv));
                // A strip between arcs of different radius on a cone slips
                // along the surface without leaving it. `is_bad` limits the
                // `u` extent directly, which rules out periodic twins.
                if self.ruled {
                    return nearest;
                }
                return nearest.max(0.5 * slip);
            }
        }
        slip
    }

    fn is_bad(&self, t: usize, surf: &Surf, deflection: Deflection) -> bool {
        let tri @ [a, b, c] = self.tris[t];
        if self.idx[a] == self.idx[b] || self.idx[b] == self.idx[c] || self.idx[c] == self.idx[a] {
            return true;
        }
        let (pa, pb, pc) = (self.pos[a], self.pos[b], self.pos[c]);
        let lc = (pa - pb).length_squared();
        let la = (pb - pc).length_squared();
        let lb = (pc - pa).length_squared();
        if la.max(lb).max(lc).sqrt() <= CONFUSION_TOLERANCE_MM {
            return false;
        }
        if !((pb - pa).cross(pc - pa).length() > 0.0) {
            return true;
        }
        let third = 1.0 / 3.0;
        let mut samples: Vec<[f64; 3]> = vec![[third, third, third]];
        if !self.is_constraint(a, b) {
            samples.push([0.5, 0.5, 0.0]);
        }
        if !self.is_constraint(b, c) {
            samples.push([0.0, 0.5, 0.5]);
        }
        if !self.is_constraint(c, a) {
            samples.push([0.5, 0.0, 0.5]);
        }
        let (wa, wb, wc) = (la * (lb + lc - la), lb * (lc + la - lb), lc * (la + lb - lc));
        let total = wa + wb + wc;
        if total > 0.0 && wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
            samples.push([wa / total, wb / total, wc / total]);
        }
        for bary in samples {
            if self.sample_error(bary, tri, surf) > deflection.linear {
                return true;
            }
        }
        let uc = (
            (self.uv[a].0 + self.uv[b].0 + self.uv[c].0) / 3.0,
            (self.uv[a].1 + self.uv[b].1 + self.uv[c].1) / 3.0,
        );
        if self.ruled {
            return [a, b, c]
                .iter()
                .any(|&vertex| (self.uv[vertex].0 - uc.0).abs() > deflection.angular);
        }
        if let Some(nc) = surf.normal(uc.0, uc.1) {
            for vertex in [a, b, c] {
                if let Some(nv) = surf.normal(self.uv[vertex].0, self.uv[vertex].1) {
                    if angle_between(nv, nc) > deflection.angular {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Structured initial triangulation for axis-aligned rectangular domains.
///
/// Ear clipping followed by Delaunay legalization degenerates on long thin
/// strips (for example a multi-turn helical thread face in uv space): ear
/// clipping yields long fans and legalization then performs an enormous
/// number of flips. For a rectangle whose left and right sides are single
/// edges, zipping the bottom and top chains yields a valid, well-shaped
/// start. Returns `None` when the polygon is ineligible or the result fails
/// validation; the caller then falls back to ear clipping.
fn strip_triangulation(sc: &[Point2], polygon: &[usize]) -> Option<Vec<[usize; 3]>> {
    let n = polygon.len();
    if n < 4 {
        return None;
    }
    let pts: Vec<Point2> = polygon.iter().map(|&i| sc[i]).collect();
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in &pts {
        if !(p.x.is_finite() && p.y.is_finite()) {
            return None;
        }
        x0 = x0.min(p.x);
        x1 = x1.max(p.x);
        y0 = y0.min(p.y);
        y1 = y1.max(p.y);
    }
    let (w, h) = (x1 - x0, y1 - y0);
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let tol = crate::tolerance::STRIP_RELATIVE_TOLERANCE * w.max(h);
    // Side classification per vertex: bit0 left, bit1 right, bit2 bottom, bit3 top.
    let mask = |p: Point2| -> u8 {
        let mut m = 0u8;
        if (p.x - x0).abs() <= tol {
            m |= 1;
        }
        if (x1 - p.x).abs() <= tol {
            m |= 2;
        }
        if (p.y - y0).abs() <= tol {
            m |= 4;
        }
        if (y1 - p.y).abs() <= tol {
            m |= 8;
        }
        m
    };
    let masks: Vec<u8> = pts.iter().map(|&p| mask(p)).collect();
    if masks.iter().any(|&m| m == 0) {
        return None;
    }
    // Locate the bottom-left corner as the walk start.
    let corner = |m: u8, a: u8, b: u8| m & a != 0 && m & b != 0;
    let start = (0..n).find(|&i| corner(masks[i], 1, 4))?;
    let at = |k: usize| (start + k) % n;
    // Bottom chain: from bottom-left until the bottom-right corner.
    let mut k = 0usize;
    let mut bottom = vec![at(0)];
    loop {
        k += 1;
        if k >= n {
            return None;
        }
        let i = at(k);
        if masks[i] & 4 == 0 {
            return None;
        }
        bottom.push(i);
        if corner(masks[i], 2, 4) {
            break;
        }
    }
    // Right side: must go directly to the top-right corner.
    k += 1;
    if k >= n {
        return None;
    }
    let tr = at(k);
    if !corner(masks[tr], 2, 8) {
        return None;
    }
    // Top chain: from top-right until the top-left corner.
    let mut top_rev = vec![tr];
    loop {
        k += 1;
        if k >= n {
            return None;
        }
        let i = at(k);
        if masks[i] & 8 == 0 {
            return None;
        }
        top_rev.push(i);
        if corner(masks[i], 1, 8) {
            break;
        }
    }
    // Left side: must close directly back onto the start.
    if k + 1 != n {
        return None;
    }
    let strictly = |chain: &[usize], increasing: bool| {
        chain.windows(2).all(|w| {
            let (a, b) = (pts[w[0]].x, pts[w[1]].x);
            if increasing {
                b > a
            } else {
                b < a
            }
        })
    };
    if !strictly(&bottom, true) || !strictly(&top_rev, false) {
        return None;
    }
    let a: Vec<usize> = bottom;
    let b: Vec<usize> = top_rev.into_iter().rev().collect();
    let (mut i, mut j) = (0usize, 0usize);
    let mut out: Vec<[usize; 3]> = Vec::with_capacity(n - 2);
    while i + 1 < a.len() || j + 1 < b.len() {
        let take_bottom = if j + 1 == b.len() {
            true
        } else if i + 1 == a.len() {
            false
        } else {
            pts[a[i + 1]].x <= pts[b[j + 1]].x
        };
        if take_bottom {
            out.push([a[i], a[i + 1], b[j]]);
            i += 1;
        } else {
            out.push([a[i], b[j + 1], b[j]]);
            j += 1;
        }
    }
    if out.len() != n - 2 {
        return None;
    }
    if out
        .iter()
        .any(|t| orient2d(pts[t[0]], pts[t[1]], pts[t[2]]) != Sign::Positive)
    {
        return None;
    }
    // Every polygon boundary edge must be used by exactly one triangle.
    let mut counts: BTreeMap<(usize, usize), u32> = BTreeMap::new();
    for t in &out {
        for (p, q) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *counts.entry((p.min(q), p.max(q))).or_insert(0) += 1;
        }
    }
    for e in 0..n {
        let (p, q) = (e, (e + 1) % n);
        if counts.get(&(p.min(q), p.max(q))) != Some(&1) {
            return None;
        }
    }
    // Map local indices back to the caller's vertex ids.
    Some(
        out.into_iter()
            .map(|t| [polygon[t[0]], polygon[t[1]], polygon[t[2]]])
            .collect(),
    )
}

/// Triangulate one face and return its triangles over shared vertex indices.
fn mesh_face(
    topology: &Topology,
    table: &EdgeTable,
    pool: &mut Pool,
    face: Shape,
    deflection: Deflection,
) -> Result<Vec<[u32; 3]>, BrepMeshError> {
    let bad = |reason: String| BrepMeshError::BadTrim {
        face: face.id(),
        reason,
    };
    let surf = surface_for(topology, face)?;
    let outer_wire = topology
        .face_outer_wire(face)
        .ok_or_else(|| bad("face has no outer wire".to_string()))?;
    let inner_wires: Vec<Shape> = topology
        .face_inner_wires(face)
        .map(|wires| wires.to_vec())
        .unwrap_or_default();

    let outer_points = build_loop(topology, table, face, outer_wire).map_err(&bad)?;
    let mut outer = loop_nodes(&surf, pool, outer_points, deflection).map_err(&bad)?;
    let (su, sv) = local_scales(&surf, &outer);
    let mut holes: Vec<Vec<Node>> = Vec::with_capacity(inner_wires.len());
    for wire in &inner_wires {
        let points = build_loop(topology, table, face, *wire).map_err(&bad)?;
        let mut hole = loop_nodes(&surf, pool, points, deflection).map_err(&bad)?;
        if !shift_hole(&outer, &mut hole, surf.periodic) {
            return Err(bad("inner loop lies outside the outer loop".to_string()));
        }
        holes.push(hole);
    }

    let outer_area = scaled_area(&outer, su, sv);
    if !(outer_area != 0.0 && outer_area.is_finite()) {
        return Err(bad("outer loop encloses no area".to_string()));
    }
    if outer_area < 0.0 {
        outer.reverse();
    }
    for hole in &mut holes {
        let area = scaled_area(hole, su, sv);
        if !(area != 0.0 && area.is_finite()) {
            return Err(bad("inner loop encloses no area".to_string()));
        }
        if area > 0.0 {
            hole.reverse();
        }
    }

    // Vertex arrays: outer loop first, then each hole.
    let mut tri = Tri2 {
        sc: Vec::new(),
        uv: Vec::new(),
        idx: Vec::new(),
        pos: Vec::new(),
        tris: Vec::new(),
        alive: Vec::new(),
        edge_tri: BTreeMap::new(),
        constraints: BTreeSet::new(),
        scale: (su, sv),
        ruled: matches!(surf.geom, SurfaceGeom::Cylinder(_) | SurfaceGeom::Cone(_)),
    };
    let mut loops: Vec<Vec<usize>> = Vec::with_capacity(1 + holes.len());
    for nodes in std::iter::once(&outer).chain(holes.iter()) {
        let mut ids = Vec::with_capacity(nodes.len());
        for node in nodes {
            ids.push(tri.sc.len());
            tri.sc.push(Point2::new(node.uv.0 * su, node.uv.1 * sv));
            tri.uv.push(node.uv);
            tri.idx.push(node.idx);
            tri.pos.push(node.pos);
        }
        for i in 0..ids.len() {
            let (a, b) = (ids[i], ids[(i + 1) % ids.len()]);
            tri.constraints.insert((a.min(b), a.max(b)));
        }
        loops.push(ids);
    }
    let outer_ids = loops[0].clone();
    let hole_ids: Vec<Vec<usize>> = loops[1..].to_vec();
    let polygon = merge_holes(&tri.sc, outer_ids, &hole_ids).map_err(&bad)?;
    let strip = if holes.is_empty() {
        strip_triangulation(&tri.sc, &polygon)
    } else {
        None
    };
    let initial = match strip {
        Some(triangles) => triangles,
        None => ear_clip(&tri.sc, &polygon).map_err(&bad)?,
    };
    for [a, b, c] in initial {
        tri.add_tri(a, b, c);
    }
    if tri.ruled {
        tri.weigh_by_ruling();
    }
    let all_edges: Vec<(usize, usize)> = tri
        .tris
        .iter()
        .flat_map(|&[a, b, c]| [(a, b), (b, c), (c, a)])
        .collect();
    let mut fresh = Vec::new();
    tri.legalize(all_edges, &mut fresh);
    fresh.clear();

    if !surf.plane {
        let mut work: Vec<usize> = (0..tri.tris.len()).rev().collect();
        let mut inserted = 0usize;
        while let Some(t) = work.pop() {
            if !tri.alive[t] {
                continue;
            }
            if inserted >= MAX_REFINE_POINTS {
                break;
            }
            if !tri.is_bad(t, &surf, deflection) {
                continue;
            }
            let [a, b, c] = tri.tris[t];
            let p = Point2::new(
                (tri.sc[a].x + tri.sc[b].x + tri.sc[c].x) / 3.0,
                (tri.sc[a].y + tri.sc[b].y + tri.sc[c].y) / 3.0,
            );
            if orient2d(tri.sc[a], tri.sc[b], p) != Sign::Positive
                || orient2d(tri.sc[b], tri.sc[c], p) != Sign::Positive
                || orient2d(tri.sc[c], tri.sc[a], p) != Sign::Positive
            {
                continue;
            }
            let uv = (p.x / su, p.y / sv);
            let pos = surf.world(uv.0, uv.1);
            if !pos.is_finite() {
                continue;
            }
            let idx = pool.push(pos);
            tri.insert(t, p, idx, pos, &mut fresh);
            inserted += 1;
            work.extend(fresh.drain(..));
        }
    }

    // Wind by the surface normal, then by the face orientation.
    let mut score = 0.0f64;
    let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(tri.tris.len());
    for (t, &[a, b, c]) in tri.tris.iter().enumerate() {
        if !tri.alive[t] {
            continue;
        }
        let (ia, ib, ic) = (tri.idx[a], tri.idx[b], tri.idx[c]);
        if ia == ib || ib == ic || ic == ia {
            continue;
        }
        let area_normal = (tri.pos[b] - tri.pos[a]).cross(tri.pos[c] - tri.pos[a]);
        let uc = (
            (tri.uv[a].0 + tri.uv[b].0 + tri.uv[c].0) / 3.0,
            (tri.uv[a].1 + tri.uv[b].1 + tri.uv[c].1) / 3.0,
        );
        if let Some(n) = surf.normal(uc.0, uc.1) {
            score += area_normal.dot(n);
        }
        triangles.push([ia, ib, ic]);
    }
    let mut flip = score < 0.0;
    if face.orientation().is_reversed() {
        flip = !flip;
    }
    if flip {
        for triangle in &mut triangles {
            triangle.swap(1, 2);
        }
    }
    Ok(triangles)
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    fn pts_from(coords: &[(f64, f64)]) -> (Vec<Point2>, Vec<usize>) {
        let sc: Vec<Point2> = coords.iter().map(|&(x, y)| Point2::new(x, y)).collect();
        let poly: Vec<usize> = (0..sc.len()).collect();
        (sc, poly)
    }

    /// CCW rectangle from bottom-left with the given interior chain x values.
    fn rect(w: f64, h: f64, bottom: &[f64], top: &[f64]) -> Vec<(f64, f64)> {
        let mut c = vec![(0.0, 0.0)];
        c.extend(bottom.iter().map(|&x| (x, 0.0)));
        c.push((w, 0.0));
        c.push((w, h));
        c.extend(top.iter().rev().map(|&x| (x, h)));
        c.push((0.0, h));
        c
    }

    fn check_valid(sc: &[Point2], poly: &[usize], tris: &[[usize; 3]], area: f64) {
        assert_eq!(tris.len(), poly.len() - 2);
        let mut sum = 0.0;
        let mut counts: BTreeMap<(usize, usize), u32> = BTreeMap::new();
        for t in tris {
            let (a, b, c) = (sc[t[0]], sc[t[1]], sc[t[2]]);
            assert_eq!(orient2d(a, b, c), Sign::Positive);
            sum += 0.5 * ((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y));
            for (p, q) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *counts.entry((p.min(q), p.max(q))).or_insert(0) += 1;
            }
        }
        for e in 0..poly.len() {
            let (p, q) = (poly[e], poly[(e + 1) % poly.len()]);
            assert_eq!(counts.get(&(p.min(q), p.max(q))), Some(&1));
        }
        assert!((sum - area).abs() <= 1e-9 * area);
    }

    #[test]
    fn uneven_rectangle() {
        let c = rect(10.0, 3.0, &[1.0, 2.5, 3.1, 5.0, 7.7, 9.0], &[2.2, 6.6]);
        let (sc, poly) = pts_from(&c);
        let t = strip_triangulation(&sc, &poly).expect("eligible");
        check_valid(&sc, &poly, &t, 30.0);
    }

    #[test]
    fn long_thin_strip() {
        let bottom: Vec<f64> = (1..3000)
            .map(|i| i as f64 * (2000.0 / 3000.0) + 0.0001 * ((i * 7) % 13) as f64)
            .collect();
        let top: Vec<f64> = (1..2500)
            .map(|i| i as f64 * (2000.0 / 2500.0) + 0.0002 * ((i * 5) % 11) as f64)
            .collect();
        let c = rect(2000.0, 1.0, &bottom, &top);
        let (sc, poly) = pts_from(&c);
        let t = strip_triangulation(&sc, &poly).expect("eligible");
        check_valid(&sc, &poly, &t, 2000.0);
    }

    #[test]
    fn non_rectangles_rejected() {
        let (sc, poly) = pts_from(&[(0.0, 0.0), (4.0, 0.0), (3.0, 2.0), (1.0, 2.0)]);
        assert!(strip_triangulation(&sc, &poly).is_none());
        let (sc, poly) = pts_from(&[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 1.0),
            (1.0, 1.0),
            (1.0, 3.0),
            (0.0, 3.0),
        ]);
        assert!(strip_triangulation(&sc, &poly).is_none());
    }

    #[test]
    fn side_intermediate_vertex_rejected() {
        let (sc, poly) = pts_from(&[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 1.0),
            (4.0, 2.0),
            (0.0, 2.0),
        ]);
        assert!(strip_triangulation(&sc, &poly).is_none());
    }

    #[test]
    fn cw_and_non_monotone_rejected() {
        let mut c = rect(10.0, 3.0, &[2.0, 5.0], &[4.0]);
        c.reverse();
        let (sc, poly) = pts_from(&c);
        assert!(strip_triangulation(&sc, &poly).is_none());
        let c = rect(10.0, 3.0, &[5.0, 2.0], &[4.0]);
        let (sc, poly) = pts_from(&c);
        assert!(strip_triangulation(&sc, &poly).is_none());
    }

    #[test]
    fn rotated_start() {
        let c = rect(10.0, 3.0, &[2.0, 5.0, 8.0], &[4.0, 6.0]);
        let n = c.len();
        for shift in 0..n {
            let rot: Vec<(f64, f64)> = (0..n).map(|k| c[(k + shift) % n]).collect();
            let (sc, poly) = pts_from(&rot);
            let t = strip_triangulation(&sc, &poly).expect("eligible");
            check_valid(&sc, &poly, &t, 30.0);
        }
    }

    struct Helix;
    impl TopoCurve for Helix {
        fn point_at(&self, t: f64) -> Point3 {
            Point3::new(5.0 * (TAU * t).cos(), 5.0 * (TAU * t).sin(), 2.0 * t)
        }
    }

    struct Line;
    impl TopoCurve for Line {
        fn point_at(&self, t: f64) -> Point3 {
            Point3::new(t, 2.0 * t, 0.0)
        }
    }

    #[test]
    fn handle_sampling_not_aliased() {
        let pts = sample_handle(&Helix, (0.0, 8.0), 0.01, 0.1);
        assert!(pts.len() > 100, "got {}", pts.len());
        let line = sample_handle(&Line, (0.0, 1.0), 0.01, 0.1);
        assert_eq!(line.len(), 1 + (1 << HANDLE_MIN_DEPTH));
    }
}
