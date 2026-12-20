//! STEP geometry entity decoding (X1.3).
//!
//! Decodes the Part 21 geometry entities required by X1.3 from a parsed
//! [`StepFile`] into typed point, curve and surface structures evaluated in
//! millimetres and radians. Lengths and plane angles are converted through
//! [`StepMetadata`], either from the global context or from a specific
//! representation ([`GeometryDecoder::for_representation`]).
//!
//! Supported points and placements: `CARTESIAN_POINT`, `DIRECTION`, `VECTOR`,
//! `AXIS1_PLACEMENT_3D`, `AXIS2_PLACEMENT_3D`, `AXIS2_PLACEMENT_2D`.
//!
//! Supported curves: `LINE`, `CIRCLE`, `ELLIPSE`, `POLYLINE`,
//! `TRIMMED_CURVE`, `B_SPLINE_CURVE_WITH_KNOTS` (simple and rational complex
//! form), `SURFACE_CURVE`, `SEAM_CURVE`, `PCURVE`.
//!
//! Supported surfaces: `PLANE`, `CYLINDRICAL_SURFACE`, `CONICAL_SURFACE`,
//! `SPHERICAL_SURFACE`, `TOROIDAL_SURFACE`, `DEGENERATE_TOROIDAL_SURFACE`,
//! `B_SPLINE_SURFACE_WITH_KNOTS` (simple and rational complex form),
//! `SURFACE_OF_LINEAR_EXTRUSION`, `SURFACE_OF_REVOLUTION`, `OFFSET_SURFACE`,
//! `RECTANGULAR_TRIMMED_SURFACE`.
//!
//! Any other entity used by geometry fails with `STEP_UNSUPPORTED_ENTITY`,
//! naming the entity type and `#id`. Malformed geometry parameters fail with
//! `STEP_INVALID_GEOMETRY`; missing references fail with
//! `STEP_DANGLING_REFERENCE`.

use std::f64::consts::{FRAC_PI_2, TAU};

use super::step::{Entity, Instance, Parameter, Record, StepFile};
use super::step_units::{self, StepError, StepMetadata};

pub use super::step_units::{
    STEP_DANGLING_REFERENCE, STEP_SYNTAX, STEP_UNSUPPORTED_ENTITY,
};

/// A geometry entity, reference or parameter is malformed.
pub const STEP_INVALID_GEOMETRY: &str = "STEP_INVALID_GEOMETRY";

/// A 3D point in millimetres.
pub type Point3 = [f64; 3];
/// A 3D vector in millimetres (or a dimensionless direction triple).
pub type Vector3 = [f64; 3];

fn add(a: Vector3, b: Vector3) -> Vector3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: Vector3, b: Vector3) -> Vector3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: Vector3, s: f64) -> Vector3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: Vector3, b: Vector3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector3, b: Vector3) -> Vector3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm_squared(a: Vector3) -> f64 {
    dot(a, a)
}

fn norm(a: Vector3) -> f64 {
    norm_squared(a).sqrt()
}

fn normalize(a: Vector3) -> Option<Vector3> {
    let length = norm(a);
    if length.is_finite() && length > 0.0 {
        Some(scale(a, 1.0 / length))
    } else {
        None
    }
}

fn is_finite_point(p: Vector3) -> bool {
    p.iter().all(|value| value.is_finite())
}

fn default_x_axis(z: Vector3) -> Vector3 {
    let candidate = if z[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let projected = sub(candidate, scale(z, dot(candidate, z)));
    normalize(projected).unwrap_or([1.0, 0.0, 0.0])
}

fn perpendicular_x_axis(z: Vector3, reference: Vector3) -> Option<Vector3> {
    let projected = sub(reference, scale(z, dot(reference, z)));
    normalize(projected)
}

fn rotate_about_axis(vector: Vector3, axis: Vector3, angle: f64) -> Vector3 {
    let (sin, cos) = angle.sin_cos();
    let axial = scale(axis, dot(axis, vector) * (1.0 - cos));
    add(
        add(scale(vector, cos), scale(cross(axis, vector), sin)),
        axial,
    )
}

// ---------------------------------------------------------------------------
// Points, directions, vectors and placements
// ---------------------------------------------------------------------------

/// A unit direction, used by STEP `DIRECTION` and vector orientations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Direction {
    pub ratios: Vector3,
}

impl Direction {
    pub fn new(ratios: Vector3) -> Option<Self> {
        normalize(ratios).map(|ratios| Self { ratios })
    }

    pub fn vector(&self) -> Vector3 {
        self.ratios
    }
}

/// A STEP `VECTOR`: a direction and a magnitude in millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vector {
    pub direction: Direction,
    pub magnitude: f64,
}

impl Vector {
    pub fn vector(&self) -> Vector3 {
        scale(self.direction.ratios, self.magnitude)
    }

    pub fn point_at(&self, origin: Point3, t: f64) -> Point3 {
        add(origin, scale(self.vector(), t))
    }
}

/// A right-handed placed coordinate system (`AXIS1`/`AXIS2_PLACEMENT_3D` or a
/// 2D `AXIS2_PLACEMENT_2D` lifted into the XY plane).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub location: Point3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub z_axis: Vector3,
}

impl Placement {
    pub fn new(
        location: Point3,
        axis: Option<Vector3>,
        reference_direction: Option<Vector3>,
    ) -> Option<Self> {
        let z_axis = normalize(axis.unwrap_or([0.0, 0.0, 1.0]))?;
        let x_axis = match reference_direction {
            Some(reference) => perpendicular_x_axis(z_axis, reference)?,
            None => default_x_axis(z_axis),
        };
        let y_axis = cross(z_axis, x_axis);
        Some(Self {
            location,
            x_axis,
            y_axis,
            z_axis,
        })
    }

    /// Transform a point expressed in the placement's local frame.
    pub fn local_point(&self, local: Point3) -> Point3 {
        add(
            self.location,
            add(
                scale(self.x_axis, local[0]),
                add(scale(self.y_axis, local[1]), scale(self.z_axis, local[2])),
            ),
        )
    }

    /// Transform a direction expressed in the placement's local frame.
    pub fn local_direction(&self, local: Vector3) -> Vector3 {
        add(
            scale(self.x_axis, local[0]),
            add(scale(self.y_axis, local[1]), scale(self.z_axis, local[2])),
        )
    }

    /// Point in the placement's `(x, y)` plane.
    pub fn point_at(&self, x: f64, y: f64) -> Point3 {
        add(
            self.location,
            add(scale(self.x_axis, x), scale(self.y_axis, y)),
        )
    }
}

// ---------------------------------------------------------------------------
// Curves
// ---------------------------------------------------------------------------

/// An infinite line parameterized by signed distance in millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub origin: Point3,
    pub direction: Vector3,
}

impl Line {
    pub fn point_at(&self, t: f64) -> Point3 {
        add(self.origin, scale(self.direction, t))
    }

    pub fn first_derivative(&self, _t: f64) -> Vector3 {
        self.direction
    }

    pub fn second_derivative(&self, _t: f64) -> Vector3 {
        [0.0; 3]
    }
}

/// A circle parameterized by angle in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub center: Point3,
    pub normal: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub radius: f64,
}

impl Circle {
    pub fn point_at(&self, t: f64) -> Point3 {
        let (sin, cos) = t.sin_cos();
        add(
            self.center,
            add(
                scale(self.x_axis, self.radius * cos),
                scale(self.y_axis, self.radius * sin),
            ),
        )
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        add(
            scale(self.x_axis, -self.radius * sin),
            scale(self.y_axis, self.radius * cos),
        )
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        scale(
            add(
                scale(self.x_axis, cos),
                scale(self.y_axis, sin),
            ),
            -self.radius,
        )
    }
}

/// An ellipse parameterized by angle in radians; `semi_axis_1` is along the
/// placement x axis and `semi_axis_2` along its y axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ellipse {
    pub center: Point3,
    pub normal: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub semi_axis_1: f64,
    pub semi_axis_2: f64,
}

impl Ellipse {
    pub fn point_at(&self, t: f64) -> Point3 {
        let (sin, cos) = t.sin_cos();
        add(
            self.center,
            add(
                scale(self.x_axis, self.semi_axis_1 * cos),
                scale(self.y_axis, self.semi_axis_2 * sin),
            ),
        )
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        add(
            scale(self.x_axis, -self.semi_axis_1 * sin),
            scale(self.y_axis, self.semi_axis_2 * cos),
        )
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        add(
            scale(self.x_axis, -self.semi_axis_1 * cos),
            scale(self.y_axis, -self.semi_axis_2 * sin),
        )
    }
}

/// A piecewise-linear curve through points in millimetres. Parameter `t` runs
/// from `0` at the first point to `points.len() - 1` at the last point, with
/// each unit interval spanning one segment.
#[derive(Clone, Debug, PartialEq)]
pub struct Polyline {
    pub points: Vec<Point3>,
}

impl Polyline {
    pub fn domain(&self) -> (f64, f64) {
        (0.0, self.points.len().saturating_sub(1) as f64)
    }

    fn segment(&self, t: f64) -> (usize, f64) {
        let last = self.points.len() - 1;
        let clamped = t.clamp(0.0, last as f64);
        let index = (clamped.floor() as usize).min(last.saturating_sub(1));
        (index, clamped - index as f64)
    }

    pub fn point_at(&self, t: f64) -> Point3 {
        if self.points.len() == 1 {
            return self.points[0];
        }
        let (index, local) = self.segment(t);
        let start = self.points[index];
        let end = self.points[index + 1];
        add(start, scale(sub(end, start), local))
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        if self.points.len() < 2 {
            return [0.0; 3];
        }
        let last = self.points.len() - 1;
        if t < 0.0 || t > last as f64 {
            return [0.0; 3];
        }
        if t == last as f64 {
            let start = self.points[last - 1];
            return sub(self.points[last], start);
        }
        let (index, _) = self.segment(t);
        sub(self.points[index + 1], self.points[index])
    }

    pub fn second_derivative(&self, _t: f64) -> Vector3 {
        [0.0; 3]
    }
}

/// A B-spline or rational B-spline curve in Cox-de Boor form.
#[derive(Clone, Debug, PartialEq)]
pub struct BSplineCurve {
    degree: usize,
    knots: Vec<f64>,
    control_points: Vec<Point3>,
    weights: Option<Vec<f64>>,
}

impl BSplineCurve {
    pub fn new(
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point3>,
        weights: Option<Vec<f64>>,
    ) -> Option<Self> {
        let count = control_points.len();
        if degree == 0
            || count < degree + 1
            || knots.len() != count + degree + 1
            || knots.iter().any(|knot| !knot.is_finite())
            || knots.windows(2).any(|pair| pair[0] > pair[1])
            || !(knots[degree] < knots[count])
            || !control_points.iter().all(|point| is_finite_point(*point))
        {
            return None;
        }
        if let Some(weights) = &weights {
            if weights.len() != count
                || !weights
                    .iter()
                    .all(|weight| weight.is_finite() && *weight > 0.0)
            {
                return None;
            }
        }
        Some(Self {
            degree,
            knots,
            control_points,
            weights,
        })
    }

    pub fn degree(&self) -> usize {
        self.degree
    }

    pub fn knots(&self) -> &[f64] {
        &self.knots
    }

    pub fn control_points(&self) -> &[Point3] {
        &self.control_points
    }

    pub fn weights(&self) -> Option<&[f64]> {
        self.weights.as_deref()
    }

    pub fn is_rational(&self) -> bool {
        self.weights.is_some()
    }

    pub fn domain(&self) -> (f64, f64) {
        let count = self.control_points.len();
        (self.knots[self.degree], self.knots[count])
    }

    fn weight(&self, index: usize) -> f64 {
        self.weights
            .as_ref()
            .map_or(1.0, |weights| weights[index])
    }

    fn homogeneous_derivatives(&self, t: f64, order: usize) -> Vec<[f64; 4]> {
        let (start, end) = self.domain();
        let u = t.clamp(start, end);
        let p = self.degree;
        let last = self.control_points.len() - 1;
        let span = find_span(last, p, u, &self.knots);
        let ders = basis_derivatives(p, &self.knots, span, u, order);
        let first = span - p;
        let mut out = vec![[0.0; 4]; order + 1];
        for (k, derivatives) in ders.iter().enumerate() {
            if k > order || k > p {
                break;
            }
            let mut sum = [0.0; 4];
            for (r, &coefficient) in derivatives.iter().enumerate() {
                if coefficient == 0.0 {
                    continue;
                }
                let index = first + r;
                let weight = self.weight(index);
                let point = self.control_points[index];
                sum[0] += coefficient * point[0] * weight;
                sum[1] += coefficient * point[1] * weight;
                sum[2] += coefficient * point[2] * weight;
                sum[3] += coefficient * weight;
            }
            out[k] = sum;
        }
        out
    }

    pub fn point_at(&self, t: f64) -> Point3 {
        let h = self.homogeneous_derivatives(t, 0);
        rational_point(h[0])
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        let h = self.homogeneous_derivatives(t, 1);
        rational_curve_derivatives(h[0], h[1], [0.0; 4]).1
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        let h = self.homogeneous_derivatives(t, 2);
        rational_curve_derivatives(h[0], h[1], h[2]).2
    }
}

fn rational_point(h: [f64; 4]) -> Point3 {
    if h[3] == 0.0 || !h[3].is_finite() {
        return [0.0; 3];
    }
    let inv = 1.0 / h[3];
    [h[0] * inv, h[1] * inv, h[2] * inv]
}

fn rational_curve_derivatives(
    h0: [f64; 4],
    h1: [f64; 4],
    h2: [f64; 4],
) -> (Point3, Vector3, Vector3) {
    if h0[3] == 0.0 || !h0[3].is_finite() {
        return ([0.0; 3], [0.0; 3], [0.0; 3]);
    }
    let point = rational_point(h0);
    let inv = 1.0 / h0[3];
    let a1 = [h1[0], h1[1], h1[2]];
    let d1 = scale(sub(a1, scale(point, h1[3])), inv);
    let a2 = [h2[0], h2[1], h2[2]];
    let d2 = scale(
        sub(
            sub(a2, scale(d1, 2.0 * h1[3])),
            scale(point, h2[3]),
        ),
        inv,
    );
    (point, d1, d2)
}

