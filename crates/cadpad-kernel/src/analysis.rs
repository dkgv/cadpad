//! Geometry classification (Q4), exact and mesh mass properties (Q1), and
//! deflection-bounded curve sampling (Q5).
//!
//! All tolerance decisions use [`crate::tolerance`]; no tolerance literal is
//! defined here (F2 policy).

use std::f64::consts::{PI, TAU};

use crate::curves::{
    Arc, BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Helix, Line, TrimmedCurve,
};
use crate::math::{Direction3, Point3, Vector3};
use crate::meshing::Mesh;
use crate::surfaces::{
    Cone, Cylinder, ExtrusionSurface, NurbsSurface, OffsetSurface, Plane, RevolutionSurface,
    Sphere, Surface, Torus,
};
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};

// ---------------------------------------------------------------------------
// Q4: curve and surface type classification
// ---------------------------------------------------------------------------

/// Curve type used for face/edge type buffers and selection.
///
/// Mirrors the useful subset of `GeomAbs_CurveType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CurveType {
    /// Infinite straight line.
    Line,
    /// Full circle.
    Circle,
    /// Circular arc.
    Arc,
    /// Full ellipse.
    Ellipse,
    /// Polynomial or rational Bezier curve.
    Bezier,
    /// Polynomial or rational B-spline / NURBS curve.
    Bspline,
    /// Basis curve restricted to a parameter range.
    Trimmed,
    /// Circular helix.
    Helix,
    /// Any other curve (including analytic extrusions/revolutions).
    Other,
}

impl CurveType {
    /// Stable lowercase name suitable for inspection payloads.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Circle => "circle",
            Self::Arc => "arc",
            Self::Ellipse => "ellipse",
            Self::Bezier => "bezier",
            Self::Bspline => "bspline",
            Self::Trimmed => "trimmed",
            Self::Helix => "helix",
            Self::Other => "other",
        }
    }
}

/// Surface type used for face type buffers and selection.
///
/// Mirrors the useful subset of `GeomAbs_SurfaceType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceType {
    /// Infinite plane.
    Plane,
    /// Circular cylinder.
    Cylinder,
    /// Right circular cone.
    Cone,
    /// Sphere.
    Sphere,
    /// Torus.
    Torus,
    /// Polynomial or rational B-spline / NURBS surface.
    Nurbs,
    /// Any other surface (extrusion, revolution, offset or unknown).
    Other,
}

impl SurfaceType {
    /// Stable lowercase name suitable for inspection payloads.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plane => "plane",
            Self::Cylinder => "cylinder",
            Self::Cone => "cone",
            Self::Sphere => "sphere",
            Self::Torus => "torus",
            Self::Nurbs => "nurbs",
            Self::Other => "other",
        }
    }
}

/// Classify a curve into its [`CurveType`].
pub trait ClassifyCurve {
    /// The classification of this curve.
    fn curve_type(&self) -> CurveType;
}

/// Classify a surface into its [`SurfaceType`].
pub trait ClassifySurface {
    /// The classification of this surface.
    fn surface_type(&self) -> SurfaceType;
}

/// Free-function form of [`ClassifyCurve::curve_type`].
pub fn classify_curve<C: ClassifyCurve + ?Sized>(curve: &C) -> CurveType {
    curve.curve_type()
}

/// Free-function form of [`ClassifySurface::surface_type`].
pub fn classify_surface<S: ClassifySurface + ?Sized>(surface: &S) -> SurfaceType {
    surface.surface_type()
}

impl ClassifyCurve for Line {
    fn curve_type(&self) -> CurveType {
        CurveType::Line
    }
}

impl ClassifyCurve for Circle {
    fn curve_type(&self) -> CurveType {
        CurveType::Circle
    }
}

impl ClassifyCurve for Arc {
    fn curve_type(&self) -> CurveType {
        CurveType::Arc
    }
}

impl ClassifyCurve for Ellipse {
    fn curve_type(&self) -> CurveType {
        CurveType::Ellipse
    }
}

impl ClassifyCurve for BezierCurve {
    fn curve_type(&self) -> CurveType {
        CurveType::Bezier
    }
}

impl ClassifyCurve for BSplineCurve {
    fn curve_type(&self) -> CurveType {
        CurveType::Bspline
    }
}

