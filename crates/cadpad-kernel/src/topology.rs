//! Topological shapes and construction basics (T1–T4).
//!
//! The topology layer is deliberately independent from the future curves and
//! surfaces modules: it stores parametric curve/surface handles through the
//! small [`Curve`] and [`Surface`] traits defined here. Higher-level modules
//! can implement those traits without reworking the topology storage.
//!
//! - **T1**: [`Vertex`], [`Edge`], [`Wire`], [`Face`], [`Shell`], [`Solid`]
//!   and [`Compound`] live in the [`Topology`] arena, addressed by stable
//!   [`ShapeId`]s. Every [`Shape`] occurrence carries an [`Orientation`] and a
//!   [`Transform3`] placement. Parent records hold references to shared child
//!   shapes and update their reference counts.
//! - **T2**: edges can be built from curve handles or callables, wires from
//!   ordered connected edges, and faces from surfaces, wires or polygons,
//!   including inner loops (holes).
//! - **T3**: [`Topology::traverse`] and [`Topology::topological_sort`] are
//!   deterministic; [`IndexedMap`] preserves insertion order without relying
//!   on hash-map iteration.
//! - **T4**: [`Topology::copy_transformed`] copies the arena while preserving
//!   shared subshape identities and reference counts; the transform is stored
//!   as a placement on the copied root occurrence.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use crate::math::{Point3, Transform3, Vector3};
use crate::snapshot::{Reader, Snapshot};
use crate::surfaces::ParameterCurve;
use crate::tolerance::CONFUSION_TOLERANCE_MM;

/// Stable index of a shape record inside a [`Topology`] arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapeId(u32);

impl ShapeId {
    /// Zero-based record index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Raw stable identifier.
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Id of the record at a raw index (inverse of [`ShapeId::raw`]).
    pub(crate) const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// The seven topological shape kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShapeKind {
    Vertex,
    Edge,
    Wire,
    Face,
    Shell,
    Solid,
    Compound,
}

impl ShapeKind {
    /// Bottom-up topological rank used for deterministic sorting.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Vertex => 0,
            Self::Edge => 1,
            Self::Wire => 2,
            Self::Face => 3,
            Self::Shell => 4,
            Self::Solid => 5,
            Self::Compound => 6,
        }
    }
}

/// Orientation of a shape occurrence relative to its underlying record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// Natural orientation of the underlying geometry.
    Forward,
    /// Opposite orientation.
    Reversed,
    /// Internal (auxiliary) orientation, as used by some CAD kernels.
    Internal,
    /// External orientation, as used by some CAD kernels.
    External,
}

impl Orientation {
    /// Complement the orientation.
    pub const fn flip(self) -> Self {
        match self {
            Self::Forward => Self::Reversed,
            Self::Reversed => Self::Forward,
            Self::Internal => Self::External,
            Self::External => Self::Internal,
        }
    }

    /// True for [`Orientation::Forward`].
    pub const fn is_forward(self) -> bool {
        matches!(self, Self::Forward)
    }

    /// True when the occurrence reverses the direction of its children.
    pub const fn is_reversed(self) -> bool {
        matches!(self, Self::Reversed)
    }

    /// Compose a parent orientation with a child orientation.
    ///
    /// A reversed parent flips the child orientation; internal/external
    /// auxiliaries do not affect direction.
    pub const fn compose(self, child: Self) -> Self {
        match self {
            Self::Reversed => child.flip(),
            Self::Forward | Self::Internal | Self::External => child,
        }
    }
}

/// A lightweight shape occurrence: stable record id plus orientation and
/// placement. Occurrences are cheap to copy and share the underlying record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    id: ShapeId,
    orientation: Orientation,
    placement: Transform3,
}

impl Shape {
    /// Construct an occurrence for `id`.
    pub const fn new(id: ShapeId, orientation: Orientation, placement: Transform3) -> Self {
        Self {
            id,
            orientation,
            placement,
        }
    }

    /// Stable record identity.
    pub const fn id(self) -> ShapeId {
        self.id
    }

    /// Occurrence orientation.
    pub const fn orientation(self) -> Orientation {
        self.orientation
    }

    /// Occurrence placement.
    pub const fn placement(self) -> Transform3 {
        self.placement
    }

    /// Return the same occurrence with a different orientation.
    pub const fn with_orientation(mut self, orientation: Orientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Return the same occurrence with the opposite orientation.
    pub const fn reversed(mut self) -> Self {
        self.orientation = self.orientation.flip();
        self
    }

    /// Return the same occurrence placed by `transform` after its current
    /// placement.
    pub fn transformed(mut self, transform: Transform3) -> Self {
        self.placement = transform.compose(self.placement);
        self
    }
}

/// Parametric curve handle stored by edges.
pub type CurveHandle = Arc<dyn Curve>;

/// Minimal parametric 3D curve interface compatible with a future G1 module.
pub trait Curve: Send + Sync {
    /// Evaluate the curve at `parameter`.
    fn point_at(&self, parameter: f64) -> Point3;

    /// Natural parameter interval; defaults to `[0, 1]`.
    fn parameter_range(&self) -> (f64, f64) {
        (0.0, 1.0)
    }

    /// Typed G1 geometry behind this handle, when it is one of the kernel's
    /// exact curve types. Operations dispatch on this instead of sampling.
    /// The parameterization of the returned geometry is identical to
    /// [`Curve::point_at`] on this handle.
    fn geom(&self) -> Option<crate::geom::CurveGeom> {
        None
    }

    /// Append the exact concrete type behind this handle to a snapshot.
    /// `None` when it has no exact binary form.
    fn write_snapshot(&self, _out: &mut Vec<u8>) -> Option<()> {
        None
    }
}

/// Straight segment from `start` to `end`, parameterized over `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineCurve {
    start: Point3,
    end: Point3,
}

impl LineCurve {
    /// Construct a line segment between two points.
    pub const fn new(start: Point3, end: Point3) -> Self {
        Self { start, end }
    }

    /// Start point at parameter `0`.
    pub const fn start(self) -> Point3 {
        self.start
    }

    /// End point at parameter `1`.
    pub const fn end(self) -> Point3 {
        self.end
    }
}

impl Curve for LineCurve {
    fn point_at(&self, parameter: f64) -> Point3 {
        self.start + (self.end - self.start) * parameter
    }

    fn geom(&self) -> Option<crate::geom::CurveGeom> {
        Some(crate::geom::CurveGeom::Segment {
            start: self.start,
            end: self.end,
        })
    }

    fn write_snapshot(&self, out: &mut Vec<u8>) -> Option<()> {
        out.push(crate::snapshot::HANDLE_PLAIN);
        crate::snapshot::Snapshot::write(self, out)
    }
}

/// Adapter turning a callable into a [`Curve`].
pub struct FunctionCurve<F> {
    function: F,
    range: (f64, f64),
}

impl<F> FunctionCurve<F>
where
    F: Fn(f64) -> Point3,
{
    /// Wrap a callable with the default `[0, 1]` parameter range.
    pub fn new(function: F) -> Self {
        Self {
            function,
            range: (0.0, 1.0),
        }
    }

    /// Wrap a callable with an explicit parameter range.
    pub const fn with_range(function: F, range: (f64, f64)) -> Self {
        Self { function, range }
    }
}