/// Find the knot span containing `u` for `last + 1` control points.
fn find_span(last: usize, degree: usize, u: f64, knots: &[f64]) -> usize {
    if u >= knots[last + 1] {
        return last;
    }
    if u <= knots[degree] {
        return degree;
    }
    let mut low = degree;
    let mut high = last + 1;
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

/// Nonzero B-spline basis functions (row 0) and derivatives up to `order`.
fn basis_derivatives(
    degree: usize,
    knots: &[f64],
    span: usize,
    u: f64,
    order: usize,
) -> Vec<Vec<f64>> {
    let p = degree;
    let mut ders = vec![vec![0.0; p + 1]; order + 1];
    if p == 0 {
        ders[0][0] = 1.0;
        return ders;
    }

    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    ndu[0][0] = 1.0;
    for j in 1..=p {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let denom = right[r + 1] + left[j - r];
            ndu[j][r] = denom;
            let temp = if denom != 0.0 {
                ndu[r][j - 1] / denom
            } else {
                0.0
            };
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }

    for (r, row) in ders[0].iter_mut().enumerate() {
        *row = ndu[r][p];
    }

    let effective_order = order.min(p);
    if effective_order == 0 {
        return ders;
    }

    let mut a = vec![vec![0.0; effective_order + 1]; 2];
    for r in 0..=p {
        for row in a.iter_mut() {
            row.fill(0.0);
        }
        let mut s1 = 0usize;
        let mut s2 = 1usize;
        a[s1][0] = 1.0;
        for k in 1..=effective_order {
            let mut dval = 0.0;
            let rk = r as isize - k as isize;
            let pk = p as isize - k as isize;
            if r >= k {
                let denom = ndu[(pk + 1) as usize][rk as usize];
                let coeff = if denom != 0.0 {
                    a[s1][0] / denom
                } else {
                    0.0
                };
                a[s2][0] = coeff;
                dval = coeff * ndu[rk as usize][pk as usize];
            }
            let j1: isize = if rk >= -1 { 1 } else { -rk };
            let j2: isize = if (r as isize - 1) <= pk {
                k as isize - 1
            } else {
                p as isize - r as isize
            };
            if j1 <= j2 {
                for j in j1..=j2 {
                    let index_rk = (rk + j) as usize;
                    let denom = ndu[(pk + 1) as usize][index_rk];
                    let coeff = if denom != 0.0 {
                        (a[s1][j as usize] - a[s1][(j - 1) as usize]) / denom
                    } else {
                        0.0
                    };
                    a[s2][j as usize] = coeff;
                    dval += coeff * ndu[index_rk][pk as usize];
                }
            }
            if (r as isize) <= pk {
                let denom = ndu[(pk + 1) as usize][r];
                let coeff = if denom != 0.0 {
                    -a[s1][k - 1] / denom
                } else {
                    0.0
                };
                a[s2][k] = coeff;
                dval += coeff * ndu[r][pk as usize];
            }
            ders[k][r] = dval;
            std::mem::swap(&mut s1, &mut s2);
        }
    }

    let mut factor = p as f64;
    for (k, row) in ders
        .iter_mut()
        .enumerate()
        .take(effective_order + 1)
        .skip(1)
    {
        for value in row {
            *value *= factor;
        }
        factor *= (p - k) as f64;
    }
    ders
}

/// How `TRIMMED_CURVE` chooses between its trimming point and parameter forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrimmingPreference {
    Parameter,
    Cartesian,
    Unspecified,
    Other(String),
}

/// One trimming boundary of a `TRIMMED_CURVE`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrimBoundary {
    /// A cartesian point in millimetres.
    Point(Point3),
    /// A curve parameter already converted to internal units (mm or radians).
    Parameter(f64),
}

/// A basis curve restricted by a STEP `TRIMMED_CURVE`.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimmedCurve {
    pub basis: Box<Curve>,
    pub trim_1: Vec<TrimBoundary>,
    pub trim_2: Vec<TrimBoundary>,
    pub sense_agreement: bool,
    pub master_representation: TrimmingPreference,
    pub start: Option<f64>,
    pub end: Option<f64>,
}

impl TrimmedCurve {
    pub fn domain(&self) -> (f64, f64) {
        match (self.start, self.end) {
            (Some(start), Some(end)) => (start, end),
            _ => self.basis.domain(),
        }
    }

    pub fn point_at(&self, t: f64) -> Point3 {
        self.basis.point_at(t)
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        self.basis.first_derivative(t)
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        self.basis.second_derivative(t)
    }
}

/// The master representation of a `SURFACE_CURVE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreferredRepresentation {
    Curve3d,
    PcurveS1,
    PcurveS2,
    Unspecified,
    Other(String),
}

/// A PCURVE: a 2D curve in the parameter space of a basis surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Pcurve {
    pub basis_surface: Box<Surface>,
    pub basis_surface_id: u64,
    pub reference_curve: Box<Curve>,
    pub reference_curve_id: u64,
    pub representation_context: Option<u64>,
}

impl Pcurve {
    /// Evaluate the parameter-space curve, returning `(u, v)`.
    pub fn parameter_at(&self, t: f64) -> [f64; 2] {
        let point = self.reference_curve.point_at(t);
        [point[0], point[1]]
    }

    /// Derivative of the parameter-space curve with respect to `t`.
    pub fn parameter_derivative(&self, t: f64) -> [f64; 2] {
        let derivative = self.reference_curve.first_derivative(t);
        [derivative[0], derivative[1]]
    }

    pub fn domain(&self) -> (f64, f64) {
        self.reference_curve.domain()
    }
}

/// An item associated with a `SURFACE_CURVE`: either a `PCURVE` or a surface.
#[derive(Clone, Debug, PartialEq)]
pub enum AssociatedGeometry {
    Pcurve(Box<Pcurve>),
    Surface(Box<Surface>),
}

/// A STEP `SURFACE_CURVE`, evaluated through its 3D curve.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceCurve {
    pub curve_3d: Box<Curve>,
    pub associated_geometry: Vec<AssociatedGeometry>,
    pub master_representation: PreferredRepresentation,
}

impl SurfaceCurve {
    pub fn point_at(&self, t: f64) -> Point3 {
        self.curve_3d.point_at(t)
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        self.curve_3d.first_derivative(t)
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        self.curve_3d.second_derivative(t)
    }

    pub fn domain(&self) -> (f64, f64) {
        self.curve_3d.domain()
    }
}

/// A STEP `SEAM_CURVE`, a `SURFACE_CURVE` subtype.
#[derive(Clone, Debug, PartialEq)]
pub struct SeamCurve {
    pub curve_3d: Box<Curve>,
    pub associated_geometry: Vec<AssociatedGeometry>,
    pub master_representation: PreferredRepresentation,
}

impl SeamCurve {
    pub fn point_at(&self, t: f64) -> Point3 {
        self.curve_3d.point_at(t)
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        self.curve_3d.first_derivative(t)
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        self.curve_3d.second_derivative(t)
    }

    pub fn domain(&self) -> (f64, f64) {
        self.curve_3d.domain()
    }
}

/// A decoded STEP curve.
#[derive(Clone, Debug, PartialEq)]
pub enum Curve {
    Line(Line),
    Circle(Circle),
    Ellipse(Ellipse),
    Polyline(Polyline),
    TrimmedCurve(Box<TrimmedCurve>),
    BSplineCurve(BSplineCurve),
    SurfaceCurve(Box<SurfaceCurve>),
    SeamCurve(Box<SeamCurve>),
    Pcurve(Box<Pcurve>),
}

impl Curve {
    pub fn point_at(&self, t: f64) -> Point3 {
        match self {
            Self::Line(curve) => curve.point_at(t),
            Self::Circle(curve) => curve.point_at(t),
            Self::Ellipse(curve) => curve.point_at(t),
            Self::Polyline(curve) => curve.point_at(t),
            Self::TrimmedCurve(curve) => curve.point_at(t),
            Self::BSplineCurve(curve) => curve.point_at(t),
            Self::SurfaceCurve(curve) => curve.point_at(t),
            Self::SeamCurve(curve) => curve.point_at(t),
            Self::Pcurve(curve) => {
                let point = curve.parameter_at(t);
                [point[0], point[1], 0.0]
            }
        }
    }

    pub fn first_derivative(&self, t: f64) -> Vector3 {
        match self {
            Self::Line(curve) => curve.first_derivative(t),
            Self::Circle(curve) => curve.first_derivative(t),
            Self::Ellipse(curve) => curve.first_derivative(t),
            Self::Polyline(curve) => curve.first_derivative(t),
            Self::TrimmedCurve(curve) => curve.first_derivative(t),
            Self::BSplineCurve(curve) => curve.first_derivative(t),
            Self::SurfaceCurve(curve) => curve.first_derivative(t),
            Self::SeamCurve(curve) => curve.first_derivative(t),
            Self::Pcurve(curve) => {
                let derivative = curve.parameter_derivative(t);
                [derivative[0], derivative[1], 0.0]
            }
        }
    }

    pub fn second_derivative(&self, t: f64) -> Vector3 {
        match self {
            Self::Line(curve) => curve.second_derivative(t),
            Self::Circle(curve) => curve.second_derivative(t),
            Self::Ellipse(curve) => curve.second_derivative(t),
            Self::Polyline(curve) => curve.second_derivative(t),
            Self::TrimmedCurve(curve) => curve.second_derivative(t),
            Self::BSplineCurve(curve) => curve.second_derivative(t),
            Self::SurfaceCurve(curve) => curve.second_derivative(t),
            Self::SeamCurve(curve) => curve.second_derivative(t),
            Self::Pcurve(_) => [0.0; 3],
        }
    }

    pub fn domain(&self) -> (f64, f64) {
        match self {
            Self::Line(_) => (f64::NEG_INFINITY, f64::INFINITY),
            Self::Circle(_) | Self::Ellipse(_) => (0.0, TAU),
            Self::Polyline(curve) => curve.domain(),
            Self::TrimmedCurve(curve) => curve.domain(),
            Self::BSplineCurve(curve) => curve.domain(),
            Self::SurfaceCurve(curve) => curve.domain(),
            Self::SeamCurve(curve) => curve.domain(),
            Self::Pcurve(curve) => curve.domain(),
        }
    }
}

// ---------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------

/// An infinite plane parameterized by distances along its orthonormal axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub origin: Point3,
    pub normal: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
}

impl Plane {
    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        add(
            self.origin,
            add(scale(self.x_axis, u), scale(self.y_axis, v)),
        )
    }

    pub fn first_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3) {
        (self.x_axis, self.y_axis)
    }

    pub fn second_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        ([0.0; 3], [0.0; 3], [0.0; 3])
    }

    pub fn normal(&self, _u: f64, _v: f64) -> Vector3 {
        self.normal
    }
}

/// A right circular cylinder: `u` is angle in radians, `v` axial distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cylinder {
    pub origin: Point3,
    pub axis: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub radius: f64,
}

impl Cylinder {
    fn basis(&self, u: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let radial = add(scale(self.x_axis, cos), scale(self.y_axis, sin));
        let tangential = add(scale(self.x_axis, -sin), scale(self.y_axis, cos));
        (radial, tangential)
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let (radial, _) = self.basis(u);
        add(
            add(self.origin, scale(radial, self.radius)),
            scale(self.axis, v),
        )
    }

    pub fn first_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3) {
        let (_, tangential) = self.basis(u);
        (scale(tangential, self.radius), self.axis)
    }

    pub fn second_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        let (radial, _) = self.basis(u);
        (scale(radial, -self.radius), [0.0; 3], [0.0; 3])
    }

    pub fn normal(&self, u: f64, _v: f64) -> Vector3 {
        self.basis(u).0
    }
}

/// A right circular cone with `radius` at `origin` and half-angle
/// `semi_angle`; `u` is angle and `v` axial distance from `origin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cone {
    pub origin: Point3,
    pub axis: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub radius: f64,
    pub semi_angle: f64,
}

impl Cone {
    fn basis(&self, u: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let radial = add(scale(self.x_axis, cos), scale(self.y_axis, sin));
        let tangential = add(scale(self.x_axis, -sin), scale(self.y_axis, cos));
        (radial, tangential)
    }

    fn slope(&self) -> f64 {
        self.semi_angle.tan()
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let (radial, _) = self.basis(u);
        let local_radius = self.radius + v * self.slope();
        add(
            add(self.origin, scale(radial, local_radius)),
            scale(self.axis, v),
        )
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let local_radius = self.radius + v * self.slope();
        (
            scale(tangential, local_radius),
            add(scale(radial, self.slope()), self.axis),
        )
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let local_radius = self.radius + v * self.slope();
        (
            scale(radial, -local_radius),
            scale(tangential, self.slope()),
            [0.0; 3],
        )
    }

    pub fn normal(&self, u: f64, _v: f64) -> Vector3 {
        let (radial, _) = self.basis(u);
        let (sin, cos) = self.semi_angle.sin_cos();
        add(scale(radial, cos), scale(self.axis, -sin))
    }
}

/// A sphere: `u` is longitude and `v` latitude, both in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sphere {
    pub center: Point3,
    pub axis: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub radius: f64,
}

impl Sphere {
    fn basis(&self, u: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let radial = add(scale(self.x_axis, cos), scale(self.y_axis, sin));
        let tangential = add(scale(self.x_axis, -sin), scale(self.y_axis, cos));
        (radial, tangential)
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let (radial, _) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        let direction = add(scale(radial, cos_v), scale(self.axis, sin_v));
        add(self.center, scale(direction, self.radius))
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        (
            scale(tangential, self.radius * cos_v),
            scale(
                add(
                    scale(radial, -sin_v),
                    scale(self.axis, cos_v),
                ),
                self.radius,
            ),
        )
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        let direction = add(scale(radial, cos_v), scale(self.axis, sin_v));
        (
            scale(radial, -self.radius * cos_v),
            scale(tangential, -self.radius * sin_v),
            scale(direction, -self.radius),
        )
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let (radial, _) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        add(scale(radial, cos_v), scale(self.axis, sin_v))
    }
}

/// A torus: `u` is the angle around the main axis, `v` the tube angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Torus {
    pub center: Point3,
    pub axis: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub major_radius: f64,
    pub minor_radius: f64,
}

impl Torus {
    fn basis(&self, u: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let radial = add(scale(self.x_axis, cos), scale(self.y_axis, sin));
        let tangential = add(scale(self.x_axis, -sin), scale(self.y_axis, cos));
        (radial, tangential)
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let (radial, _) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        let ring = self.major_radius + self.minor_radius * cos_v;
        add(
            self.center,
            add(
                scale(radial, ring),
                scale(self.axis, self.minor_radius * sin_v),
            ),
        )
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        let ring = self.major_radius + self.minor_radius * cos_v;
        (
            scale(tangential, ring),
            scale(
                add(
                    scale(radial, -sin_v),
                    scale(self.axis, cos_v),
                ),
                self.minor_radius,
            ),
        )
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (radial, tangential) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        let ring = self.major_radius + self.minor_radius * cos_v;
        (
            scale(radial, -ring),
            scale(tangential, -self.minor_radius * sin_v),
            scale(
                add(
                    scale(radial, cos_v),
                    scale(self.axis, sin_v),
                ),
                -self.minor_radius,
            ),
        )
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let (radial, _) = self.basis(u);
        let (sin_v, cos_v) = v.sin_cos();
        add(scale(radial, cos_v), scale(self.axis, sin_v))
    }
}

/// A degenerate toroidal surface (`major_radius < minor_radius` in STEP).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DegenerateTorus {
    pub center: Point3,
    pub axis: Vector3,
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    pub major_radius: f64,
    pub minor_radius: f64,
    pub select_outer: bool,
}

impl DegenerateTorus {
    fn as_torus(&self) -> Torus {
        Torus {
            center: self.center,
            axis: self.axis,
            x_axis: self.x_axis,
            y_axis: self.y_axis,
            major_radius: self.major_radius,
            minor_radius: self.minor_radius,
        }
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.as_torus().point_at(u, v)
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        self.as_torus().first_derivatives(u, v)
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        self.as_torus().second_derivatives(u, v)
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        self.as_torus().normal(u, v)
    }
}

