//! Face meshing with linear and angular deflection (R1).
//!
//! The mesher is shared-edge aware: every edge is sampled once for the active
//! [`Deflection`] policy and every incident face reuses those vertex indices.
//! Planar faces are triangulated by a convex fan or ear clipping with hole
//! bridges; parametric faces (plane, cylinder, sphere, torus, NURBS, ...) are
//! meshed by adaptive tensor grid refinement until the chordal and normal
//! deviation bounds hold.
//!
//! Tolerance policy: all thresholds come from [`crate::tolerance`].

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;
use std::sync::Arc;

use crate::analysis::{sample_curve_with_policy, SampleCurve};
use crate::curves::Line;
use crate::math::{Point2, Point3, Vector3};
use crate::surfaces::Surface as ParametricSurface;
use crate::tolerance::{
    ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM,
};

/// Erased curve handle used by mesh edges. All existing curve types implement
/// [`SampleCurve`].
pub type MeshCurve = Arc<dyn SampleCurve>;

/// Erased parametric surface handle used by parametric faces.
pub type MeshSurface = Arc<dyn ParametricSurface>;

/// Linear and angular display deflection policy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deflection {
    /// Maximum chordal deviation in millimetres.
    pub linear: f64,
    /// Maximum normal/tangent deviation in radians.
    pub angular: f64,
}

impl Deflection {
    /// Construct a deflection policy, clamping non-positive linear values to
    /// [`LINEAR_TOLERANCE_MM`] and non-positive angular values to a full turn.
    pub fn new(linear: f64, angular: f64) -> Self {
        let linear = if linear.is_finite() && linear > 0.0 {
            linear.max(LINEAR_TOLERANCE_MM)
        } else {
            LINEAR_TOLERANCE_MM
        };
        let angular = if angular.is_finite() && angular > 0.0 {
            angular.max(ANGULAR_TOLERANCE_RAD)
        } else {
            TAU
        };
        Self { linear, angular }
    }
}

/// A curve edge and its parameter range.
#[derive(Clone)]
pub struct EdgeInput {
    /// Stable edge identifier used by [`EdgeRef`] and `Mesh::edge_polylines`.
    pub id: u32,
    /// Edge curve.
    pub curve: MeshCurve,
    /// Parameter range `(t_min, t_max)`.
    pub range: (f64, f64),
}

impl EdgeInput {
    /// Build an edge from any concrete [`SampleCurve`] type.
    pub fn new<C: SampleCurve + 'static>(id: u32, curve: C, range: (f64, f64)) -> Self {
        Self {
            id,
            curve: Arc::new(curve),
            range,
        }
    }

    /// Build an edge from an existing erased curve handle.
    pub fn from_arc(id: u32, curve: MeshCurve, range: (f64, f64)) -> Self {
        Self { id, curve, range }
    }
}

/// Oriented reference to a shared edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EdgeRef {
    /// Edge identifier.
    pub edge: u32,
    /// True when the face traverses the edge opposite to its curve direction.
    pub reversed: bool,
}

impl EdgeRef {
    /// Forward traversal of `edge`.
    pub const fn forward(edge: u32) -> Self {
        Self {
            edge,
            reversed: false,
        }
    }

    /// Reversed traversal of `edge`.
    pub const fn reversed(edge: u32) -> Self {
        Self {
            edge,
            reversed: true,
        }
    }
}

/// Rectangular parameter domain of a parametric face patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceDomain {
    /// `u` parameter interval.
    pub u: (f64, f64),
    /// `v` parameter interval.
    pub v: (f64, f64),
    /// True when the `u` endpoints represent the same seam.
    pub periodic_u: bool,
    /// True when the `v` endpoints represent the same seam.
    pub periodic_v: bool,
}

impl SurfaceDomain {
    /// Construct a finite, non-degenerate rectangular domain.
    pub fn new(u: (f64, f64), v: (f64, f64)) -> Option<Self> {
        if u.0.is_finite()
            && u.1.is_finite()
            && v.0.is_finite()
            && v.1.is_finite()
            && u.1 > u.0
            && v.1 > v.0
        {
            Some(Self {
                u,
                v,
                periodic_u: false,
                periodic_v: false,
            })
        } else {
            None
        }
    }

    /// Mark whether the domain endpoints are periodic seams.
    pub const fn periodic(mut self, periodic_u: bool, periodic_v: bool) -> Self {
        self.periodic_u = periodic_u;
        self.periodic_v = periodic_v;
        self
    }

    /// Read a finite rectangular domain from a surface.
    pub fn from_surface<S: ParametricSurface + ?Sized>(surface: &S) -> Option<Self> {
        let (u, v) = surface.domain();
        Self::new(u, v)
    }
}

/// Face description supplied to the mesher.
#[derive(Clone)]
pub enum FaceInput {
    /// Planar face bounded by one outer loop and optional hole loops.
    Planar {
        /// Face identifier stored in `Mesh::face_ids`.
        id: u32,
        /// Outer loop in counter-clockwise winding relative to the face normal.
        outer: Vec<EdgeRef>,
        /// Inner hole loops.
        holes: Vec<Vec<EdgeRef>>,
    },
    /// Parametric surface patch meshed on its rectangular parameter domain.
    Parametric {
        /// Face identifier stored in `Mesh::face_ids`.
        id: u32,
        /// Parametric surface.
        surface: MeshSurface,
        /// Rectangular parameter domain.
        domain: SurfaceDomain,
        /// Optional boundary loops whose edge samples are reused.
        boundaries: Vec<Vec<EdgeRef>>,
    },
}

impl FaceInput {
    /// Planar face without holes.
    pub fn planar(id: u32, outer: Vec<EdgeRef>) -> Self {
        Self::Planar {
            id,
            outer,
            holes: Vec::new(),
        }
    }

    /// Planar face with inner hole loops.
    pub fn planar_with_holes(id: u32, outer: Vec<EdgeRef>, holes: Vec<Vec<EdgeRef>>) -> Self {
        Self::Planar { id, outer, holes }
    }

    /// Parametric face from a concrete surface type.
    pub fn parametric<S: ParametricSurface + 'static>(
        id: u32,
        surface: S,
        domain: SurfaceDomain,
    ) -> Self {
        Self::Parametric {
            id,
            surface: Arc::new(surface),
            domain,
            boundaries: Vec::new(),
        }
    }

    /// Parametric face from an erased surface handle.
    pub fn parametric_arc(id: u32, surface: MeshSurface, domain: SurfaceDomain) -> Self {
        Self::Parametric {
            id,
            surface,
            domain,
            boundaries: Vec::new(),
        }
    }

    /// Attach shared boundary loops to a parametric face.
    pub fn with_boundaries(mut self, boundaries: Vec<Vec<EdgeRef>>) -> Self {
        if let Self::Parametric {
            boundaries: current,
            ..
        } = &mut self
        {
            *current = boundaries;
        }
        self
    }

    /// Face identifier.
    pub fn id(&self) -> u32 {
        match self {
            Self::Planar { id, .. } | Self::Parametric { id, .. } => *id,
        }
    }
}

