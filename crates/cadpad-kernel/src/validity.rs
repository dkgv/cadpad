//! Topological and geometric validity checking (T5).
//!
//! Checks run in the documented cheap-to-expensive order:
//!
//! 1. every vertex lies on its incident edges within tolerance;
//! 2. every edge's 3D curve agrees with each attached pcurve at 32 samples;
//! 3. wires are closed and oriented in parameter space, outer loops CCW and
//!    inner loops CW;
//! 4. each edge of a closed shell is used exactly twice with opposite
//!    orientations;
//! 5. trimmed face loops do not self-intersect (F3 predicates);
//! 6. shells do not intersect one another (G8 spatial index candidates);
//! 7. shell signed volume is positive for an outer shell and negative for a
//!    void.
//!
//! [`Topology`] does not store parameter-space curves, so callers that have
//! pcurves attach them with [`PcurveBinding`] and [`ValidityChecker::with_pcurves`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use crate::math::{Aabb3, Point2, Point3, Transform3, Vector3};
use crate::predicates::{orient2d, point_in_polygon, PointLocation, Sign};
use crate::spatial::Bvh;
use crate::surfaces::{ParameterCurve, PCURVE_CONSISTENCY_SAMPLES};
use crate::tolerance::{CONFUSION_TOLERANCE_MM, FINE_CHORD_TOLERANCE, MIN_CHORD_TOLERANCE};
use crate::topology::{
    Orientation, Shape, ShapeId, ShapeKind, Topology,
};

/// Machine-cheap validity failure code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValidityCode {
    /// A vertex does not lie on the endpoint of its edge curve.
    VertexNotOnEdge,
    /// A pcurve disagrees with its edge's 3D curve.
    PcurveMismatch,
    /// A wire is not closed.
    WireNotClosed,
    /// The outer loop of a face is not counter-clockwise.
    OuterLoopNotCcw,
    /// An inner loop (hole) of a face is not clockwise.
    InnerLoopNotCw,
    /// An edge of a closed shell is not used exactly twice.
    EdgeUseCount,
    /// An edge shared by two faces in a shell is used twice in the same
    /// direction.
    EdgeOrientation,
    /// A trimmed face loop crosses itself or another loop of the face.
    FaceSelfIntersection,
    /// Two distinct shells intersect.
    ShellIntersection,
    /// A solid's outer shell does not have positive signed volume.
    NonPositiveVolume,
    /// A void shell does not have negative signed volume.
    VoidNonNegativeVolume,
    /// A check could not find the geometry it needs (for example a pcurve
    /// without a supporting surface).
    MissingGeometry,
}

impl ValidityCode {
    /// Stable symbolic name for diagnostics and tests.
    pub const fn name(self) -> &'static str {
        match self {
            Self::VertexNotOnEdge => "VERTEX_NOT_ON_EDGE",
            Self::PcurveMismatch => "PCURVE_MISMATCH",
            Self::WireNotClosed => "WIRE_NOT_CLOSED",
            Self::OuterLoopNotCcw => "OUTER_LOOP_NOT_CCW",
            Self::InnerLoopNotCw => "INNER_LOOP_NOT_CW",
            Self::EdgeUseCount => "EDGE_USE_COUNT",
            Self::EdgeOrientation => "EDGE_ORIENTATION",
            Self::FaceSelfIntersection => "FACE_SELF_INTERSECTION",
            Self::ShellIntersection => "SHELL_INTERSECTION",
            Self::NonPositiveVolume => "NON_POSITIVE_VOLUME",
            Self::VoidNonNegativeVolume => "VOID_NON_NEGATIVE_VOLUME",
            Self::MissingGeometry => "MISSING_GEOMETRY",
        }
    }
}

impl fmt::Display for ValidityCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One validity failure: code, involved entities and a human-readable detail.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidityFailure {
    /// Failure classification.
    pub code: ValidityCode,
    /// Entities involved in the failure, in deterministic order.
    pub entities: Vec<ShapeId>,
    /// Short diagnostic description.
    pub detail: String,
}

impl fmt::Display for ValidityFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ValidityFailure {}

/// A parameter-space curve attached to an edge occurrence in a face.
///
/// The curve is parameterized in the normalized direction of the edge's 3D
/// curve (start at `0`, end at `1`). The checker samples both curves at the
/// same normalized parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct PcurveBinding {
    /// Face occurrence using the edge.
    pub face: ShapeId,
    /// Edge record used by the face loop.
    pub edge: ShapeId,
    /// Curve in the face surface's parameter space.
    pub pcurve: ParameterCurve,
    /// Edge orientation on the face this binding belongs to; set for the
    /// two uses of a periodic seam edge, `None` otherwise.
    pub orientation: Option<crate::topology::Orientation>,
}

impl PcurveBinding {
    /// Attach a pcurve to `(face, edge)`.
    pub fn new(face: ShapeId, edge: ShapeId, pcurve: ParameterCurve) -> Self {
        Self {
            face,
            edge,
            pcurve,
            orientation: None,
        }
    }

    /// Restrict the binding to one oriented use of the edge (seam edges).
    pub fn with_orientation(mut self, orientation: Option<crate::topology::Orientation>) -> Self {
        self.orientation = orientation;
        self
    }
}

/// Validity checker over a [`Topology`] arena with optional pcurve bindings.
#[derive(Clone, Debug)]
pub struct ValidityChecker<'a> {
    topology: &'a Topology,
    pcurves: &'a [PcurveBinding],
    tolerance: f64,
}

impl<'a> ValidityChecker<'a> {
    /// Build a checker over `topology` with the crate's F2 coincidence
    /// tolerance and no pcurves.
    pub fn new(topology: &'a Topology) -> Self {
        Self {
            topology,
            pcurves: &[],
            tolerance: CONFUSION_TOLERANCE_MM,
        }
    }

    /// Build a checker with attached pcurves.
    pub fn with_pcurves(topology: &'a Topology, pcurves: &'a [PcurveBinding]) -> Self {
        Self {
            topology,
            pcurves,
            tolerance: CONFUSION_TOLERANCE_MM,
        }
    }

    /// Override the linear tolerance used by all checks. Non-finite or
    /// negative values keep the default.
    pub fn with_tolerance(mut self, tolerance_mm: f64) -> Self {
        if tolerance_mm.is_finite() && tolerance_mm >= 0.0 {
            self.tolerance = tolerance_mm;
        }
        self
    }

    /// Run all checks in order, returning the first failure.
    pub fn validate(&self) -> Result<(), ValidityFailure> {
        self.validate_members(false)
    }

    /// Compound members are independent solids and can share boundaries.
    /// Still check intersections between every pair of shells of each solid.
    pub(crate) fn validate_members(&self, independent: bool) -> Result<(), ValidityFailure> {
        self.check_vertices_on_edges()?;
        self.check_pcurves()?;
        self.check_wires_and_loops()?;
        self.check_shell_edge_uses()?;
        self.check_face_self_intersections()?;
        if independent {
            for id in self.topology.ids_with_kind(ShapeKind::Solid) {
                if let Some(shells) = self.topology.solid_shells(Self::base_shape(id)) {
                    self.check_shell_intersections(shells.iter().map(|s| s.id()).collect())?;
                }
            }
        } else {
            self.check_shell_intersections(self.topology.ids_with_kind(ShapeKind::Shell))?;
        }
        self.check_signed_volumes()?;
        Ok(())
    }