/// A tensor-product B-spline or rational B-spline surface.
#[derive(Clone, Debug, PartialEq)]
pub struct BSplineSurface {
    degree_u: usize,
    degree_v: usize,
    knots_u: Vec<f64>,
    knots_v: Vec<f64>,
    control_points: Vec<Vec<Point3>>,
    weights: Option<Vec<Vec<f64>>>,
}

impl BSplineSurface {
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        control_points: Vec<Vec<Point3>>,
        weights: Option<Vec<Vec<f64>>>,
    ) -> Option<Self> {
        if degree_u == 0 || degree_v == 0 || control_points.is_empty() {
            return None;
        }
        let nu = control_points.len();
        let nv = control_points[0].len();
        if nv == 0
            || control_points.iter().any(|row| row.len() != nv)
            || control_points
                .iter()
                .flatten()
                .any(|point| !is_finite_point(*point))
            || !valid_knots(&knots_u, nu, degree_u)
            || !valid_knots(&knots_v, nv, degree_v)
        {
            return None;
        }
        if let Some(weights) = &weights {
            if weights.len() != nu
                || weights.iter().any(|row| row.len() != nv)
                || weights.iter().flatten().any(|weight| {
                    !weight.is_finite() || *weight <= 0.0
                })
            {
                return None;
            }
        }
        Some(Self {
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            control_points,
            weights,
        })
    }

    pub fn degrees(&self) -> (usize, usize) {
        (self.degree_u, self.degree_v)
    }

    pub fn knots(&self) -> (&[f64], &[f64]) {
        (&self.knots_u, &self.knots_v)
    }

    pub fn control_points(&self) -> &[Vec<Point3>] {
        &self.control_points
    }

    pub fn weights(&self) -> Option<&[Vec<f64>]> {
        self.weights.as_deref()
    }

    pub fn is_rational(&self) -> bool {
        self.weights.is_some()
    }

    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        let nu = self.control_points.len();
        let nv = self.control_points[0].len();
        (
            (self.knots_u[self.degree_u], self.knots_u[nu]),
            (self.knots_v[self.degree_v], self.knots_v[nv]),
        )
    }

    fn weight(&self, i: usize, j: usize) -> f64 {
        self.weights
            .as_ref()
            .map_or(1.0, |weights| weights[i][j])
    }

    fn homogeneous_values(
        &self,
        u: f64,
        v: f64,
        order_u: usize,
        order_v: usize,
    ) -> [[[f64; 4]; 3]; 3] {
        let ((u0, u1), (v0, v1)) = self.domain();
        let u = u.clamp(u0, u1);
        let v = v.clamp(v0, v1);
        let order_u = order_u.min(2);
        let order_v = order_v.min(2);
        let last_u = self.control_points.len() - 1;
        let last_v = self.control_points[0].len() - 1;
        let span_u = find_span(last_u, self.degree_u, u, &self.knots_u);
        let span_v = find_span(last_v, self.degree_v, v, &self.knots_v);
        let basis_u =
            basis_derivatives(self.degree_u, &self.knots_u, span_u, u, order_u);
        let basis_v =
            basis_derivatives(self.degree_v, &self.knots_v, span_v, v, order_v);
        let first_u = span_u - self.degree_u;
        let first_v = span_v - self.degree_v;
        let mut h = [[[0.0; 4]; 3]; 3];
        for (r, i) in (first_u..=span_u).enumerate() {
            for (s, j) in (first_v..=span_v).enumerate() {
                let weight = self.weight(i, j);
                let point = self.control_points[i][j];
                let homogeneous = [
                    point[0] * weight,
                    point[1] * weight,
                    point[2] * weight,
                    weight,
                ];
                for a in 0..=order_u {
                    let coefficient_u = basis_u[a][r];
                    if coefficient_u == 0.0 {
                        continue;
                    }
                    for b in 0..=order_v {
                        let coefficient = coefficient_u * basis_v[b][s];
                        if coefficient == 0.0 {
                            continue;
                        }
                        for component in 0..4 {
                            h[a][b][component] +=
                                coefficient * homogeneous[component];
                        }
                    }
                }
            }
        }
        h
    }

    fn rational_values(&self, u: f64, v: f64) -> RationalSurfaceValues {
        let h = self.homogeneous_values(u, v, 2, 2);
        rational_surface_values(
            h[0][0], h[1][0], h[0][1], h[2][0], h[1][1], h[0][2],
        )
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let h = self.homogeneous_values(u, v, 0, 0);
        rational_point(h[0][0])
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let h = self.homogeneous_values(u, v, 1, 1);
        let values = rational_surface_values(
            h[0][0], h[1][0], h[0][1],
            [0.0; 4], [0.0; 4], [0.0; 4],
        );
        (values.du, values.dv)
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let values = self.rational_values(u, v);
        (values.duu, values.duv, values.dvv)
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let (du, dv) = self.first_derivatives(u, v);
        normalize(cross(du, dv)).unwrap_or([0.0; 3])
    }
}

struct RationalSurfaceValues {
    du: Vector3,
    dv: Vector3,
    duu: Vector3,
    duv: Vector3,
    dvv: Vector3,
}

fn rational_surface_values(
    h00: [f64; 4],
    h10: [f64; 4],
    h01: [f64; 4],
    h20: [f64; 4],
    h11: [f64; 4],
    h02: [f64; 4],
) -> RationalSurfaceValues {
    if h00[3] == 0.0 || !h00[3].is_finite() {
        return RationalSurfaceValues {
            du: [0.0; 3],
            dv: [0.0; 3],
            duu: [0.0; 3],
            duv: [0.0; 3],
            dvv: [0.0; 3],
        };
    }
    let inv = 1.0 / h00[3];
    let point = rational_point(h00);
    let a10 = [h10[0], h10[1], h10[2]];
    let a01 = [h01[0], h01[1], h01[2]];
    let du = scale(sub(a10, scale(point, h10[3])), inv);
    let dv = scale(sub(a01, scale(point, h01[3])), inv);
    let a20 = [h20[0], h20[1], h20[2]];
    let a11 = [h11[0], h11[1], h11[2]];
    let a02 = [h02[0], h02[1], h02[2]];
    let duu = scale(
        sub(sub(a20, scale(du, 2.0 * h10[3])), scale(point, h20[3])),
        inv,
    );
    let duv = scale(
        sub(
            sub(
                sub(a11, scale(dv, h10[3])),
                scale(du, h01[3]),
            ),
            scale(point, h11[3]),
        ),
        inv,
    );
    let dvv = scale(
        sub(sub(a02, scale(dv, 2.0 * h01[3])), scale(point, h02[3])),
        inv,
    );
    RationalSurfaceValues {
        du,
        dv,
        duu,
        duv,
        dvv,
    }
}

fn valid_knots(knots: &[f64], control_count: usize, degree: usize) -> bool {
    knots.len() == control_count + degree + 1
        && knots.iter().all(|knot| knot.is_finite())
        && !knots.windows(2).any(|pair| pair[0] > pair[1])
        && knots[degree] < knots[control_count]
}

/// A surface swept by translating a profile curve along a vector.
///
/// `S(u, v) = C(u) + v * direction`, where `direction` includes the vector
/// magnitude in millimetres.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearExtrusionSurface {
    pub profile: Box<Curve>,
    pub direction: Vector3,
}

impl LinearExtrusionSurface {
    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        add(self.profile.point_at(u), scale(self.direction, v))
    }

    pub fn first_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3) {
        (self.profile.first_derivative(u), self.direction)
    }

    pub fn second_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        (
            self.profile.second_derivative(u),
            [0.0; 3],
            [0.0; 3],
        )
    }

    pub fn normal(&self, u: f64, _v: f64) -> Vector3 {
        let (du, dv) = self.first_derivatives(u, 0.0);
        normalize(cross(du, dv)).unwrap_or([0.0; 3])
    }
}

/// A surface swept by rotating a profile curve around an axis.
///
/// `S(u, v) = origin + Rot(axis, v) * (C(u) - origin)`, with `v` in radians.
#[derive(Clone, Debug, PartialEq)]
pub struct RevolutionSurface {
    pub profile: Box<Curve>,
    pub origin: Point3,
    pub axis: Vector3,
}

impl RevolutionSurface {
    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let offset = sub(self.profile.point_at(u), self.origin);
        add(
            self.origin,
            rotate_about_axis(offset, self.axis, v),
        )
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let offset = sub(self.profile.point_at(u), self.origin);
        let rotated = rotate_about_axis(offset, self.axis, v);
        let du = rotate_about_axis(
            self.profile.first_derivative(u),
            self.axis,
            v,
        );
        let dv = cross(self.axis, rotated);
        (du, dv)
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let offset = sub(self.profile.point_at(u), self.origin);
        let rotated = rotate_about_axis(offset, self.axis, v);
        let du = rotate_about_axis(
            self.profile.first_derivative(u),
            self.axis,
            v,
        );
        let duu = rotate_about_axis(
            self.profile.second_derivative(u),
            self.axis,
            v,
        );
        let duv = cross(self.axis, du);
        let dvv = cross(self.axis, cross(self.axis, rotated));
        (duu, duv, dvv)
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let (du, dv) = self.first_derivatives(u, v);
        normalize(cross(du, dv)).unwrap_or([0.0; 3])
    }
}

/// A surface offset along the base surface normal by signed `distance`.
#[derive(Clone, Debug, PartialEq)]
pub struct OffsetSurface {
    pub basis: Box<Surface>,
    pub distance: f64,
    pub self_intersect: bool,
}

impl OffsetSurface {
    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let point = self.basis.point_at(u, v);
        let normal = self.basis.normal(u, v);
        add(point, scale(normal, self.distance))
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (du, dv) = self.basis.first_derivatives(u, v);
        let (duu, duv, dvv) = self.basis.second_derivatives(u, v);
        let cross_base = cross(du, dv);
        let area = norm(cross_base);
        if area == 0.0 || !area.is_finite() {
            return (du, dv);
        }
        let normal = scale(cross_base, 1.0 / area);
        let cross_u = add(cross(duu, dv), cross(du, duv));
        let cross_v = add(cross(duv, dv), cross(du, dvv));
        let normal_u = scale(
            sub(cross_u, scale(normal, dot(normal, cross_u))),
            1.0 / area,
        );
        let normal_v = scale(
            sub(cross_v, scale(normal, dot(normal, cross_v))),
            1.0 / area,
        );
        (
            add(du, scale(normal_u, self.distance)),
            add(dv, scale(normal_v, self.distance)),
        )
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let step = f64::EPSILON.powf(0.25);
        let h_u = step * (1.0 + u.abs());
        let h_v = step * (1.0 + v.abs());
        let central = |function: &dyn Fn(f64) -> Vector3, x: f64, h: f64| {
            scale(
                sub(function(x + h), function(x - h)),
                0.5 / h,
            )
        };
        let richardson = |function: &dyn Fn(f64) -> Vector3, x: f64, h: f64| {
            let coarse = central(function, x, h);
            let fine = central(function, x, 0.5 * h);
            scale(sub(scale(fine, 4.0), coarse), 1.0 / 3.0)
        };
        let duu = richardson(
            &|x| self.first_derivatives(x, v).0,
            u,
            h_u,
        );
        let duv = richardson(
            &|y| self.first_derivatives(u, y).0,
            v,
            h_v,
        );
        let dvv = richardson(
            &|y| self.first_derivatives(u, y).1,
            v,
            h_v,
        );
        (duu, duv, dvv)
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        self.basis.normal(u, v)
    }
}

/// A rectangular portion of a basis surface.
#[derive(Clone, Debug, PartialEq)]
pub struct RectangularTrimmedSurface {
    pub basis: Box<Surface>,
    pub u1: f64,
    pub u2: f64,
    pub v1: f64,
    pub v2: f64,
    pub u_sense: bool,
    pub v_sense: bool,
}

impl RectangularTrimmedSurface {
    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((self.u1, self.u2), (self.v1, self.v2))
    }

    fn map_parameter(value: f64, lower: f64, upper: f64, sense: bool) -> f64 {
        if sense {
            value
        } else {
            lower + upper - value
        }
    }

    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        let u = Self::map_parameter(u, self.u1, self.u2, self.u_sense);
        let v = Self::map_parameter(v, self.v1, self.v2, self.v_sense);
        self.basis.point_at(u, v)
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let u = Self::map_parameter(u, self.u1, self.u2, self.u_sense);
        let v = Self::map_parameter(v, self.v1, self.v2, self.v_sense);
        let (du, dv) = self.basis.first_derivatives(u, v);
        let sign_u = if self.u_sense { 1.0 } else { -1.0 };
        let sign_v = if self.v_sense { 1.0 } else { -1.0 };
        (scale(du, sign_u), scale(dv, sign_v))
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let u = Self::map_parameter(u, self.u1, self.u2, self.u_sense);
        let v = Self::map_parameter(v, self.v1, self.v2, self.v_sense);
        let (duu, duv, dvv) = self.basis.second_derivatives(u, v);
        let sign_u = if self.u_sense { 1.0 } else { -1.0 };
        let sign_v = if self.v_sense { 1.0 } else { -1.0 };
        (
            scale(duu, sign_u * sign_u),
            scale(duv, sign_u * sign_v),
            scale(dvv, sign_v * sign_v),
        )
    }

    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let u = Self::map_parameter(u, self.u1, self.u2, self.u_sense);
        let v = Self::map_parameter(v, self.v1, self.v2, self.v_sense);
        let normal = self.basis.normal(u, v);
        if self.u_sense == self.v_sense {
            normal
        } else {
            scale(normal, -1.0)
        }
    }
}

/// A decoded STEP surface.
#[derive(Clone, Debug, PartialEq)]
pub enum Surface {
    Plane(Plane),
    Cylinder(Cylinder),
    Cone(Cone),
    Sphere(Sphere),
    Torus(Torus),
    DegenerateTorus(DegenerateTorus),
    BSplineSurface(BSplineSurface),
    LinearExtrusion(LinearExtrusionSurface),
    Revolution(RevolutionSurface),
    Offset(Box<OffsetSurface>),
    RectangularTrimmed(Box<RectangularTrimmedSurface>),
}

