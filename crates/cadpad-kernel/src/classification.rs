//! Point-in-solid and point-in-trimmed-face classification (T7).
//!
//! Classification returns [`PointClass::Inside`], [`PointClass::Outside`] or
//! [`PointClass::Boundary`]. A point within the crate's linear tolerance of a
//! face, edge or vertex is reported as boundary.
//!
//! Point-in-solid uses parity ray casting against trimmed planar faces
//! (including faces with holes). Rays that hit a face boundary, a vertex or
//! run coplanar with a face are ambiguous; the classifier retries with
//! deterministically perturbed directions and returns
//! [`ClassificationError::AmbiguousRay`] only after the attempt budget is
//! exhausted.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::math::{Direction3, Point2, Point3, Quaternion, Vector3};
use crate::predicates::{point_in_polygon, PointLocation};
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM};
use crate::topology::{
    Orientation, Shape, ShapeId, ShapeKind, Topology,
};

/// Result of classifying a 3D point against a solid or trimmed face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointClass {
    /// Strictly inside the solid or trimmed face.
    Inside,
    /// Strictly outside the solid or trimmed face.
    Outside,
    /// Within tolerance of the boundary.
    Boundary,
}

impl PointClass {
    /// Stable lower-case name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inside => "inside",
            Self::Outside => "outside",
            Self::Boundary => "boundary",
        }
    }
}

impl fmt::Display for PointClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Errors from classification. Ambiguity is explicit rather than silently
/// guessed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassificationError {
    /// Every attempted ray passed through a vertex/edge or ran coplanar with
    /// a face.
    AmbiguousRay,
    /// Geometry needed for classification is missing.
    MissingGeometry(ShapeId),
    /// The face cannot be represented as a planar trimmed region.
    NonPlanarFace(ShapeId),
    /// The solid or compound contains no faces.
    EmptyShape(ShapeId),
    /// A supplied ray direction was zero or non-finite.
    InvalidDirection,
}

impl fmt::Display for ClassificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmbiguousRay => f.write_str("ray classification remained ambiguous"),
            Self::MissingGeometry(id) => write!(f, "missing geometry for shape {:?}", id),
            Self::NonPlanarFace(id) => write!(f, "face {:?} is not planar", id),
            Self::EmptyShape(id) => write!(f, "shape {:?} has no faces", id),
            Self::InvalidDirection => f.write_str("ray direction must be finite and non-zero"),
        }
    }
}

impl std::error::Error for ClassificationError {}

/// Cached point classifier over a [`Topology`] arena.
pub struct Classifier<'a> {
    topology: &'a Topology,
    tolerance: f64,
    max_ray_attempts: usize,
    face_cache: RefCell<BTreeMap<ShapeId, PreparedFace>>,
    solid_cache: RefCell<BTreeMap<ShapeId, PreparedSolid>>,
}

impl<'a> Classifier<'a> {
    /// Create a classifier with the crate's F2 linear tolerance.
    pub fn new(topology: &'a Topology) -> Self {
        Self {
            topology,
            tolerance: CONFUSION_TOLERANCE_MM,
            max_ray_attempts: 8,
            face_cache: RefCell::new(BTreeMap::new()),
            solid_cache: RefCell::new(BTreeMap::new()),
        }
    }

    /// Override the boundary/coincidence tolerance in millimetres.
    pub fn with_tolerance(mut self, tolerance_mm: f64) -> Self {
        if tolerance_mm.is_finite() && tolerance_mm >= 0.0 {
            self.tolerance = tolerance_mm;
        }
        self
    }

    /// Set the maximum number of ray attempts before returning
    /// [`ClassificationError::AmbiguousRay`].
    pub fn with_max_ray_attempts(mut self, attempts: usize) -> Self {
        self.max_ray_attempts = attempts.max(1);
        self
    }

    /// Classify `point` against a trimmed face.
    pub fn classify_point_in_face(
        &self,
        face: Shape,
        point: Point3,
    ) -> Result<PointClass, ClassificationError> {
        if !point.is_finite() {
            return Ok(PointClass::Outside);
        }
        let prepared = self.prepared_face(face)?;
        Ok(prepared.classify(point, self.tolerance))
    }

    /// Classify `point` against a solid, shell, face or compound.
    pub fn classify_point_in_solid(
        &self,
        solid: Shape,
        point: Point3,
    ) -> Result<PointClass, ClassificationError> {
        self.classify_point_in_solid_with_direction(
            solid,
            point,
            default_ray_direction(),
        )
    }