    /// Boolean form of [`ValidityChecker::validate`].
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }

    fn failure(&self, code: ValidityCode, entities: Vec<ShapeId>, detail: impl Into<String>) -> ValidityFailure {
        ValidityFailure {
            code,
            entities,
            detail: detail.into(),
        }
    }

    fn base_shape(id: ShapeId) -> Shape {
        Shape::new(id, Orientation::Forward, Transform3::IDENTITY)
    }

    // -----------------------------------------------------------------
    // Check 1: vertices lie on their edges
    // -----------------------------------------------------------------

    fn check_vertices_on_edges(&self) -> Result<(), ValidityFailure> {
        for edge_id in self.topology.ids_with_kind(ShapeKind::Edge) {
            let edge = Self::base_shape(edge_id);
            let Some(curve) = self.topology.edge_curve(edge) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![edge_id],
                    "edge has no backing curve",
                ));
            };
            let Some(range) = self.topology.edge_parameter_range(edge) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![edge_id],
                    "edge has no parameter range",
                ));
            };
            let Some((start, end)) = self.topology.edge_endpoints(edge) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![edge_id],
                    "edge endpoints cannot be resolved",
                ));
            };
            let placement = edge.placement();
            let curve_start = placement.transform_point(curve.point_at(range.0));
            let curve_end = placement.transform_point(curve.point_at(range.1));
            let start_ok = curve_start.is_finite()
                && start.is_finite()
                && curve_start.distance(start) <= self.tolerance;
            let end_ok = curve_end.is_finite()
                && end.is_finite()
                && curve_end.distance(end) <= self.tolerance;
            if !start_ok || !end_ok {
                let mut entities = vec![edge_id];
                if let Some((start_vertex, end_vertex)) = self.topology.edge_vertices(edge) {
                    entities.push(start_vertex.id());
                    if end_vertex.id() != start_vertex.id() {
                        entities.push(end_vertex.id());
                    }
                }
                return Err(self.failure(
                    ValidityCode::VertexNotOnEdge,
                    entities,
                    format!(
                        "edge curve endpoints miss vertices (start {:.3e} mm, end {:.3e} mm)",
                        curve_start.distance(start),
                        curve_end.distance(end),
                    ),
                ));
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Check 2: pcurve / 3D curve agreement
    // -----------------------------------------------------------------

    fn check_pcurves(&self) -> Result<(), ValidityFailure> {
        for binding in self.pcurves {
            let face = Self::base_shape(binding.face);
            let Some(surface) = self.topology.face_surface(face) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![binding.face, binding.edge],
                    "pcurve references a face without a supporting surface",
                ));
            };
            let edge = Self::base_shape(binding.edge);
            let Some(curve) = self.topology.edge_curve(edge) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![binding.face, binding.edge],
                    "pcurve references an edge without a curve",
                ));
            };
            let Some(range) = self.topology.edge_parameter_range(edge) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![binding.face, binding.edge],
                    "pcurve references an edge without a parameter range",
                ));
            };
            let samples = PCURVE_CONSISTENCY_SAMPLES.max(2);
            let mut maximum = 0.0f64;
            let mut finite = true;
            for index in 0..samples {
                let s = index as f64 / (samples - 1) as f64;
                let uv = binding.pcurve.eval_normalized(s);
                let on_surface = surface.point_at(uv.x, uv.y);
                let t = range.0 + (range.1 - range.0) * s;
                let on_curve = edge
                    .placement()
                    .transform_point(curve.point_at(t));
                if !on_surface.is_finite() || !on_curve.is_finite() {
                    finite = false;
                    break;
                }
                let distance = on_surface.distance(on_curve);
                if distance > maximum {
                    maximum = distance;
                }
            }
            if !finite || maximum > self.tolerance {
                return Err(self.failure(
                    ValidityCode::PcurveMismatch,
                    vec![binding.face, binding.edge],
                    format!(
                        "pcurve deviates from 3D curve by {:.3e} mm at {} samples",
                        maximum, samples
                    ),
                ));
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Check 3: closed wires and parameter-space loop orientation
    // -----------------------------------------------------------------

    fn check_wires_and_loops(&self) -> Result<(), ValidityFailure> {
        for wire_id in self.topology.ids_with_kind(ShapeKind::Wire) {
            let wire = Self::base_shape(wire_id);
            match self.topology.wire_is_closed(wire) {
                Some(true) => {}
                Some(false) => {
                    return Err(self.failure(
                        ValidityCode::WireNotClosed,
                        vec![wire_id],
                        "wire is open",
                    ));
                }
                None => {
                    return Err(self.failure(
                        ValidityCode::MissingGeometry,
                        vec![wire_id],
                        "wire record is missing",
                    ));
                }
            }
        }

        let mut by_use: HashMap<(ShapeId, ShapeId), Vec<usize>> = HashMap::new();
        for (index, binding) in self.pcurves.iter().enumerate() {
            by_use.entry((binding.face, binding.edge)).or_default().push(index);
        }
        let area_tolerance = self.tolerance * self.tolerance;
        for face_occ in self.face_occurrences() {
            let face_id = face_occ.id();
            let Some(outer_wire) = self.topology.face_outer_wire(face_occ) else {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![face_id],
                    "face has no outer wire",
                ));
            };
            let mut inner_wires = Vec::new();
            if let Some(inners) = self.topology.face_inner_wires(face_occ) {
                inner_wires.extend_from_slice(inners);
            }

            // Reference normal includes the face occurrence orientation so
            // flipping a face without reversing its loops is detected.
            let reference_normal = self.face_reference_normal(face_occ);
            let check_loop = |wire: Shape, is_outer: bool| -> Result<(), ValidityFailure> {
                let closed = self.topology.wire_is_closed(wire).unwrap_or(false);
                if !closed {
                    return Err(self.failure(
                        ValidityCode::WireNotClosed,
                        vec![wire.id(), face_id],
                        "face loop wire is not closed",
                    ));
                }
                let area = if let Some(uv) = self.loop_uv_points(face_id, wire, &by_use) {
                    let raw = signed_area_2d(&uv);
                    let sign = orientation_sign(face_occ.orientation());
                    raw * sign
                } else {
                    let points = self
                        .loop_points_3d(wire, loop_sample_count())
                        .ok_or_else(|| {
                            self.failure(
                                ValidityCode::MissingGeometry,
                                vec![wire.id(), face_id],
                                "face loop geometry cannot be sampled",
                            )
                        })?;
                    let area = signed_area_3d(&points, reference_normal);
                    area
                };
                if is_outer {
                    if area <= area_tolerance {
                        return Err(self.failure(
                            ValidityCode::OuterLoopNotCcw,
                            vec![face_id, wire.id()],
                            format!(
                                "outer loop signed area {:.3e} is not counter-clockwise",
                                area
                            ),
                        ));
                    }
                } else if area >= -area_tolerance {
                    return Err(self.failure(
                        ValidityCode::InnerLoopNotCw,
                        vec![face_id, wire.id()],
                        format!(
                            "inner loop signed area {:.3e} is not clockwise",
                            area
                        ),
                    ));
                }
                Ok(())
            };

            check_loop(outer_wire, true)?;
            for inner in inner_wires {
                check_loop(inner, false)?;
            }
        }
        Ok(())
    }

    fn face_occurrences(&self) -> Vec<Shape> {
        let mut occurrences = Vec::new();
        let mut seen = BTreeSet::new();
        let mut seen_ids = BTreeSet::new();
        for shell_id in self.topology.ids_with_kind(ShapeKind::Shell) {
            let shell = Self::base_shape(shell_id);
            if let Some(faces) = self.topology.shell_faces(shell) {
                for face in faces {
                    let key = (face.id(), orientation_key(face.orientation()));
                    if seen.insert(key) {
                        occurrences.push(*face);
                        seen_ids.insert(face.id());
                    }
                }
            }
        }
        for face_id in self.topology.ids_with_kind(ShapeKind::Face) {
            let key = (face_id, orientation_key(Orientation::Forward));
            if !seen.contains(&key) && !seen_ids.contains(&face_id) {
                occurrences.push(Self::base_shape(face_id));
            }
        }
        occurrences
    }

    fn face_reference_normal(&self, face: Shape) -> Vector3 {
        if let Some(normal) = self.topology.face_normal(face) {
            if normal.length() > self.tolerance {
                return normal;
            }
        }
        if let Some(outer) = self.topology.face_outer_wire(face) {
            if let Some(points) = self.loop_points_3d(outer, loop_sample_count()) {
                if let Some(normal) = polygon_normal(&points) {
                    let sign = orientation_sign(face.orientation());
                    return normal * sign;
                }
            }
        }
        Vector3::Z
    }

    // -----------------------------------------------------------------
    // Check 4: manifold edge uses with opposite orientations
    // -----------------------------------------------------------------

    fn check_shell_edge_uses(&self) -> Result<(), ValidityFailure> {
        for shell_id in self.topology.ids_with_kind(ShapeKind::Shell) {
            let shell = Self::base_shape(shell_id);
            let Some(faces) = self.topology.shell_faces(shell) else {
                continue;
            };
            let mut uses: BTreeMap<ShapeId, Vec<bool>> = BTreeMap::new();
            for face in faces {
                for wire in self.face_wires(*face) {
                    let wire_orientation = shell.orientation().compose(wire.orientation());
                    let Some(edges) = self.topology.wire_edges(wire) else {
                        continue;
                    };
                    for edge in edges {
                        let effective = wire_orientation.compose(edge.orientation());
                        uses.entry(edge.id())
                            .or_default()
                            .push(effective.is_reversed());
                    }
                }
            }
            for (edge_id, occurrences) in &uses {
                if occurrences.len() != 2 {
                    return Err(self.failure(
                        ValidityCode::EdgeUseCount,
                        vec![edge_id.to_owned(), shell_id],
                        format!(
                            "edge is used {} times in the shell, expected 2",
                            occurrences.len()
                        ),
                    ));
                }
                if occurrences[0] == occurrences[1] {
                    return Err(self.failure(
                        ValidityCode::EdgeOrientation,
                        vec![edge_id.to_owned(), shell_id],
                        "edge is used twice in the same orientation",
                    ));
                }
            }
        }
        Ok(())
    }


    fn face_wires(&self, face: Shape) -> Vec<Shape> {
        let mut wires = Vec::new();
        if let Some(outer) = self.topology.face_outer_wire(face) {
            wires.push(outer);
        }
        if let Some(inners) = self.topology.face_inner_wires(face) {
            wires.extend_from_slice(inners);
        }
        wires
    }

    // -----------------------------------------------------------------
    // Check 5: trimmed face self-intersection via F3 predicates
    // -----------------------------------------------------------------

    fn check_face_self_intersections(&self) -> Result<(), ValidityFailure> {
        let binding_index = self.pcurve_index();
        for face_id in self.topology.ids_with_kind(ShapeKind::Face) {
            let face = Self::base_shape(face_id);
            let reference_normal = self.face_reference_normal(face);
            let wires = self.face_wires(face);
            if wires.is_empty() {
                continue;
            }
            // A face's trimming loops live in its surface's parameter space.
            // Projecting the 3D loop onto one plane is only exact for planar
            // faces: a multi-turn helical or wrapped face overlaps itself
            // when flattened although its (u, v) loop is simple. Use the
            // pcurves when every wire of the face has a complete, continuous
            // uv loop; otherwise project ALL wires so the mutual-crossing
            // checks never compare incompatible coordinate systems.
            let uv_loops = self.face_loops_uv(&binding_index, face_id, &wires);
            let from_pcurves = uv_loops.is_some();
            let loops: Vec<Vec<Point2>> = if let Some(uv_loops) = uv_loops {
                uv_loops
            } else {
                let mut projected_loops = Vec::with_capacity(wires.len());
                let mut all_sampled = true;
                for wire in &wires {
                    let Some(points) = self.loop_points_3d(*wire, loop_sample_count()) else {
                        all_sampled = false;
                        break;
                    };
                    projected_loops.push(project_points_2d(&points, reference_normal));
                }
                if !all_sampled {
                    continue;
                }
                projected_loops
            };
            let Some(mut message) = loops_crossing(&loops) else {
                continue;
            };
            // Chords of a curved pcurve can cross a trim that runs within
            // micrometres of the curve (rounded authored coordinates). Before
            // failing, resample the curved pcurves until their chords lie
            // within a fixed fine bound of the curves and check again.
            if from_pcurves {
                let fine = self.face_loops_uv_with(
                    &binding_index,
                    face_id,
                    &wires,
                    Some(FINE_CHORD_TOLERANCE),
                );
                match fine.as_deref().map(loops_crossing) {
                    Some(None) => continue,
                    Some(Some(fine_message)) => message = fine_message,
                    None => {}
                }
            }
            return Err(self.failure(
                ValidityCode::FaceSelfIntersection,
                vec![face_id],
                message,
            ));
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Check 6: shell mutual intersection through the G8 spatial index
    // -----------------------------------------------------------------

    fn check_shell_intersections(&self, shell_ids: Vec<ShapeId>) -> Result<(), ValidityFailure> {
        struct FaceEntry {
            face: Shape,
            shell: ShapeId,
            bounds: Aabb3,
            triangles: Vec<[Point3; 3]>,
        }

        if shell_ids.len() < 2 {
            return Ok(());
        }
        let mut entries = Vec::new();
        for shell_id in shell_ids {
            let shell = Self::base_shape(shell_id);
            let Some(faces) = self.topology.shell_faces(shell) else {
                continue;
            };
            for face in faces {
                let Some(outer) = self.topology.face_outer_wire(*face) else {
                    continue;
                };
                let Some(points) = self.loop_points_3d(outer, loop_sample_count()) else {
                    continue;
                };
                if points.len() < 3 {
                    continue;
                }
                let bounds = Aabb3::from_points(points.iter().copied());
                let normal = self.face_reference_normal(*face);
                let triangles = self.face_triangles(*face, &points, normal);
                entries.push(FaceEntry {
                    face: *face,
                    shell: shell_id,
                    bounds,
                    triangles,
                });
            }
        }
        if entries.len() < 2 {
            return Ok(());
        }
        let boxes: Vec<Aabb3> = entries.iter().map(|entry| entry.bounds).collect();
        let bvh = Bvh::build_with_tolerance(&boxes, self.tolerance);
        for (first, second) in bvh.overlapping_pairs() {
            let a = &entries[first];
            let b = &entries[second];
            if a.shell == b.shell {
                continue;
            }
            if a.triangles.is_empty() || b.triangles.is_empty() {
                continue;
            }
            let mut intersects = false;
            'triangles: for left in &a.triangles {
                for right in &b.triangles {
                    if triangles_intersect(*left, *right, self.tolerance) {
                        intersects = true;
                        break 'triangles;
                    }
                }
            }
            if intersects {
                return Err(self.failure(
                    ValidityCode::ShellIntersection,
                    vec![a.face.id(), b.face.id(), a.shell, b.shell],
                    "faces of two shells intersect",
                ));
            }
        }
        Ok(())
    }

    fn face_triangles(
        &self,
        face: Shape,
        outer_points: &[Point3],
        normal: Vector3,
    ) -> Vec<[Point3; 3]> {
        let projected = project_points_2d(outer_points, normal);
        let simplified = simplify_polygon_indices(&projected);
        if simplified.len() < 3 {
            return Vec::new();
        }
        let indices = ear_clip(&projected, &simplified);
        let mut result = Vec::with_capacity(indices.len());
        let mut hole_polygons = Vec::new();
        if let Some(inners) = self.topology.face_inner_wires(face) {
            for hole in inners {
                if let Some(points) = self.loop_points_3d(*hole, loop_sample_count()) {
                    hole_polygons.push(project_points_2d(&points, normal));
                }
            }
        }
        for triangle in indices {
            let a = outer_points[triangle[0]];
            let b = outer_points[triangle[1]];
            let c = outer_points[triangle[2]];
            let centroid = Point3::new(
                (a.x + b.x + c.x) / 3.0,
                (a.y + b.y + c.y) / 3.0,
                (a.z + b.z + c.z) / 3.0,
            );
            let centroid_2d = project_point_2d(centroid, normal, Point3::ORIGIN);
            let in_hole = hole_polygons.iter().any(|polygon| {
                point_in_polygon(polygon, centroid_2d) == PointLocation::Inside
            });
            if !in_hole {
                result.push([a, b, c]);
            }
        }
        result
    }

    // -----------------------------------------------------------------
    // Check 7: signed volume positive for outer shells, negative for voids
    // -----------------------------------------------------------------

    fn check_signed_volumes(&self) -> Result<(), ValidityFailure> {
        let mut referenced_shells = BTreeSet::new();
        let volume_tolerance = self.tolerance;
        for solid_id in self.topology.ids_with_kind(ShapeKind::Solid) {
            let solid = Self::base_shape(solid_id);
            let Some(shells) = self.topology.solid_shells(solid) else {
                continue;
            };
            if let [shell] = shells
                && self.clearly_positive(*shell, volume_tolerance)
            {
                referenced_shells.insert(shell.id());
                continue;
            }
            let mut volumes = Vec::with_capacity(shells.len());
            for shell in shells {
                referenced_shells.insert(shell.id());
                volumes.push((*shell, self.shell_signed_volume(*shell)));
            }
            if volumes.is_empty() {
                return Err(self.failure(
                    ValidityCode::MissingGeometry,
                    vec![solid_id],
                    "solid has no shells",
                ));
            }
            if volumes.len() == 1 {
                let (shell, volume) = volumes[0];
                if volume <= volume_tolerance {
                    return Err(self.failure(
                        ValidityCode::NonPositiveVolume,
                        vec![shell.id(), solid_id],
                        format!("solid signed volume {:.6} is not positive", volume),
                    ));
                }
                continue;
            }
            let outer_index = volumes
                .iter()
                .enumerate()
                .max_by(|(_, (_, left)), (_, (_, right))| {
                    left.abs().total_cmp(&right.abs())
                })
                .map(|(index, _)| index)
                .unwrap_or(0);
            let (outer_shell, outer_volume) = volumes[outer_index];
            if outer_volume <= volume_tolerance {
                return Err(self.failure(
                    ValidityCode::NonPositiveVolume,
                    vec![outer_shell.id(), solid_id],
                    format!(
                        "outer shell signed volume {:.6} is not positive",
                        outer_volume
                    ),
                ));
            }
            for (index, (shell, volume)) in volumes.iter().enumerate() {
                if index == outer_index {
                    continue;
                }
                if *volume >= -volume_tolerance {
                    return Err(self.failure(
                        ValidityCode::VoidNonNegativeVolume,
                        vec![shell.id(), solid_id],
                        format!("void shell signed volume {:.6} is not negative", volume),
                    ));
                }
            }
        }
        for shell_id in self.topology.ids_with_kind(ShapeKind::Shell) {
            if referenced_shells.contains(&shell_id) {
                continue;
            }
            let shell = Self::base_shape(shell_id);
            if self.clearly_positive(shell, volume_tolerance) {
                continue;
            }
            let volume = self.shell_signed_volume(shell);
            if volume <= volume_tolerance {
                return Err(self.failure(
                    ValidityCode::NonPositiveVolume,
                    vec![shell_id],
                    format!("shell signed volume {:.6} is not positive", volume),
                ));
            }
        }
        Ok(())
    }

    /// A cheap test that spares most shells the exact volume, of which only the
    /// sign matters here. An unclear result is left to `shell_signed_volume`.
    fn clearly_positive(&self, shell: Shape, tolerance: f64) -> bool {
        self.topology.shell_faces(shell).is_some_and(|faces| {
            faces
                .iter()
                .all(|face| crate::geom::face_surface_geom(self.topology, *face).is_some())
        }) && crate::brep_props::volume_clearly_above(self.topology, shell, tolerance)
    }

    fn shell_signed_volume(&self, shell: Shape) -> f64 {
        let Some(faces) = self.topology.shell_faces(shell) else {
            return 0.0;
        };
        // Exact signed volume when every face has typed geometry: a polygon
        // fan over loop vertices is only exact for planar polyhedra and gives
        // ~0 for curved faces (a cylinder wall bounded by two circles).
        let all_typed = faces
            .iter()
            .all(|face| crate::geom::face_surface_geom(self.topology, *face).is_some());
        if all_typed {
            if let Ok(volume) = crate::brep_props::topology_signed_volume(self.topology, shell) {
                return volume;
            }
        }
        let shell_sign = orientation_sign(shell.orientation());
        let mut total = 0.0f64;
        for face in faces {
            let face_sign = shell_sign * orientation_sign(face.orientation());
            let mut face_contrib = 0.0f64;
            for wire in self.face_wires(*face) {
                if let Some(points) = self.loop_points_3d(wire, 2) {
                    face_contrib += fan_volume_contribution(&points);
                }
            }
            total += face_contrib * face_sign;
        }
        total
    }

    // -----------------------------------------------------------------
    // Shared loop geometry helpers
    // -----------------------------------------------------------------

    fn loop_uv_points(
        &self,
        face_id: ShapeId,
        wire: Shape,
        by_use: &HashMap<(ShapeId, ShapeId), Vec<usize>>,
    ) -> Option<Vec<Point2>> {
        if self.pcurves.is_empty() {
            return None;
        }
        let edges = self.loop_edge_occurrences(wire)?;
        let count = loop_sample_count();
        let mut points: Vec<Point2> = Vec::new();
        for (edge, effective_orientation) in edges {
            // A periodic seam edge carries two bindings on the same face with
            // opposite orientations (u = 0 and u = 2π); pick the one for this
            // use, or both uses collapse onto one line and the loop has zero
            // area.
            let positions = by_use.get(&(face_id, edge.id()))?;
            let candidates = || positions.iter().rev().map(|&index| &self.pcurves[index]);
            let pcurve = candidates()
                .find(|binding| binding.orientation == Some(effective_orientation))
                .or_else(|| candidates().find(|binding| binding.orientation.is_none()))
                .or_else(|| candidates().next())?
                .pcurve
                .clone();
            let reversed = effective_orientation.is_reversed();
            for index in 0..count {
                let s = index as f64 / (count - 1) as f64;
                let s = if reversed { 1.0 - s } else { s };
                let uv = pcurve.eval_normalized(s);
                if let Some(last) = points.last() {
                    if last.distance(uv) <= self.tolerance {
                        continue;
                    }
                }
                points.push(uv);
            }
        }
        if points.len() > 1 {
            let first = points[0];
            let last = points[points.len() - 1];
            if first.distance(last) <= self.tolerance {
                points.pop();
            }
        }
        Some(points)
    }

    fn loop_edge_occurrences(&self, wire: Shape) -> Option<Vec<(Shape, Orientation)>> {
        let edges = self.topology.wire_edges(wire)?;
        let wire_orientation = wire.orientation();
        let mut result = Vec::with_capacity(edges.len());
        if wire_orientation.is_reversed() {
            for edge in edges.iter().rev() {
                let effective = wire_orientation.compose(edge.orientation());
                result.push((edge.with_orientation(effective), effective));
            }
        } else {
            for edge in edges {
                let effective = wire_orientation.compose(edge.orientation());
                result.push((edge.with_orientation(effective), effective));
            }
        }
        Some(result)
    }

    /// Index of pcurve bindings by `(face, edge)`, holding positions into
    /// `self.pcurves` in their original order (deterministic).
    fn pcurve_index(&self) -> BTreeMap<(ShapeId, ShapeId), Vec<usize>> {
        let mut index: BTreeMap<(ShapeId, ShapeId), Vec<usize>> = BTreeMap::new();
        for (position, binding) in self.pcurves.iter().enumerate() {
            index
                .entry((binding.face, binding.edge))
                .or_default()
                .push(position);
        }
        index
    }

    /// uv loops for every wire of `face`, or `None` unless ALL of them are
    /// complete and continuous, so the caller picks one coordinate system for
    /// the whole face.
    fn face_loops_uv(
        &self,
        index: &BTreeMap<(ShapeId, ShapeId), Vec<usize>>,
        face_id: ShapeId,
        wires: &[Shape],
    ) -> Option<Vec<Vec<Point2>>> {
        self.face_loops_uv_with(index, face_id, wires, None)
    }

    /// [`Self::face_loops_uv`], with curved pcurves sampled until their
    /// chords lie within `chord_tolerance` of the curve when one is given.
    fn face_loops_uv_with(
        &self,
        index: &BTreeMap<(ShapeId, ShapeId), Vec<usize>>,
        face_id: ShapeId,
        wires: &[Shape],
        chord_tolerance: Option<f64>,
    ) -> Option<Vec<Vec<Point2>>> {
        if self.pcurves.is_empty() || wires.is_empty() {
            return None;
        }
        // Periodicity comes from the typed surface; a face without one gets
        // no seam unwrapping, so any pcurve discontinuity rejects uv.
        let periods = match crate::geom::face_surface_geom(self.topology, Self::base_shape(face_id))
        {
            Some(geom) => {
                let (periodic_u, periodic_v) = geom.periodic();
                (
                    periodic_u.then_some(std::f64::consts::TAU),
                    periodic_v.then_some(std::f64::consts::TAU),
                )
            }
            None => (None, None),
        };
        wires
            .iter()
            .map(|wire| {
                self.loop_points_uv(
                    index,
                    face_id,
                    *wire,
                    loop_sample_count(),
                    periods,
                    chord_tolerance,
                )
            })
            .collect()
    }

    /// The loop sampled through its pcurves on `face`, or `None` unless every
    /// edge occurrence has exactly one matching pcurve binding and consecutive
    /// pcurves meet.
    ///
    /// Continuity tolerance is `max(1e-7 * uv extent of the loop, 1e-9)`.
    /// Across a seam of a surface periodic in `u` or `v` (`periods`), a
    /// pcurve may start a whole number of periods away from where the
    /// previous one ended; the following points are then shifted by that
    /// amount. The closing pair must meet without any shift, so a loop that
    /// winds around a period is rejected (callers then project instead).
    fn loop_points_uv(
        &self,
        index: &BTreeMap<(ShapeId, ShapeId), Vec<usize>>,
        face: ShapeId,
        wire: Shape,
        samples: usize,
        periods: (Option<f64>, Option<f64>),
        chord_tolerance: Option<f64>,
    ) -> Option<Vec<Point2>> {
        if self.pcurves.is_empty() {
            return None;
        }
        let edges = self.loop_edge_occurrences(wire)?;
        let count = samples.max(2);
        let tolerance = crate::tolerance::PCURVE_JOIN_ABSOLUTE;
        let mut per_edge: Vec<Vec<Point2>> = Vec::with_capacity(edges.len());
        for (edge, effective) in edges {
            let candidates = index.get(&(face, edge.id()))?;
            let mut matching = candidates
                .iter()
                .map(|position| &self.pcurves[*position])
                .filter(|binding| {
                    binding.orientation.is_none_or(|orientation| orientation == effective)
                });
            let binding = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            // Straight pcurves need only endpoints; curved pcurves (circles,
            // arcs, B-splines) are sampled densely enough that nested loops
            // cannot appear to cross through chord sagitta.
            let edge_count = match binding.pcurve {
                ParameterCurve::Line { .. } => 2,
                _ => match chord_tolerance {
                    Some(chord) => curved_pcurve_samples(&binding.pcurve, count.max(64), chord),
                    None => count.max(64),
                },
            };
            let mut edge_points: Vec<Point2> = (0..edge_count)
                .map(|index| {
                    binding
                        .pcurve
                        .eval_normalized(index as f64 / (edge_count - 1) as f64)
                })
                .collect();
            if effective.is_reversed() {
                edge_points.reverse();
            }
            if edge_points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
                return None;
            }
            per_edge.push(edge_points);
        }
        let (mut min_x, mut max_x, mut min_y, mut max_y) =
            (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for point in per_edge.iter().flatten() {
            min_x = min_x.min(point.x);
            max_x = max_x.max(point.x);
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
        let continuity = ((max_x - min_x).max(max_y - min_y)
            * crate::tolerance::PCURVE_JOIN_RELATIVE)
            .max(tolerance);

        // Whole-period shift that makes a gap `delta` vanish, or `None` when
        // the gap is not a period multiple within tolerance.
        let unwrap = |delta: f64, period: Option<f64>| -> Option<f64> {
            match period {
                Some(period) => {
                    let shift = (delta / period).round() * period;
                    ((delta - shift).abs() <= continuity).then_some(shift)
                }
                None => (delta.abs() <= continuity).then_some(0.0),
            }
        };

        let mut shift = (0.0f64, 0.0f64);
        let mut points: Vec<Point2> = Vec::new();
        for edge_points in per_edge {
            if let Some(last) = points.last().copied() {
                let first = edge_points[0];
                shift.0 += unwrap(last.x - (first.x + shift.0), periods.0)?;
                shift.1 += unwrap(last.y - (first.y + shift.1), periods.1)?;
            }
            // The continuity check above already verified the shared endpoint.
            // Keep it once. A tiny artificial connector between two estimates
            // of the same vertex can make adjacent edges appear to cross.
            let skip = usize::from(!points.is_empty());
            for point in edge_points.into_iter().skip(skip) {
                let point = Point2::new(point.x + shift.0, point.y + shift.1);
                if let Some(last) = points.last()
                    && (last.x - point.x).abs() <= tolerance
                    && (last.y - point.y).abs() <= tolerance
                {
                    continue;
                }
                points.push(point);
            }
        }
        if points.len() > 1 {
            let first = points[0];
            let last = points[points.len() - 1];
            if (first.x - last.x).abs() > continuity || (first.y - last.y).abs() > continuity {
                return None;
            }
            points.pop();
        }
        (points.len() >= 3).then_some(points)
    }

    fn loop_points_3d(&self, wire: Shape, samples: usize) -> Option<Vec<Point3>> {
        let edges = self.loop_edge_occurrences(wire)?;
        let count = samples.max(2);
        let mut points: Vec<Point3> = Vec::new();
        for (edge, _) in edges {
            let curve = self.topology.edge_curve(edge)?;
            let range = self.topology.edge_parameter_range(edge)?;
            let (start, end) = self.topology.edge_endpoints(edge)?;
            let reversed = edge.orientation().is_reversed();
            let edge_count = match crate::geom::edge_curve_geom(self.topology, edge) {
                Some(crate::geom::CurveGeom::Segment { .. } | crate::geom::CurveGeom::Line(_)) => 2,
                // Curved edge sampling is densified only for the geometric
                // checks; the endpoint fan volume keeps its 2-point contract.
                _ if samples <= 2 => count,
                _ => count.max(64),
            };
            let mut edge_points = Vec::with_capacity(edge_count);
            for index in 0..edge_count {
                let s = index as f64 / (edge_count - 1) as f64;
                let t = range.0 + (range.1 - range.0) * s;
                let point = edge.placement().transform_point(curve.point_at(t));
                edge_points.push(point);
            }
            if reversed {
                edge_points.reverse();
            }
            edge_points[0] = start;
            let last_index = edge_points.len() - 1;
            edge_points[last_index] = end;
            for point in edge_points {
                if let Some(last) = points.last() {
                    if last.distance(point) <= self.tolerance {
                        continue;
                    }
                }
                points.push(point);
            }
        }
        if points.len() > 1 {
            let first = points[0];
            let last = points[points.len() - 1];
            if first.distance(last) <= self.tolerance {
                points.pop();
            }
        }
        Some(points)
    }
}

/// Validate `topology` without pcurve bindings.
pub fn validate_topology(topology: &Topology) -> Result<(), ValidityFailure> {
    ValidityChecker::new(topology).validate()
}

/// Validate `topology` with attached pcurve bindings.
pub fn validate_topology_with_pcurves(
    topology: &Topology,
    pcurves: &[PcurveBinding],
) -> Result<(), ValidityFailure> {
    ValidityChecker::with_pcurves(topology, pcurves).validate()
}

/// Signed volume of one shell occurrence, from its trimmed face loops.
///
/// A correctly oriented outer shell has positive signed volume; a void shell
/// has negative signed volume.
pub fn signed_shell_volume(topology: &Topology, shell: Shape) -> f64 {
    ValidityChecker::new(topology).shell_signed_volume(shell)
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

/// The first crossing among a face's sampled loops, as a failure message.
fn loops_crossing(loops: &[Vec<Point2>]) -> Option<&'static str> {
    if loops.iter().any(|points| polyline_self_intersects(points)) {
        return Some("face loop crosses itself");
    }
    for first in 0..loops.len() {
        for second in (first + 1)..loops.len() {
            if polylines_intersect(&loops[first], &loops[second]) {
                return Some("face loops intersect each other");
            }
        }
    }
    None
}

/// Samples for a curved pcurve: at least `base`, and enough that its chords
/// stay within `chord_tolerance` of the curve. Chord sagitta falls with the
/// square of the sample count; the count is capped for very long curves.
fn curved_pcurve_samples(pcurve: &ParameterCurve, base: usize, chord_tolerance: f64) -> usize {
    const MAX_SAMPLES: usize = 4096;
    let target = chord_tolerance.max(MIN_CHORD_TOLERANCE);
    let mut sagitta: f64 = 0.0;
    let step = 1.0 / (base - 1) as f64;
    let mut previous = pcurve.eval_normalized(0.0);
    for index in 1..base {
        let next = pcurve.eval_normalized(index as f64 * step);
        let middle = pcurve.eval_normalized((index as f64 - 0.5) * step);
        let chord_mid = Point2::new(0.5 * (previous.x + next.x), 0.5 * (previous.y + next.y));
        sagitta = sagitta.max(middle.distance(chord_mid));
        previous = next;
    }
    if !sagitta.is_finite() || sagitta <= target {
        return base;
    }
    let scaled = (base as f64 * (sagitta / target).sqrt()).ceil();
    (scaled as usize).clamp(base, MAX_SAMPLES)
}

const fn loop_sample_count() -> usize {
    8
}

fn orientation_sign(orientation: Orientation) -> f64 {
    if orientation.is_reversed() {
        -1.0
    } else {
        1.0
    }
}

fn orientation_key(orientation: Orientation) -> u8 {
    match orientation {
        Orientation::Forward => 0,
        Orientation::Reversed => 1,
        Orientation::Internal => 2,
        Orientation::External => 3,
    }
}

fn basis_for_normal(normal: Vector3) -> Option<(Vector3, Vector3)> {
    let n = normal.normalize()?.as_vector();
    let mut best = Vector3::X;
    let mut best_dot = n.dot(best).abs();
    for candidate in [Vector3::Y, Vector3::Z] {
        let candidate_dot = n.dot(candidate).abs();
        if candidate_dot < best_dot {
            best_dot = candidate_dot;
            best = candidate;
        }
    }
    let u = n.cross(best).normalize()?.as_vector();
    let v = n.cross(u);
    Some((u, v))
}

fn project_point_2d(point: Point3, normal: Vector3, origin: Point3) -> Point2 {
    let Some((u, v)) = basis_for_normal(normal) else {
        return Point2::new(point.x, point.y);
    };
    let offset = point - origin;
    Point2::new(offset.dot(u), offset.dot(v))
}

fn project_points_2d(points: &[Point3], normal: Vector3) -> Vec<Point2> {
    if points.is_empty() {
        return Vec::new();
    }
    let origin = Point3::ORIGIN;
    let Some((u, v)) = basis_for_normal(normal) else {
        return points.iter().map(|point| Point2::new(point.x, point.y)).collect();
    };
    points
        .iter()
        .map(|point| {
            let offset = *point - origin;
            Point2::new(offset.dot(u), offset.dot(v))
        })
        .collect()
}

fn signed_area_2d(points: &[Point2]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    sum * 0.5
}

fn signed_area_3d(points: &[Point3], normal: Vector3) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let projected = project_points_2d(points, normal);
    signed_area_2d(&projected)
}