impl<C: Curve> ClassifyCurve for TrimmedCurve<C> {
    fn curve_type(&self) -> CurveType {
        CurveType::Trimmed
    }
}

impl ClassifyCurve for Helix {
    fn curve_type(&self) -> CurveType {
        CurveType::Helix
    }
}

impl ClassifyCurve for crate::topology::LineCurve {
    fn curve_type(&self) -> CurveType {
        CurveType::Line
    }
}

impl ClassifySurface for Plane {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Plane
    }
}

impl ClassifySurface for Cylinder {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Cylinder
    }
}

impl ClassifySurface for Cone {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Cone
    }
}

impl ClassifySurface for Sphere {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Sphere
    }
}

impl ClassifySurface for Torus {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Torus
    }
}

impl ClassifySurface for NurbsSurface {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Nurbs
    }
}

impl ClassifySurface for crate::topology::PlanarSurface {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Plane
    }
}

impl<C: Curve> ClassifySurface for ExtrusionSurface<C> {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Other
    }
}

impl<C: Curve> ClassifySurface for RevolutionSurface<C> {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Other
    }
}

impl<S: Surface> ClassifySurface for OffsetSurface<S> {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Other
    }
}

// ---------------------------------------------------------------------------
// Q1: mass properties
// ---------------------------------------------------------------------------

/// Volume, surface area, centroid and inertia tensor at unit density.
///
/// The inertia tensor is expressed in world coordinates about the centroid:
/// `I[i][j] = ∫ (|r|² δ_ij − r_i r_j) dV` with `r = x − centroid`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MassProperties {
    /// Enclosed volume (mm³).
    pub volume: f64,
    /// Surface area (mm²).
    pub area: f64,
    /// Center of mass (mm).
    pub centroid: Point3,
    /// Inertia tensor about the centroid at unit density (mm⁵).
    pub inertia: [[f64; 3]; 3],
}

impl MassProperties {
    /// Build a mass properties record from its four components.
    pub const fn new(
        volume: f64,
        area: f64,
        centroid: Point3,
        inertia: [[f64; 3]; 3],
    ) -> Self {
        Self {
            volume,
            area,
            centroid,
            inertia,
        }
    }

    /// True when every stored value is finite.
    pub fn is_finite(&self) -> bool {
        let inertia_finite = self
            .inertia
            .iter()
            .all(|row| row.iter().all(|value| value.is_finite()));
        self.volume.is_finite()
            && self.area.is_finite()
            && self.centroid.is_finite()
            && inertia_finite
    }

    /// Diagonal entry `I[x][x]`, `I[y][y]` or `I[z][z]`.
    pub fn inertia_diagonal(&self) -> [f64; 3] {
        [self.inertia[0][0], self.inertia[1][1], self.inertia[2][2]]
    }
}

fn axis_frame(axis: Direction3) -> (Vector3, Vector3, Vector3) {
    let z = axis.as_vector();
    let x = crate::curves::default_x_axis(axis).as_vector();
    let y = z.cross(x);
    (x, y, z)
}

fn rotate_inertia(diagonal: [f64; 3], x: Vector3, y: Vector3, z: Vector3) -> [[f64; 3]; 3] {
    let components = [
        [x.x, x.y, x.z],
        [y.x, y.y, y.z],
        [z.x, z.y, z.z],
    ];
    let mut inertia = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let mut value = 0.0;
            for k in 0..3 {
                value += diagonal[k] * components[k][i] * components[k][j];
            }
            inertia[i][j] = value;
        }
    }
    inertia
}

/// Exact mass properties of an axis-aligned box centered at `center`.
///
/// Returns `None` unless all three dimensions are finite and positive.
pub fn box_mass_properties(size: Vector3, center: Point3) -> Option<MassProperties> {
    if !(size.is_finite()
        && size.x > 0.0
        && size.y > 0.0
        && size.z > 0.0
        && center.is_finite())
    {
        return None;
    }
    let volume = size.x * size.y * size.z;
    let area = 2.0 * (size.x * size.y + size.y * size.z + size.z * size.x);
    let ix = volume * (size.y * size.y + size.z * size.z) / 12.0;
    let iy = volume * (size.x * size.x + size.z * size.z) / 12.0;
    let iz = volume * (size.x * size.x + size.y * size.y) / 12.0;
    Some(MassProperties {
        volume,
        area,
        centroid: center,
        inertia: [[ix, 0.0, 0.0], [0.0, iy, 0.0], [0.0, 0.0, iz]],
    })
}