impl<F> Curve for FunctionCurve<F>
where
    F: Fn(f64) -> Point3 + Send + Sync,
{
    fn point_at(&self, parameter: f64) -> Point3 {
        (self.function)(parameter)
    }

    fn parameter_range(&self) -> (f64, f64) {
        self.range
    }
}

/// Wrap a callable as a curve handle over `[0, 1]`.
pub fn curve_from_fn<F>(function: F) -> CurveHandle
where
    F: Fn(f64) -> Point3 + Send + Sync + 'static,
{
    Arc::new(FunctionCurve::new(function))
}

/// Parametric surface handle stored by faces.
pub type SurfaceHandle = Arc<dyn Surface>;

/// Minimal parametric 3D surface interface compatible with a future G2 module.
pub trait Surface: Send + Sync {
    /// Evaluate the surface at `(u, v)`.
    fn point_at(&self, u: f64, v: f64) -> Point3;

    /// Unit normal at `(u, v)`, when the surface can provide one.
    fn normal_at(&self, _u: f64, _v: f64) -> Option<Vector3> {
        None
    }

    /// Typed G2 geometry behind this handle, when it is one of the kernel's
    /// exact surface types. The parameterization of the returned geometry is
    /// identical to [`Surface::point_at`] on this handle.
    fn geom(&self) -> Option<crate::geom::SurfaceGeom> {
        None
    }

    /// Append the exact concrete type behind this handle to a snapshot.
    /// `None` when it has no exact binary form.
    fn write_snapshot(&self, _out: &mut Vec<u8>) -> Option<()> {
        None
    }
}

/// Infinite plane defined by an origin and an orthonormal `(u, v)` frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanarSurface {
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
}

impl PlanarSurface {
    /// Build a plane from an origin and two linearly independent axes.
    ///
    /// The axes are orthonormalized; the normal is `u × v`.
    pub fn new(origin: Point3, u_axis: Vector3, v_axis: Vector3) -> Option<Self> {
        let u = u_axis.normalize()?;
        let normal = u_axis.cross(v_axis).normalize()?;
        let v = normal.as_vector().cross(u.as_vector());
        Some(Self {
            origin,
            u_axis: u.as_vector(),
            v_axis: v,
        })
    }

    /// Build a plane from a planar polygon, using its winding for the normal.
    pub fn from_polygon(points: &[Point3]) -> Option<Self> {
        if points.len() < 3 {
            return None;
        }
        let origin = points[0];
        let mut normal = Vector3::ZERO;
        for index in 0..points.len() {
            let a = points[index] - origin;
            let b = points[(index + 1) % points.len()] - origin;
            normal += a.cross(b);
        }
        let normal = normal.normalize()?;
        let mut u_direction = None;
        for point in points.iter().skip(1) {
            let offset = *point - origin;
            if offset.length() > CONFUSION_TOLERANCE_MM {
                u_direction = match offset.normalize() {
                    Some(direction) => Some(direction),
                    None => continue,
                };
                break;
            }
        }
        let u = u_direction?;
        let v = normal.as_vector().cross(u.as_vector());
        Some(Self {
            origin,
            u_axis: u.as_vector(),
            v_axis: v,
        })
    }

    /// Plane origin.
    pub const fn origin(self) -> Point3 {
        self.origin
    }

    /// Unit `u` direction.
    pub const fn u_axis(self) -> Vector3 {
        self.u_axis
    }

    /// Unit `v` direction.
    pub const fn v_axis(self) -> Vector3 {
        self.v_axis
    }

    /// Unit normal `u × v`.
    pub fn normal(self) -> Vector3 {
        self.u_axis.cross(self.v_axis)
    }

    /// Signed distance from a point to the plane.
    pub fn signed_distance(self, point: Point3) -> f64 {
        self.normal().dot(point - self.origin)
    }
}

impl Surface for PlanarSurface {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.origin + self.u_axis * u + self.v_axis * v
    }

    fn normal_at(&self, _u: f64, _v: f64) -> Option<Vector3> {
        Some(self.normal())
    }

    fn geom(&self) -> Option<crate::geom::SurfaceGeom> {
        let normal = self.normal().normalize()?;
        let x_axis = self.u_axis.normalize()?;
        let plane = crate::surfaces::Plane::with_x_axis(self.origin, normal, x_axis)?;
        Some(crate::geom::SurfaceGeom::Plane(plane))
    }

    fn write_snapshot(&self, out: &mut Vec<u8>) -> Option<()> {
        out.push(crate::snapshot::HANDLE_PLAIN);
        crate::snapshot::Snapshot::write(self, out)
    }
}

/// Errors reported by topology construction.
#[derive(Clone, Debug, PartialEq)]
pub enum TopologyError {
    /// The referenced record does not exist in this arena.
    UnknownShape(ShapeId),
    /// A shape of the wrong topological kind was supplied.
    WrongKind {
        id: ShapeId,
        expected: ShapeKind,
        found: ShapeKind,
    },
    /// A wire requires at least one edge.
    EmptyWire,
    /// Two consecutive wire edges do not meet within coincidence tolerance.
    WireDisconnected { index: usize },
    /// A planar face loop must be closed.
    WireNotClosed,
    /// An edge has coincident endpoints.
    DegenerateEdge,
    /// A polygon has fewer than three distinct corners.
    NotEnoughPolygonPoints,
    /// A polygon is collinear or otherwise zero-area.
    DegeneratePolygon,
    /// Polygon vertices do not lie on one plane within coincidence tolerance.
    NonPlanarPolygon,
    /// A curve's parameter endpoints do not match the edge's vertices.
    CurveEndpointMismatch,
    /// A shell requires at least one face.
    EmptyShell,
    /// A solid requires at least one shell.
    EmptySolid,
    /// A compound requires at least one child shape.
    EmptyCompound,
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownShape(id) => write!(f, "unknown shape {:?}", id),
            Self::WrongKind {
                id,
                expected,
                found,
            } => write!(
                f,
                "shape {:?} is {:?}, expected {:?}",
                id, found, expected
            ),
            Self::EmptyWire => write!(f, "a wire needs at least one edge"),
            Self::WireDisconnected { index } => {
                write!(f, "wire edge {} does not connect to its predecessor", index)
            }
            Self::WireNotClosed => write!(f, "face loop is not closed"),
            Self::DegenerateEdge => write!(f, "edge endpoints coincide"),
            Self::NotEnoughPolygonPoints => {
                write!(f, "a polygon needs at least three points")
            }
            Self::DegeneratePolygon => write!(f, "polygon is degenerate"),
            Self::NonPlanarPolygon => write!(f, "polygon is not planar"),
            Self::CurveEndpointMismatch => {
                write!(f, "curve endpoints do not match the edge vertices")
            }
            Self::EmptyShell => write!(f, "a shell needs at least one face"),
            Self::EmptySolid => write!(f, "a solid needs at least one shell"),
            Self::EmptyCompound => write!(f, "a compound needs at least one shape"),
        }
    }
}

impl std::error::Error for TopologyError {}

/// Order-preserving, deterministic indexed map.
///
/// Entries keep insertion order and can be looked up by index or by value.
/// Lookup uses a `BTreeMap` internally so there is no hash-map iteration and
/// every operation is deterministic.
#[derive(Clone, Debug)]
pub struct IndexedMap<T> {
    entries: Vec<T>,
    positions: BTreeMap<T, usize>,
}