    /// Classify `point` against a solid using `direction` as the preferred
    /// ray. Ambiguous rays are retried with perturbed directions.
    pub fn classify_point_in_solid_with_direction(
        &self,
        solid: Shape,
        point: Point3,
        direction: Vector3,
    ) -> Result<PointClass, ClassificationError> {
        if !point.is_finite() {
            return Ok(PointClass::Outside);
        }
        let base = direction
            .normalize()
            .ok_or(ClassificationError::InvalidDirection)?;
        let prepared = self.prepared_solid(solid)?;
        prepared.classify(
            point,
            base.as_vector(),
            self.tolerance,
            self.max_ray_attempts,
        )
    }

    fn prepared_face(&self, face: Shape) -> Result<PreparedFace, ClassificationError> {
        if let Some(existing) = self.face_cache.borrow().get(&face.id()) {
            return Ok(existing.clone());
        }
        let prepared = self.build_face(face)?;
        self.face_cache
            .borrow_mut()
            .insert(face.id(), prepared.clone());
        Ok(prepared)
    }

    fn prepared_solid(&self, solid: Shape) -> Result<PreparedSolid, ClassificationError> {
        if let Some(existing) = self.solid_cache.borrow().get(&solid.id()) {
            return Ok(existing.clone());
        }
        let mut faces = Vec::new();
        let mut face_keys = BTreeSet::new();
        let mut stack = vec![solid];
        let mut seen_shapes = BTreeSet::new();
        while let Some(shape) = stack.pop() {
            if !seen_shapes.insert(shape.id()) {
                continue;
            }
            match self.topology.kind(shape.id()) {
                Some(ShapeKind::Solid) => {
                    if let Some(shells) = self.topology.solid_shells(shape) {
                        for shell in shells.iter().rev() {
                            stack.push(*shell);
                        }
                    }
                }
                Some(ShapeKind::Shell) => {
                    if let Some(shell_faces) = self.topology.shell_faces(shape) {
                        for face in shell_faces.iter().rev() {
                            stack.push(*face);
                        }
                    }
                }
                Some(ShapeKind::Compound) => {
                    if let Some(children) = self.topology.compound_children(shape) {
                        for child in children.iter().rev() {
                            stack.push(*child);
                        }
                    }
                }
                Some(ShapeKind::Face) => {
                    let key = (shape.id(), orientation_key(shape.orientation()));
                    if face_keys.insert(key) {
                        faces.push(self.build_face(shape)?);
                    }
                }
                Some(_) => {}
                None => {
                    return Err(ClassificationError::MissingGeometry(shape.id()));
                }
            }
        }
        if faces.is_empty() {
            return Err(ClassificationError::EmptyShape(solid.id()));
        }
        let prepared = PreparedSolid { faces };
        self.solid_cache
            .borrow_mut()
            .insert(solid.id(), prepared.clone());
        Ok(prepared)
    }

    fn build_face(&self, face: Shape) -> Result<PreparedFace, ClassificationError> {
        let outer_wire = self
            .topology
            .face_outer_wire(face)
            .ok_or(ClassificationError::MissingGeometry(face.id()))?;
        let outer_points = self
            .loop_points_3d(outer_wire)
            .ok_or(ClassificationError::MissingGeometry(face.id()))?;
        if outer_points.len() < 3 {
            return Err(ClassificationError::MissingGeometry(face.id()));
        }
        let normal = self
            .topology
            .face_normal(face)
            .and_then(|normal| normal.normalize().map(|direction| direction.as_vector()))
            .or_else(|| polygon_normal(&outer_points))
            .ok_or(ClassificationError::MissingGeometry(face.id()))?;
        let (u_axis, v_axis) = basis_for_normal(normal)
            .ok_or(ClassificationError::MissingGeometry(face.id()))?;
        let origin = outer_points[0];
        let mut all_points = outer_points.clone();
        let mut hole_points = Vec::new();
        if let Some(inner_wires) = self.topology.face_inner_wires(face) {
            for inner in inner_wires {
                if let Some(points) = self.loop_points_3d(*inner) {
                    all_points.extend_from_slice(&points);
                    hole_points.push(points);
                } else {
                    return Err(ClassificationError::MissingGeometry(face.id()));
                }
            }
        }
        let plane_tolerance = self.tolerance * 4.0;
        for point in &all_points {
            let distance = ((*point - origin).dot(normal)).abs();
            if distance > plane_tolerance {
                return Err(ClassificationError::NonPlanarFace(face.id()));
            }
        }
        let project = |point: Point3| -> Point2 {
            let offset = point - origin;
            Point2::new(offset.dot(u_axis), offset.dot(v_axis))
        };
        let outer_2d = simplify_polygon(&outer_points.iter().map(|point| project(*point)).collect::<Vec<_>>());
        if outer_2d.len() < 3 {
            return Err(ClassificationError::MissingGeometry(face.id()));
        }
        let mut holes_2d = Vec::with_capacity(hole_points.len());
        for hole in hole_points {
            let projected = simplify_polygon(
                &hole.iter().map(|point| project(*point)).collect::<Vec<_>>(),
            );
            if projected.len() >= 3 {
                holes_2d.push(projected);
            }
        }
        Ok(PreparedFace {
            origin,
            normal,
            u_axis,
            v_axis,
            outer: outer_2d,
            holes: holes_2d,
        })
    }