/// Exact mass properties of a right circular cylinder.
///
/// `base_center` is the center of the base disk and `axis` points from the
/// base to the top cap.
pub fn cylinder_mass_properties(
    radius: f64,
    height: f64,
    base_center: Point3,
    axis: Direction3,
) -> Option<MassProperties> {
    if !(radius.is_finite()
        && radius > 0.0
        && height.is_finite()
        && height > 0.0
        && base_center.is_finite())
    {
        return None;
    }
    let volume = PI * radius * radius * height;
    let area = 2.0 * PI * radius * radius + 2.0 * PI * radius * height;
    let (x, y, z) = axis_frame(axis);
    let centroid = base_center + z * (0.5 * height);
    let izz = 0.5 * volume * radius * radius;
    let ixx = volume * (3.0 * radius * radius + height * height) / 12.0;
    let inertia = rotate_inertia([ixx, ixx, izz], x, y, z);
    Some(MassProperties {
        volume,
        area,
        centroid,
        inertia,
    })
}

/// Exact mass properties of a sphere.
pub fn sphere_mass_properties(radius: f64, center: Point3) -> Option<MassProperties> {
    if !(radius.is_finite() && radius > 0.0 && center.is_finite()) {
        return None;
    }
    let volume = 4.0 / 3.0 * PI * radius * radius * radius;
    let area = 4.0 * PI * radius * radius;
    let inertia_scalar = 0.4 * volume * radius * radius;
    Some(MassProperties {
        volume,
        area,
        centroid: center,
        inertia: [
            [inertia_scalar, 0.0, 0.0],
            [0.0, inertia_scalar, 0.0],
            [0.0, 0.0, inertia_scalar],
        ],
    })
}

/// ∫₀¹ t^weight * (r1 + d*t)^power dt for a linear radius profile.
fn integrated_linear_radius_power(r1: f64, d: f64, power: usize, weight: usize) -> f64 {
    let mut sum = 0.0;
    let mut binomial = 1.0;
    for k in 0..=power {
        if k > 0 {
            binomial *= (power - k + 1) as f64 / k as f64;
        }
        sum += binomial
            * r1.powi((power - k) as i32)
            * d.powi(k as i32)
            / ((k + weight + 1) as f64);
    }
    sum
}

/// Exact mass properties of a right circular truncated cone (frustum).
///
/// `base_radius` is the radius at `base_center`, `top_radius` is the radius at
/// `base_center + axis * height`. Either radius may be zero (a full cone) but
/// not both.
pub fn truncated_cone_mass_properties(
    base_radius: f64,
    top_radius: f64,
    height: f64,
    base_center: Point3,
    axis: Direction3,
) -> Option<MassProperties> {
    if !(base_radius.is_finite()
        && top_radius.is_finite()
        && base_radius >= 0.0
        && top_radius >= 0.0
        && (base_radius > 0.0 || top_radius > 0.0)
        && height.is_finite()
        && height > 0.0
        && base_center.is_finite())
    {
        return None;
    }
    let r1 = base_radius;
    let r2 = top_radius;
    let d = r2 - r1;
    let int_r2 = integrated_linear_radius_power(r1, d, 2, 0);
    let int_r4 = integrated_linear_radius_power(r1, d, 4, 0);
    let int_t_r2 = integrated_linear_radius_power(r1, d, 2, 1);
    let int_t2_r2 = integrated_linear_radius_power(r1, d, 2, 2);

    let volume = PI * height * int_r2;
    let slant = (height * height + d * d).sqrt();
    let area = PI * (r1 * r1 + r2 * r2) + PI * (r1 + r2) * slant;
    let z_centroid = height * int_t_r2 / int_r2;

    let izz = 0.5 * PI * height * int_r4;
    let ixx_origin = PI * height * (0.25 * int_r4 + height * height * int_t2_r2);
    let ixx = ixx_origin - volume * z_centroid * z_centroid;

    let (x, y, z) = axis_frame(axis);
    let centroid = base_center + z * z_centroid;
    let inertia = rotate_inertia([ixx, ixx, izz], x, y, z);
    Some(MassProperties {
        volume,
        area,
        centroid,
        inertia,
    })
}