impl<T> IndexedMap<T>
where
    T: Ord + Clone,
{
    /// Create an empty map.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            positions: BTreeMap::new(),
        }
    }

    /// Add `value` if absent and return its zero-based index.
    pub fn add(&mut self, value: T) -> usize {
        if let Some(index) = self.positions.get(&value) {
            return *index;
        }
        let index = self.entries.len();
        self.positions.insert(value.clone(), index);
        self.entries.push(value);
        index
    }

    /// Index of `value`, if present.
    pub fn index_of(&self, value: &T) -> Option<usize> {
        self.positions.get(value).copied()
    }

    /// True when `value` is present.
    pub fn contains(&self, value: &T) -> bool {
        self.positions.contains_key(value)
    }

    /// Entry at `index`.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.entries.get(index)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entries in insertion order.
    pub fn entries(&self) -> &[T] {
        &self.entries
    }

    /// Iterate in insertion order.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.entries.iter()
    }

    /// Consume the map and return entries in insertion order.
    pub fn into_vec(self) -> Vec<T> {
        self.entries
    }
}

impl<T> Default for IndexedMap<T>
where
    T: Ord + Clone,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<T> FromIterator<T> for IndexedMap<T>
where
    T: Ord + Clone,
{
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut map = Self::new();
        for value in iter {
            map.add(value);
        }
        map
    }
}

#[derive(Clone)]
struct VertexData {
    point: Point3,
}

#[derive(Clone)]
struct EdgeData {
    curve: CurveHandle,
    parameter_range: (f64, f64),
    start: Shape,
    end: Shape,
}

#[derive(Clone)]
struct WireData {
    edges: Vec<Shape>,
    closed: bool,
}

#[derive(Clone)]
struct FaceData {
    outer_wire: Shape,
    inner_wires: Vec<Shape>,
    surface: Option<SurfaceHandle>,
}

#[derive(Clone)]
struct ShellData {
    faces: Vec<Shape>,
}

#[derive(Clone)]
struct SolidData {
    shells: Vec<Shape>,
}

#[derive(Clone)]
struct CompoundData {
    children: Vec<Shape>,
}

#[derive(Clone)]
enum ShapeBody {
    Vertex(VertexData),
    Edge(EdgeData),
    Wire(WireData),
    Face(FaceData),
    Shell(ShellData),
    Solid(SolidData),
    Compound(CompoundData),
}

#[derive(Clone)]
struct ShapeRecord {
    kind: ShapeKind,
    body: ShapeBody,
    ref_count: u32,
}

/// Parameter-space curve attached to an edge occurrence on a face (G7).
///
/// When a face contains a periodic seam edge, the same `(face, edge)` pair may
/// carry two bindings with opposite [`Orientation`] values.
#[derive(Clone, Debug, PartialEq)]
pub struct FacePcurveBinding {
    /// Face record that owns the parameter space.
    pub face: ShapeId,
    /// Edge record whose 3D curve corresponds to `pcurve`.
    pub edge: ShapeId,
    /// Optional edge orientation on the face (for periodic seams).
    pub orientation: Option<Orientation>,
    /// Curve in the face surface's parameter space, parameterized along the
    /// forward direction of the 3D edge curve.
    pub pcurve: ParameterCurve,
}

impl FacePcurveBinding {
    /// Construct an unoriented pcurve binding for `(face, edge)`.
    pub fn new(face: ShapeId, edge: ShapeId, pcurve: ParameterCurve) -> Self {
        Self {
            face,
            edge,
            orientation: None,
            pcurve,
        }
    }

    /// Construct an oriented pcurve binding for `(face, edge, orientation)`.
    pub fn with_orientation(
        face: ShapeId,
        edge: ShapeId,
        orientation: Orientation,
        pcurve: ParameterCurve,
    ) -> Self {
        Self {
            face,
            edge,
            orientation: Some(orientation),
            pcurve,
        }
    }
}

/// Shared topology arena with stable construction-order ids.
///
/// Records are never removed; every parent reference increments the child's
/// reference count, and clones preserve the ids and counts exactly.
#[derive(Clone)]
pub struct Topology {
    records: Vec<ShapeRecord>,
    pcurves: Vec<FacePcurveBinding>,
    /// Positions in `pcurves` by `(face, edge)`, ascending. Lookups are
    /// constant-time, so solids with many thousands of edge uses stay linear.
    pcurve_index: HashMap<(ShapeId, ShapeId), Vec<usize>>,
    /// Positions in `pcurves` by face, ascending.
    face_pcurve_index: HashMap<ShapeId, Vec<usize>>,
}

impl Default for Topology {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Topology {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Topology")
            .field("shape_count", &self.records.len())
            .finish()
    }
}