impl Surface {
    pub fn point_at(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Plane(surface) => surface.point_at(u, v),
            Self::Cylinder(surface) => surface.point_at(u, v),
            Self::Cone(surface) => surface.point_at(u, v),
            Self::Sphere(surface) => surface.point_at(u, v),
            Self::Torus(surface) => surface.point_at(u, v),
            Self::DegenerateTorus(surface) => surface.point_at(u, v),
            Self::BSplineSurface(surface) => surface.point_at(u, v),
            Self::LinearExtrusion(surface) => surface.point_at(u, v),
            Self::Revolution(surface) => surface.point_at(u, v),
            Self::Offset(surface) => surface.point_at(u, v),
            Self::RectangularTrimmed(surface) => surface.point_at(u, v),
        }
    }

    pub fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        match self {
            Self::Plane(surface) => surface.first_derivatives(u, v),
            Self::Cylinder(surface) => surface.first_derivatives(u, v),
            Self::Cone(surface) => surface.first_derivatives(u, v),
            Self::Sphere(surface) => surface.first_derivatives(u, v),
            Self::Torus(surface) => surface.first_derivatives(u, v),
            Self::DegenerateTorus(surface) => surface.first_derivatives(u, v),
            Self::BSplineSurface(surface) => surface.first_derivatives(u, v),
            Self::LinearExtrusion(surface) => surface.first_derivatives(u, v),
            Self::Revolution(surface) => surface.first_derivatives(u, v),
            Self::Offset(surface) => surface.first_derivatives(u, v),
            Self::RectangularTrimmed(surface) => surface.first_derivatives(u, v),
        }
    }

    pub fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        match self {
            Self::Plane(surface) => surface.second_derivatives(u, v),
            Self::Cylinder(surface) => surface.second_derivatives(u, v),
            Self::Cone(surface) => surface.second_derivatives(u, v),
            Self::Sphere(surface) => surface.second_derivatives(u, v),
            Self::Torus(surface) => surface.second_derivatives(u, v),
            Self::DegenerateTorus(surface) => surface.second_derivatives(u, v),
            Self::BSplineSurface(surface) => surface.second_derivatives(u, v),
            Self::LinearExtrusion(surface) => surface.second_derivatives(u, v),
            Self::Revolution(surface) => surface.second_derivatives(u, v),
            Self::Offset(surface) => surface.second_derivatives(u, v),
            Self::RectangularTrimmed(surface) => surface.second_derivatives(u, v),
        }
    }

    /// Unit surface normal, or `[0, 0, 0]` at a degenerate point.
    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        match self {
            Self::Plane(surface) => surface.normal(u, v),
            Self::Cylinder(surface) => surface.normal(u, v),
            Self::Cone(surface) => surface.normal(u, v),
            Self::Sphere(surface) => surface.normal(u, v),
            Self::Torus(surface) => surface.normal(u, v),
            Self::DegenerateTorus(surface) => surface.normal(u, v),
            Self::BSplineSurface(surface) => surface.normal(u, v),
            Self::LinearExtrusion(surface) => surface.normal(u, v),
            Self::Revolution(surface) => surface.normal(u, v),
            Self::Offset(surface) => surface.normal(u, v),
            Self::RectangularTrimmed(surface) => surface.normal(u, v),
        }
    }

    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Plane(_) | Self::Offset(_) => (
                (f64::NEG_INFINITY, f64::INFINITY),
                (f64::NEG_INFINITY, f64::INFINITY),
            ),
            Self::Cylinder(_) => (
                (0.0, TAU),
                (f64::NEG_INFINITY, f64::INFINITY),
            ),
            Self::Cone(_) => (
                (0.0, TAU),
                (f64::NEG_INFINITY, f64::INFINITY),
            ),
            Self::Sphere(_) => ((0.0, TAU), (-FRAC_PI_2, FRAC_PI_2)),
            Self::Torus(_) | Self::DegenerateTorus(_) => ((0.0, TAU), (0.0, TAU)),
            Self::BSplineSurface(surface) => surface.domain(),
            Self::LinearExtrusion(surface) => (
                surface.profile.domain(),
                (f64::NEG_INFINITY, f64::INFINITY),
            ),
            Self::Revolution(surface) => (
                surface.profile.domain(),
                (0.0, TAU),
            ),
            Self::RectangularTrimmed(surface) => surface.domain(),
        }
    }
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

/// Decodes STEP geometry entities using the global or a representation's units.
#[derive(Clone, Copy, Debug)]
pub struct GeometryDecoder<'a> {
    file: &'a StepFile,
    metadata: &'a StepMetadata,
    representation: Option<u64>,
}

impl<'a> GeometryDecoder<'a> {
    /// Use the global length and plane-angle units from `metadata`.
    pub fn new(file: &'a StepFile, metadata: &'a StepMetadata) -> Self {
        Self {
            file,
            metadata,
            representation: None,
        }
    }

    /// Use the units assigned to `representation_id` in `metadata`.
    pub fn for_representation(
        file: &'a StepFile,
        metadata: &'a StepMetadata,
        representation_id: u64,
    ) -> Self {
        Self {
            file,
            metadata,
            representation: Some(representation_id),
        }
    }

    pub fn representation(&self) -> Option<u64> {
        self.representation
    }

    pub fn length_to_mm(&self, value: f64) -> f64 {
        match self.representation {
            Some(id) => self.metadata.length_to_mm_for(id, value),
            None => self.metadata.length_to_mm(value),
        }
    }

    pub fn angle_to_rad(&self, value: f64) -> f64 {
        match self.representation {
            Some(id) => self.metadata.angle_to_rad_for(id, value),
            None => self.metadata.angle_to_rad(value),
        }
    }

    pub fn decode_point(&self, id: u64) -> Result<Point3, StepError> {
        let instance = self.lookup(id)?;
        let record = self.require_record(instance, "CARTESIAN_POINT")?;
        self.parse_cartesian_point(instance, record)
    }

    pub fn decode_direction(&self, id: u64) -> Result<Direction, StepError> {
        let instance = self.lookup(id)?;
        let record = self.require_record(instance, "DIRECTION")?;
        self.parse_direction(instance, record)
    }

    pub fn decode_vector(&self, id: u64) -> Result<Vector, StepError> {
        let instance = self.lookup(id)?;
        let record = self.require_record(instance, "VECTOR")?;
        self.parse_vector(instance, record)
    }

    pub fn decode_placement(&self, id: u64) -> Result<Placement, StepError> {
        let instance = self.lookup(id)?;
        let record = ["AXIS2_PLACEMENT_3D", "AXIS1_PLACEMENT_3D", "AXIS2_PLACEMENT_2D"]
            .iter()
            .find_map(|name| step_units::find_record(instance, name))
            .ok_or_else(|| {
                unsupported(instance, "expected AXIS2_PLACEMENT_3D, AXIS1_PLACEMENT_3D or AXIS2_PLACEMENT_2D record")
            })?;
        self.parse_placement(instance, record)
    }

    pub fn decode_curve(&self, id: u64) -> Result<Curve, StepError> {
        let instance = self.lookup(id)?;
        match &instance.entity {
            Entity::Simple(record) => self.parse_simple_curve(instance, record),
            Entity::Complex(_) => {
                if has_record(instance, "B_SPLINE_CURVE")
                    || has_record(instance, "B_SPLINE_CURVE_WITH_KNOTS")
                {
                    self.parse_complex_bspline_curve(instance)
                } else if has_record(instance, "PCURVE") {
                    Ok(Curve::Pcurve(Box::new(self.decode_pcurve_record(instance)?)))
                } else {
                    Err(unsupported(instance, "unsupported curve"))
                }
            }
        }
    }

    pub fn decode_pcurve(&self, id: u64) -> Result<Pcurve, StepError> {
        let instance = self.lookup(id)?;
        self.decode_pcurve_record(instance)
    }

    pub fn decode_surface(&self, id: u64) -> Result<Surface, StepError> {
        let instance = self.lookup(id)?;
        match &instance.entity {
            Entity::Simple(record) => self.parse_simple_surface(instance, record),
            Entity::Complex(_) => {
                if has_record(instance, "B_SPLINE_SURFACE")
                    || has_record(instance, "B_SPLINE_SURFACE_WITH_KNOTS")
                {
                    self.parse_complex_bspline_surface(instance)
                } else {
                    Err(unsupported(instance, "unsupported surface"))
                }
            }
        }
    }

    // -- lookups and errors -------------------------------------------------