/// Mass properties of a closed triangle mesh by surface integration.
///
/// Triangles are assumed to bound a closed solid. Outward and inward winding
/// produce the same physical result; triangles with repeated indices are
/// ignored. Returns `None` for out-of-range indices, non-finite vertices or
/// degenerate (zero-volume) meshes.
pub fn triangle_mesh_mass_properties(
    vertices: &[Point3],
    triangles: &[[u32; 3]],
) -> Option<MassProperties> {
    if vertices.is_empty() || triangles.is_empty() {
        return None;
    }
    if !vertices.iter().all(|point| point.is_finite()) {
        return None;
    }
    let count = vertices.len() as f64;
    let mut reference = Vector3::ZERO;
    for point in vertices {
        reference += point.to_vector();
    }
    let origin = Point3::new(
        reference.x / count,
        reference.y / count,
        reference.z / count,
    );

    let mut volume = 0.0;
    let mut first = Vector3::ZERO;
    let mut second = [[0.0; 3]; 3];
    let mut area = 0.0;

    for triangle in triangles {
        let [ia, ib, ic] = *triangle;
        let (a_vertex, b_vertex, c_vertex) = (
            vertices.get(ia as usize)?,
            vertices.get(ib as usize)?,
            vertices.get(ic as usize)?,
        );
        if ia == ib || ib == ic || ic == ia {
            continue;
        }
        let a = *a_vertex - origin;
        let b = *b_vertex - origin;
        let c = *c_vertex - origin;
        let cross = (b - a).cross(c - a);
        let double_area = cross.length();
        if double_area.is_finite() {
            area += 0.5 * double_area;
        }
        let det = a.dot(b.cross(c));
        if !det.is_finite() {
            return None;
        }
        let tetra_volume = det / 6.0;
        if tetra_volume == 0.0 {
            continue;
        }
        volume += tetra_volume;
        let s = a + b + c;
        first += s * (tetra_volume / 4.0);

        let vectors = [a, b, c, s];
        for i in 0..3 {
            for j in 0..3 {
                let mut sum = 0.0;
                for vector in &vectors {
                    sum += component_i(*vector, i) * component_i(*vector, j);
                }
                second[i][j] += tetra_volume / 20.0 * sum;
            }
        }
    }

    if !(volume.is_finite() && area.is_finite()) {
        return None;
    }
    let volume_threshold = LINEAR_TOLERANCE_MM
        * LINEAR_TOLERANCE_MM
        * LINEAR_TOLERANCE_MM;
    if volume.abs() <= volume_threshold {
        return None;
    }
    let sign = if volume < 0.0 { -1.0 } else { 1.0 };
    volume *= sign;
    first = first * sign;
    for row in &mut second {
        for value in row {
            *value *= sign;
        }
    }
    let centroid_relative = first / volume;
    let mut second_centroid = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            second_centroid[i][j] =
                second[i][j] - volume * component_i(centroid_relative, i) * component_i(centroid_relative, j);
        }
    }
    let trace = second_centroid[0][0] + second_centroid[1][1] + second_centroid[2][2];
    let mut inertia = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            inertia[i][j] = if i == j {
                trace - second_centroid[i][j]
            } else {
                -second_centroid[i][j]
            };
        }
    }
    let centroid = origin + centroid_relative;
    Some(MassProperties {
        volume,
        area,
        centroid,
        inertia,
    })
}

fn component_i(vector: Vector3, index: usize) -> f64 {
    match index {
        0 => vector.x,
        1 => vector.y,
        _ => vector.z,
    }
}

/// Mass properties of a [`Mesh`] interpreted as a closed triangle solid.
pub fn mesh_mass_properties(mesh: &Mesh) -> Option<MassProperties> {
    triangle_mesh_mass_properties(&mesh.vertices, &mesh.triangles)
}

// ---------------------------------------------------------------------------
// Q5: deflection-bounded curve sampling
// ---------------------------------------------------------------------------