impl Topology {
    /// Create an empty topology arena.
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
            pcurves: Vec::new(),
            pcurve_index: HashMap::new(),
            face_pcurve_index: HashMap::new(),
        }
    }

    /// Record a pcurve binding and index it.
    fn push_pcurve(&mut self, binding: FacePcurveBinding) {
        let position = self.pcurves.len();
        self.pcurve_index
            .entry((binding.face, binding.edge))
            .or_default()
            .push(position);
        self.face_pcurve_index
            .entry(binding.face)
            .or_default()
            .push(position);
        self.pcurves.push(binding);
    }

    /// Number of shape records in the arena.
    pub fn shape_count(&self) -> usize {
        self.records.len()
    }

    /// Kind of a record, if it exists.
    pub fn kind(&self, id: ShapeId) -> Option<ShapeKind> {
        self.records.get(id.index()).map(|record| record.kind)
    }

    /// Number of parent references to a record.
    pub fn reference_count(&self, id: ShapeId) -> Option<u32> {
        self.records.get(id.index()).map(|record| record.ref_count)
    }

    /// All record ids of `kind`, in construction order.
    pub fn ids_with_kind(&self, kind: ShapeKind) -> Vec<ShapeId> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                (record.kind == kind).then_some(ShapeId(index as u32))
            })
            .collect()
    }

    /// All record ids referenced more than once, in construction order.
    pub fn shared_shape_ids(&self) -> Vec<ShapeId> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                (record.ref_count > 1).then_some(ShapeId(index as u32))
            })
            .collect()
    }

    /// All edge ids shared by more than one parent, in construction order.
    pub fn shared_edge_ids(&self) -> Vec<ShapeId> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                (record.kind == ShapeKind::Edge && record.ref_count > 1)
                    .then_some(ShapeId(index as u32))
            })
            .collect()
    }

    /// Copy the arena.
    ///
    /// Stable ids, shared record references and reference counts are kept
    /// identical; geometry handles are shared through `Arc`.
    pub fn copy(&self) -> Self {
        self.clone()
    }

    /// Copy the arena and return a root occurrence transformed by `transform`.
    ///
    /// Only the returned root occurrence's placement changes. Every subshape
    /// record still has the same id and reference count as in the original.
    pub fn copy_transformed(&self, shape: Shape, transform: Transform3) -> (Self, Shape) {
        (self.clone(), shape.transformed(transform))
    }

    /// Append every record and pcurve binding of `other` to this arena and
    /// return `root` (an occurrence in `other`) remapped into this arena.
    /// Record ids of `other` are shifted by the returned root's offset; use
    /// [`Topology::append_offset`] to remap further ids from `other`.
    /// Sharing inside `other` is preserved; nothing is shared with records
    /// already in `self`.
    pub fn append(&mut self, other: &Topology, root: Shape) -> Shape {
        let offset = self.records.len() as u32;
        let remap = |shape: Shape| Shape {
            id: ShapeId(shape.id.0 + offset),
            ..shape
        };
        for record in &other.records {
            let body = match &record.body {
                ShapeBody::Vertex(v) => ShapeBody::Vertex(v.clone()),
                ShapeBody::Edge(e) => ShapeBody::Edge(EdgeData {
                    curve: e.curve.clone(),
                    parameter_range: e.parameter_range,
                    start: remap(e.start),
                    end: remap(e.end),
                }),
                ShapeBody::Wire(w) => ShapeBody::Wire(WireData {
                    edges: w.edges.iter().map(|s| remap(*s)).collect(),
                    closed: w.closed,
                }),
                ShapeBody::Face(f) => ShapeBody::Face(FaceData {
                    outer_wire: remap(f.outer_wire),
                    inner_wires: f.inner_wires.iter().map(|s| remap(*s)).collect(),
                    surface: f.surface.clone(),
                }),
                ShapeBody::Shell(s) => ShapeBody::Shell(ShellData {
                    faces: s.faces.iter().map(|x| remap(*x)).collect(),
                }),
                ShapeBody::Solid(s) => ShapeBody::Solid(SolidData {
                    shells: s.shells.iter().map(|x| remap(*x)).collect(),
                }),
                ShapeBody::Compound(c) => ShapeBody::Compound(CompoundData {
                    children: c.children.iter().map(|x| remap(*x)).collect(),
                }),
            };
            self.records.push(ShapeRecord {
                kind: record.kind,
                body,
                ref_count: record.ref_count,
            });
        }
        for binding in &other.pcurves {
            let mut binding = binding.clone();
            binding.face = ShapeId(binding.face.0 + offset);
            binding.edge = ShapeId(binding.edge.0 + offset);
            self.push_pcurve(binding);
        }
        remap(root)
    }

    /// Copy only the subshape reachable from `root` into a fresh topology,
    /// compacting record ids and preserving pcurve bindings on kept faces/edges.
    pub fn extract_subshape(&self, root: Shape) -> Option<(Topology, Shape)> {
        let traversal = self.traverse(root)?;
        let mut ids: Vec<ShapeId> = traversal
            .vertices
            .into_iter()
            .chain(traversal.edges)
            .chain(traversal.wires)
            .chain(traversal.faces)
            .chain(traversal.shells)
            .chain(traversal.solids)
            .chain(traversal.compounds)
            .collect();
        ids.sort_unstable();
        let mapping: BTreeMap<ShapeId, ShapeId> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, ShapeId(index as u32)))
            .collect();
        let mut topology = Topology::new();
        for id in ids {
            let record = self.records.get(id.index())?;
            let remap = |shape: Shape| Shape {
                id: mapping[&shape.id],
                ..shape
            };
            let body = match &record.body {
                ShapeBody::Vertex(vertex) => ShapeBody::Vertex(vertex.clone()),
                ShapeBody::Edge(edge) => ShapeBody::Edge(EdgeData {
                    curve: edge.curve.clone(),
                    parameter_range: edge.parameter_range,
                    start: remap(edge.start),
                    end: remap(edge.end),
                }),
                ShapeBody::Wire(wire) => ShapeBody::Wire(WireData {
                    edges: wire.edges.iter().map(|edge| remap(*edge)).collect(),
                    closed: wire.closed,
                }),
                ShapeBody::Face(face) => ShapeBody::Face(FaceData {
                    outer_wire: remap(face.outer_wire),
                    inner_wires: face.inner_wires.iter().map(|wire| remap(*wire)).collect(),
                    surface: face.surface.clone(),
                }),
                ShapeBody::Shell(shell) => ShapeBody::Shell(ShellData {
                    faces: shell.faces.iter().map(|face| remap(*face)).collect(),
                }),
                ShapeBody::Solid(solid) => ShapeBody::Solid(SolidData {
                    shells: solid.shells.iter().map(|shell| remap(*shell)).collect(),
                }),
                ShapeBody::Compound(compound) => ShapeBody::Compound(CompoundData {
                    children: compound
                        .children
                        .iter()
                        .map(|child| remap(*child))
                        .collect(),
                }),
            };
            topology.records.push(ShapeRecord {
                kind: record.kind,
                body,
                ref_count: record.ref_count,
            });
        }
        for binding in &self.pcurves {
            if let (Some(&face), Some(&edge)) =
                (mapping.get(&binding.face), mapping.get(&binding.edge))
            {
                topology.push_pcurve(FacePcurveBinding {
                    face,
                    edge,
                    orientation: binding.orientation,
                    pcurve: binding.pcurve.clone(),
                });
            }
        }
        let root = Shape {
            id: *mapping.get(&root.id)?,
            ..root
        };
        Some((topology, root))
    }

    /// Remap a record id of an arena appended with [`Topology::append`],
    /// given the id the appended root received and the root's original id.
    pub fn append_offset(original_root: ShapeId, appended_root: ShapeId, id: ShapeId) -> ShapeId {
        ShapeId(id.0 + (appended_root.0 - original_root.0))
    }

    fn push(&mut self, kind: ShapeKind, body: ShapeBody) -> Shape {
        let id = ShapeId(self.records.len() as u32);
        self.records.push(ShapeRecord {
            kind,
            body,
            ref_count: 0,
        });
        Shape::new(id, Orientation::Forward, Transform3::IDENTITY)
    }

    fn bump_ref(&mut self, id: ShapeId) {
        if let Some(record) = self.records.get_mut(id.index()) {
            record.ref_count += 1;
        }
    }

    fn require_kind(&self, id: ShapeId, expected: ShapeKind) -> Result<(), TopologyError> {
        match self.records.get(id.index()) {
            None => Err(TopologyError::UnknownShape(id)),
            Some(record) if record.kind != expected => Err(TopologyError::WrongKind {
                id,
                expected,
                found: record.kind,
            }),
            Some(_) => Ok(()),
        }
    }

    /// Add a vertex at `point` in the root frame.
    pub fn add_vertex(&mut self, point: Point3) -> Shape {
        self.push(ShapeKind::Vertex, ShapeBody::Vertex(VertexData { point }))
    }

    /// Point of a vertex occurrence, including its placement.
    pub fn vertex_point(&self, vertex: Shape) -> Option<Point3> {
        let record = self.records.get(vertex.id.index())?;
        match &record.body {
            ShapeBody::Vertex(data) => Some(vertex.placement.transform_point(data.point)),
            _ => None,
        }
    }

    /// Add an edge along a curve handle between two existing vertex
    /// occurrences.
    ///
    /// The curve's values at `parameter_range.0` and `parameter_range.1` must
    /// coincide with the start and end vertices within
    /// [`CONFUSION_TOLERANCE_MM`].
    pub fn add_edge(
        &mut self,
        curve: CurveHandle,
        parameter_range: (f64, f64),
        start: Shape,
        end: Shape,
    ) -> Result<Shape, TopologyError> {
        self.require_kind(start.id, ShapeKind::Vertex)?;
        self.require_kind(end.id, ShapeKind::Vertex)?;
        let start_point = self
            .vertex_point(start)
            .ok_or(TopologyError::UnknownShape(start.id))?;
        let end_point = self
            .vertex_point(end)
            .ok_or(TopologyError::UnknownShape(end.id))?;
        let curve_start = curve.point_at(parameter_range.0);
        let curve_end = curve.point_at(parameter_range.1);
        if curve_start.distance(start_point) > CONFUSION_TOLERANCE_MM
            || curve_end.distance(end_point) > CONFUSION_TOLERANCE_MM
        {
            return Err(TopologyError::CurveEndpointMismatch);
        }
        self.bump_ref(start.id);
        self.bump_ref(end.id);
        Ok(self.push(
            ShapeKind::Edge,
            ShapeBody::Edge(EdgeData {
                curve,
                parameter_range,
                start,
                end,
            }),
        ))
    }

    /// Build an edge from a curve's natural parameter range, creating its
    /// endpoint vertices.
    pub fn add_edge_from_curve(&mut self, curve: CurveHandle) -> Result<Shape, TopologyError> {
        let range = curve.parameter_range();
        let start_point = curve.point_at(range.0);
        let end_point = curve.point_at(range.1);
        let start = self.add_vertex(start_point);
        let end = if start_point.distance(end_point) <= CONFUSION_TOLERANCE_MM {
            start
        } else {
            self.add_vertex(end_point)
        };
        self.add_edge(curve, range, start, end)
    }

    /// Build an edge from a callable over `parameter_range`.
    pub fn add_edge_from_fn<F>(
        &mut self,
        function: F,
        parameter_range: (f64, f64),
    ) -> Result<Shape, TopologyError>
    where
        F: Fn(f64) -> Point3 + Send + Sync + 'static,
    {
        let curve: CurveHandle = Arc::new(FunctionCurve::with_range(function, parameter_range));
        self.add_edge_from_curve(curve)
    }

    /// Build a straight edge between two existing vertex occurrences.
    pub fn add_line_edge(&mut self, start: Shape, end: Shape) -> Result<Shape, TopologyError> {
        self.require_kind(start.id, ShapeKind::Vertex)?;
        self.require_kind(end.id, ShapeKind::Vertex)?;
        let start_point = self
            .vertex_point(start)
            .ok_or(TopologyError::UnknownShape(start.id))?;
        let end_point = self
            .vertex_point(end)
            .ok_or(TopologyError::UnknownShape(end.id))?;
        if start_point.distance(end_point) <= CONFUSION_TOLERANCE_MM {
            return Err(TopologyError::DegenerateEdge);
        }
        let curve: CurveHandle = Arc::new(LineCurve::new(start_point, end_point));
        self.add_edge(curve, (0.0, 1.0), start, end)
    }

    /// Curve handle stored by an edge occurrence.
    pub fn edge_curve(&self, edge: Shape) -> Option<&CurveHandle> {
        let record = self.records.get(edge.id.index())?;
        match &record.body {
            ShapeBody::Edge(data) => Some(&data.curve),
            _ => None,
        }
    }

    /// Parameter range stored by an edge occurrence.
    pub fn edge_parameter_range(&self, edge: Shape) -> Option<(f64, f64)> {
        let record = self.records.get(edge.id.index())?;
        match &record.body {
            ShapeBody::Edge(data) => Some(data.parameter_range),
            _ => None,
        }
    }

    /// Vertex occurrences at the start and end of an edge, respecting the
    /// edge occurrence's orientation.
    pub fn edge_vertices(&self, edge: Shape) -> Option<(Shape, Shape)> {
        let record = self.records.get(edge.id.index())?;
        let ShapeBody::Edge(data) = &record.body else {
            return None;
        };
        if edge.orientation.is_reversed() {
            Some((data.end, data.start))
        } else {
            Some((data.start, data.end))
        }
    }

    /// World/local endpoints of an edge occurrence, including its placement
    /// and orientation.
    pub fn edge_endpoints(&self, edge: Shape) -> Option<(Point3, Point3)> {
        let (start_vertex, end_vertex) = self.edge_vertices(edge)?;
        let start = self.vertex_point(start_vertex)?;
        let end = self.vertex_point(end_vertex)?;
        Some((
            edge.placement.transform_point(start),
            edge.placement.transform_point(end),
        ))
    }

    fn validate_wire_edges(&self, edges: &[Shape]) -> Result<bool, TopologyError> {
        if edges.is_empty() {
            return Err(TopologyError::EmptyWire);
        }
        for edge in edges {
            self.require_kind(edge.id, ShapeKind::Edge)?;
        }
        for index in 1..edges.len() {
            let previous_end = self
                .edge_endpoints(edges[index - 1])
                .ok_or(TopologyError::UnknownShape(edges[index - 1].id))?
                .1;
            let next_start = self
                .edge_endpoints(edges[index])
                .ok_or(TopologyError::UnknownShape(edges[index].id))?
                .0;
            if previous_end.distance(next_start) > CONFUSION_TOLERANCE_MM {
                return Err(TopologyError::WireDisconnected { index });
            }
        }
        let first_start = self
            .edge_endpoints(edges[0])
            .ok_or(TopologyError::UnknownShape(edges[0].id))?
            .0;
        let last_end = self
            .edge_endpoints(edges[edges.len() - 1])
            .ok_or(TopologyError::UnknownShape(edges[edges.len() - 1].id))?
            .1;
        Ok(first_start.distance(last_end) <= CONFUSION_TOLERANCE_MM)
    }

    /// Build a wire from ordered, connected edge occurrences.
    ///
    /// Connectivity is checked with [`CONFUSION_TOLERANCE_MM`]. The wire may
    /// be open or closed; faces require closed loops.
    pub fn add_wire(&mut self, edges: &[Shape]) -> Result<Shape, TopologyError> {
        let closed = self.validate_wire_edges(edges)?;
        for edge in edges {
            self.bump_ref(edge.id);
        }
        Ok(self.push(
            ShapeKind::Wire,
            ShapeBody::Wire(WireData {
                edges: edges.to_vec(),
                closed,
            }),
        ))
    }

    /// Edge occurrences in a wire.
    pub fn wire_edges(&self, wire: Shape) -> Option<&[Shape]> {
        let record = self.records.get(wire.id.index())?;
        match &record.body {
            ShapeBody::Wire(data) => Some(&data.edges),
            _ => None,
        }
    }

    /// Whether a wire's chain closes back to its starting vertex.
    pub fn wire_is_closed(&self, wire: Shape) -> Option<bool> {
        let record = self.records.get(wire.id.index())?;
        match &record.body {
            ShapeBody::Wire(data) => Some(data.closed),
            _ => None,
        }
    }

    /// Build a face from a closed outer wire, optional inner loops (holes),
    /// and an optional supporting surface.
    pub fn add_face(
        &mut self,
        surface: Option<SurfaceHandle>,
        outer_wire: Shape,
        inner_wires: &[Shape],
    ) -> Result<Shape, TopologyError> {
        self.require_kind(outer_wire.id, ShapeKind::Wire)?;
        if !self
            .wire_is_closed(outer_wire)
            .ok_or(TopologyError::UnknownShape(outer_wire.id))?
        {
            return Err(TopologyError::WireNotClosed);
        }
        for wire in inner_wires {
            self.require_kind(wire.id, ShapeKind::Wire)?;
            if !self
                .wire_is_closed(*wire)
                .ok_or(TopologyError::UnknownShape(wire.id))?
            {
                return Err(TopologyError::WireNotClosed);
            }
        }
        self.bump_ref(outer_wire.id);
        for wire in inner_wires {
            self.bump_ref(wire.id);
        }
        Ok(self.push(
            ShapeKind::Face,
            ShapeBody::Face(FaceData {
                outer_wire,
                inner_wires: inner_wires.to_vec(),
                surface,
            }),
        ))
    }

    /// Build a face directly from outer and hole edge loops.
    pub fn add_face_from_edges(
        &mut self,
        surface: Option<SurfaceHandle>,
        outer_edges: &[Shape],
        hole_edges: &[&[Shape]],
    ) -> Result<Shape, TopologyError> {
        if !self.validate_wire_edges(outer_edges)? {
            return Err(TopologyError::WireNotClosed);
        }
        for edges in hole_edges {
            if !self.validate_wire_edges(edges)? {
                return Err(TopologyError::WireNotClosed);
            }
        }
        let outer_wire = self.add_wire(outer_edges)?;
        let mut hole_wires = Vec::with_capacity(hole_edges.len());
        for edges in hole_edges {
            hole_wires.push(self.add_wire(edges)?);
        }
        self.add_face(surface, outer_wire, &hole_wires)
    }

    /// Outer wire occurrence of a face.
    pub fn face_outer_wire(&self, face: Shape) -> Option<Shape> {
        let record = self.records.get(face.id.index())?;
        match &record.body {
            ShapeBody::Face(data) => Some(data.outer_wire),
            _ => None,
        }
    }

    /// Inner wire occurrences (holes) of a face.
    pub fn face_inner_wires(&self, face: Shape) -> Option<&[Shape]> {
        let record = self.records.get(face.id.index())?;
        match &record.body {
            ShapeBody::Face(data) => Some(&data.inner_wires),
            _ => None,
        }
    }

    /// Supporting surface handle of a face, if one was supplied.
    pub fn face_surface(&self, face: Shape) -> Option<&SurfaceHandle> {
        let record = self.records.get(face.id.index())?;
        match &record.body {
            ShapeBody::Face(data) => data.surface.as_ref(),
            _ => None,
        }
    }

    /// Outward normal of a face at its surface origin, when its supporting
    /// surface provides one. Honors the face occurrence's orientation and
    /// placement rotation.
    pub fn face_normal(&self, face: Shape) -> Option<Vector3> {
        let record = self.records.get(face.id.index())?;
        let ShapeBody::Face(data) = &record.body else {
            return None;
        };
        let surface = data.surface.as_ref()?;
        let local_normal = surface.normal_at(0.0, 0.0)?;
        let mut normal = face.placement.transform_vector(local_normal);
        if face.orientation.is_reversed() {
            normal = -normal;
        }
        normal.normalize().map(|direction| direction.as_vector())
    }

    fn build_polygon_wire(&mut self, points: &[Point3]) -> Result<Shape, TopologyError> {
        let mut vertices = Vec::with_capacity(points.len());
        for point in points {
            vertices.push(self.add_vertex(*point));
        }
        let mut edges = Vec::with_capacity(points.len());
        for index in 0..points.len() {
            let next = (index + 1) % points.len();
            edges.push(self.add_line_edge(vertices[index], vertices[next])?);
        }
        self.add_wire(&edges)
    }

    /// Build a planar face from a closed polygon given by its corner points.
    pub fn add_polygon_face(&mut self, points: &[Point3]) -> Result<Shape, TopologyError> {
        let (clean, surface) = validate_polygon(points)?;
        let wire = self.build_polygon_wire(&clean)?;
        let surface: SurfaceHandle = Arc::new(surface);
        self.add_face(Some(surface), wire, &[])
    }

    /// Build a planar face with inner polygon holes.
    ///
    /// Hole loops are oriented opposite to the outer loop (clockwise for a
    /// counter-clockwise outer polygon).
    pub fn add_polygon_face_with_holes(
        &mut self,
        outer_points: &[Point3],
        holes: &[&[Point3]],
    ) -> Result<Shape, TopologyError> {
        let (outer_clean, surface) = validate_polygon(outer_points)?;
        let face_normal = surface.normal();
        let mut oriented_holes = Vec::with_capacity(holes.len());
        for hole in holes {
            let clean = clean_polygon_points(hole)?;
            let hole_normal = polygon_newell(&clean);
            if hole_normal.length() <= CONFUSION_TOLERANCE_MM {
                return Err(TopologyError::DegeneratePolygon);
            }
            for point in &clean {
                if surface.signed_distance(*point).abs() > CONFUSION_TOLERANCE_MM {
                    return Err(TopologyError::NonPlanarPolygon);
                }
            }
            if hole_normal.dot(face_normal) > 0.0 {
                oriented_holes.push(clean.into_iter().rev().collect::<Vec<_>>());
            } else {
                oriented_holes.push(clean);
            }
        }
        let outer_wire = self.build_polygon_wire(&outer_clean)?;
        let mut hole_wires = Vec::with_capacity(oriented_holes.len());
        for hole in &oriented_holes {
            hole_wires.push(self.build_polygon_wire(hole)?);
        }
        let surface: SurfaceHandle = Arc::new(surface);
        self.add_face(Some(surface), outer_wire, &hole_wires)
    }

    /// Build a shell from face occurrences.
    pub fn add_shell(&mut self, faces: &[Shape]) -> Result<Shape, TopologyError> {
        if faces.is_empty() {
            return Err(TopologyError::EmptyShell);
        }
        for face in faces {
            self.require_kind(face.id, ShapeKind::Face)?;
        }
        for face in faces {
            self.bump_ref(face.id);
        }
        Ok(self.push(
            ShapeKind::Shell,
            ShapeBody::Shell(ShellData {
                faces: faces.to_vec(),
            }),
        ))
    }

    /// Face occurrences in a shell.
    pub fn shell_faces(&self, shell: Shape) -> Option<&[Shape]> {
        let record = self.records.get(shell.id.index())?;
        match &record.body {
            ShapeBody::Shell(data) => Some(&data.faces),
            _ => None,
        }
    }

    /// Build a solid from shell occurrences.
    pub fn add_solid(&mut self, shells: &[Shape]) -> Result<Shape, TopologyError> {
        if shells.is_empty() {
            return Err(TopologyError::EmptySolid);
        }
        for shell in shells {
            self.require_kind(shell.id, ShapeKind::Shell)?;
        }
        for shell in shells {
            self.bump_ref(shell.id);
        }
        Ok(self.push(
            ShapeKind::Solid,
            ShapeBody::Solid(SolidData {
                shells: shells.to_vec(),
            }),
        ))
    }

    /// Shell occurrences in a solid.
    pub fn solid_shells(&self, solid: Shape) -> Option<&[Shape]> {
        let record = self.records.get(solid.id.index())?;
        match &record.body {
            ShapeBody::Solid(data) => Some(&data.shells),
            _ => None,
        }
    }

    /// Build a compound from any existing shape occurrences.
    pub fn add_compound(&mut self, children: &[Shape]) -> Result<Shape, TopologyError> {
        if children.is_empty() {
            return Err(TopologyError::EmptyCompound);
        }
        for child in children {
            if self.records.get(child.id.index()).is_none() {
                return Err(TopologyError::UnknownShape(child.id));
            }
        }
        for child in children {
            self.bump_ref(child.id);
        }
        Ok(self.push(
            ShapeKind::Compound,
            ShapeBody::Compound(CompoundData {
                children: children.to_vec(),
            }),
        ))
    }

    /// Child occurrences of a compound.
    pub fn compound_children(&self, compound: Shape) -> Option<&[Shape]> {
        let record = self.records.get(compound.id.index())?;
        match &record.body {
            ShapeBody::Compound(data) => Some(&data.children),
            _ => None,
        }
    }

    fn collect_ids(&self, id: ShapeId, visited: &mut IndexedMap<ShapeId>) {
        if visited.contains(&id) {
            return;
        }
        let Some(record) = self.records.get(id.index()) else {
            return;
        };
        visited.add(id);
        match &record.body {
            ShapeBody::Vertex(_) => {}
            ShapeBody::Edge(data) => {
                self.collect_ids(data.start.id, visited);
                self.collect_ids(data.end.id, visited);
            }
            ShapeBody::Wire(data) => {
                for edge in &data.edges {
                    self.collect_ids(edge.id, visited);
                }
            }
            ShapeBody::Face(data) => {
                self.collect_ids(data.outer_wire.id, visited);
                for wire in &data.inner_wires {
                    self.collect_ids(wire.id, visited);
                }
            }
            ShapeBody::Shell(data) => {
                for face in &data.faces {
                    self.collect_ids(face.id, visited);
                }
            }
            ShapeBody::Solid(data) => {
                for shell in &data.shells {
                    self.collect_ids(shell.id, visited);
                }
            }
            ShapeBody::Compound(data) => {
                for child in &data.children {
                    self.collect_ids(child.id, visited);
                }
            }
        }
    }

    /// Deterministic traversal of every unique subshape reachable from
    /// `root`, bucketed by kind.
    ///
    /// Each bucket is sorted by stable construction id; the buckets themselves
    /// are ordered vertices → edges → wires → faces → shells → solids →
    /// compounds. Empty if `root` is not in this arena.
    pub fn traverse(&self, root: Shape) -> Option<Traversal> {
        self.records.get(root.id.index())?;
        let mut visited = IndexedMap::new();
        self.collect_ids(root.id, &mut visited);
        let mut traversal = Traversal::default();
        for &id in visited.iter() {
            match self.kind(id)? {
                ShapeKind::Vertex => traversal.vertices.push(id),
                ShapeKind::Edge => traversal.edges.push(id),
                ShapeKind::Wire => traversal.wires.push(id),
                ShapeKind::Face => traversal.faces.push(id),
                ShapeKind::Shell => traversal.shells.push(id),
                ShapeKind::Solid => traversal.solids.push(id),
                ShapeKind::Compound => traversal.compounds.push(id),
            }
        }
        traversal.vertices.sort_unstable();
        traversal.edges.sort_unstable();
        traversal.wires.sort_unstable();
        traversal.faces.sort_unstable();
        traversal.shells.sort_unstable();
        traversal.solids.sort_unstable();
        traversal.compounds.sort_unstable();
        Some(traversal)
    }

    /// Deterministic bottom-up topological order of every unique subshape
    /// reachable from `root`.
    ///
    /// Shapes are ordered by [`ShapeKind::rank`] and then by stable
    /// construction id, so repeated runs and copied/transformed instances
    /// produce identical sequences.
    pub fn topological_sort(&self, root: Shape) -> Option<Vec<ShapeId>> {
        self.records.get(root.id.index())?;
        let mut visited = IndexedMap::new();
        self.collect_ids(root.id, &mut visited);
        let mut ids = visited.into_vec();
        ids.sort_by_key(|id| {
            let rank = self.kind(*id).map(ShapeKind::rank).unwrap_or(u8::MAX);
            (rank, *id)
        });
        Some(ids)
    }

    fn locate_vertex_inner(
        &self,
        current: ShapeId,
        effective: Transform3,
        target: ShapeId,
    ) -> Option<Point3> {
        let record = self.records.get(current.index())?;
        if current == target {
            return match &record.body {
                ShapeBody::Vertex(data) => Some(effective.transform_point(data.point)),
                _ => None,
            };
        }
        let descend = |child: Shape, self_ref: &Self| {
            self_ref.locate_vertex_inner(
                child.id,
                effective.compose(child.placement),
                target,
            )
        };
        match &record.body {
            ShapeBody::Vertex(_) => None,
            ShapeBody::Edge(data) => descend(data.start, self)
                .or_else(|| descend(data.end, self)),
            ShapeBody::Wire(data) => {
                data.edges.iter().find_map(|edge| descend(*edge, self))
            }
            ShapeBody::Face(data) => descend(data.outer_wire, self).or_else(|| {
                data.inner_wires
                    .iter()
                    .find_map(|wire| descend(*wire, self))
            }),
            ShapeBody::Shell(data) => {
                data.faces.iter().find_map(|face| descend(*face, self))
            }
            ShapeBody::Solid(data) => {
                data.shells.iter().find_map(|shell| descend(*shell, self))
            }
            ShapeBody::Compound(data) => {
                data.children.iter().find_map(|child| descend(*child, self))
            }
        }
    }

    /// Locate a vertex subshape under `root`, composing every occurrence
    /// placement from the root down.
    pub fn located_vertex(&self, root: Shape, vertex: ShapeId) -> Option<Point3> {
        if !matches!(self.kind(vertex), Some(ShapeKind::Vertex)) {
            return None;
        }
        self.locate_vertex_inner(root.id, root.placement, vertex)
    }

    /// Attach a parameter-space curve to `(face, edge)` (G7).
    pub fn attach_pcurve(
        &mut self,
        face: ShapeId,
        edge: ShapeId,
        pcurve: ParameterCurve,
    ) -> Result<(), TopologyError> {
        self.require_kind(face, ShapeKind::Face)?;
        self.require_kind(edge, ShapeKind::Edge)?;
        self.push_pcurve(FacePcurveBinding::new(face, edge, pcurve));
        Ok(())
    }

    /// Attach an orientation-specific parameter-space curve to `(face, edge)`
    /// for periodic seams (G7).
    pub fn attach_oriented_pcurve(
        &mut self,
        face: ShapeId,
        edge: ShapeId,
        orientation: Orientation,
        pcurve: ParameterCurve,
    ) -> Result<(), TopologyError> {
        self.require_kind(face, ShapeKind::Face)?;
        self.require_kind(edge, ShapeKind::Edge)?;
        self.push_pcurve(FacePcurveBinding::with_orientation(
            face,
            edge,
            orientation,
            pcurve,
        ));
        Ok(())
    }

    /// All attached parameter-space curve bindings in insertion order.
    pub fn pcurves(&self) -> &[FacePcurveBinding] {
        &self.pcurves
    }

    /// Parameter-space curve bindings attached to `face`.
    pub fn face_pcurves(&self, face: ShapeId) -> Vec<&FacePcurveBinding> {
        self.face_pcurve_index
            .get(&face)
            .map(|positions| positions.iter().map(|&i| &self.pcurves[i]).collect())
            .unwrap_or_default()
    }

    /// Parameter-space curve bindings attached to `(face, edge)`.
    pub fn edge_pcurves(&self, face: ShapeId, edge: ShapeId) -> Vec<&FacePcurveBinding> {
        self.pcurve_index
            .get(&(face, edge))
            .map(|positions| positions.iter().map(|&i| &self.pcurves[i]).collect())
            .unwrap_or_default()
    }

    /// Look up the parameter-space curve for `(face, edge, orientation)`,
    /// preferring an exact orientation match and falling back to an unoriented
    /// binding.
    pub fn pcurve(
        &self,
        face: ShapeId,
        edge: ShapeId,
        orientation: Orientation,
    ) -> Option<&ParameterCurve> {
        let positions = self.pcurve_index.get(&(face, edge))?;
        let latest = |wanted: Option<Orientation>| {
            positions
                .iter()
                .rev()
                .map(|&i| &self.pcurves[i])
                .find(|binding| binding.orientation == wanted)
        };
        latest(Some(orientation))
            .or_else(|| latest(None))
            .map(|binding| &binding.pcurve)
    }

    /// Convert attached pcurves to [`crate::validity::PcurveBinding`] records
    /// for T5 validity checking.
    pub fn validity_pcurves(&self) -> Vec<crate::validity::PcurveBinding> {
        self.pcurves
            .iter()
            .map(|binding| {
                crate::validity::PcurveBinding::new(
                    binding.face,
                    binding.edge,
                    binding.pcurve.clone(),
                )
                .with_orientation(binding.orientation)
            })
            .collect()
    }
}