    fn lookup(&self, id: u64) -> Result<&'a Instance, StepError> {
        self.file.instance(id).ok_or_else(|| {
            StepError::new(
                STEP_DANGLING_REFERENCE,
                format!("instance #{id} is not defined"),
            )
            .with_entity(id)
        })
    }

    fn require_record<'b>(
        &self,
        instance: &'b Instance,
        name: &str,
    ) -> Result<&'b Record, StepError> {
        step_units::find_record(instance, name).ok_or_else(|| {
            unsupported(
                instance,
                &format!("expected {} record", name),
            )
        })
    }

    fn invalid(&self, instance: &Instance, detail: impl Into<String>) -> StepError {
        invalid_geometry(instance, detail)
    }

    // -- parameter helpers --------------------------------------------------

    fn reference(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<u64, StepError> {
        step_units::resolve_reference(parameter)
            .map_err(|error| self.invalid(instance, format!("{what}: {}", error.message)))
    }

    fn number(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<f64, StepError> {
        let value = step_units::resolve_number(parameter)
            .map_err(|error| self.invalid(instance, format!("{what}: {}", error.message)))?;
        if !value.is_finite() {
            return Err(self.invalid(instance, format!("{what} is not finite")));
        }
        Ok(value)
    }

    fn integer(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<usize, StepError> {
        let value = self.number(parameter, instance, what)?;
        if value.fract() != 0.0 || value < 0.0 {
            return Err(self.invalid(
                instance,
                format!("{what} must be a non-negative integer, found {value}"),
            ));
        }
        Ok(value as usize)
    }

    fn boolean(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<bool, StepError> {
        match parameter {
            Parameter::Enumeration(name) => match name.as_str() {
                "T" | "TRUE" => Ok(true),
                "F" | "FALSE" | "U" | "UNKNOWN" => Ok(false),
                other => Err(self.invalid(
                    instance,
                    format!("{what}: unknown boolean .{other}."),
                )),
            },
            Parameter::Typed { name, parameters }
                if matches!(name.as_str(), "BOOLEAN" | "LOGICAL")
                    && parameters.len() == 1 =>
            {
                self.boolean(&parameters[0], instance, what)
            }
            other => Err(self.invalid(
                instance,
                format!("{what}: expected boolean, found {other:?}"),
            )),
        }
    }

    fn enumeration(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<String, StepError> {
        let value = step_units::resolve_enumeration(parameter)
            .map_err(|error| self.invalid(instance, format!("{what}: {}", error.message)))?;
        Ok(value.to_string())
    }

    fn list<'p>(
        &self,
        parameter: &'p Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<&'p [Parameter], StepError> {
        match parameter {
            Parameter::List(items) => Ok(items),
            other => Err(self.invalid(
                instance,
                format!("{what}: expected list, found {other:?}"),
            )),
        }
    }

    fn reference_list(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<Vec<u64>, StepError> {
        let items = self.list(parameter, instance, what)?;
        let mut ids = Vec::with_capacity(items.len());
        for item in items {
            ids.push(self.reference(item, instance, what)?);
        }
        Ok(ids)
    }

    fn number_list(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<Vec<f64>, StepError> {
        let items = self.list(parameter, instance, what)?;
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            values.push(self.number(item, instance, what)?);
        }
        Ok(values)
    }

    fn integer_list(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<Vec<usize>, StepError> {
        let items = self.list(parameter, instance, what)?;
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            values.push(self.integer(item, instance, what)?);
        }
        Ok(values)
    }

    fn attrs<'p>(
        &self,
        instance: &Instance,
        record: &'p Record,
        expected: usize,
    ) -> Result<&'p [Parameter], StepError> {
        let attrs = strip_optional_name(&record.parameters);
        if attrs.len() != expected {
            return Err(self.invalid(
                instance,
                format!(
                    "{} expects {expected} attributes, found {}",
                    record.name,
                    attrs.len()
                ),
            ));
        }
        Ok(attrs)
    }

    fn attrs_range<'p>(
        &self,
        instance: &Instance,
        record: &'p Record,
        min: usize,
        max: usize,
    ) -> Result<&'p [Parameter], StepError> {
        let attrs = strip_optional_name(&record.parameters);
        if attrs.len() < min || attrs.len() > max {
            return Err(self.invalid(
                instance,
                format!(
                    "{} expects {min} to {max} attributes, found {}",
                    record.name,
                    attrs.len()
                ),
            ));
        }
        Ok(attrs)
    }

    fn optional_direction(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        what: &str,
    ) -> Result<Option<Vector3>, StepError> {
        match parameter {
            Parameter::Omitted | Parameter::Derived => Ok(None),
            other => {
                let id = self.reference(other, instance, what)?;
                let direction = self.decode_direction(id)?;
                Ok(Some(direction.vector()))
            }
        }
    }

    // -- points, directions, vectors, placements ---------------------------

    fn parse_cartesian_point(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Point3, StepError> {
        let attrs = self.attrs(instance, record, 1)?;
        let coordinates = self.list(&attrs[0], instance, "coordinates")?;
        if coordinates.len() != 2 && coordinates.len() != 3 {
            return Err(self.invalid(
                instance,
                format!("cartesian point expects 2 or 3 coordinates, found {}", coordinates.len()),
            ));
        }
        let mut point = [0.0; 3];
        for (axis, parameter) in coordinates.iter().enumerate() {
            let value = self.number(parameter, instance, "coordinate")?;
            point[axis] = self.length_to_mm(value);
        }
        Ok(point)
    }

    fn parse_direction(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Direction, StepError> {
        let attrs = self.attrs(instance, record, 1)?;
        let ratios = self.list(&attrs[0], instance, "direction ratios")?;
        if ratios.len() != 2 && ratios.len() != 3 {
            return Err(self.invalid(
                instance,
                format!("direction expects 2 or 3 ratios, found {}", ratios.len()),
            ));
        }
        let mut vector = [0.0; 3];
        for (axis, parameter) in ratios.iter().enumerate() {
            vector[axis] = self.number(parameter, instance, "direction ratio")?;
        }
        Direction::new(vector).ok_or_else(|| {
            self.invalid(instance, "direction has zero or non-finite magnitude")
        })
    }

    fn parse_vector(&self, instance: &Instance, record: &Record) -> Result<Vector, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let direction_id = self.reference(&attrs[0], instance, "vector direction")?;
        let direction = self.decode_direction(direction_id)?;
        let magnitude = self.length_to_mm(self.number(&attrs[1], instance, "vector magnitude")?);
        if magnitude < 0.0 {
            return Err(self.invalid(
                instance,
                format!("vector magnitude {magnitude} is negative"),
            ));
        }
        Ok(Vector {
            direction,
            magnitude,
        })
    }

    fn parse_placement(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Placement, StepError> {
        let is_2d = record.name == "AXIS2_PLACEMENT_2D";
        let attrs = if record.name == "AXIS2_PLACEMENT_3D" {
            self.attrs(instance, record, 3)?
        } else if is_2d {
            // PLACEMENT.location plus optional ref_direction; the 2D frame is
            // lifted into the XY plane with +Z as its normal.
            self.attrs_range(instance, record, 1, 2)?
        } else {
            self.attrs_range(instance, record, 2, 3)?
        };
        let location_id = self.reference(&attrs[0], instance, "placement location")?;
        let location = self.decode_point(location_id)?;
        let (axis, reference) = if is_2d {
            let reference = if attrs.len() >= 2 {
                self.optional_direction(&attrs[1], instance, "placement reference direction")?
            } else {
                None
            };
            (Some([0.0, 0.0, 1.0]), reference)
        } else {
            let axis = if attrs.len() >= 2 {
                self.optional_direction(&attrs[1], instance, "placement axis")?
            } else {
                None
            };
            let reference = if attrs.len() >= 3 {
                self.optional_direction(&attrs[2], instance, "placement reference direction")?
            } else {
                None
            };
            (axis, reference)
        };
        Placement::new(location, axis, reference).ok_or_else(|| {
            self.invalid(
                instance,
                "placement axes are degenerate or parallel",
            )
        })
    }

    // -- curves -------------------------------------------------------------

    fn parse_simple_curve(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Curve, StepError> {
        match record.name.as_str() {
            "LINE" => self.parse_line(instance, record),
            "CIRCLE" => self.parse_circle(instance, record),
            "ELLIPSE" => self.parse_ellipse(instance, record),
            "POLYLINE" => self.parse_polyline(instance, record),
            "TRIMMED_CURVE" => self.parse_trimmed_curve(instance, record),
            "B_SPLINE_CURVE_WITH_KNOTS" => self.parse_simple_bspline_curve(instance, record),
            "SURFACE_CURVE" => self.parse_surface_curve(instance, record, false),
            "SEAM_CURVE" => self.parse_surface_curve(instance, record, true),
            "PCURVE" => Ok(Curve::Pcurve(Box::new(self.decode_pcurve_record(instance)?))),
            _ => Err(unsupported(instance, "unsupported curve")),
        }
    }

    fn parse_line(&self, instance: &Instance, record: &Record) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let point_id = self.reference(&attrs[0], instance, "line point")?;
        let origin = self.decode_point(point_id)?;
        let vector_id = self.reference(&attrs[1], instance, "line direction")?;
        let vector = self.decode_vector(vector_id)?;
        Ok(Curve::Line(Line {
            origin,
            direction: vector.direction.vector(),
        }))
    }

    fn parse_circle(&self, instance: &Instance, record: &Record) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let placement_id = self.reference(&attrs[0], instance, "circle position")?;
        let placement = self.decode_placement(placement_id)?;
        let radius = self.length_to_mm(self.number(&attrs[1], instance, "circle radius")?);
        if !(radius.is_finite() && radius > 0.0) {
            return Err(self.invalid(instance, format!("circle radius {radius} must be positive")));
        }
        Ok(Curve::Circle(Circle {
            center: placement.location,
            normal: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            radius,
        }))
    }

    fn parse_ellipse(&self, instance: &Instance, record: &Record) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 3)?;
        let placement_id = self.reference(&attrs[0], instance, "ellipse position")?;
        let placement = self.decode_placement(placement_id)?;
        let semi_axis_1 = self.length_to_mm(self.number(&attrs[1], instance, "semi axis 1")?);
        let semi_axis_2 = self.length_to_mm(self.number(&attrs[2], instance, "semi axis 2")?);
        if !(semi_axis_1.is_finite() && semi_axis_1 > 0.0)
            || !(semi_axis_2.is_finite() && semi_axis_2 > 0.0)
        {
            return Err(self.invalid(instance, "ellipse semi axes must be positive"));
        }
        Ok(Curve::Ellipse(Ellipse {
            center: placement.location,
            normal: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            semi_axis_1,
            semi_axis_2,
        }))
    }

    fn parse_polyline(&self, instance: &Instance, record: &Record) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 1)?;
        let point_ids = self.reference_list(&attrs[0], instance, "polyline points")?;
        if point_ids.len() < 2 {
            return Err(self.invalid(
                instance,
                format!("polyline needs at least 2 points, found {}", point_ids.len()),
            ));
        }
        let mut points = Vec::with_capacity(point_ids.len());
        for id in point_ids {
            points.push(self.decode_point(id)?);
        }
        Ok(Curve::Polyline(Polyline { points }))
    }

    fn parse_trimmed_curve(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 5)?;
        let basis_id = self.reference(&attrs[0], instance, "basis curve")?;
        let basis = self.decode_curve(basis_id)?;
        let trim_1 = self.parse_trim_list(&attrs[1], instance, &basis, "trim 1")?;
        let trim_2 = self.parse_trim_list(&attrs[2], instance, &basis, "trim 2")?;
        let sense_agreement = self.boolean(&attrs[3], instance, "sense agreement")?;
        let master_name = self.enumeration(&attrs[4], instance, "master representation")?;
        let master_representation = match master_name.as_str() {
            "PARAMETER" => TrimmingPreference::Parameter,
            "CARTESIAN" => TrimmingPreference::Cartesian,
            "UNSPECIFIED" => TrimmingPreference::Unspecified,
            other => TrimmingPreference::Other(other.to_string()),
        };
        let start = self.resolve_trim_boundary(&basis, &trim_1, &master_representation);
        let end = self.resolve_trim_boundary(&basis, &trim_2, &master_representation);
        Ok(Curve::TrimmedCurve(Box::new(TrimmedCurve {
            basis: Box::new(basis),
            trim_1,
            trim_2,
            sense_agreement,
            master_representation,
            start,
            end,
        })))
    }

    fn parse_trim_list(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        basis: &Curve,
        what: &str,
    ) -> Result<Vec<TrimBoundary>, StepError> {
        let items: Vec<&Parameter> = match parameter {
            Parameter::List(items) => {
                if items.is_empty() || items.len() > 2 {
                    return Err(self.invalid(
                        instance,
                        format!("{what} expects 1 or 2 trimming selects, found {}", items.len()),
                    ));
                }
                items.iter().collect()
            }
            other => vec![other],
        };
        let mut boundaries = Vec::with_capacity(items.len());
        for item in items {
            boundaries.push(self.parse_trim_select(item, instance, basis, what)?);
        }
        Ok(boundaries)
    }

    fn parse_trim_select(
        &self,
        parameter: &Parameter,
        instance: &Instance,
        basis: &Curve,
        what: &str,
    ) -> Result<TrimBoundary, StepError> {
        match parameter {
            Parameter::Reference(id) => {
                let point = self.decode_point(*id)?;
                Ok(TrimBoundary::Point(point))
            }
            Parameter::Typed { name, parameters } => {
                if name == "PARAMETER_VALUE" && parameters.len() == 1 {
                    let raw = self.number(&parameters[0], instance, what)?;
                    Ok(TrimBoundary::Parameter(self.curve_parameter(basis, raw)))
                } else {
                    let raw = self.number(parameter, instance, what)?;
                    Ok(TrimBoundary::Parameter(self.curve_parameter(basis, raw)))
                }
            }
            Parameter::Number(_) => {
                let raw = self.number(parameter, instance, what)?;
                Ok(TrimBoundary::Parameter(self.curve_parameter(basis, raw)))
            }
            other => Err(self.invalid(
                instance,
                format!("{what}: expected trimming point or parameter, found {other:?}"),
            )),
        }
    }

    fn curve_parameter(&self, basis: &Curve, raw: f64) -> f64 {
        match basis {
            Curve::Circle(_) | Curve::Ellipse(_) => self.angle_to_rad(raw),
            Curve::Line(_) => self.length_to_mm(raw),
            Curve::TrimmedCurve(curve) => self.curve_parameter(&curve.basis, raw),
            Curve::SurfaceCurve(curve) => self.curve_parameter(&curve.curve_3d, raw),
            Curve::SeamCurve(curve) => self.curve_parameter(&curve.curve_3d, raw),
            _ => raw,
        }
    }

    fn resolve_trim_boundary(
        &self,
        basis: &Curve,
        boundaries: &[TrimBoundary],
        master: &TrimmingPreference,
    ) -> Option<f64> {
        let prefer_parameter = matches!(
            master,
            TrimmingPreference::Parameter
                | TrimmingPreference::Unspecified
                | TrimmingPreference::Other(_)
        );
        let prefer_point = matches!(master, TrimmingPreference::Cartesian);
        if prefer_parameter {
            if let Some(value) = boundaries.iter().find_map(|boundary| match boundary {
                TrimBoundary::Parameter(value) => Some(*value),
                TrimBoundary::Point(_) => None,
            }) {
                return Some(value);
            }
        }
        if prefer_parameter || prefer_point {
            for boundary in boundaries {
                if let TrimBoundary::Point(point) = boundary {
                    if let Some(value) = parameter_on_curve(basis, *point) {
                        return Some(value);
                    }
                }
            }
        }
        boundaries.iter().find_map(|boundary| match boundary {
            TrimBoundary::Parameter(value) => Some(*value),
            TrimBoundary::Point(_) => None,
        })
    }

    fn parse_simple_bspline_curve(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 8)?;
        let degree = self.integer(&attrs[0], instance, "degree")?;
        let control_ids = self.reference_list(&attrs[1], instance, "control points")?;
        let mut control_points = Vec::with_capacity(control_ids.len());
        for id in control_ids {
            control_points.push(self.decode_point(id)?);
        }
        let multiplicities =
            self.integer_list(&attrs[5], instance, "knot multiplicities")?;
        let knot_values = self.number_list(&attrs[6], instance, "knots")?;
        let knots = self.expand_knots(instance, &multiplicities, &knot_values)?;
        let curve = BSplineCurve::new(degree, knots, control_points, None).ok_or_else(|| {
            self.invalid(instance, "invalid B-spline curve knot or control point data")
        })?;
        Ok(Curve::BSplineCurve(curve))
    }

    fn parse_complex_bspline_curve(&self, instance: &Instance) -> Result<Curve, StepError> {
        let bspline = self.require_record(instance, "B_SPLINE_CURVE")?;
        let attrs = self.attrs(instance, bspline, 5)?;
        let degree = self.integer(&attrs[0], instance, "degree")?;
        let control_ids = self.reference_list(&attrs[1], instance, "control points")?;
        let mut control_points = Vec::with_capacity(control_ids.len());
        for id in control_ids {
            control_points.push(self.decode_point(id)?);
        }
        let knots_record = self.require_record(instance, "B_SPLINE_CURVE_WITH_KNOTS")?;
        let knots_attrs = self.attrs(instance, knots_record, 3)?;
        let multiplicities =
            self.integer_list(&knots_attrs[0], instance, "knot multiplicities")?;
        let knot_values = self.number_list(&knots_attrs[1], instance, "knots")?;
        let knots = self.expand_knots(instance, &multiplicities, &knot_values)?;
        let weights = if let Some(record) = step_units::find_record(instance, "RATIONAL_B_SPLINE_CURVE") {
            let weight_attrs = self.attrs(instance, record, 1)?;
            Some(self.number_list(&weight_attrs[0], instance, "weights")?)
        } else {
            None
        };
        let curve = BSplineCurve::new(degree, knots, control_points, weights)
            .ok_or_else(|| self.invalid(instance, "invalid rational B-spline curve data"))?;
        Ok(Curve::BSplineCurve(curve))
    }

    fn expand_knots(
        &self,
        instance: &Instance,
        multiplicities: &[usize],
        values: &[f64],
    ) -> Result<Vec<f64>, StepError> {
        if multiplicities.len() != values.len() {
            return Err(self.invalid(
                instance,
                format!(
                    "knot multiplicities ({}) and knots ({}) have different lengths",
                    multiplicities.len(),
                    values.len()
                ),
            ));
        }
        let mut knots = Vec::new();
        for (&multiplicity, &value) in multiplicities.iter().zip(values) {
            if multiplicity == 0 {
                return Err(self.invalid(instance, "knot multiplicity must be positive"));
            }
            for _ in 0..multiplicity {
                knots.push(value);
            }
        }
        Ok(knots)
    }

    fn parse_surface_curve(
        &self,
        instance: &Instance,
        record: &Record,
        seam: bool,
    ) -> Result<Curve, StepError> {
        let attrs = self.attrs(instance, record, 3)?;
        let curve_3d_id = self.reference(&attrs[0], instance, "curve_3d")?;
        let curve_3d = Box::new(self.decode_curve(curve_3d_id)?);
        let associated_ids = self.reference_list(&attrs[1], instance, "associated geometry")?;
        if associated_ids.is_empty() || associated_ids.len() > 2 {
            return Err(self.invalid(
                instance,
                format!(
                    "surface curve expects 1 or 2 associated geometry items, found {}",
                    associated_ids.len()
                ),
            ));
        }
        let mut associated_geometry = Vec::with_capacity(associated_ids.len());
        for id in associated_ids {
            let target = self.lookup(id)?;
            if has_record(target, "PCURVE") {
                associated_geometry.push(AssociatedGeometry::Pcurve(Box::new(
                    self.decode_pcurve_record(target)?,
                )));
            } else {
                associated_geometry.push(AssociatedGeometry::Surface(Box::new(
                    self.decode_surface(id)?,
                )));
            }
        }
        let master_name =
            self.enumeration(&attrs[2], instance, "master representation")?;
        let master_representation = match master_name.as_str() {
            "CURVE_3D" => PreferredRepresentation::Curve3d,
            "PCURVE_S1" => PreferredRepresentation::PcurveS1,
            "PCURVE_S2" => PreferredRepresentation::PcurveS2,
            "UNSPECIFIED" => PreferredRepresentation::Unspecified,
            other => PreferredRepresentation::Other(other.to_string()),
        };
        if seam {
            Ok(Curve::SeamCurve(Box::new(SeamCurve {
                curve_3d,
                associated_geometry,
                master_representation,
            })))
        } else {
            Ok(Curve::SurfaceCurve(Box::new(SurfaceCurve {
                curve_3d,
                associated_geometry,
                master_representation,
            })))
        }
    }

    fn decode_pcurve_record(&self, instance: &Instance) -> Result<Pcurve, StepError> {
        let record = self.require_record(instance, "PCURVE")?;
        let attrs = self.attrs(instance, record, 2)?;
        let basis_surface_id = self.reference(&attrs[0], instance, "basis surface")?;
        let basis_surface = Box::new(self.decode_surface(basis_surface_id)?);
        let reference_id = self.reference(&attrs[1], instance, "reference to curve")?;
        let (curve_id, representation_context) =
            self.resolve_pcurve_curve_reference(reference_id, instance)?;
        let reference_curve = Box::new(self.decode_curve(curve_id)?);
        Ok(Pcurve {
            basis_surface,
            basis_surface_id,
            reference_curve,
            reference_curve_id: curve_id,
            representation_context,
        })
    }

    fn resolve_pcurve_curve_reference(
        &self,
        id: u64,
        instance: &Instance,
    ) -> Result<(u64, Option<u64>), StepError> {
        let target = self.lookup(id)?;
        if has_record(target, "DEFINITIONAL_REPRESENTATION") {
            let record = self.require_record(target, "DEFINITIONAL_REPRESENTATION")?;
            let attrs = self.attrs(target, record, 2)?;
            let items = self.reference_list(&attrs[0], target, "definitional representation items")?;
            if items.len() != 1 {
                return Err(self.invalid(
                    instance,
                    format!(
                        "PCURVE definitional representation must contain one curve, found {}",
                        items.len()
                    ),
                ));
            }
            let context = match &attrs[1] {
                Parameter::Omitted | Parameter::Derived => None,
                other => Some(self.reference(other, target, "representation context")?),
            };
            return Ok((items[0], context));
        }
        if has_record(target, "DEFINED_CURVE") {
            let record = self.require_record(target, "DEFINED_CURVE")?;
            let attrs = self.attrs_range(target, record, 1, 2)?;
            let definition = &attrs[attrs.len() - 1];
            let curve_id = self.reference(definition, target, "defined curve definition")?;
            return Ok((curve_id, None));
        }
        Ok((id, None))
    }

    // -- surfaces -----------------------------------------------------------

    fn parse_simple_surface(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        match record.name.as_str() {
            "PLANE" => self.parse_plane(instance, record),
            "CYLINDRICAL_SURFACE" => self.parse_cylinder(instance, record),
            "CONICAL_SURFACE" => self.parse_cone(instance, record),
            "SPHERICAL_SURFACE" => self.parse_sphere(instance, record),
            "TOROIDAL_SURFACE" => self.parse_torus(instance, record),
            "DEGENERATE_TOROIDAL_SURFACE" => self.parse_degenerate_torus(instance, record),
            "B_SPLINE_SURFACE_WITH_KNOTS" => self.parse_simple_bspline_surface(instance, record),
            "SURFACE_OF_LINEAR_EXTRUSION" => self.parse_linear_extrusion(instance, record),
            "SURFACE_OF_REVOLUTION" => self.parse_revolution(instance, record),
            "OFFSET_SURFACE" => self.parse_offset(instance, record),
            "RECTANGULAR_TRIMMED_SURFACE" => self.parse_rectangular_trimmed(instance, record),
            _ => Err(unsupported(instance, "unsupported surface")),
        }
    }

    fn parse_plane(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 1)?;
        let placement_id = self.reference(&attrs[0], instance, "plane position")?;
        let placement = self.decode_placement(placement_id)?;
        Ok(Surface::Plane(Plane {
            origin: placement.location,
            normal: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
        }))
    }

    fn parse_cylinder(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let placement_id = self.reference(&attrs[0], instance, "cylinder position")?;
        let placement = self.decode_placement(placement_id)?;
        let radius = self.length_to_mm(self.number(&attrs[1], instance, "cylinder radius")?);
        if !(radius.is_finite() && radius > 0.0) {
            return Err(self.invalid(instance, format!("cylinder radius {radius} must be positive")));
        }
        Ok(Surface::Cylinder(Cylinder {
            origin: placement.location,
            axis: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            radius,
        }))
    }

    fn parse_cone(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 3)?;
        let placement_id = self.reference(&attrs[0], instance, "cone position")?;
        let placement = self.decode_placement(placement_id)?;
        let radius = self.length_to_mm(self.number(&attrs[1], instance, "cone radius")?);
        let raw_angle = self.number(&attrs[2], instance, "cone semi-angle")?;
        let semi_angle = self.angle_to_rad(raw_angle);
        if !(radius.is_finite() && radius >= 0.0) {
            return Err(self.invalid(
                instance,
                format!("cone radius {radius} must be non-negative"),
            ));
        }
        if !(semi_angle.is_finite() && semi_angle > 0.0 && semi_angle < FRAC_PI_2) {
            return Err(self.invalid(
                instance,
                format!("cone semi-angle {semi_angle} rad must be in (0, pi/2)"),
            ));
        }
        Ok(Surface::Cone(Cone {
            origin: placement.location,
            axis: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            radius,
            semi_angle,
        }))
    }

    fn parse_sphere(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let placement_id = self.reference(&attrs[0], instance, "sphere position")?;
        let placement = self.decode_placement(placement_id)?;
        let radius = self.length_to_mm(self.number(&attrs[1], instance, "sphere radius")?);
        if !(radius.is_finite() && radius > 0.0) {
            return Err(self.invalid(instance, format!("sphere radius {radius} must be positive")));
        }
        Ok(Surface::Sphere(Sphere {
            center: placement.location,
            axis: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            radius,
        }))
    }

    fn parse_torus(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 3)?;
        let placement_id = self.reference(&attrs[0], instance, "torus position")?;
        let placement = self.decode_placement(placement_id)?;
        let major_radius =
            self.length_to_mm(self.number(&attrs[1], instance, "major radius")?);
        let minor_radius =
            self.length_to_mm(self.number(&attrs[2], instance, "minor radius")?);
        if !(major_radius.is_finite() && major_radius > 0.0)
            || !(minor_radius.is_finite() && minor_radius > 0.0)
        {
            return Err(self.invalid(instance, "torus radii must be positive"));
        }
        Ok(Surface::Torus(Torus {
            center: placement.location,
            axis: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            major_radius,
            minor_radius,
        }))
    }

    fn parse_degenerate_torus(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        let attrs = self.attrs_range(instance, record, 3, 4)?;
        let placement_id = self.reference(&attrs[0], instance, "torus position")?;
        let placement = self.decode_placement(placement_id)?;
        let major_radius =
            self.length_to_mm(self.number(&attrs[1], instance, "major radius")?);
        let minor_radius =
            self.length_to_mm(self.number(&attrs[2], instance, "minor radius")?);
        let select_outer = if attrs.len() == 4 {
            self.boolean(&attrs[3], instance, "select_outer")?
        } else {
            false
        };
        if !(major_radius.is_finite() && major_radius > 0.0)
            || !(minor_radius.is_finite() && minor_radius > 0.0)
        {
            return Err(self.invalid(instance, "degenerate torus radii must be positive"));
        }
        Ok(Surface::DegenerateTorus(DegenerateTorus {
            center: placement.location,
            axis: placement.z_axis,
            x_axis: placement.x_axis,
            y_axis: placement.y_axis,
            major_radius,
            minor_radius,
            select_outer,
        }))
    }

    fn parse_simple_bspline_surface(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 12)?;
        let degree_u = self.integer(&attrs[0], instance, "u degree")?;
        let degree_v = self.integer(&attrs[1], instance, "v degree")?;
        let control_points = self.parse_control_net(&attrs[2], instance)?;
        let u_mult = self.integer_list(&attrs[7], instance, "u multiplicities")?;
        let v_mult = self.integer_list(&attrs[8], instance, "v multiplicities")?;
        let u_values = self.number_list(&attrs[9], instance, "u knots")?;
        let v_values = self.number_list(&attrs[10], instance, "v knots")?;
        let knots_u = self.expand_knots(instance, &u_mult, &u_values)?;
        let knots_v = self.expand_knots(instance, &v_mult, &v_values)?;
        let surface =
            BSplineSurface::new(degree_u, degree_v, knots_u, knots_v, control_points, None)
                .ok_or_else(|| {
                    self.invalid(instance, "invalid B-spline surface knot or control net data")
                })?;
        Ok(Surface::BSplineSurface(surface))
    }

    fn parse_complex_bspline_surface(&self, instance: &Instance) -> Result<Surface, StepError> {
        let surface_record = self.require_record(instance, "B_SPLINE_SURFACE")?;
        let attrs = self.attrs(instance, surface_record, 7)?;
        let degree_u = self.integer(&attrs[0], instance, "u degree")?;
        let degree_v = self.integer(&attrs[1], instance, "v degree")?;
        let control_points = self.parse_control_net(&attrs[2], instance)?;
        let knots_record = self.require_record(instance, "B_SPLINE_SURFACE_WITH_KNOTS")?;
        let knot_attrs = self.attrs(instance, knots_record, 5)?;
        let u_mult = self.integer_list(&knot_attrs[0], instance, "u multiplicities")?;
        let v_mult = self.integer_list(&knot_attrs[1], instance, "v multiplicities")?;
        let u_values = self.number_list(&knot_attrs[2], instance, "u knots")?;
        let v_values = self.number_list(&knot_attrs[3], instance, "v knots")?;
        let knots_u = self.expand_knots(instance, &u_mult, &u_values)?;
        let knots_v = self.expand_knots(instance, &v_mult, &v_values)?;
        let weights = if let Some(record) =
            step_units::find_record(instance, "RATIONAL_B_SPLINE_SURFACE")
        {
            let weight_attrs = self.attrs(instance, record, 1)?;
            Some(self.parse_weight_net(&weight_attrs[0], instance)?)
        } else {
            None
        };
        let surface = BSplineSurface::new(
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            control_points,
            weights,
        )
        .ok_or_else(|| {
            self.invalid(instance, "invalid rational B-spline surface data")
        })?;
        Ok(Surface::BSplineSurface(surface))
    }

    fn parse_control_net(
        &self,
        parameter: &Parameter,
        instance: &Instance,
    ) -> Result<Vec<Vec<Point3>>, StepError> {
        let rows = self.list(parameter, instance, "control points")?;
        let mut net = Vec::with_capacity(rows.len());
        for row in rows {
            let ids = self.reference_list(row, instance, "control points row")?;
            let mut points = Vec::with_capacity(ids.len());
            for id in ids {
                points.push(self.decode_point(id)?);
            }
            net.push(points);
        }
        Ok(net)
    }

    fn parse_weight_net(
        &self,
        parameter: &Parameter,
        instance: &Instance,
    ) -> Result<Vec<Vec<f64>>, StepError> {
        let rows = self.list(parameter, instance, "weights")?;
        let mut net = Vec::with_capacity(rows.len());
        for row in rows {
            net.push(self.number_list(row, instance, "weights row")?);
        }
        Ok(net)
    }

    fn parse_linear_extrusion(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let curve_id = self.reference(&attrs[0], instance, "swept curve")?;
        let profile = Box::new(self.decode_curve(curve_id)?);
        let vector_id = self.reference(&attrs[1], instance, "extrusion axis")?;
        let extrusion = self.decode_vector(vector_id)?;
        Ok(Surface::LinearExtrusion(LinearExtrusionSurface {
            profile,
            direction: extrusion.vector(),
        }))
    }

    fn parse_revolution(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 2)?;
        let curve_id = self.reference(&attrs[0], instance, "swept curve")?;
        let profile = Box::new(self.decode_curve(curve_id)?);
        let axis_id = self.reference(&attrs[1], instance, "axis position")?;
        let placement = self.decode_placement(axis_id)?;
        Ok(Surface::Revolution(RevolutionSurface {
            profile,
            origin: placement.location,
            axis: placement.z_axis,
        }))
    }

    fn parse_offset(&self, instance: &Instance, record: &Record) -> Result<Surface, StepError> {
        let attrs = self.attrs_range(instance, record, 2, 3)?;
        let basis_id = self.reference(&attrs[0], instance, "basis surface")?;
        let basis = Box::new(self.decode_surface(basis_id)?);
        let distance = self.length_to_mm(self.number(&attrs[1], instance, "offset distance")?);
        let self_intersect = if attrs.len() == 3 {
            self.boolean(&attrs[2], instance, "self_intersect")?
        } else {
            false
        };
        Ok(Surface::Offset(Box::new(OffsetSurface {
            basis,
            distance,
            self_intersect,
        })))
    }

    fn parse_rectangular_trimmed(
        &self,
        instance: &Instance,
        record: &Record,
    ) -> Result<Surface, StepError> {
        let attrs = self.attrs(instance, record, 7)?;
        let basis_id = self.reference(&attrs[0], instance, "basis surface")?;
        let basis = Box::new(self.decode_surface(basis_id)?);
        let u_kind = surface_u_param_kind(&basis);
        let v_kind = surface_v_param_kind(&basis);
        let convert = |value: f64, kind: ParamKind| match kind {
            ParamKind::Length => self.length_to_mm(value),
            ParamKind::Angle => self.angle_to_rad(value),
            ParamKind::Raw => value,
        };
        let u1 = convert(self.number(&attrs[1], instance, "u1")?, u_kind);
        let u2 = convert(self.number(&attrs[2], instance, "u2")?, u_kind);
        let v1 = convert(self.number(&attrs[3], instance, "v1")?, v_kind);
        let v2 = convert(self.number(&attrs[4], instance, "v2")?, v_kind);
        let u_sense = self.boolean(&attrs[5], instance, "usense")?;
        let v_sense = self.boolean(&attrs[6], instance, "vsense")?;
        if u1 == u2 || v1 == v2 {
            return Err(self.invalid(
                instance,
                "rectangular trimmed surface has an empty parameter range",
            ));
        }
        Ok(Surface::RectangularTrimmed(Box::new(
            RectangularTrimmedSurface {
                basis,
                u1,
                u2,
                v1,
                v2,
                u_sense,
                v_sense,
            },
        )))
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParamKind {
    Length,
    Angle,
    Raw,
}

fn curve_param_kind(curve: &Curve) -> ParamKind {
    match curve {
        Curve::Line(_) => ParamKind::Length,
        Curve::Circle(_) | Curve::Ellipse(_) => ParamKind::Angle,
        Curve::TrimmedCurve(curve) => curve_param_kind(&curve.basis),
        Curve::SurfaceCurve(curve) => curve_param_kind(&curve.curve_3d),
        Curve::SeamCurve(curve) => curve_param_kind(&curve.curve_3d),
        _ => ParamKind::Raw,
    }
}

fn surface_u_param_kind(surface: &Surface) -> ParamKind {
    match surface {
        Surface::Plane(_) => ParamKind::Length,
        Surface::Cylinder(_) | Surface::Cone(_) => ParamKind::Angle,
        Surface::Sphere(_) | Surface::Torus(_) | Surface::DegenerateTorus(_) => {
            ParamKind::Angle
        }
        Surface::LinearExtrusion(surface) => curve_param_kind(&surface.profile),
        Surface::Revolution(surface) => curve_param_kind(&surface.profile),
        Surface::Offset(surface) => surface_u_param_kind(&surface.basis),
        Surface::RectangularTrimmed(surface) => surface_u_param_kind(&surface.basis),
        Surface::BSplineSurface(_) => ParamKind::Raw,
    }
}

fn surface_v_param_kind(surface: &Surface) -> ParamKind {
    match surface {
        Surface::Plane(_) | Surface::Cylinder(_) | Surface::Cone(_) => {
            ParamKind::Length
        }
        Surface::Sphere(_) | Surface::Torus(_) | Surface::DegenerateTorus(_) => {
            ParamKind::Angle
        }
        Surface::Revolution(_) => ParamKind::Angle,
        Surface::Offset(surface) => surface_v_param_kind(&surface.basis),
        Surface::RectangularTrimmed(surface) => surface_v_param_kind(&surface.basis),
        Surface::LinearExtrusion(_) | Surface::BSplineSurface(_) => ParamKind::Raw,
    }
}

fn parameter_on_curve(curve: &Curve, point: Point3) -> Option<f64> {
    match curve {
        Curve::Line(line) => Some(dot(sub(point, line.origin), line.direction)),
        Curve::Circle(circle) => {
            let delta = sub(point, circle.center);
            let mut angle = dot(delta, circle.y_axis).atan2(dot(delta, circle.x_axis));
            if angle < 0.0 {
                angle += TAU;
            }
            Some(angle)
        }
        Curve::Ellipse(ellipse) => {
            let delta = sub(point, ellipse.center);
            let x = dot(delta, ellipse.x_axis) / ellipse.semi_axis_1;
            let y = dot(delta, ellipse.y_axis) / ellipse.semi_axis_2;
            let mut angle = y.atan2(x);
            if angle < 0.0 {
                angle += TAU;
            }
            Some(angle)
        }
        Curve::TrimmedCurve(trimmed) => parameter_on_curve(&trimmed.basis, point),
        Curve::SurfaceCurve(surface_curve) => {
            parameter_on_curve(&surface_curve.curve_3d, point)
        }
        Curve::SeamCurve(seam_curve) => {
            parameter_on_curve(&seam_curve.curve_3d, point)
        }
        _ => None,
    }
}

fn entity_label(instance: &Instance) -> String {
    let records = step_units::instance_records(instance);
    if records.len() == 1 {
        records[0].name.clone()
    } else {
        records
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>()
            .join("+")
    }
}

fn unsupported(instance: &Instance, detail: &str) -> StepError {
    let label = entity_label(instance);
    StepError::new(
        STEP_UNSUPPORTED_ENTITY,
        format!("unsupported geometry entity {label} #{}: {detail}", instance.id),
    )
    .with_entity(instance.id)
}

fn invalid_geometry(instance: &Instance, detail: impl Into<String>) -> StepError {
    let label = entity_label(instance);
    StepError::new(
        STEP_INVALID_GEOMETRY,
        format!("invalid geometry entity {label} #{}: {}", instance.id, detail.into()),
    )
    .with_entity(instance.id)
}

fn has_record(instance: &Instance, name: &str) -> bool {
    step_units::find_record(instance, name).is_some()
}

fn strip_optional_name(parameters: &[Parameter]) -> &[Parameter] {
    match parameters.first() {
        Some(Parameter::String(_)) | Some(Parameter::Omitted) | Some(Parameter::Derived) => {
            &parameters[1..]
        }
        _ => parameters,
    }
}

// ---------------------------------------------------------------------------
// Convenience entry points (global units)
// ---------------------------------------------------------------------------

pub fn decode_point(file: &StepFile, metadata: &StepMetadata, id: u64) -> Result<Point3, StepError> {
    GeometryDecoder::new(file, metadata).decode_point(id)
}

pub fn decode_direction(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Direction, StepError> {
    GeometryDecoder::new(file, metadata).decode_direction(id)
}

pub fn decode_vector(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Vector, StepError> {
    GeometryDecoder::new(file, metadata).decode_vector(id)
}

pub fn decode_placement(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Placement, StepError> {
    GeometryDecoder::new(file, metadata).decode_placement(id)
}

pub fn decode_curve(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Curve, StepError> {
    GeometryDecoder::new(file, metadata).decode_curve(id)
}

pub fn decode_surface(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Surface, StepError> {
    GeometryDecoder::new(file, metadata).decode_surface(id)
}

pub fn decode_pcurve(
    file: &StepFile,
    metadata: &StepMetadata,
    id: u64,
) -> Result<Pcurve, StepError> {
    GeometryDecoder::new(file, metadata).decode_pcurve(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::step;

    use std::f64::consts::PI;

    const MM_UNITS: &str = "\
#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );
#4 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-07),#1,'distance_accuracy_value','confusion accuracy');
#5 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#4)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('Context #1','3D') );
#6 = SHAPE_REPRESENTATION('plate',(),#5);
";

    const METRE_UNITS: &str = "\
#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.) );
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );
#4 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-10),#1,'distance_accuracy_value','confusion accuracy');
#5 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#4)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );
#6 = SHAPE_REPRESENTATION('plate',(),#5);
";

    const INCH_UNITS: &str = "\
#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );
#2 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#1);
#3 = ( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#2) );
#4 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );
#5 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );
#6 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06),#3,'distance_accuracy_value','confusion accuracy');
#7 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#6)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#3,#4,#5)) REPRESENTATION_CONTEXT('','') );
#8 = SHAPE_REPRESENTATION('plate',(),#7);
";

    const DEGREE_UNITS: &str = "\
#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );
#3 = PLANE_ANGLE_MEASURE_WITH_UNIT(PLANE_ANGLE_MEASURE(0.017453292519943295),#2);
#4 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() CONVERSION_BASED_UNIT('DEGREE',#3) );
#5 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );
#6 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-07),#1,'distance_accuracy_value','confusion accuracy');
#7 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#6)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#4,#5)) REPRESENTATION_CONTEXT('','') );
#8 = SHAPE_REPRESENTATION('disk',(),#7);
";

    struct Fixture {
        file: StepFile,
        metadata: StepMetadata,
    }

    impl Fixture {
        fn decoder(&self) -> GeometryDecoder<'_> {
            GeometryDecoder::new(&self.file, &self.metadata)
        }

        fn decoder_for(&self, representation: u64) -> GeometryDecoder<'_> {
            GeometryDecoder::for_representation(&self.file, &self.metadata, representation)
        }
    }

    fn fixture_with_units(units: &str, entities: &str) -> Fixture {
        let text = format!(
            "ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('X1.3 geometry'),'2;1');\n\
FILE_NAME('geometry.step','2026-01-01T00:00:00',(''),(''),'Cadpad','Cadpad','');\n\
FILE_SCHEMA(('AUTOMOTIVE_DESIGN {{ 1 0 10303 214 1 1 1 1 }}'));\n\
ENDSEC;\n\
DATA;\n\
{units}\n\
{entities}\n\
ENDSEC;\n\
END-ISO-10303-21;\n"
        );
        let file = step::parse(text.as_bytes()).expect("valid STEP fixture");
        let metadata =
            StepMetadata::from_step_file(&file).expect("valid STEP metadata");
        Fixture { file, metadata }
    }

    fn fixture(entities: &str) -> Fixture {
        fixture_with_units(MM_UNITS, entities)
    }

    fn assert_close(actual: f64, expected: f64, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "{what}: {actual} != {expected}"
        );
    }

    fn assert_point(actual: Point3, expected: Point3, what: &str) {
        for axis in 0..3 {
            assert_close(actual[axis], expected[axis], &format!("{what}[{axis}]"));
        }
    }

    #[test]
    fn decodes_points_directions_vectors_and_placements() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(1.,2.,3.));
#101 = DIRECTION('',(0.,3.,4.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = VECTOR('',#102,2.5);
#104 = CARTESIAN_POINT('',(1.,2.,3.));
#105 = DIRECTION('',(0.,0.,1.));
#106 = AXIS1_PLACEMENT_3D('',#104,#105);
#107 = DIRECTION('',(0.,1.,0.));
#108 = AXIS2_PLACEMENT_3D('',#104,#105,#107);
#109 = CARTESIAN_POINT('',(4.,5.));
#110 = DIRECTION('',(0.,1.));
#111 = AXIS2_PLACEMENT_2D('',#109,#110);
#112 = AXIS2_PLACEMENT_2D('',#109,$);
#113 = CIRCLE('',#111,2.);
",
        );
        let decoder = fixture.decoder();
        assert_point(decoder.decode_point(100).unwrap(), [1.0, 2.0, 3.0], "point");
        let direction = decoder.decode_direction(101).unwrap();
        assert_point(direction.vector(), [0.0, 0.6, 0.8], "direction");
        let vector = decoder.decode_vector(103).unwrap();
        assert_close(vector.magnitude, 2.5, "vector magnitude");
        assert_point(vector.vector(), [2.5, 0.0, 0.0], "vector");
        assert_point(
            vector.point_at([1.0, 2.0, 3.0], 2.0),
            [6.0, 2.0, 3.0],
            "vector point",
        );

        let axis1 = decoder.decode_placement(106).unwrap();
        assert_point(axis1.location, [1.0, 2.0, 3.0], "axis1 location");
        assert_point(axis1.x_axis, [1.0, 0.0, 0.0], "axis1 x");
        assert_point(axis1.y_axis, [0.0, 1.0, 0.0], "axis1 y");
        assert_point(axis1.z_axis, [0.0, 0.0, 1.0], "axis1 z");

        let axis2 = decoder.decode_placement(108).unwrap();
        assert_point(axis2.x_axis, [0.0, 1.0, 0.0], "axis2 x");
        assert_point(axis2.y_axis, [-1.0, 0.0, 0.0], "axis2 y");
        assert_point(axis2.z_axis, [0.0, 0.0, 1.0], "axis2 z");
        assert_point(
            axis2.local_point([1.0, 2.0, 3.0]),
            [-1.0, 3.0, 6.0],
            "axis2 local point",
        );

        let placement_2d = decoder.decode_placement(111).unwrap();
        assert_point(placement_2d.location, [4.0, 5.0, 0.0], "2d location");
        assert_point(placement_2d.x_axis, [0.0, 1.0, 0.0], "2d x");
        assert_point(placement_2d.y_axis, [-1.0, 0.0, 0.0], "2d y");
        assert_point(placement_2d.z_axis, [0.0, 0.0, 1.0], "2d z");
        let default_2d = decoder.decode_placement(112).unwrap();
        assert_point(default_2d.x_axis, [1.0, 0.0, 0.0], "2d default x");
        assert_point(default_2d.y_axis, [0.0, 1.0, 0.0], "2d default y");
        let Curve::Circle(circle) = decoder.decode_curve(113).unwrap() else {
            panic!("expected circle");
        };
        assert_point(circle.center, [4.0, 5.0, 0.0], "2d circle center");
        assert_point(circle.point_at(0.0), [4.0, 7.0, 0.0], "2d circle point");
    }

    #[test]
    fn evaluates_line_circle_ellipse_and_polyline() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(1.,2.,3.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = VECTOR('',#101,1.);
#103 = LINE('',#100,#102);
#104 = CARTESIAN_POINT('',(1.,2.,0.));
#105 = DIRECTION('',(0.,0.,1.));
#106 = DIRECTION('',(1.,0.,0.));
#107 = AXIS2_PLACEMENT_3D('',#104,#105,#106);
#108 = CIRCLE('',#107,3.);
#109 = CARTESIAN_POINT('',(0.,0.,0.));
#110 = DIRECTION('',(0.,0.,1.));
#111 = DIRECTION('',(1.,0.,0.));
#112 = AXIS2_PLACEMENT_3D('',#109,#110,#111);
#113 = ELLIPSE('',#112,4.,2.);
#114 = CARTESIAN_POINT('',(0.,0.,0.));
#115 = CARTESIAN_POINT('',(1.,0.,0.));
#116 = CARTESIAN_POINT('',(1.,2.,0.));
#117 = POLYLINE('',(#114,#115,#116));
",
        );
        let decoder = fixture.decoder();

        let line = decoder.decode_curve(103).unwrap();
        assert_point(line.point_at(5.0), [1.0, 2.0, 8.0], "line point");
        assert_point(line.first_derivative(5.0), [0.0, 0.0, 1.0], "line derivative");

        let circle = decoder.decode_curve(108).unwrap();
        assert_point(circle.point_at(PI / 2.0), [1.0, 5.0, 0.0], "circle point");
        assert_point(circle.first_derivative(0.0), [0.0, 3.0, 0.0], "circle derivative");
        assert_point(
            circle.second_derivative(0.0),
            [-3.0, 0.0, 0.0],
            "circle second derivative",
        );

        let ellipse = decoder.decode_curve(113).unwrap();
        assert_point(ellipse.point_at(PI / 2.0), [0.0, 2.0, 0.0], "ellipse point");
        assert_point(ellipse.first_derivative(0.0), [0.0, 2.0, 0.0], "ellipse derivative");
        assert_point(
            ellipse.second_derivative(0.0),
            [-4.0, 0.0, 0.0],
            "ellipse second derivative",
        );

        let polyline = decoder.decode_curve(117).unwrap();
        assert_point(polyline.point_at(1.5), [1.0, 1.0, 0.0], "polyline midpoint");
        assert_point(polyline.point_at(2.0), [1.0, 2.0, 0.0], "polyline end");
        assert_point(polyline.first_derivative(0.5), [1.0, 0.0, 0.0], "polyline tangent");
    }

    #[test]
    fn evaluates_trimmed_curve_against_circle_closed_form() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = CIRCLE('',#103,2.);
#105 = TRIMMED_CURVE('',#104,(PARAMETER_VALUE(0.)),(PARAMETER_VALUE(1.5707963267948966)),.T.,.PARAMETER.);
",
        );
        let decoder = fixture.decoder();
        let curve = decoder.decode_curve(105).unwrap();
        let Curve::TrimmedCurve(trimmed) = curve else {
            panic!("expected trimmed curve");
        };
        assert_eq!(trimmed.trim_1, vec![TrimBoundary::Parameter(0.0)]);
        assert_eq!(trimmed.trim_2, vec![TrimBoundary::Parameter(PI / 2.0)]);
        assert!(trimmed.sense_agreement);
        assert_eq!(trimmed.master_representation, TrimmingPreference::Parameter);
        assert_eq!(trimmed.start, Some(0.0));
        assert_eq!(trimmed.end, Some(PI / 2.0));
        let root = 2.0_f64.sqrt();
        assert_point(trimmed.point_at(PI / 4.0), [root, root, 0.0], "trimmed point");
    }

    #[test]
    fn evaluates_simple_and_rational_complex_b_spline_curves() {
        let simple = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = CARTESIAN_POINT('',(1.,1.,0.));
#102 = CARTESIAN_POINT('',(2.,0.,0.));
#103 = B_SPLINE_CURVE_WITH_KNOTS('',2,(#100,#101,#102),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);
",
        );
        let curve = simple.decoder().decode_curve(103).unwrap();
        assert_point(curve.point_at(0.5), [1.0, 0.5, 0.0], "simple bspline");
        assert_point(
            curve.first_derivative(0.5),
            [2.0, 0.0, 0.0],
            "simple bspline derivative",
        );
        assert_point(curve.point_at(0.0), [0.0, 0.0, 0.0], "simple bspline start");
        assert_point(curve.point_at(1.0), [2.0, 0.0, 0.0], "simple bspline end");

        let rational = fixture(
            "\
#100 = CARTESIAN_POINT('',(1.,0.,0.));
#101 = CARTESIAN_POINT('',(1.,1.,0.));
#102 = CARTESIAN_POINT('',(0.,1.,0.));
#110 = (
  BOUNDED_CURVE()
  B_SPLINE_CURVE(2,(#100,#101,#102),.UNSPECIFIED.,.F.,.F.)
  B_SPLINE_CURVE_WITH_KNOTS((3,3),(0.,1.),.UNSPECIFIED.)
  CURVE()
  GEOMETRIC_REPRESENTATION_ITEM()
  RATIONAL_B_SPLINE_CURVE((1.,0.7071067811865476,1.))
  REPRESENTATION_ITEM('')
);
",
        );
        let curve = rational.decoder().decode_curve(110).unwrap();
        let Curve::BSplineCurve(bspline) = &curve else {
            panic!("expected B-spline curve");
        };
        assert!(bspline.is_rational());
        assert_eq!(bspline.weights().unwrap().len(), 3);
        let half = 2.0_f64.sqrt() / 2.0;
        assert_point(curve.point_at(0.5), [half, half, 0.0], "rational midpoint");
        assert_point(curve.point_at(0.0), [1.0, 0.0, 0.0], "rational start");
        assert_point(curve.point_at(1.0), [0.0, 1.0, 0.0], "rational end");
        let point = curve.point_at(0.5);
        let derivative = curve.first_derivative(0.5);
        assert_close(dot(point, derivative), 0.0, "rational tangent");
        assert!(norm(derivative) > 0.0);
    }

    #[test]
    fn decodes_surface_curve_seam_curve_and_pcurve() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PLANE('',#103);
#105 = CARTESIAN_POINT('',(0.,0.,0.));
#106 = DIRECTION('',(1.,0.,0.));
#107 = VECTOR('',#106,1.);
#108 = LINE('',#105,#107);
#120 = CARTESIAN_POINT('',(0.,0.));
#121 = DIRECTION('',(1.,0.));
#122 = VECTOR('',#121,1.);
#123 = LINE('',#120,#122);
#124 = DEFINITIONAL_REPRESENTATION('',(#123),#5);
#125 = PCURVE('',#104,#124);
#126 = PCURVE('',#104,#124);
#111 = SURFACE_CURVE('',#108,(#125,#104),.PCURVE_S1.);
#112 = SEAM_CURVE('',#108,(#125,#126),.PCURVE_S1.);
",
        );
        let decoder = fixture.decoder();
        let pcurve = decoder.decode_pcurve(125).unwrap();
        assert_eq!(pcurve.basis_surface_id, 104);
        assert_eq!(pcurve.parameter_at(2.0), [2.0, 0.0]);
        assert_eq!(pcurve.parameter_derivative(2.0), [1.0, 0.0]);
        assert_eq!(pcurve.representation_context, Some(5));

        let surface_curve = decoder.decode_curve(111).unwrap();
        let Curve::SurfaceCurve(surface_curve) = &surface_curve else {
            panic!("expected surface curve");
        };
        assert_eq!(surface_curve.master_representation, PreferredRepresentation::PcurveS1);
        assert_eq!(surface_curve.associated_geometry.len(), 2);
        assert!(matches!(
            surface_curve.associated_geometry[0],
            AssociatedGeometry::Pcurve(_)
        ));
        assert!(matches!(
            surface_curve.associated_geometry[1],
            AssociatedGeometry::Surface(_)
        ));
        assert_point(surface_curve.point_at(2.0), [2.0, 0.0, 0.0], "surface curve");

        let seam = decoder.decode_curve(112).unwrap();
        let Curve::SeamCurve(seam) = &seam else {
            panic!("expected seam curve");
        };
        assert_eq!(seam.associated_geometry.len(), 2);
        assert_point(seam.point_at(1.0), [1.0, 0.0, 0.0], "seam curve");

        let as_pcurve = decoder.decode_curve(125).unwrap();
        assert_point(as_pcurve.point_at(1.0), [1.0, 0.0, 0.0], "pcurve via curve");
    }

    #[test]
    fn evaluates_plane_cylinder_cone_sphere_torus_and_degenerate_torus() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PLANE('',#103);
#105 = CYLINDRICAL_SURFACE('',#103,2.);
#106 = CONICAL_SURFACE('',#103,2.,0.5235987755982988);
#107 = SPHERICAL_SURFACE('',#103,5.);
#108 = TOROIDAL_SURFACE('',#103,5.,2.);
#109 = DEGENERATE_TOROIDAL_SURFACE('',#103,2.,3.,.T.);
",
        );
        let decoder = fixture.decoder();

        let plane = decoder.decode_surface(104).unwrap();
        assert_point(plane.point_at(2.0, 4.0), [2.0, 4.0, 0.0], "plane");
        assert_point(plane.normal(0.0, 0.0), [0.0, 0.0, 1.0], "plane normal");

        let cylinder = decoder.decode_surface(105).unwrap();
        assert_point(cylinder.point_at(PI / 2.0, 3.0), [0.0, 2.0, 3.0], "cylinder");
        assert_point(cylinder.normal(PI / 2.0, 3.0), [0.0, 1.0, 0.0], "cylinder normal");
        let (du, dv) = cylinder.first_derivatives(0.0, 0.0);
        assert_point(du, [0.0, 2.0, 0.0], "cylinder du");
        assert_point(dv, [0.0, 0.0, 1.0], "cylinder dv");

        let cone = decoder.decode_surface(106).unwrap();
        let radius_at_3 = 2.0 + 3.0 * (PI / 6.0).tan();
        assert_point(cone.point_at(0.0, 3.0), [radius_at_3, 0.0, 3.0], "cone");
        assert_point(
            cone.normal(0.0, 3.0),
            [(PI / 6.0).cos(), 0.0, -(PI / 6.0).sin()],
            "cone normal",
        );

        let sphere = decoder.decode_surface(107).unwrap();
        assert_point(sphere.point_at(PI / 2.0, 0.0), [0.0, 5.0, 0.0], "sphere equator");
        assert_point(sphere.point_at(0.0, PI / 2.0), [0.0, 0.0, 5.0], "sphere pole");
        assert_point(sphere.normal(PI / 2.0, 0.0), [0.0, 1.0, 0.0], "sphere normal");

        let torus = decoder.decode_surface(108).unwrap();
        assert_point(torus.point_at(0.0, 0.0), [7.0, 0.0, 0.0], "torus outer");
        assert_point(torus.point_at(PI / 2.0, PI / 2.0), [0.0, 5.0, 2.0], "torus top");
        assert_point(torus.normal(0.0, 0.0), [1.0, 0.0, 0.0], "torus normal");

        let degenerate = decoder.decode_surface(109).unwrap();
        let Surface::DegenerateTorus(degenerate) = &degenerate else {
            panic!("expected degenerate torus");
        };
        assert!(degenerate.select_outer);
        assert_point(degenerate.point_at(0.0, 0.0), [5.0, 0.0, 0.0], "degenerate torus");
        assert_point(
            degenerate.point_at(PI / 2.0, PI / 2.0),
            [0.0, 2.0, 3.0],
            "degenerate torus top",
        );
    }

    #[test]
    fn evaluates_simple_and_rational_complex_b_spline_surfaces() {
        let simple = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = CARTESIAN_POINT('',(0.,1.,0.));
#102 = CARTESIAN_POINT('',(1.,0.,0.));
#103 = CARTESIAN_POINT('',(1.,1.,0.));
#104 = B_SPLINE_SURFACE_WITH_KNOTS('',1,1,((#100,#101),(#102,#103)),.UNSPECIFIED.,.F.,.F.,.F.,(2,2),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.);
",
        );
        let surface = simple.decoder().decode_surface(104).unwrap();
        assert_point(surface.point_at(0.25, 0.75), [0.25, 0.75, 0.0], "simple surface");
        let (du, dv) = surface.first_derivatives(0.25, 0.75);
        assert_point(du, [1.0, 0.0, 0.0], "simple surface du");
        assert_point(dv, [0.0, 1.0, 0.0], "simple surface dv");
        assert_point(surface.normal(0.25, 0.75), [0.0, 0.0, 1.0], "simple surface normal");

        let rational = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = CARTESIAN_POINT('',(0.,1.,0.));