/// Deflection-bounded sampling for an existing curve type.
///
/// The default implementations run an adaptive chordal sampler. Line, circle
/// and arc override with exact minimal segment counts.
pub trait SampleCurve: Curve {
    /// Sample an ordered polyline including both range endpoints using only a
    /// chordal (linear) deflection bound.
    fn sample_with_deflection(&self, range: (f64, f64), deflection: f64) -> Vec<Point3> {
        sample_curve_adaptive(self, range, deflection)
    }

    /// Sample using both a chordal bound and an angular bound in radians.
    /// `angular <= 0` or non-finite disables the angular criterion.
    fn sample_with_policy(
        &self,
        range: (f64, f64),
        linear: f64,
        angular: f64,
    ) -> Vec<Point3> {
        sample_curve_adaptive_with_policy(self, range, linear, angular)
    }
}

impl SampleCurve for Line {
    fn sample_with_deflection(&self, range: (f64, f64), _deflection: f64) -> Vec<Point3> {
        line_samples(self, range)
    }

    fn sample_with_policy(
        &self,
        range: (f64, f64),
        _linear: f64,
        _angular: f64,
    ) -> Vec<Point3> {
        line_samples(self, range)
    }
}

impl SampleCurve for Circle {
    fn sample_with_deflection(&self, range: (f64, f64), deflection: f64) -> Vec<Point3> {
        sample_circle_like(
            |t| self.eval(t),
            self.radius,
            range,
            deflection,
            f64::INFINITY,
        )
    }

    fn sample_with_policy(
        &self,
        range: (f64, f64),
        linear: f64,
        angular: f64,
    ) -> Vec<Point3> {
        sample_circle_like(|t| self.eval(t), self.radius, range, linear, angular)
    }
}

impl SampleCurve for Arc {
    fn sample_with_deflection(&self, range: (f64, f64), deflection: f64) -> Vec<Point3> {
        sample_circle_like(
            |t| self.eval(t),
            self.circle.radius,
            range,
            deflection,
            f64::INFINITY,
        )
    }

    fn sample_with_policy(
        &self,
        range: (f64, f64),
        linear: f64,
        angular: f64,
    ) -> Vec<Point3> {
        sample_circle_like(
            |t| self.eval(t),
            self.circle.radius,
            range,
            linear,
            angular,
        )
    }
}

impl SampleCurve for Ellipse {}
impl SampleCurve for BezierCurve {}
impl SampleCurve for BSplineCurve {}
// A trimmed curve keeps the basis curve's parameter, so it delegates to the
// basis sampler (exact for lines, circles, arcs and helices) over the same range.
impl<C: SampleCurve> SampleCurve for TrimmedCurve<C> {
    fn sample_with_deflection(&self, range: (f64, f64), deflection: f64) -> Vec<Point3> {
        self.curve.sample_with_deflection(range, deflection)
    }

    fn sample_with_policy(
        &self,
        range: (f64, f64),
        linear: f64,
        angular: f64,
    ) -> Vec<Point3> {
        self.curve.sample_with_policy(range, linear, angular)
    }
}
// A helix deviates from a chord only radially (its axial advance is linear in
// the parameter), so the circle's exact sagitta bound applies. The adaptive
// sampler must not be used: its probes sit at fixed fractions of the range,
// and on a helix of whole turns they all land on the chord (8 turns put every
// eighth-range probe exactly one turn apart), so it accepts one segment.
impl SampleCurve for Helix {
    fn sample_with_deflection(&self, range: (f64, f64), deflection: f64) -> Vec<Point3> {
        sample_circle_like(|t| self.eval(t), self.radius, range, deflection, f64::INFINITY)
    }

    fn sample_with_policy(
        &self,
        range: (f64, f64),
        linear: f64,
        angular: f64,
    ) -> Vec<Point3> {
        sample_circle_like(|t| self.eval(t), self.radius, range, linear, angular)
    }
}

/// Sample a curve with a chordal deflection bound.
///
/// The returned polyline includes both endpoints of `range`, in order. The
/// maximum deviation of the exact curve from the polyline is at most
/// `deflection` (clamped to [`LINEAR_TOLERANCE_MM`]).
pub fn sample_curve<C: Curve + SampleCurve + ?Sized>(
    curve: &C,
    range: (f64, f64),
    deflection: f64,
) -> Vec<Point3> {
    curve.sample_with_deflection(range, deflection)
}