/// Deterministic traversal buckets produced by [`Topology::traverse`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Traversal {
    /// Reachable vertex ids, ascending construction order.
    pub vertices: Vec<ShapeId>,
    /// Reachable edge ids, ascending construction order.
    pub edges: Vec<ShapeId>,
    /// Reachable wire ids, ascending construction order.
    pub wires: Vec<ShapeId>,
    /// Reachable face ids, ascending construction order.
    pub faces: Vec<ShapeId>,
    /// Reachable shell ids, ascending construction order.
    pub shells: Vec<ShapeId>,
    /// Reachable solid ids, ascending construction order.
    pub solids: Vec<ShapeId>,
    /// Reachable compound ids, ascending construction order.
    pub compounds: Vec<ShapeId>,
}

impl Traversal {
    /// Count of shapes of `kind` in this traversal.
    pub fn count(&self, kind: ShapeKind) -> usize {
        match kind {
            ShapeKind::Vertex => self.vertices.len(),
            ShapeKind::Edge => self.edges.len(),
            ShapeKind::Wire => self.wires.len(),
            ShapeKind::Face => self.faces.len(),
            ShapeKind::Shell => self.shells.len(),
            ShapeKind::Solid => self.solids.len(),
            ShapeKind::Compound => self.compounds.len(),
        }
    }