#102 = CARTESIAN_POINT('',(1.,0.,0.));
#103 = CARTESIAN_POINT('',(1.,1.,0.));
#110 = (
  BOUNDED_SURFACE()
  B_SPLINE_SURFACE(1,1,((#100,#101),(#102,#103)),.UNSPECIFIED.,.F.,.F.,.F.)
  B_SPLINE_SURFACE_WITH_KNOTS((2,2),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.)
  GEOMETRIC_REPRESENTATION_ITEM()
  RATIONAL_B_SPLINE_SURFACE(((1.,2.),(4.,1.)))
  SURFACE()
  REPRESENTATION_ITEM('')
);
",
        );
        let surface = rational.decoder().decode_surface(110).unwrap();
        let Surface::BSplineSurface(surface) = &surface else {
            panic!("expected B-spline surface");
        };
        assert!(surface.is_rational());
        assert_point(surface.point_at(0.5, 0.5), [0.625, 0.375, 0.0], "rational surface");
        assert_point(surface.normal(0.5, 0.5), [0.0, 0.0, 1.0], "rational surface normal");
    }

    #[test]
    fn evaluates_extrusion_revolution_offset_and_rectangular_trimmed_surfaces() {
        let extrusion = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = CIRCLE('',#103,1.);
#105 = DIRECTION('',(0.,0.,1.));
#106 = VECTOR('',#105,4.);
#107 = SURFACE_OF_LINEAR_EXTRUSION('',#104,#106);
",
        );
        let surface = extrusion.decoder().decode_surface(107).unwrap();
        assert_point(surface.point_at(0.0, 0.5), [1.0, 0.0, 2.0], "extrusion");
        assert_point(surface.normal(0.0, 0.0), [1.0, 0.0, 0.0], "extrusion normal");

        let revolution = fixture(
            "\
#100 = CARTESIAN_POINT('',(2.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = VECTOR('',#101,1.);
#103 = LINE('',#100,#102);
#104 = CARTESIAN_POINT('',(0.,0.,0.));
#105 = AXIS1_PLACEMENT_3D('',#104,#101);
#106 = SURFACE_OF_REVOLUTION('',#103,#105);
",
        );
        let surface = revolution.decoder().decode_surface(106).unwrap();
        assert_point(surface.point_at(3.0, PI / 2.0), [0.0, 2.0, 3.0], "revolution");
        let (du, dv) = surface.first_derivatives(3.0, PI / 2.0);
        assert_point(du, [0.0, 0.0, 1.0], "revolution du");
        assert_point(dv, [-2.0, 0.0, 0.0], "revolution dv");

        let offset = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PLANE('',#103);
#105 = OFFSET_SURFACE('',#104,2.5,.F.);
",
        );
        let surface = offset.decoder().decode_surface(105).unwrap();
        let Surface::Offset(offset) = &surface else {
            panic!("expected offset surface");
        };
        assert!(!offset.self_intersect);
        assert_point(surface.point_at(1.0, 2.0), [1.0, 2.0, 2.5], "offset");
        assert_point(surface.normal(1.0, 2.0), [0.0, 0.0, 1.0], "offset normal");
        let (du, dv) = surface.first_derivatives(1.0, 2.0);
        assert_point(du, [1.0, 0.0, 0.0], "offset du");
        assert_point(dv, [0.0, 1.0, 0.0], "offset dv");

        let trimmed = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PLANE('',#103);
#105 = RECTANGULAR_TRIMMED_SURFACE('',#104,0.,10.,0.,5.,.T.,.T.);
",
        );
        let surface = trimmed.decoder().decode_surface(105).unwrap();
        let Surface::RectangularTrimmed(trimmed) = &surface else {
            panic!("expected rectangular trimmed surface");
        };
        assert_eq!(trimmed.domain(), ((0.0, 10.0), (0.0, 5.0)));
        assert_point(surface.point_at(3.0, 4.0), [3.0, 4.0, 0.0], "trimmed surface");
        assert_point(surface.normal(3.0, 4.0), [0.0, 0.0, 1.0], "trimmed normal");
    }

    #[test]
    fn plate_geometry_agrees_in_mm_metre_and_inch_contexts() {
        let cases = [
            (
                MM_UNITS,
                6,
                "200.",
                "150.",
                "100.",
                "75.",
                "5.",
            ),
            (
                METRE_UNITS,
                6,
                "0.2",
                "0.15",
                "0.1",
                "0.075",
                "0.005",
            ),
            (
                INCH_UNITS,
                8,
                "7.874015748031496",
                "5.905511811023622",
                "3.937007874015748",
                "2.952755905511811",
                "0.1968503937007874",
            ),
        ];
        for (units, representation, width, height, cx, cy, radius) in cases {
            let entities = format!(
                "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PLANE('',#103);
#105 = RECTANGULAR_TRIMMED_SURFACE('',#104,0.,{width},0.,{height},.T.,.T.);
#106 = CARTESIAN_POINT('',({cx},{cy},0.));
#107 = DIRECTION('',(0.,0.,1.));
#108 = DIRECTION('',(1.,0.,0.));
#109 = AXIS2_PLACEMENT_3D('',#106,#107,#108);
#110 = CIRCLE('',#109,{radius});
"
            );
            let fixture = fixture_with_units(units, &entities);
            let decoder = fixture.decoder_for(representation);

            let plane = decoder.decode_surface(105).unwrap();
            let Surface::RectangularTrimmed(trimmed) = &plane else {
                panic!("expected trimmed plate");
            };
            assert_close(trimmed.u2, 200.0, "plate length");
            assert_close(trimmed.v2, 150.0, "plate width");
            assert_point(plane.point_at(200.0, 150.0), [200.0, 150.0, 0.0], "plate corner");
            assert_point(plane.point_at(100.0, 75.0), [100.0, 75.0, 0.0], "plate centre");

            let hole = decoder.decode_curve(110).unwrap();
            let Curve::Circle(circle) = &hole else {
                panic!("expected circle");
            };
            assert_point(circle.center, [100.0, 75.0, 0.0], "hole centre");
            assert_close(circle.radius, 5.0, "hole radius");
        }
    }

    #[test]
    fn degree_angle_context_converts_trim_parameters_and_cone_angles() {
        let fixture = fixture_with_units(
            DEGREE_UNITS,
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = CIRCLE('',#103,2.);
#105 = TRIMMED_CURVE('',#104,(PARAMETER_VALUE(0.)),(PARAMETER_VALUE(90.)),.T.,.PARAMETER.);
#106 = CONICAL_SURFACE('',#103,2.,30.);
",
        );
        let decoder = fixture.decoder_for(8);
        let trimmed = decoder.decode_curve(105).unwrap();
        let Curve::TrimmedCurve(trimmed) = &trimmed else {
            panic!("expected trimmed curve");
        };
        assert_eq!(trimmed.start, Some(0.0));
        assert_close(trimmed.end.unwrap(), PI / 2.0, "trim end");
        let root = 2.0_f64.sqrt();
        assert_point(trimmed.point_at(PI / 4.0), [root, root, 0.0], "trimmed arc");

        let cone = decoder.decode_surface(106).unwrap();
        let radius_at_3 = 2.0 + 3.0 * (PI / 6.0).tan();
        assert_point(cone.point_at(0.0, 3.0), [radius_at_3, 0.0, 3.0], "cone");
    }

    #[test]
    fn unsupported_geometry_entity_reports_type_and_id() {
        let fixture = fixture(
            "\
#100 = CARTESIAN_POINT('',(0.,0.,0.));
#101 = DIRECTION('',(0.,0.,1.));
#102 = DIRECTION('',(1.,0.,0.));
#103 = AXIS2_PLACEMENT_3D('',#100,#101,#102);
#104 = PARABOLOID_SURFACE('',#103,1.);
#105 = OFFSET_SURFACE('',#104,1.,.F.);
#106 = TRIMMED_CURVE('',#104,(PARAMETER_VALUE(0.)),(PARAMETER_VALUE(1.)),.T.,.PARAMETER.);
",
        );
        let decoder = fixture.decoder();

        let direct = decoder.decode_surface(104).unwrap_err();
        assert_eq!(direct.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(direct.entity, Some(104));
        assert!(direct.message.contains("PARABOLOID_SURFACE"));
        assert!(direct.message.contains("#104"));

        let nested_surface = decoder.decode_surface(105).unwrap_err();
        assert_eq!(nested_surface.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(nested_surface.entity, Some(104));
        assert!(nested_surface.message.contains("PARABOLOID_SURFACE"));
        assert!(nested_surface.message.contains("#104"));

        let nested_curve = decoder.decode_curve(106).unwrap_err();
        assert_eq!(nested_curve.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(nested_curve.entity, Some(104));
        assert!(nested_curve.message.contains("PARABOLOID_SURFACE"));
        assert!(nested_curve.message.contains("#104"));
    }
}