/// Minimum face count before [`MeshInput::build`] dispatches planar face
/// tessellation across worker threads using `std::thread::scope`.
pub const PARALLEL_FACE_THRESHOLD: usize = 16;

/// Complete mesh input: deflection policy, shared edges and faces.
#[derive(Clone)]
pub struct MeshInput {
    /// Deflection policy.
    pub deflection: Deflection,
    /// Shared edges.
    pub edges: Vec<EdgeInput>,
    /// Faces to mesh.
    pub faces: Vec<FaceInput>,
}

impl MeshInput {
    /// Construct an empty mesh input for `deflection`.
    pub fn new(deflection: Deflection) -> Self {
        Self {
            deflection,
            edges: Vec::new(),
            faces: Vec::new(),
        }
    }

    /// Add an edge.
    pub fn edge(mut self, edge: EdgeInput) -> Self {
        self.edges.push(edge);
        self
    }

    /// Add a face.
    pub fn face(mut self, face: FaceInput) -> Self {
        self.faces.push(face);
        self
    }

    /// Mesh all faces using the shared edge samples.
    pub fn build(&self) -> Mesh {
        self.build_with_parallel_threshold(PARALLEL_FACE_THRESHOLD)
    }

    /// Mesh all faces using `std::thread::scope` when `self.faces.len() >= threshold`,
    /// merging per-face results in canonical face order so serial and parallel runs
    /// produce byte-identical buffers.
    pub fn build_with_parallel_threshold(&self, threshold: usize) -> Mesh {
        let tolerance = CONFUSION_TOLERANCE_MM;
        let mut pool = VertexPool::new(tolerance);
        let mut edge_polylines: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut edges_by_id: BTreeMap<u32, &EdgeInput> = BTreeMap::new();

        for edge in &self.edges {
            edges_by_id.insert(edge.id, edge);
            let samples = sample_curve_with_policy(
                &*edge.curve,
                edge.range,
                self.deflection.linear,
                self.deflection.angular,
            );
            let indices: Vec<u32> = samples.into_iter().map(|point| pool.add(point)).collect();
            edge_polylines.insert(edge.id, indices);
        }

        let mut precomputed_planar: Vec<Option<Vec<[u32; 3]>>> = vec![None; self.faces.len()];
        let planar_jobs: Vec<(usize, &[EdgeRef], &[Vec<EdgeRef>])> = self
            .faces
            .iter()
            .enumerate()
            .filter_map(|(face_idx, face)| match face {
                FaceInput::Planar { outer, holes, .. } => {
                    Some((face_idx, outer.as_slice(), holes.as_slice()))
                }
                FaceInput::Parametric { .. } => None,
            })
            .collect();

        if self.faces.len() >= threshold && planar_jobs.len() >= 2 {
            let workers = std::thread::available_parallelism()
                .map_or(1, |count| count.get())
                .min(planar_jobs.len());
            if workers > 1 {
                let chunk_size = planar_jobs.len().div_ceil(workers);
                let edge_points = &pool.points;
                let edge_map = &edge_polylines;
                let worker_results: Vec<Vec<(usize, Vec<[u32; 3]>)>> =
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = planar_jobs
                            .chunks(chunk_size)
                            .map(|chunk| {
                                scope.spawn(move || {
                                    chunk
                                        .iter()
                                        .map(|&(face_idx, outer, holes)| {
                                            (
                                                face_idx,
                                                mesh_planar_face_triangles(
                                                    outer,
                                                    holes,
                                                    edge_map,
                                                    edge_points,
                                                ),
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|handle| handle.join().expect("planar face meshing worker panicked"))
                            .collect()
                    });
                for batch in worker_results {
                    for (face_idx, face_triangles) in batch {
                        precomputed_planar[face_idx] = Some(face_triangles);
                    }
                }
            }
        }

        let mut triangles: Vec<[u32; 3]> = Vec::new();
        let mut face_ids: Vec<u32> = Vec::new();

        for (face_idx, face) in self.faces.iter().enumerate() {
            match face {
                FaceInput::Planar { id, outer, holes } => {
                    let face_triangles = precomputed_planar[face_idx].take().unwrap_or_else(|| {
                        mesh_planar_face_triangles(outer, holes, &edge_polylines, &pool.points)
                    });
                    for triangle in face_triangles {
                        triangles.push(triangle);
                        face_ids.push(*id);
                    }
                }
                FaceInput::Parametric {
                    id,
                    surface,
                    domain,
                    boundaries,
                } => mesh_parametric_face(
                    *id,
                    &**surface,
                    *domain,
                    boundaries,
                    &self.deflection,
                    &edges_by_id,
                    &edge_polylines,
                    &mut pool,
                    &mut triangles,
                    &mut face_ids,
                ),
            }
        }

        let mut mesh = Mesh {
            vertices: pool.points,
            normals: Vec::new(),
            triangles,
            face_ids,
            edge_polylines,
        };
        mesh.recompute_normals();
        mesh
    }
}

/// Triangulated display mesh with per-vertex normals and shared edge indices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    /// Vertex positions.
    pub vertices: Vec<Point3>,
    /// Unit vertex normals, parallel to `vertices`.
    pub normals: Vec<Vector3>,
    /// Triangle vertex indices, counter-clockwise when viewed from outside.
    pub triangles: Vec<[u32; 3]>,
    /// Face identifier per triangle, parallel to `triangles`.
    pub face_ids: Vec<u32>,
    /// Sampled shared edge polylines as vertex indices.
    pub edge_polylines: BTreeMap<u32, Vec<u32>>,
}

/// Counts of edges violating closed-manifold topology in a triangle mesh.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatertightCheck {
    /// Undirected edges referenced by exactly one triangle.
    pub boundary_edges: usize,
    /// Undirected edges referenced by three or more triangles.
    pub non_manifold_edges: usize,
    /// Two-triangle edges traversed in the same direction.
    pub inconsistent_edges: usize,
}

impl WatertightCheck {
    /// True when every edge is shared by exactly two oppositely oriented
    /// triangles and no boundary or non-manifold edges exist.
    pub const fn is_watertight(&self) -> bool {
        self.boundary_edges == 0 && self.non_manifold_edges == 0 && self.inconsistent_edges == 0
    }
}

impl Mesh {
    /// Check closed-manifold edge topology.
    pub fn watertight_check(&self) -> WatertightCheck {
        #[derive(Default)]
        struct EdgeUse {
            count: usize,
            forward: usize,
            backward: usize,
        }
        let mut edges: BTreeMap<(u32, u32), EdgeUse> = BTreeMap::new();
        for triangle in &self.triangles {
            let indices = *triangle;
            for (a, b) in [
                (indices[0], indices[1]),
                (indices[1], indices[2]),
                (indices[2], indices[0]),
            ] {
                if a == b {
                    continue;
                }
                let (key, forward) = if a < b { ((a, b), true) } else { ((b, a), false) };
                let entry = edges.entry(key).or_default();
                entry.count += 1;
                if forward {
                    entry.forward += 1;
                } else {
                    entry.backward += 1;
                }
            }
        }
        let mut check = WatertightCheck::default();
        for entry in edges.values() {
            match entry.count {
                0 => {}
                1 => check.boundary_edges += 1,
                2 => {
                    if entry.forward != 1 || entry.backward != 1 {
                        check.inconsistent_edges += 1;
                    }
                }
                _ => check.non_manifold_edges += 1,
            }
        }
        check
    }

    /// Convenience wrapper around [`Self::watertight_check`].
    pub fn is_watertight(&self) -> bool {
        self.watertight_check().is_watertight()
    }

    /// Recompute area-weighted vertex normals from the triangles.
    pub fn recompute_normals(&mut self) {
        let mut accumulators = vec![Vector3::ZERO; self.vertices.len()];
        for triangle in &self.triangles {
            let [ia, ib, ic] = *triangle;
            let (a, b, c) = (ia as usize, ib as usize, ic as usize);
            if a >= self.vertices.len() || b >= self.vertices.len() || c >= self.vertices.len() {
                continue;
            }
            let normal = (self.vertices[b] - self.vertices[a])
                .cross(self.vertices[c] - self.vertices[a]);
            if !normal.is_finite() {
                continue;
            }
            accumulators[a] += normal;
            accumulators[b] += normal;
            accumulators[c] += normal;
        }
        self.normals = accumulators
            .into_iter()
            .map(|normal| {
                normal
                    .normalize()
                    .map(|direction| direction.as_vector())
                    .unwrap_or(Vector3::Z)
            })
            .collect();
    }

    /// Geometric unit normal of triangle `index`.
    pub fn triangle_normal(&self, index: usize) -> Option<Vector3> {
        let triangle = *self.triangles.get(index)?;
        let a = *self.vertices.get(triangle[0] as usize)?;
        let b = *self.vertices.get(triangle[1] as usize)?;
        let c = *self.vertices.get(triangle[2] as usize)?;
        (b - a).cross(c - a).normalize().map(|d| d.as_vector())
    }

    /// Positions along an edge polyline.
    pub fn edge_points(&self, edge_id: u32) -> Option<Vec<Point3>> {
        let indices = self.edge_polylines.get(&edge_id)?;
        let mut points = Vec::with_capacity(indices.len());
        for &index in indices {
            points.push(*self.vertices.get(index as usize)?);
        }
        Some(points)
    }

    /// Triangle indices belonging to `face_id`, in construction order.
    pub fn face_triangles(&self, face_id: u32) -> Vec<usize> {
        self.face_ids
            .iter()
            .enumerate()
            .filter_map(|(index, id)| (*id == face_id).then_some(index))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Shared vertex pool
// ---------------------------------------------------------------------------

struct VertexPool {
    points: Vec<Point3>,
    cells: BTreeMap<(i64, i64, i64), Vec<u32>>,
    tolerance: f64,
}

impl VertexPool {
    fn new(tolerance: f64) -> Self {
        Self {
            points: Vec::new(),
            cells: BTreeMap::new(),
            tolerance,
        }
    }

    fn cell_key(&self, point: Point3) -> (i64, i64, i64) {
        let scale = self.tolerance;
        (
            (point.x / scale).floor() as i64,
            (point.y / scale).floor() as i64,
            (point.z / scale).floor() as i64,
        )
    }

    fn add(&mut self, point: Point3) -> u32 {
        let (cx, cy, cz) = self.cell_key(point);
        let mut best: Option<u32> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(indices) = self.cells.get(&(cx + dx, cy + dy, cz + dz)) {
                        for &index in indices {
                            if self.points[index as usize].distance(point) <= self.tolerance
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
        self.points.push(point);
        self.cells
            .entry((cx, cy, cz))
            .or_default()
            .push(index);
        index
    }
}

// ---------------------------------------------------------------------------
// Planar face meshing
// ---------------------------------------------------------------------------

fn mesh_planar_face_triangles(
    outer_refs: &[EdgeRef],
    hole_refs: &[Vec<EdgeRef>],
    edge_polylines: &BTreeMap<u32, Vec<u32>>,
    points: &[Point3],
) -> Vec<[u32; 3]> {
    let Some(outer) = assemble_loop(outer_refs, edge_polylines) else {
        return Vec::new();
    };
    let mut holes = Vec::with_capacity(hole_refs.len());
    for refs in hole_refs {
        if let Some(hole) = assemble_loop(refs, edge_polylines) {
            holes.push(hole);
        }
    }

    let outer_points: Vec<Point3> = outer.iter().map(|&index| points[index as usize]).collect();
    if outer_points.len() < 3 {
        return Vec::new();
    }
    let origin = outer_points[0];
    let mut normal = Vector3::ZERO;
    let count = outer_points.len();
    for index in 0..count {
        let a = outer_points[index] - origin;
        let b = outer_points[(index + 1) % count] - origin;
        normal += a.cross(b);
    }
    let Some(normal_direction) = normal.normalize() else {
        return Vec::new();
    };
    let u_axis = crate::curves::default_x_axis(normal_direction).as_vector();
    let v_axis = normal_direction.as_vector().cross(u_axis);
    let project = |point: Point3| -> Point2 {
        let offset = point - origin;
        Point2::new(offset.dot(u_axis), offset.dot(v_axis))
    };

    let mut outer_vertices: Vec<PolyVertex> = outer
        .iter()
        .map(|&index| PolyVertex {
            point: project(points[index as usize]),
            id: index,
        })
        .collect();
    if signed_area(&outer_vertices) < 0.0 {
        outer_vertices.reverse();
    }
    let mut hole_vertices: Vec<Vec<PolyVertex>> = holes
        .iter()
        .map(|hole| {
            let mut loop_vertices: Vec<PolyVertex> = hole
                .iter()
                .map(|&index| PolyVertex {
                    point: project(points[index as usize]),
                    id: index,
                })
                .collect();
            if signed_area(&loop_vertices) > 0.0 {
                loop_vertices.reverse();
            }
            loop_vertices
        })
        .collect();
    hole_vertices.retain(|hole| hole.len() >= 3);

    let area_tolerance = LINEAR_TOLERANCE_MM * LINEAR_TOLERANCE_MM;
    let emitted: Vec<[u32; 3]> = if hole_vertices.is_empty() && is_convex(&outer_vertices, area_tolerance)
    {
        let mut result = Vec::with_capacity(outer_vertices.len().saturating_sub(2));
        for index in 1..outer_vertices.len().saturating_sub(1) {
            result.push([
                outer_vertices[0].id,
                outer_vertices[index].id,
                outer_vertices[index + 1].id,
            ]);
        }
        result
    } else {
        triangulate_with_holes(&outer_vertices, &hole_vertices, area_tolerance)
    };

    let mut filtered = Vec::with_capacity(emitted.len());
    for triangle in emitted {
        if triangle[0] == triangle[1] || triangle[1] == triangle[2] || triangle[2] == triangle[0] {
            continue;
        }
        let a = points[triangle[0] as usize];
        let b = points[triangle[1] as usize];
        let c = points[triangle[2] as usize];
        if (b - a).cross(c - a).length() <= area_tolerance {
            continue;
        }
        filtered.push(triangle);
    }
    filtered
}

fn assemble_loop(refs: &[EdgeRef], edge_polylines: &BTreeMap<u32, Vec<u32>>) -> Option<Vec<u32>> {
    let mut sequence: Vec<u32> = Vec::new();
    for reference in refs {
        let polyline = edge_polylines.get(&reference.edge)?;
        if polyline.is_empty() {
            continue;
        }
        if reference.reversed {
            for &index in polyline.iter().rev() {
                push_distinct(&mut sequence, index);
            }
        } else {
            for &index in polyline.iter() {
                push_distinct(&mut sequence, index);
            }
        }
    }
    if sequence.len() > 1 && sequence.first() == sequence.last() {
        sequence.pop();
    }
    let mut cleaned = Vec::with_capacity(sequence.len());
    for index in sequence {
        if cleaned.last() != Some(&index) {
            cleaned.push(index);
        }
    }
    if cleaned.len() > 1 && cleaned.first() == cleaned.last() {
        cleaned.pop();
    }
    (cleaned.len() >= 3).then_some(cleaned)
}

fn push_distinct(sequence: &mut Vec<u32>, index: u32) {
    if sequence.last() != Some(&index) {
        sequence.push(index);
    }
}

#[derive(Clone, Copy, Debug)]
struct PolyVertex {
    point: Point2,
    id: u32,
}

fn orient2(a: Point2, b: Point2, c: Point2) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn signed_area(polygon: &[PolyVertex]) -> f64 {
    let count = polygon.len();
    if count < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for index in 0..count {
        let a = polygon[index].point;
        let b = polygon[(index + 1) % count].point;
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum
}

fn is_convex(polygon: &[PolyVertex], tolerance: f64) -> bool {
    let count = polygon.len();
    if count < 3 {
        return false;
    }
    for index in 0..count {
        let prev = polygon[(index + count - 1) % count].point;
        let current = polygon[index].point;
        let next = polygon[(index + 1) % count].point;
        if orient2(prev, current, next) < -tolerance {
            return false;
        }
    }
    true
}

fn point_in_polygon(point: Point2, polygon: &[PolyVertex]) -> bool {
    let count = polygon.len();
    if count < 3 {
        return false;
    }
    let mut inside = false;
    let mut previous = polygon[count - 1].point;
    for vertex in polygon {
        let current = vertex.point;
        if (current.y > point.y) != (previous.y > point.y) {
            let x = previous.x
                + (point.y - previous.y) * (current.x - previous.x) / (current.y - previous.y);
            if point.x < x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

fn point_in_triangle(point: Point2, a: Point2, b: Point2, c: Point2, tolerance: f64) -> bool {
    let ab = orient2(a, b, point);
    let bc = orient2(b, c, point);
    let ca = orient2(c, a, point);
    ab >= -tolerance && bc >= -tolerance && ca >= -tolerance
}

fn segments_intersect_strictly(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    let o1 = orient2(a, b, c);
    let o2 = orient2(a, b, d);
    let o3 = orient2(c, d, a);
    let o4 = orient2(c, d, b);
    ((o1 > 0.0 && o2 < 0.0) || (o1 < 0.0 && o2 > 0.0))
        && ((o3 > 0.0 && o4 < 0.0) || (o3 < 0.0 && o4 > 0.0))
}

fn segment_visible(
    from: PolyVertex,
    to: PolyVertex,
    outer: &[PolyVertex],
    holes: &[Vec<PolyVertex>],
) -> bool {
    let a = from.point;
    let b = to.point;
    let outer_count = outer.len();
    for index in 0..outer_count {
        let c = outer[index];
        let d = outer[(index + 1) % outer_count];
        if c.id == from.id || c.id == to.id || d.id == from.id || d.id == to.id {
            continue;
        }
        if segments_intersect_strictly(a, b, c.point, d.point) {
            return false;
        }
    }
    for hole in holes {
        let count = hole.len();
        for index in 0..count {
            let c = hole[index];
            let d = hole[(index + 1) % count];
            if c.id == from.id || c.id == to.id || d.id == from.id || d.id == to.id {
                continue;
            }
            if segments_intersect_strictly(a, b, c.point, d.point) {
                return false;
            }
        }
    }
    let midpoint = Point2::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
    if !point_in_polygon(midpoint, outer) {
        return false;
    }
    for hole in holes {
        if point_in_polygon(midpoint, hole) {
            return false;
        }
    }
    true
}

fn bridge_holes(outer: &mut Vec<PolyVertex>, holes: &[Vec<PolyVertex>]) {
    if holes.is_empty() {
        return;
    }
    let mut order: Vec<usize> = (0..holes.len()).collect();
    order.sort_by(|&a, &b| {
        let ax = holes[a].iter().map(|v| v.point.x).fold(f64::NEG_INFINITY, f64::max);
        let bx = holes[b].iter().map(|v| v.point.x).fold(f64::NEG_INFINITY, f64::max);
        bx.total_cmp(&ax)
    });

    for hole_index in order {
        let hole = &holes[hole_index];
        if hole.len() < 3 {
            continue;
        }
        let mut start = 0usize;
        for (index, vertex) in hole.iter().enumerate() {
            if vertex.point.x > hole[start].point.x {
                start = index;
            }
        }
        let mut rotated = Vec::with_capacity(hole.len());
        for offset in 0..hole.len() {
            rotated.push(hole[(start + offset) % hole.len()]);
        }
        let from = rotated[0];

        let mut best: Option<(usize, f64)> = None;
        for (index, candidate) in outer.iter().enumerate() {
            if !segment_visible(from, *candidate, outer, holes) {
                continue;
            }
            let distance = candidate.point.distance(from.point);
            if best.map_or(true, |(_, best_distance)| distance < best_distance) {
                best = Some((index, distance));
            }
        }
        let outer_index = match best {
            Some((index, _)) => index,
            None => {
                let mut fallback = 0usize;
                let mut fallback_distance = f64::INFINITY;
                for (index, candidate) in outer.iter().enumerate() {
                    let distance = candidate.point.distance(from.point);
                    if distance < fallback_distance {
                        fallback_distance = distance;
                        fallback = index;
                    }
                }
                fallback
            }
        };

        let mut combined = Vec::with_capacity(outer.len() + rotated.len() + 2);
        combined.extend_from_slice(&outer[..=outer_index]);
        combined.extend_from_slice(&rotated);
        combined.push(rotated[0]);
        combined.extend_from_slice(&outer[outer_index..]);
        *outer = combined;
    }
}

fn triangulate_with_holes(
    outer: &[PolyVertex],
    holes: &[Vec<PolyVertex>],
    tolerance: f64,
) -> Vec<[u32; 3]> {
    let mut polygon = outer.to_vec();
    bridge_holes(&mut polygon, holes);
    ear_clip(&mut polygon, tolerance)
}

fn ear_clip(polygon: &mut Vec<PolyVertex>, tolerance: f64) -> Vec<[u32; 3]> {
    let mut triangles = Vec::new();
    let mut guard = polygon.len().saturating_mul(polygon.len()).saturating_mul(4) + 16;
    while polygon.len() > 3 && guard > 0 {
        guard -= 1;
        let count = polygon.len();
        let mut clipped = false;
        for index in 0..count {
            let prev_index = (index + count - 1) % count;
            let next_index = (index + 1) % count;
            let prev = polygon[prev_index];
            let current = polygon[index];
            let next = polygon[next_index];
            if prev.id == current.id || current.id == next.id || prev.id == next.id {
                continue;
            }
            let cross = orient2(prev.point, current.point, next.point);
            if cross <= tolerance {
                continue;
            }
            let mut contains = false;
            for (other_index, other) in polygon.iter().enumerate() {
                if other_index == prev_index
                    || other_index == index
                    || other_index == next_index
                {
                    continue;
                }
                if other.id == prev.id || other.id == current.id || other.id == next.id {
                    continue;
                }
                if other.point.distance(prev.point) <= CONFUSION_TOLERANCE_MM
                    || other.point.distance(current.point) <= CONFUSION_TOLERANCE_MM
                    || other.point.distance(next.point) <= CONFUSION_TOLERANCE_MM
                {
                    continue;
                }
                if point_in_triangle(
                    other.point,
                    prev.point,
                    current.point,
                    next.point,
                    tolerance,
                ) {
                    contains = true;
                    break;
                }
            }
            if contains {
                continue;
            }
            triangles.push([prev.id, current.id, next.id]);
            polygon.remove(index);
            clipped = true;
            break;
        }
        if clipped {
            continue;
        }
        // Remove a collinear or duplicate vertex to make progress.
        let mut removed = false;
        let count = polygon.len();
        for index in 0..count {
            let prev = polygon[(index + count - 1) % count];
            let current = polygon[index];
            let next = polygon[(index + 1) % count];
            let cross = orient2(prev.point, current.point, next.point);
            if prev.id == current.id
                || current.id == next.id
                || cross.abs() <= tolerance
            {
                polygon.remove(index);
                removed = true;
                break;
            }
        }
        if !removed {
            break;
        }
    }
    if polygon.len() == 3 {
        let a = polygon[0];
        let b = polygon[1];
        let c = polygon[2];
        if a.id != b.id
            && b.id != c.id
            && c.id != a.id
            && orient2(a.point, b.point, c.point) > tolerance
        {
            triangles.push([a.id, b.id, c.id]);
        }
    }
    triangles
}

// ---------------------------------------------------------------------------
// Parametric face meshing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    UMin,
    UMax,
    VMin,
    VMax,
}

impl Side {
    const ALL: [Side; 4] = [Side::UMin, Side::UMax, Side::VMin, Side::VMax];
}

fn side_parameter_and_distance(
    surface: &dyn ParametricSurface,
    domain: SurfaceDomain,
    side: Side,
    point: Point3,
) -> Option<(f64, f64)> {
    let (variable_min, variable_max, fixed_u, fixed_v) = match side {
        Side::UMin => (domain.v.0, domain.v.1, Some(domain.u.0), None),
        Side::UMax => (domain.v.0, domain.v.1, Some(domain.u.1), None),
        Side::VMin => (domain.u.0, domain.u.1, None, Some(domain.v.0)),
        Side::VMax => (domain.u.0, domain.u.1, None, Some(domain.v.1)),
    };
    if !(variable_max > variable_min) {
        return None;
    }
    let eval_at = |parameter: f64| -> f64 {
        let (u, v) = match (fixed_u, fixed_v) {
            (Some(u), None) => (u, parameter),
            (None, Some(v)) => (parameter, v),
            _ => (parameter, parameter),
        };
        surface.eval(u, v).distance(point)
    };
    const SAMPLES: usize = 16;
    let step = (variable_max - variable_min) / SAMPLES as f64;
    let mut best_parameter = variable_min;
    let mut best_distance = eval_at(variable_min);
    for index in 1..=SAMPLES {
        let parameter = variable_min + step * index as f64;
        let distance = eval_at(parameter);
        if distance < best_distance {
            best_distance = distance;
            best_parameter = parameter;
        }
    }
    let mut left = (best_parameter - step).max(variable_min);
    let mut right = (best_parameter + step).min(variable_max);
    let golden = 0.6180339887498949;
    for _ in 0..60 {
        let first = right - golden * (right - left);
        let second = left + golden * (right - left);
        let first_distance = eval_at(first);
        let second_distance = eval_at(second);
        if first_distance <= second_distance {
            right = second;
            if first_distance < best_distance {
                best_distance = first_distance;
                best_parameter = first;
            }
        } else {
            left = first;
            if second_distance < best_distance {
                best_distance = second_distance;
                best_parameter = second;
            }
        }
    }
    let final_distance = eval_at(best_parameter);
    if final_distance < best_distance {
        best_distance = final_distance;
    }
    Some((best_parameter, best_distance))
}

fn dedup_parameters(values: &mut Vec<f64>, range: (f64, f64)) {
    let epsilon = (1.0 + range.0.abs().max(range.1.abs())) * f64::EPSILON * 1024.0;
    values.sort_by(|a, b| a.total_cmp(b));
    let mut deduped: Vec<f64> = Vec::with_capacity(values.len());
    for value in values.drain(..) {
        if let Some(last) = deduped.last() {
            if (value - *last).abs() <= epsilon {
                continue;
            }
        }
        deduped.push(value);
    }
    *values = deduped;
}

fn collect_boundary_parameters(
    surface: &dyn ParametricSurface,
    domain: SurfaceDomain,
    boundaries: &[Vec<EdgeRef>],
    edges_by_id: &BTreeMap<u32, &EdgeInput>,
    edge_polylines: &BTreeMap<u32, Vec<u32>>,
    pool: &VertexPool,
    u_lines: &mut Vec<f64>,
    v_lines: &mut Vec<f64>,
) {
    for boundary in boundaries {
        for reference in boundary {
            let Some(polyline) = edge_polylines.get(&reference.edge) else {
                continue;
            };
            let sample_points: Vec<Point3> = polyline
                .iter()
                .filter_map(|&index| pool.points.get(index as usize).copied())
                .collect();
            if sample_points.is_empty() {
                continue;
            }
            let mut match_probes = sample_points.clone();
            if let Some(edge) = edges_by_id.get(&reference.edge) {
                let (start, end) = edge.range;
                for fraction in [0.2, 0.4, 0.5, 0.6, 0.8] {
                    let parameter = start + (end - start) * fraction;
                    match_probes.push(edge.curve.eval(parameter));
                }
            }
            let mut best_side: Option<(Side, f64)> = None;
            for side in Side::ALL {
                let mut maximum_distance = 0.0;
                let mut matched = true;
                for &probe in &match_probes {
                    match side_parameter_and_distance(surface, domain, side, probe) {
                        Some((_, distance)) => {
                            if distance > maximum_distance {
                                maximum_distance = distance;
                            }
                        }
                        None => {
                            matched = false;
                            break;
                        }
                    }
                }
                if !matched || maximum_distance > CONFUSION_TOLERANCE_MM {
                    continue;
                }
                if best_side
                    .as_ref()
                    .map_or(true, |(_, best_distance)| maximum_distance < *best_distance)
                {
                    best_side = Some((side, maximum_distance));
                }
            }
            if let Some((side, _)) = best_side {
                let mut parameters = Vec::with_capacity(sample_points.len());
                for &probe in &sample_points {
                    if let Some((parameter, _)) =
                        side_parameter_and_distance(surface, domain, side, probe)
                    {
                        parameters.push(parameter);
                    }
                }
                match side {
                    Side::UMin | Side::UMax => {
                        let mut values = v_lines.clone();
                        values.extend(parameters);
                        dedup_parameters(&mut values, domain.v);
                        *v_lines = values;
                    }
                    Side::VMin | Side::VMax => {
                        let mut values = u_lines.clone();
                        values.extend(parameters);
                        dedup_parameters(&mut values, domain.u);
                        *u_lines = values;
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CellMetrics {
    chordal: f64,
    normal_variation: f64,
    facet_deviation: f64,
    u_chordal: f64,
    v_chordal: f64,
    u_normal: f64,
    v_normal: f64,
    degenerate: bool,
}

fn vector_angle(a: Vector3, b: Vector3) -> f64 {
    let la = a.length();
    let lb = b.length();
    if la == 0.0 || lb == 0.0 {
        return 0.0;
    }
    (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos()
}

fn measure_cell(
    surface: &dyn ParametricSurface,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
) -> CellMetrics {
    let um = 0.5 * (u0 + u1);
    let vm = 0.5 * (v0 + v1);
    let p00 = surface.eval(u0, v0);
    let p10 = surface.eval(u1, v0);
    let p11 = surface.eval(u1, v1);
    let p01 = surface.eval(u0, v1);
    let params = [(u0, v0), (u1, v0), (u1, v1), (u0, v1)];
    let points = [p00, p10, p11, p01];

    let n00 = surface.normal(u0, v0).map(|d| d.as_vector());
    let n10 = surface.normal(u1, v0).map(|d| d.as_vector());
    let n11 = surface.normal(u1, v1).map(|d| d.as_vector());
    let n01 = surface.normal(u0, v1).map(|d| d.as_vector());
    let nm = surface.normal(um, vm).map(|d| d.as_vector());

    let u_chordal = surface
        .eval(um, v0)
        .distance(p00.midpoint(p10))
        .max(surface.eval(um, v1).distance(p01.midpoint(p11)));
    let v_chordal = surface
        .eval(u0, vm)
        .distance(p00.midpoint(p01))
        .max(surface.eval(u1, vm).distance(p10.midpoint(p11)));

    let mut u_normal: f64 = 0.0;
    if let (Some(a), Some(b)) = (n00, n10) {
        u_normal = u_normal.max(vector_angle(a, b));
    }
    if let (Some(a), Some(b)) = (n01, n11) {
        u_normal = u_normal.max(vector_angle(a, b));
    }
    let mut v_normal: f64 = 0.0;
    if let (Some(a), Some(b)) = (n00, n01) {
        v_normal = v_normal.max(vector_angle(a, b));
    }
    if let (Some(a), Some(b)) = (n10, n11) {
        v_normal = v_normal.max(vector_angle(a, b));
    }

    let triangles = [[0usize, 1usize, 2usize], [0usize, 2usize, 3usize]];
    let mut chordal: f64 = u_chordal.max(v_chordal);
    let mut normal_variation: f64 = u_normal.max(v_normal);
    let mut facet_deviation: f64 = 0.0;
    let mut valid_triangles = 0usize;

    let corner_normals = [n00, n10, n11, n01];
    let mut all_normals: Vec<Vector3> = corner_normals.iter().flatten().copied().collect();
    if let Some(normal) = nm {
        all_normals.push(normal);
    }
    for i in 0..all_normals.len() {
        for j in (i + 1)..all_normals.len() {
            normal_variation = normal_variation.max(vector_angle(all_normals[i], all_normals[j]));
        }
    }

    for triangle_indices in &triangles {
        let a_idx = triangle_indices[0];
        let b_idx = triangle_indices[1];
        let c_idx = triangle_indices[2];
        let a = points[a_idx];
        let b = points[b_idx];
        let c = points[c_idx];
        let cross = (b - a).cross(c - a);
        if cross.length() <= LINEAR_TOLERANCE_MM * LINEAR_TOLERANCE_MM {
            continue;
        }
        valid_triangles += 1;
        let geometric = cross.normalize().map(|d| d.as_vector()).unwrap_or(Vector3::Z);

        let triangle_params = [params[a_idx], params[b_idx], params[c_idx]];
        let triangle_points = [a, b, c];
        for (first, second) in [(0usize, 1usize), (1usize, 2usize), (2usize, 0usize)] {
            let mid_u = 0.5 * (triangle_params[first].0 + triangle_params[second].0);
            let mid_v = 0.5 * (triangle_params[first].1 + triangle_params[second].1);
            let exact = surface.eval(mid_u, mid_v);
            let interpolated = triangle_points[first].midpoint(triangle_points[second]);
            chordal = chordal.max(exact.distance(interpolated));
        }
        let center_u = (triangle_params[0].0 + triangle_params[1].0 + triangle_params[2].0) / 3.0;
        let center_v = (triangle_params[0].1 + triangle_params[1].1 + triangle_params[2].1) / 3.0;
        let exact_center = surface.eval(center_u, center_v);
        let interpolated_center = Point3::new(
            (a.x + b.x + c.x) / 3.0,
            (a.y + b.y + c.y) / 3.0,
            (a.z + b.z + c.z) / 3.0,
        );
        chordal = chordal.max(exact_center.distance(interpolated_center));

        let mut triangle_normals: Vec<Vector3> = Vec::new();
        for &(u, v) in &triangle_params {
            if let Some(normal) = surface.normal(u, v) {
                triangle_normals.push(normal.as_vector());
            }
        }
        if let Some(normal) = surface.normal(center_u, center_v) {
            triangle_normals.push(normal.as_vector());
        }
        for normal in &triangle_normals {
            let angle = (geometric.dot(*normal).abs()).clamp(-1.0, 1.0).acos();
            facet_deviation = facet_deviation.max(angle);
        }
        for i in 0..triangle_normals.len() {
            for j in (i + 1)..triangle_normals.len() {
                normal_variation =
                    normal_variation.max(vector_angle(triangle_normals[i], triangle_normals[j]));
            }
        }
    }

    CellMetrics {
        chordal,
        normal_variation,
        facet_deviation,
        u_chordal,
        v_chordal,
        u_normal,
        v_normal,
        degenerate: valid_triangles == 0,
    }
}

fn mesh_parametric_face(
    face_id: u32,
    surface: &dyn ParametricSurface,
    domain: SurfaceDomain,
    boundaries: &[Vec<EdgeRef>],
    deflection: &Deflection,
    edges_by_id: &BTreeMap<u32, &EdgeInput>,
    edge_polylines: &BTreeMap<u32, Vec<u32>>,
    pool: &mut VertexPool,
    triangles: &mut Vec<[u32; 3]>,
    face_ids: &mut Vec<u32>,
) {
    let (u0, u1) = domain.u;
    let (v0, v1) = domain.v;
    if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite())
        || !(u1 > u0 && v1 > v0)
    {
        return;
    }

    let mut u_lines = vec![u0, u1];
    let mut v_lines = vec![v0, v1];
    if domain.periodic_u && u_lines.len() == 2 {
        u_lines.insert(1, 0.5 * (u0 + u1));
    }
    if domain.periodic_v && v_lines.len() == 2 {
        v_lines.insert(1, 0.5 * (v0 + v1));
    }
    if !boundaries.is_empty() {
        collect_boundary_parameters(
            surface,
            domain,
            boundaries,
            edges_by_id,
            edge_polylines,
            pool,
            &mut u_lines,
            &mut v_lines,
        );
    }
    dedup_parameters(&mut u_lines, domain.u);
    dedup_parameters(&mut v_lines, domain.v);
    if u_lines.len() < 2 {
        u_lines = vec![u0, u1];
    }
    if v_lines.len() < 2 {
        v_lines = vec![v0, v1];
    }

    let angular_tolerance = ANGULAR_TOLERANCE_RAD;
    let max_iterations = 32;
    let max_lines = 4096usize;
    let chordal_limit = deflection.linear.max(LINEAR_TOLERANCE_MM);
    let normal_limit = deflection.angular.max(angular_tolerance);
    let facet_limit = 0.5 * normal_limit;

    for _ in 0..max_iterations {
        let mut split_u: BTreeSet<usize> = BTreeSet::new();
        let mut split_v: BTreeSet<usize> = BTreeSet::new();
        for j in 0..v_lines.len().saturating_sub(1) {
            for i in 0..u_lines.len().saturating_sub(1) {
                let metrics = measure_cell(
                    surface,
                    u_lines[i],
                    u_lines[i + 1],
                    v_lines[j],
                    v_lines[j + 1],
                );
                if metrics.degenerate {
                    split_u.insert(i);
                    split_v.insert(j);
                    continue;
                }
                let failing = metrics.chordal > chordal_limit + LINEAR_TOLERANCE_MM
                    || metrics.normal_variation > normal_limit + angular_tolerance
                    || metrics.facet_deviation > facet_limit + angular_tolerance;
                if !failing {
                    continue;
                }
                let u_score = (metrics.u_chordal / chordal_limit)
                    .max(metrics.u_normal / normal_limit);
                let v_score = (metrics.v_chordal / chordal_limit)
                    .max(metrics.v_normal / normal_limit);
                if u_score > v_score {
                    split_u.insert(i);
                } else if v_score > u_score {
                    split_v.insert(j);
                } else {
                    split_u.insert(i);
                    split_v.insert(j);
                }
            }
        }
        if split_u.is_empty() && split_v.is_empty() {
            break;
        }
        if u_lines.len() < max_lines {
            let mut next = Vec::with_capacity(u_lines.len() + split_u.len());
            for index in 0..u_lines.len().saturating_sub(1) {
                next.push(u_lines[index]);
                if split_u.contains(&index) {
                    let midpoint = 0.5 * (u_lines[index] + u_lines[index + 1]);
                    let width = u_lines[index + 1] - u_lines[index];
                    let tiny = (1.0 + u_lines[index].abs() + u_lines[index + 1].abs())
                        * f64::EPSILON
                        * 64.0;
                    if width > tiny * 2.0 {
                        next.push(midpoint);
                    }
                }
            }
            if let Some(last) = u_lines.last() {
                next.push(*last);
            }
            u_lines = next;
        }
        if v_lines.len() < max_lines {
            let mut next = Vec::with_capacity(v_lines.len() + split_v.len());
            for index in 0..v_lines.len().saturating_sub(1) {
                next.push(v_lines[index]);
                if split_v.contains(&index) {
                    let midpoint = 0.5 * (v_lines[index] + v_lines[index + 1]);
                    let width = v_lines[index + 1] - v_lines[index];
                    let tiny = (1.0 + v_lines[index].abs() + v_lines[index + 1].abs())
                        * f64::EPSILON
                        * 64.0;
                    if width > tiny * 2.0 {
                        next.push(midpoint);
                    }
                }
            }
            if let Some(last) = v_lines.last() {
                next.push(*last);
            }
            v_lines = next;
        }
        dedup_parameters(&mut u_lines, domain.u);
        dedup_parameters(&mut v_lines, domain.v);
    }

    let mut grid = vec![vec![0u32; u_lines.len()]; v_lines.len()];
    for (j, &v) in v_lines.iter().enumerate() {
        for (i, &u) in u_lines.iter().enumerate() {
            grid[j][i] = pool.add(surface.eval(u, v));
        }
    }

    for j in 0..v_lines.len().saturating_sub(1) {
        for i in 0..u_lines.len().saturating_sub(1) {
            let a = grid[j][i];
            let b = grid[j][i + 1];
            let c = grid[j + 1][i + 1];
            let d = grid[j + 1][i];
            let pa = (u_lines[i], v_lines[j]);
            let pb = (u_lines[i + 1], v_lines[j]);
            let pc = (u_lines[i + 1], v_lines[j + 1]);
            let pd = (u_lines[i], v_lines[j + 1]);
            emit_oriented_triangle(
                face_id,
                surface,
                [a, b, c],
                [pa, pb, pc],
                pool,
                triangles,
                face_ids,
            );
            emit_oriented_triangle(
                face_id,
                surface,
                [a, c, d],
                [pa, pc, pd],
                pool,
                triangles,
                face_ids,
            );
        }
    }
}

fn emit_oriented_triangle(
    face_id: u32,
    surface: &dyn ParametricSurface,
    mut indices: [u32; 3],
    mut params: [(f64, f64); 3],
    pool: &VertexPool,
    triangles: &mut Vec<[u32; 3]>,
    face_ids: &mut Vec<u32>,
) {
    if indices[0] == indices[1] || indices[1] == indices[2] || indices[2] == indices[0] {
        return;
    }
    let a = pool.points[indices[0] as usize];
    let b = pool.points[indices[1] as usize];
    let c = pool.points[indices[2] as usize];
    let cross = (b - a).cross(c - a);
    if cross.length() <= LINEAR_TOLERANCE_MM * LINEAR_TOLERANCE_MM {
        return;
    }
    let center_u = (params[0].0 + params[1].0 + params[2].0) / 3.0;
    let center_v = (params[0].1 + params[1].1 + params[2].1) / 3.0;
    if let Some(normal) = surface.normal(center_u, center_v) {
        if cross.dot(normal.as_vector()) < 0.0 {
            indices.swap(1, 2);
            params.swap(1, 2);
        }
    }
    triangles.push(indices);
    face_ids.push(face_id);
}

// ---------------------------------------------------------------------------
// Convenience entry points
// ---------------------------------------------------------------------------

/// Mesh a single full-domain parametric surface patch.
pub fn mesh_parametric_surface<S: ParametricSurface + 'static>(
    id: u32,
    surface: S,
    domain: SurfaceDomain,
    deflection: Deflection,
) -> Mesh {
    MeshInput::new(deflection)
        .face(FaceInput::parametric(id, surface, domain))
        .build()
}

/// Mesh a single parametric surface patch from an erased handle.
pub fn mesh_parametric_surface_arc(
    id: u32,
    surface: MeshSurface,
    domain: SurfaceDomain,
    deflection: Deflection,
) -> Mesh {
    MeshInput::new(deflection)
        .face(FaceInput::parametric_arc(id, surface, domain))
        .build()
}

/// Mesh a planar polygon with optional hole polygons made of straight edges.
pub fn mesh_planar_polygon(
    outer: &[Point3],
    holes: &[&[Point3]],
    deflection: Deflection,
) -> Mesh {
    let mut input = MeshInput::new(deflection);
    let mut next_edge = 0u32;
    let mut add_loop = |points: &[Point3]| -> Vec<EdgeRef> {
        let mut refs = Vec::new();
        if points.len() < 3 {
            return refs;
        }
        for index in 0..points.len() {
            let start = points[index];
            let end = points[(index + 1) % points.len()];
            let Some(line) = Line::from_points(start, end) else {
                continue;
            };
            let length = start.distance(end);
            let id = next_edge;
            next_edge += 1;
            input.edges.push(EdgeInput::new(id, line, (0.0, length)));
            refs.push(EdgeRef::forward(id));
        }
        refs
    };
    let outer_refs = add_loop(outer);
    let hole_refs: Vec<Vec<EdgeRef>> = holes.iter().map(|hole| add_loop(hole)).collect();
    input
        .faces
        .push(FaceInput::planar_with_holes(0, outer_refs, hole_refs));
    input.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::Plane;

    fn assert_mesh_byte_identical(a: &Mesh, b: &Mesh) {
        assert_eq!(a.vertices.len(), b.vertices.len());
        for (va, vb) in a.vertices.iter().zip(b.vertices.iter()) {
            assert_eq!(va.x.to_bits(), vb.x.to_bits());
            assert_eq!(va.y.to_bits(), vb.y.to_bits());
            assert_eq!(va.z.to_bits(), vb.z.to_bits());
        }
        assert_eq!(a.normals.len(), b.normals.len());
        for (na, nb) in a.normals.iter().zip(b.normals.iter()) {
            assert_eq!(na.x.to_bits(), nb.x.to_bits());
            assert_eq!(na.y.to_bits(), nb.y.to_bits());
            assert_eq!(na.z.to_bits(), nb.z.to_bits());
        }
        assert_eq!(a.triangles, b.triangles);
        assert_eq!(a.face_ids, b.face_ids);
        assert_eq!(a.edge_polylines, b.edge_polylines);
    }

    #[test]
    fn serial_and_parallel_face_tessellation_produce_byte_identical_buffers() {
        let sides = 24usize;
        let radius = 12.0;
        let height = 20.0;
        let mut input = MeshInput::new(Deflection::new(0.05, 0.2));

        let bottom: Vec<Point3> = (0..sides)
            .map(|i| {
                let angle = TAU * i as f64 / sides as f64;
                Point3::new(radius * angle.cos(), radius * angle.sin(), 0.0)
            })
            .collect();
        let top: Vec<Point3> = bottom
            .iter()
            .map(|p| Point3::new(p.x, p.y, height))
            .collect();

        let mut next_edge = 0u32;
        let mut add_line = |a: Point3, b: Point3| -> u32 {
            let id = next_edge;
            next_edge += 1;
            let line = Line::from_points(a, b).unwrap();
            input.edges.push(EdgeInput::new(id, line, (0.0, a.distance(b))));
            id
        };

        let bottom_edges: Vec<u32> = (0..sides)
            .map(|i| add_line(bottom[i], bottom[(i + 1) % sides]))
            .collect();
        let top_edges: Vec<u32> = (0..sides)
            .map(|i| add_line(top[i], top[(i + 1) % sides]))
            .collect();
        let side_edges: Vec<u32> = (0..sides).map(|i| add_line(bottom[i], top[i])).collect();

        // Bottom cap (reversed so normal points -Z) and top cap (+Z).
        let bottom_loop: Vec<EdgeRef> = (0..sides)
            .rev()
            .map(|i| EdgeRef::reversed(bottom_edges[i]))
            .collect();
        let top_loop: Vec<EdgeRef> = (0..sides).map(|i| EdgeRef::forward(top_edges[i])).collect();
        input.faces.push(FaceInput::planar(0, bottom_loop));
        input.faces.push(FaceInput::planar(1, top_loop));

        for i in 0..sides {
            let next = (i + 1) % sides;
            let loop_refs = vec![
                EdgeRef::forward(bottom_edges[i]),
                EdgeRef::forward(side_edges[next]),
                EdgeRef::reversed(top_edges[i]),
                EdgeRef::reversed(side_edges[i]),
            ];
            input.faces.push(FaceInput::planar((2 + i) as u32, loop_refs));
        }

        // Also include a parametric face to verify mixed planar+parametric canonical merging.
        let plane = Plane::new(
            Point3::new(40.0, 0.0, 0.0),
            crate::math::Direction3::Z,
        );
        let domain = SurfaceDomain::new((0.0, 4.0), (0.0, 4.0)).unwrap();
        input
            .faces
            .push(FaceInput::parametric(100, plane, domain));

        assert!(input.faces.len() >= PARALLEL_FACE_THRESHOLD);
        let serial = input.build_with_parallel_threshold(usize::MAX);
        let parallel = input.build_with_parallel_threshold(PARALLEL_FACE_THRESHOLD);
        let default_built = input.build();

        assert_mesh_byte_identical(&serial, &parallel);
        assert_mesh_byte_identical(&serial, &default_built);
        assert_eq!(serial.face_ids.iter().filter(|&&id| id < 100).count(), 2 * (sides - 2) + 2 * sides);
    }
}