    /// True when `id` appears in any bucket.
    pub fn contains(&self, id: ShapeId) -> bool {
        self.vertices.contains(&id)
            || self.edges.contains(&id)
            || self.wires.contains(&id)
            || self.faces.contains(&id)
            || self.shells.contains(&id)
            || self.solids.contains(&id)
            || self.compounds.contains(&id)
    }
}

fn clean_polygon_points(points: &[Point3]) -> Result<Vec<Point3>, TopologyError> {
    if points.len() < 3 {
        return Err(TopologyError::NotEnoughPolygonPoints);
    }
    let mut clean = points.to_vec();
    if clean.len() > 3
        && clean[clean.len() - 1].distance(clean[0]) <= CONFUSION_TOLERANCE_MM
    {
        clean.pop();
    }
    if clean.len() < 3 {
        return Err(TopologyError::NotEnoughPolygonPoints);
    }
    for index in 0..clean.len() {
        let next = (index + 1) % clean.len();
        if clean[index].distance(clean[next]) <= CONFUSION_TOLERANCE_MM {
            return Err(TopologyError::DegeneratePolygon);
        }
    }
    Ok(clean)
}

fn polygon_newell(points: &[Point3]) -> Vector3 {
    let origin = points[0];
    let mut normal = Vector3::ZERO;
    for index in 0..points.len() {
        let a = points[index] - origin;
        let b = points[(index + 1) % points.len()] - origin;
        normal += a.cross(b);
    }
    normal
}