/// Sample a curve with chordal and angular deflection bounds.
pub fn sample_curve_with_policy<C: Curve + SampleCurve + ?Sized>(
    curve: &C,
    range: (f64, f64),
    linear: f64,
    angular: f64,
) -> Vec<Point3> {
    curve.sample_with_policy(range, linear, angular)
}

/// Adaptive chordal sampling for any [`Curve`], including user-defined curves.
pub fn sample_curve_adaptive<C: Curve + ?Sized>(
    curve: &C,
    range: (f64, f64),
    deflection: f64,
) -> Vec<Point3> {
    sample_curve_adaptive_with_policy(curve, range, deflection, f64::INFINITY)
}

/// Adaptive chordal and angular sampling for any [`Curve`].
pub fn sample_curve_adaptive_with_policy<C: Curve + ?Sized>(
    curve: &C,
    range: (f64, f64),
    linear: f64,
    angular: f64,
) -> Vec<Point3> {
    let delta = effective_linear(linear);
    let (t0, t1) = range;
    if !(t0.is_finite() && t1.is_finite()) {
        return Vec::new();
    }
    if t0 == t1 {
        return vec![curve.eval(t0)];
    }
    let reversed = t1 < t0;
    let (ta, tb) = if reversed { (t1, t0) } else { (t0, t1) };
    let pa = curve.eval(ta);
    let pb = curve.eval(tb);
    let mut points = vec![pa];
    refine_adaptive(
        curve,
        ta,
        pa,
        tb,
        pb,
        delta,
        angular,
        0,
        &mut points,
    );
    if reversed {
        points.reverse();
    }
    points
}

fn effective_linear(linear: f64) -> f64 {
    if linear.is_finite() && linear > 0.0 {
        linear.max(LINEAR_TOLERANCE_MM)
    } else {
        LINEAR_TOLERANCE_MM
    }
}

fn line_samples<C: Curve + ?Sized>(curve: &C, range: (f64, f64)) -> Vec<Point3> {
    let (t0, t1) = range;
    if !(t0.is_finite() && t1.is_finite()) {
        return Vec::new();
    }
    let p0 = curve.eval(t0);
    if t0 == t1 {
        return vec![p0];
    }
    vec![p0, curve.eval(t1)]
}

fn sample_circle_like<F: Fn(f64) -> Point3>(
    eval: F,
    radius: f64,
    range: (f64, f64),
    linear: f64,
    angular: f64,
) -> Vec<Point3> {
    let (t0, t1) = range;
    if !(t0.is_finite() && t1.is_finite()) {
        return Vec::new();
    }
    if t0 == t1 {
        return vec![eval(t0)];
    }
    let reversed = t1 < t0;
    let (ta, tb) = if reversed { (t1, t0) } else { (t0, t1) };
    let sweep = tb - ta;
    let delta = effective_linear(linear);
    let radius = radius.max(CONFUSION_TOLERANCE_MM);

    // Sagitta for a segment of angle Δ is R (1 - cos(Δ/2)).
    // Solve R (1 - cos(Δ/2)) <= delta stably as Δ <= 4 asin(sqrt(delta/(2R))).
    let ratio = (delta / (2.0 * radius)).min(1.0);
    let max_segment = (4.0 * ratio.sqrt().asin()).min(TAU);
    let mut segments = if max_segment > 0.0 {
        (sweep / max_segment).ceil() as usize
    } else {
        1
    };
    if angular.is_finite() && angular > 0.0 {
        let angular_segments = (sweep / angular).ceil() as usize;
        segments = segments.max(angular_segments);
    }
    let segments = segments.max(1);
    let mut points = Vec::with_capacity(segments + 1);
    for index in 0..=segments {
        let fraction = index as f64 / segments as f64;
        let parameter = ta + sweep * fraction;
        points.push(eval(parameter));
    }
    if reversed {
        points.reverse();
    }
    points
}