fn polygon_normal(points: &[Point3]) -> Option<Vector3> {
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
    normal.normalize().map(|direction| direction.as_vector())
}

fn fan_volume_contribution(points: &[Point3]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let anchor = points[0].to_vector();
    let mut total = 0.0;
    for index in 1..points.len() - 1 {
        let b = points[index].to_vector();
        let c = points[index + 1].to_vector();
        total += anchor.dot(b.cross(c));
    }
    total / 6.0
}

fn segments_cross(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    signs_opposite(o1, o2) && signs_opposite(o3, o4)
}

fn signs_opposite(first: Sign, second: Sign) -> bool {
    (first == Sign::Positive && second == Sign::Negative)
        || (first == Sign::Negative && second == Sign::Positive)
}

fn segment_boxes(points: &[Point2]) -> Vec<Aabb3> {
    let count = points.len();
    (0..count)
        .map(|index| {
            let a = points[index];
            let b = points[(index + 1) % count];
            Aabb3::from_points([
                Point3::new(a.x, a.y, 0.0),
                Point3::new(b.x, b.y, 0.0),
            ])
        })
        .collect()
}

fn polyline_self_intersects(points: &[Point2]) -> bool {
    if points.len() < 4 {
        return false;
    }
    let count = points.len();
    let boxes = segment_boxes(points);
    let bvh = Bvh::build_with_tolerance(&boxes, 0.0);
    for first in 0..count {
        let a = points[first];
        let b = points[(first + 1) % count];
        for second in bvh.query_box(boxes[first]) {
            if second <= first
                || second == first + 1
                || (first == 0 && second == count - 1)
            {
                continue;
            }
            let c = points[second];
            let d = points[(second + 1) % count];
            if segments_cross(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn polylines_intersect(first: &[Point2], second: &[Point2]) -> bool {
    if first.len() < 3 || second.len() < 3 {
        return false;
    }
    let boxes = segment_boxes(second);
    let bvh = Bvh::build_with_tolerance(&boxes, 0.0);
    for i in 0..first.len() {
        let a = first[i];
        let b = first[(i + 1) % first.len()];
        let query = Aabb3::from_points([
            Point3::new(a.x.min(b.x), a.y.min(b.y), 0.0),
            Point3::new(a.x.max(b.x), a.y.max(b.y), 0.0),
        ]);
        for j in bvh.query_box(query) {
            let c = second[j];
            let d = second[(j + 1) % second.len()];
            if segments_cross(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn simplify_polygon_indices(points: &[Point2]) -> Vec<usize> {
    let count = points.len();
    if count < 3 {
        return Vec::new();
    }
    let mut indices: Vec<usize> = (0..count).collect();
    loop {
        if indices.len() <= 3 {
            break;
        }
        let mut changed = false;
        let mut filtered = Vec::with_capacity(indices.len());
        let len = indices.len();
        for position in 0..len {
            let previous = points[indices[(position + len - 1) % len]];
            let current = points[indices[position]];
            let next = points[indices[(position + 1) % len]];
            if previous.distance(current) <= 0.0 {
                changed = true;
                continue;
            }
            if orient2d(previous, current, next) == Sign::Zero {
                changed = true;
                continue;
            }
            filtered.push(indices[position]);
        }
        if !changed || filtered.len() < 3 {
            break;
        }
        indices = filtered;
    }
    indices
}

fn ear_clip(points: &[Point2], indices: &[usize]) -> Vec<[usize; 3]> {
    if indices.len() < 3 {
        return Vec::new();
    }
    let mut remaining = indices.to_vec();
    let polygon_area = signed_area_2d(
        &remaining.iter().map(|index| points[*index]).collect::<Vec<_>>(),
    );
    let ccw = polygon_area >= 0.0;
    if !ccw {
        remaining.reverse();
    }
    let mut triangles = Vec::new();
    let mut guard = remaining.len() * remaining.len() + 2;
    while remaining.len() > 3 && guard > 0 {
        guard -= 1;
        let len = remaining.len();
        let mut clipped = false;
        for position in 0..len {
            let prev = remaining[(position + len - 1) % len];
            let curr = remaining[position];
            let next = remaining[(position + 1) % len];
            let a = points[prev];
            let b = points[curr];
            let c = points[next];
            if orient2d(a, b, c) != Sign::Positive {
                continue;
            }
            let mut contains = false;
            for other_position in 0..len {
                let other = remaining[other_position];
                if other == prev || other == curr || other == next {
                    continue;
                }
                if point_in_triangle_2d(points[other], a, b, c) {
                    contains = true;
                    break;
                }
            }
            if contains {
                continue;
            }
            triangles.push([prev, curr, next]);
            remaining.remove(position);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if remaining.len() == 3 {
        triangles.push([remaining[0], remaining[1], remaining[2]]);
    } else if remaining.len() > 3 && triangles.is_empty() {
        for index in 1..remaining.len() - 1 {
            triangles.push([remaining[0], remaining[index], remaining[index + 1]]);
        }
    }
    triangles
}

fn point_in_triangle_2d(point: Point2, a: Point2, b: Point2, c: Point2) -> bool {
    let o1 = orient2d(a, b, point);
    let o2 = orient2d(b, c, point);
    let o3 = orient2d(c, a, point);
    let has_negative = o1 == Sign::Negative || o2 == Sign::Negative || o3 == Sign::Negative;
    let has_positive = o1 == Sign::Positive || o2 == Sign::Positive || o3 == Sign::Positive;
    !(has_negative && has_positive)
}

fn point_in_triangle_3d(point: Point3, triangle: [Point3; 3], tolerance: f64) -> bool {
    let normal = (triangle[1] - triangle[0]).cross(triangle[2] - triangle[0]);
    let normal_length = normal.length();
    if normal_length <= tolerance {
        return false;
    }
    if (point - triangle[0]).dot(normal).abs() > tolerance * normal_length {
        return false;
    }
    let axis = dominant_axis(normal);
    let project = |p: Point3| match axis {
        0 => Point2::new(p.y, p.z),
        1 => Point2::new(p.x, p.z),
        _ => Point2::new(p.x, p.y),
    };
    point_in_triangle_2d(
        project(point),
        project(triangle[0]),
        project(triangle[1]),
        project(triangle[2]),
    )
}

fn dominant_axis(vector: Vector3) -> usize {
    let ax = vector.x.abs();
    let ay = vector.y.abs();
    let az = vector.z.abs();
    if ax >= ay && ax >= az {
        0
    } else if ay >= az {
        1
    } else {
        2
    }
}

fn segment_triangle_intersection(
    start: Point3,
    end: Point3,
    triangle: [Point3; 3],
    tolerance: f64,
) -> bool {
    let direction = end - start;
    let e1 = triangle[1] - triangle[0];
    let e2 = triangle[2] - triangle[0];
    let h = direction.cross(e2);
    let determinant = e1.dot(h);
    if determinant.abs() <= tolerance {
        let normal = e1.cross(e2);
        let normal_length = normal.length();
        if normal_length <= tolerance {
            return false;
        }
        if (start - triangle[0]).dot(normal).abs() > tolerance * normal_length {
            return false;
        }
        // Coplanar: test endpoints inside the triangle and edge crossings.
        if point_in_triangle_3d(start, triangle, tolerance)
            || point_in_triangle_3d(end, triangle, tolerance)
        {
            return true;
        }
        let axis = dominant_axis(normal);
        let project = |p: Point3| match axis {
            0 => Point2::new(p.y, p.z),
            1 => Point2::new(p.x, p.z),
            _ => Point2::new(p.x, p.y),
        };
        let a = project(start);
        let b = project(end);
        let tri = [project(triangle[0]), project(triangle[1]), project(triangle[2])];
        for index in 0..3 {
            let c = tri[index];
            let d = tri[(index + 1) % 3];
            if segments_cross_inclusive(a, b, c, d) {
                return true;
            }
        }
        return false;
    }
    let inverse = 1.0 / determinant;
    let s = start - triangle[0];
    let u = inverse * s.dot(h);
    if u < -tolerance || u > 1.0 + tolerance {
        return false;
    }
    let q = s.cross(e1);
    let v = inverse * direction.dot(q);
    if v < -tolerance || u + v > 1.0 + tolerance {
        return false;
    }
    let t = inverse * e2.dot(q);
    t >= -tolerance && t <= 1.0 + tolerance
}

fn segments_cross_inclusive(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    if segments_cross(a, b, c, d) {
        return true;
    }
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    (o1 == Sign::Zero && point_on_segment_2d(c, a, b))
        || (o2 == Sign::Zero && point_on_segment_2d(d, a, b))
        || (o3 == Sign::Zero && point_on_segment_2d(a, c, d))
        || (o4 == Sign::Zero && point_on_segment_2d(b, c, d))
}

fn point_on_segment_2d(point: Point2, a: Point2, b: Point2) -> bool {
    point.x >= a.x.min(b.x)
        && point.x <= a.x.max(b.x)
        && point.y >= a.y.min(b.y)
        && point.y <= a.y.max(b.y)
}

fn triangles_intersect(first: [Point3; 3], second: [Point3; 3], tolerance: f64) -> bool {
    for index in 0..3 {
        let a = first[index];
        let b = first[(index + 1) % 3];
        if segment_triangle_intersection(a, b, second, tolerance) {
            return true;
        }
    }
    for index in 0..3 {
        let a = second[index];
        let b = second[(index + 1) % 3];
        if segment_triangle_intersection(a, b, first, tolerance) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::{PlanarSurface, SurfaceHandle};
    use std::sync::Arc;

    struct TestFace {
        topo: Topology,
        face: Shape,
        outer_edges: Vec<Shape>,
        hole_edges: Vec<Shape>,
    }

    fn square(min: f64, max: f64) -> [Point3; 4] {
        [
            Point3::new(min, min, 0.0),
            Point3::new(max, min, 0.0),
            Point3::new(max, max, 0.0),
            Point3::new(min, max, 0.0),
        ]
    }

    fn loop_edges(topo: &mut Topology, points: &[Point3; 4]) -> Vec<Shape> {
        let vertices: Vec<Shape> = points.iter().map(|p| topo.add_vertex(*p)).collect();
        (0..4)
            .map(|i| topo.add_line_edge(vertices[i], vertices[(i + 1) % 4]).unwrap())
            .collect()
    }

    /// Planar face on z = 0 (uv == xy) with a CCW outer loop and an optional
    /// clockwise hole.
    fn build_face(outer: [Point3; 4], hole: Option<[Point3; 4]>) -> TestFace {
        let mut topo = Topology::new();
        let outer_edges = loop_edges(&mut topo, &outer);
        let outer_wire = topo.add_wire(&outer_edges).unwrap();
        let mut hole_edges = Vec::new();
        let mut inner_wires = Vec::new();
        if let Some(hole) = hole {
            hole_edges = loop_edges(&mut topo, &hole);
            let reversed: Vec<Shape> = hole_edges.iter().rev().map(|e| e.reversed()).collect();
            inner_wires.push(topo.add_wire(&reversed).unwrap());
        }
        let surface: SurfaceHandle =
            Arc::new(PlanarSurface::new(Point3::ORIGIN, Vector3::X, Vector3::Y).unwrap());
        let face = topo.add_face(Some(surface), outer_wire, &inner_wires).unwrap();
        TestFace {
            topo,
            face,
            outer_edges,
            hole_edges,
        }
    }

    /// Line pcurves for each edge through `uv` corner points.
    fn bindings(face: &TestFace, edges: &[Shape], uv: &[Point2; 4]) -> Vec<PcurveBinding> {
        edges
            .iter()
            .enumerate()
            .map(|(i, edge)| {
                PcurveBinding::new(
                    face.face.id(),
                    edge.id(),
                    ParameterCurve::line(uv[i], uv[(i + 1) % 4]),
                )
            })
            .collect()
    }

    fn uv_of(points: &[Point3; 4], du: f64) -> [Point2; 4] {
        [0, 1, 2, 3].map(|i| Point2::new(points[i].x + du, points[i].y))
    }

    #[test]
    fn complete_pcurves_on_all_wires_use_uv() {
        let outer = square(0.0, 10.0);
        let hole = square(2.0, 4.0);
        let face = build_face(outer, Some(hole));
        let mut pcurves = bindings(&face, &face.outer_edges, &uv_of(&outer, 0.0));
        pcurves.extend(bindings(&face, &face.hole_edges, &uv_of(&hole, 0.0)));
        let checker = ValidityChecker::with_pcurves(&face.topo, &pcurves);
        let index = checker.pcurve_index();
        let wires = checker.face_wires(face.face);
        let loops = checker
            .face_loops_uv(&index, face.face.id(), &wires)
            .expect("complete pcurves give uv loops");
        assert_eq!(loops.len(), 2);
        assert!(checker.check_face_self_intersections().is_ok());
    }

    #[test]
    fn missing_inner_pcurve_projects_whole_face() {
        let outer = square(0.0, 10.0);
        let hole = square(2.0, 4.0);
        let face = build_face(outer, Some(hole));
        // Outer pcurves are shifted by 3 in u: mixing them with the
        // unshifted projected hole would make the hole cross the outer loop.
        let mut pcurves = bindings(&face, &face.outer_edges, &uv_of(&outer, 3.0));
        let hole_bindings = bindings(&face, &face.hole_edges, &uv_of(&hole, 0.0));
        pcurves.extend(hole_bindings.into_iter().take(3));
        let checker = ValidityChecker::with_pcurves(&face.topo, &pcurves);
        let index = checker.pcurve_index();
        let wires = checker.face_wires(face.face);
        assert!(checker.face_loops_uv(&index, face.face.id(), &wires).is_none());
        assert!(checker.check_face_self_intersections().is_ok());
    }

    #[test]
    fn self_crossing_uv_loop_is_reported() {
        // Valid square in 3D, bow-tie in parameter space.
        let outer = square(0.0, 10.0);
        let face = build_face(outer, None);
        let bow_tie = [
            Point2::new(0.0, 1.0),
            Point2::new(2.0, 0.0),
            Point2::new(2.0, 2.0),
            Point2::new(0.0, 0.0),
        ];
        let pcurves = bindings(&face, &face.outer_edges, &bow_tie);
        let failure = ValidityChecker::with_pcurves(&face.topo, &pcurves)
            .check_face_self_intersections()
            .expect_err("bow-tie uv loop must be reported");
        assert_eq!(failure.code, ValidityCode::FaceSelfIntersection);
    }

    #[test]
    fn discontinuous_pcurves_are_rejected_without_periodicity() {
        let outer = square(0.0, 10.0);
        let face = build_face(outer, None);
        let mut uv = uv_of(&outer, 0.0);
        uv[2] = Point2::new(uv[2].x + std::f64::consts::TAU, uv[2].y);
        // Edge 1 ends at uv[2] while edge 2 starts at uv[2]; shift only edge 2.
        let mut pcurves = bindings(&face, &face.outer_edges, &uv_of(&outer, 0.0));
        pcurves[2] = PcurveBinding::new(
            face.face.id(),
            face.outer_edges[2].id(),
            ParameterCurve::line(uv[2], Point2::new(uv[3].x + std::f64::consts::TAU, uv[3].y)),
        );
        let checker = ValidityChecker::with_pcurves(&face.topo, &pcurves);
        let index = checker.pcurve_index();
        let wires = checker.face_wires(face.face);
        assert!(checker.face_loops_uv(&index, face.face.id(), &wires).is_none());
    }
}