fn validate_polygon(points: &[Point3]) -> Result<(Vec<Point3>, PlanarSurface), TopologyError> {
    let clean = clean_polygon_points(points)?;
    let normal = polygon_newell(&clean);
    if normal.length() <= CONFUSION_TOLERANCE_MM {
        return Err(TopologyError::DegeneratePolygon);
    }
    let surface = PlanarSurface::from_polygon(&clean).ok_or(TopologyError::DegeneratePolygon)?;
    for point in &clean {
        if surface.signed_distance(*point).abs() > CONFUSION_TOLERANCE_MM {
            return Err(TopologyError::NonPlanarPolygon);
        }
    }
    Ok((clean, surface))
}

impl Snapshot for ShapeId {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.0.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        u32::read(input).map(Self)
    }
}

impl Snapshot for Orientation {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        out.push(match self {
            Self::Forward => 0,
            Self::Reversed => 1,
            Self::Internal => 2,
            Self::External => 3,
        });
        Some(())
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(match u8::read(input)? {
            0 => Self::Forward,
            1 => Self::Reversed,
            2 => Self::Internal,
            3 => Self::External,
            _ => return None,
        })
    }
}

crate::snapshot_struct!(Shape {
    id,
    orientation,
    placement,
});
crate::snapshot_struct!(LineCurve { start, end });
crate::snapshot_struct!(PlanarSurface {
    origin,
    u_axis,
    v_axis,
});
crate::snapshot_struct!(FacePcurveBinding {
    face,
    edge,
    orientation,
    pcurve,
});
crate::snapshot_struct!(VertexData { point });
crate::snapshot_struct!(EdgeData {
    curve,
    parameter_range,
    start,
    end,
});
crate::snapshot_struct!(WireData { edges, closed });
crate::snapshot_struct!(FaceData {
    outer_wire,
    inner_wires,
    surface,
});
crate::snapshot_struct!(ShellData { faces });
crate::snapshot_struct!(SolidData { shells });
crate::snapshot_struct!(CompoundData { children });