fn refine_adaptive<C: Curve + ?Sized>(
    curve: &C,
    ta: f64,
    pa: Point3,
    tb: f64,
    pb: Point3,
    delta: f64,
    angular: f64,
    depth: usize,
    out: &mut Vec<Point3>,
) {
    const MAX_DEPTH: usize = 40;
    const FRACTIONS: [f64; 7] = [0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875];
    const IRRATIONAL_FRACTIONS: [f64; 2] = [0.2763932022500210, 0.7236067977499790];
    let width = tb - ta;
    let tiny_width = (1.0 + ta.abs() + tb.abs()) * f64::EPSILON * 64.0;
    if depth >= MAX_DEPTH || width <= tiny_width {
        out.push(pb);
        return;
    }

    let mut max_deviation = 0.0;
    let midpoint_parameter = 0.5 * (ta + tb);
    let midpoint_point = curve.eval(midpoint_parameter);
    // Non-dyadic probes keep periodic curves from aliasing onto the chord.
    for &fraction in &IRRATIONAL_FRACTIONS {
        let point = curve.eval(ta + width * fraction);
        let deviation = point_to_segment_distance(point, pa, pb);
        if deviation > max_deviation {
            max_deviation = deviation;
        }
    }
    for &fraction in &FRACTIONS {
        let parameter = ta + width * fraction;
        let point = if fraction == 0.5 {
            midpoint_point
        } else {
            curve.eval(parameter)
        };
        let deviation = point_to_segment_distance(point, pa, pb);
        if deviation > max_deviation {
            max_deviation = deviation;
        }
    }
    let mut angular_ok = true;
    if angular.is_finite() && angular > 0.0 {
        if let (Some(t0), Some(tm), Some(t1)) = (
            curve.tangent(ta),
            curve.tangent(midpoint_parameter),
            curve.tangent(tb),
        ) {
            let angle_0m = t0.angle_to(tm);
            let angle_m1 = tm.angle_to(t1);
            let angle_01 = t0.angle_to(t1);
            let maximum = angle_0m.max(angle_m1).max(angle_01);
            if maximum > angular + ANGULAR_TOLERANCE_RAD {
                angular_ok = false;
            }
        }
    }

    if max_deviation <= delta * 0.9 && angular_ok {
        out.push(pb);
        return;
    }

    refine_adaptive(
        curve,
        ta,
        pa,
        midpoint_parameter,
        midpoint_point,
        delta,
        angular,
        depth + 1,
        out,
    );
    refine_adaptive(
        curve,
        midpoint_parameter,
        midpoint_point,
        tb,
        pb,
        delta,
        angular,
        depth + 1,
        out,
    );
}

fn point_to_segment_distance(point: Point3, start: Point3, end: Point3) -> f64 {
    let segment = end - start;
    let length_squared = segment.length_squared();
    if length_squared == 0.0 {
        return point.distance(start);
    }
    let t = ((point - start).dot(segment) / length_squared).clamp(0.0, 1.0);
    point.distance(start + segment * t)
}

/// Distance from a point to a polyline, or `None` when the polyline is empty.
pub fn point_to_polyline_distance(point: Point3, polyline: &[Point3]) -> Option<f64> {
    match polyline {
        [] => None,
        [single] => Some(point.distance(*single)),
        _ => {
            let mut best = f64::INFINITY;
            for pair in polyline.windows(2) {
                let distance = point_to_segment_distance(point, pair[0], pair[1]);
                if distance < best {
                    best = distance;
                }
            }
            Some(best)
        }
    }
}

/// Maximum deviation of `curve` from `polyline` over `samples` evenly spaced
/// parameters in `range`.
pub fn curve_polyline_max_deviation<C: Curve + ?Sized>(
    curve: &C,
    polyline: &[Point3],
    range: (f64, f64),
    samples: usize,
) -> Option<f64> {
    if polyline.is_empty() || samples == 0 {
        return None;
    }
    let (t0, t1) = range;
    if !(t0.is_finite() && t1.is_finite()) {
        return None;
    }
    let mut maximum = 0.0;
    let divisions = samples.max(1);
    for index in 0..=divisions {
        let fraction = index as f64 / divisions as f64;
        let parameter = t0 + (t1 - t0) * fraction;
        let point = curve.eval(parameter);
        let distance = point_to_polyline_distance(point, polyline)?;
        if distance > maximum {
            maximum = distance;
        }
    }
    Some(maximum)
}