    fn loop_points_3d(&self, wire: Shape) -> Option<Vec<Point3>> {
        let edges = self.topology.wire_edges(wire)?;
        let wire_orientation = wire.orientation();
        let mut ordered: Vec<Shape> = Vec::with_capacity(edges.len());
        if wire_orientation.is_reversed() {
            for edge in edges.iter().rev() {
                let effective = wire_orientation.compose(edge.orientation());
                ordered.push(edge.with_orientation(effective));
            }
        } else {
            for edge in edges {
                let effective = wire_orientation.compose(edge.orientation());
                ordered.push(edge.with_orientation(effective));
            }
        }
        let count = 8usize;
        let mut points: Vec<Point3> = Vec::new();
        for edge in ordered {
            let curve = self.topology.edge_curve(edge)?;
            let range = self.topology.edge_parameter_range(edge)?;
            let (start, end) = self.topology.edge_endpoints(edge)?;
            let reversed = edge.orientation().is_reversed();
            let mut edge_points = Vec::with_capacity(count);
            for index in 0..count {
                let s = index as f64 / (count - 1) as f64;
                let t = range.0 + (range.1 - range.0) * s;
                edge_points.push(edge.placement().transform_point(curve.point_at(t)));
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

/// Convenience classifier for a trimmed face.
pub fn classify_point_in_face(
    topology: &Topology,
    face: Shape,
    point: Point3,
) -> Result<PointClass, ClassificationError> {
    Classifier::new(topology).classify_point_in_face(face, point)
}

/// Convenience classifier for a solid, shell, face or compound.
pub fn classify_point_in_solid(
    topology: &Topology,
    solid: Shape,
    point: Point3,
) -> Result<PointClass, ClassificationError> {
    Classifier::new(topology).classify_point_in_solid(solid, point)
}

/// Convenience classifier with an explicit preferred ray direction.
pub fn classify_point_in_solid_with_direction(
    topology: &Topology,
    solid: Shape,
    point: Point3,
    direction: Vector3,
) -> Result<PointClass, ClassificationError> {
    Classifier::new(topology).classify_point_in_solid_with_direction(solid, point, direction)
}

// ---------------------------------------------------------------------------
// Prepared geometry
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PreparedFace {
    origin: Point3,
    normal: Vector3,
    u_axis: Vector3,
    v_axis: Vector3,
    outer: Vec<Point2>,
    holes: Vec<Vec<Point2>>,
}

impl PreparedFace {
    fn plane_distance(&self, point: Point3) -> f64 {
        ((point - self.origin).dot(self.normal)).abs()
    }

    fn project(&self, point: Point3) -> Point2 {
        let offset = point - self.origin;
        Point2::new(offset.dot(self.u_axis), offset.dot(self.v_axis))
    }

    fn classify(&self, point: Point3, tolerance: f64) -> PointClass {
        let plane_distance = self.plane_distance(point);
        if plane_distance > tolerance {
            return PointClass::Outside;
        }
        let projected = self.project(point);
        let location = self.locate_projected(projected, tolerance);
        if plane_distance > 0.0 && location != PointClass::Outside {
            return PointClass::Boundary;
        }
        location
    }

    fn locate_projected(&self, projected: Point2, tolerance: f64) -> PointClass {
        let near_boundary = distance_to_polyline(projected, &self.outer) <= tolerance
            || self
                .holes
                .iter()
                .any(|hole| distance_to_polyline(projected, hole) <= tolerance);
        if near_boundary {
            return PointClass::Boundary;
        }
        match point_in_polygon(&self.outer, projected) {
            PointLocation::Inside => {}
            PointLocation::OnBoundary => return PointClass::Boundary,
            PointLocation::Outside => return PointClass::Outside,
        }
        for hole in &self.holes {
            match point_in_polygon(hole, projected) {
                PointLocation::Inside => return PointClass::Outside,
                PointLocation::OnBoundary => return PointClass::Boundary,
                PointLocation::Outside => {}
            }
        }
        PointClass::Inside
    }

    fn lies_on_region(&self, point: Point3, tolerance: f64) -> bool {
        self.classify(point, tolerance) != PointClass::Outside
    }
}

#[derive(Clone, Debug)]
struct PreparedSolid {
    faces: Vec<PreparedFace>,
}

enum RayAttempt {
    Classified(PointClass),
    Ambiguous,
}

impl PreparedSolid {
    fn classify(
        &self,
        point: Point3,
        base_direction: Vector3,
        tolerance: f64,
        max_attempts: usize,
    ) -> Result<PointClass, ClassificationError> {
        for face in &self.faces {
            if face.lies_on_region(point, tolerance) {
                return Ok(PointClass::Boundary);
            }
        }
        let attempts = max_attempts.max(1);
        for attempt in 0..attempts {
            let direction = perturbed_direction(base_direction, attempt);
            match self.cast_ray(point, direction, tolerance) {
                RayAttempt::Classified(class) => return Ok(class),
                RayAttempt::Ambiguous => continue,
            }
        }
        Err(ClassificationError::AmbiguousRay)
    }

    fn cast_ray(
        &self,
        point: Point3,
        direction: Vector3,
        tolerance: f64,
    ) -> RayAttempt {
        let mut crossings = 0usize;
        for face in &self.faces {
            let plane_distance = (point - face.origin).dot(face.normal);
            let denominator = face.normal.dot(direction);
            if denominator.abs() <= ANGULAR_TOLERANCE_RAD {
                if plane_distance.abs() <= tolerance {
                    return RayAttempt::Ambiguous;
                }
                continue;
            }
            let t = -plane_distance / denominator;
            if !t.is_finite() {
                return RayAttempt::Ambiguous;
            }
            if t <= 0.0 {
                continue;
            }
            let hit = point + direction * t;
            match face.locate_projected(face.project(hit), tolerance) {
                PointClass::Inside => crossings += 1,
                PointClass::Boundary => return RayAttempt::Ambiguous,
                PointClass::Outside => {}
            }
        }
        if crossings % 2 == 1 {
            RayAttempt::Classified(PointClass::Inside)
        } else {
            RayAttempt::Classified(PointClass::Outside)
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

fn default_ray_direction() -> Vector3 {
    Vector3::new(
        0.819_152_044_288_991_8,
        0.423_117_655_500_918_2,
        0.389_184_942_127_151_9,
    )
            .normalize()
            .map(|direction| direction.as_vector())
            .unwrap_or(Vector3::Z)
}

fn perturbed_direction(base: Vector3, attempt: usize) -> Vector3 {
    if attempt == 0 {
        return base;
    }
    let reference = if base.dot(Vector3::X).abs() < 0.9 {
        Vector3::X
    } else {
        Vector3::Y
    };
    let axis = base
        .cross(reference)
        .normalize()
        .unwrap_or(Direction3::Z);
    let angle = 0.37 * attempt as f64;
    let rotation = Quaternion::from_axis_angle(axis, angle);
    rotation
        .rotate_vector(base)
        .normalize()
        .map(|direction| direction.as_vector())
        .unwrap_or(base)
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

fn simplify_polygon(points: &[Point2]) -> Vec<Point2> {
    let mut cleaned: Vec<Point2> = Vec::with_capacity(points.len());
    for point in points {
        if let Some(last) = cleaned.last() {
            if last.distance(*point) <= 0.0 {
                continue;
            }
        }
        cleaned.push(*point);
    }
    if cleaned.len() > 1 && cleaned[0].distance(cleaned[cleaned.len() - 1]) <= 0.0 {
        cleaned.pop();
    }
    loop {
        if cleaned.len() <= 3 {
            break;
        }
        let len = cleaned.len();
        let mut filtered = Vec::with_capacity(len);
        let mut changed = false;
        for index in 0..len {
            let previous = cleaned[(index + len - 1) % len];
            let current = cleaned[index];
            let next = cleaned[(index + 1) % len];
            if orient_is_zero(previous, current, next) {
                changed = true;
                continue;
            }
            filtered.push(current);
        }
        if !changed || filtered.len() < 3 {
            break;
        }
        cleaned = filtered;
    }
    cleaned
}

fn orient_is_zero(a: Point2, b: Point2, c: Point2) -> bool {
    use crate::predicates::orient2d;
    orient2d(a, b, c) == crate::predicates::Sign::Zero
}

fn distance_to_polyline(point: Point2, polygon: &[Point2]) -> f64 {
    if polygon.len() < 2 {
        return f64::INFINITY;
    }
    let mut minimum = f64::INFINITY;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let distance = point_to_segment_distance(point, a, b);
        if distance < minimum {
            minimum = distance;
        }
    }
    minimum
}

fn point_to_segment_distance(point: Point2, a: Point2, b: Point2) -> f64 {
    let ab = Vector3::new(b.x - a.x, b.y - a.y, 0.0);
    let ap = Vector3::new(point.x - a.x, point.y - a.y, 0.0);
    let denominator = ab.dot(ab);
    if denominator == 0.0 {
        return point.distance(a);
    }
    let t = (ap.dot(ab) / denominator).clamp(0.0, 1.0);
    let projection = Point2::new(a.x + ab.x * t, a.y + ab.y * t);
    point.distance(projection)
}