impl Snapshot for ShapeRecord {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        out.push(self.kind.rank());
        self.ref_count.write(out)?;
        match &self.body {
            ShapeBody::Vertex(data) => data.write(out),
            ShapeBody::Edge(data) => data.write(out),
            ShapeBody::Wire(data) => data.write(out),
            ShapeBody::Face(data) => data.write(out),
            ShapeBody::Shell(data) => data.write(out),
            ShapeBody::Solid(data) => data.write(out),
            ShapeBody::Compound(data) => data.write(out),
        }
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let rank = u8::read(input)?;
        let ref_count = u32::read(input)?;
        let (kind, body) = match rank {
            0 => (ShapeKind::Vertex, ShapeBody::Vertex(Snapshot::read(input)?)),
            1 => (ShapeKind::Edge, ShapeBody::Edge(Snapshot::read(input)?)),
            2 => (ShapeKind::Wire, ShapeBody::Wire(Snapshot::read(input)?)),
            3 => (ShapeKind::Face, ShapeBody::Face(Snapshot::read(input)?)),
            4 => (ShapeKind::Shell, ShapeBody::Shell(Snapshot::read(input)?)),
            5 => (ShapeKind::Solid, ShapeBody::Solid(Snapshot::read(input)?)),
            6 => (
                ShapeKind::Compound,
                ShapeBody::Compound(Snapshot::read(input)?),
            ),
            _ => return None,
        };
        Some(Self {
            kind,
            body,
            ref_count,
        })
    }
}

impl Snapshot for Topology {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.records.write(out)?;
        self.pcurves.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let mut topology = Self {
            records: Snapshot::read(input)?,
            ..Self::new()
        };
        for binding in Vec::<FacePcurveBinding>::read(input)? {
            topology.push_pcurve(binding);
        }
        Some(topology)
    }
}
