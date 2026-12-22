//! Analytic and free-form 3D curves (G1).
//!
//! Every curve implements the [`Curve`] trait, which provides position,
//! first and second derivatives, unit tangent, principal normal and curvature.
//! Parameters follow the natural parameter of each type:
//!
//! - [`Line`]: signed distance along its direction.
//! - [`Circle`], [`Arc`], [`Ellipse`]: angle in radians.
//! - [`BezierCurve`], [`BSplineCurve`]: their knot domain.
//! - [`TrimmedCurve`]: the parameter range of its basis curve.
//! - [`Helix`]: angle in radians around its axis.
//!
//! All rigid transforms act on the control geometry only, so knots, weights
//! and parameter domains are preserved exactly.

use std::f64::consts::TAU;
use std::ops::IndexMut;

use crate::math::{Axis3, Direction3, Point3, Transform3, Vector3};

// ---------------------------------------------------------------------------
// Curve trait
// ---------------------------------------------------------------------------

/// A parametric 3D curve with derivatives up to second order.
pub trait Curve {
    /// Parameter interval `(t_min, t_max)`. Unbounded curves may return
    /// infinite endpoints.
    fn domain(&self) -> (f64, f64);

    /// Point `C(t)`.
    fn eval(&self, t: f64) -> Point3;

    /// First derivative `C'(t)`.
    fn first_derivative(&self, t: f64) -> Vector3;

    /// Second derivative `C''(t)`.
    fn second_derivative(&self, t: f64) -> Vector3;

    /// Point and first two derivatives at `t`.
    fn derivatives(&self, t: f64) -> (Point3, Vector3, Vector3) {
        (
            self.eval(t),
            self.first_derivative(t),
            self.second_derivative(t),
        )
    }

    /// Unit tangent `C'(t) / |C'(t)|`, or `None` at singular parameters.
    fn tangent(&self, t: f64) -> Option<Direction3> {
        self.first_derivative(t).normalize()
    }

    /// Unit principal normal (the component of `C''` perpendicular to `C'`),
    /// or `None` for straight or singular points.
    fn normal(&self, t: f64) -> Option<Direction3> {
        let d1 = self.first_derivative(t);
        let d2 = self.second_derivative(t);
        let speed_squared = d1.length_squared();
        if speed_squared == 0.0 || !speed_squared.is_finite() {
            return None;
        }
        let perpendicular = d2 - d1 * (d2.dot(d1) / speed_squared);
        perpendicular.normalize()
    }

    /// Curvature `|C' x C''| / |C'|^3`, or zero at singular parameters.
    fn curvature(&self, t: f64) -> f64 {
        let d1 = self.first_derivative(t);
        let d2 = self.second_derivative(t);
        let speed_squared = d1.length_squared();
        if speed_squared == 0.0 || !speed_squared.is_finite() {
            return 0.0;
        }
        d1.cross(d2).length() / (speed_squared * speed_squared.sqrt())
    }

    /// Map a normalized parameter `s` in `[0, 1]` into the curve domain.
    /// Only meaningful for curves with finite domain endpoints.
    fn parameter_at_normalized(&self, s: f64) -> f64 {
        let (start, end) = self.domain();
        start + (end - start) * s
    }

    /// Evaluate the curve at normalized parameter `s` in `[0, 1]`.
    fn eval_normalized(&self, s: f64) -> Point3 {
        self.eval(self.parameter_at_normalized(s))
    }

    /// Rigidly transform the curve, preserving its parameterization.
    fn transformed(&self, transform: &Transform3) -> Self
    where
        Self: Sized;
}

// ---------------------------------------------------------------------------
// Shared basis helpers
// ---------------------------------------------------------------------------

/// Deterministic unit vector perpendicular to `normal`.
pub(crate) fn default_x_axis(normal: Direction3) -> Direction3 {
    let n = normal.as_vector();
    let mut best = Vector3::X;
    let mut best_dot = n.dot(Vector3::X).abs();
    for candidate in [Vector3::Y, Vector3::Z] {
        let candidate_dot = n.dot(candidate).abs();
        if candidate_dot < best_dot {
            best_dot = candidate_dot;
            best = candidate;
        }
    }
    n.cross(best).normalize().unwrap_or(Direction3::X)
}

/// Project `x_axis` into the plane perpendicular to `normal` and normalize.
pub(crate) fn perpendicular_x_axis(
    normal: Direction3,
    x_axis: Direction3,
) -> Option<Direction3> {
    let n = normal.as_vector();
    let x = x_axis.as_vector();
    (x - n * n.dot(x)).normalize()
}

/// Find the knot span containing `u` for `n + 1` control points
/// (that is, `n` is the last control-point index).
pub(crate) fn find_span(n: usize, degree: usize, u: f64, knots: &[f64]) -> usize {
    if u >= knots[n + 1] {
        return n;
    }
    if u <= knots[degree] {
        return degree;
    }
    let mut low = degree;
    let mut high = n + 1;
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

/// Compute the nonzero B-spline basis functions (row 0) and their derivatives
/// up to `order` (row `k` holds the `k`-th derivatives) at parameter `u`.
///
/// `span` is the knot span index from [`find_span`]. When `order` exceeds the
/// degree, the higher derivative rows are zero.
pub(crate) fn basis_derivatives(
    degree: usize,
    knots: &[f64],
    span: usize,
    u: f64,
    order: usize,
) -> Vec<Vec<f64>> {
    let p = degree;
    let mut ders = vec![vec![0.0; p + 1]; order + 1];
    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    let mut a = vec![vec![0.0; order.min(p) + 1]; 2];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    fill_basis_derivatives(
        p, knots, span, u, order, &mut ders, &mut ndu, &mut a, &mut left, &mut right,
    );
    ders
}

/// Highest degree whose basis is evaluated in stack buffers.
const STACK_DEGREE: usize = 7;

/// [`basis_derivatives`] into zeroed caller-owned rows of at least
/// `degree + 1` entries (`order.min(degree) + 1` for the two rows of `a`).
#[allow(clippy::too_many_arguments)]
fn fill_basis_derivatives<R: IndexMut<usize, Output = f64>>(
    p: usize,
    knots: &[f64],
    span: usize,
    u: f64,
    order: usize,
    ders: &mut [R],
    ndu: &mut [R],
    a: &mut [R],
    left: &mut R,
    right: &mut R,
) {
    if p == 0 {
        ders[0][0] = 1.0;
        return;
    }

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

    for r in 0..=p {
        ders[0][r] = ndu[r][p];
    }

    let effective_order = order.min(p);
    if effective_order == 0 {
        return;
    }

    for r in 0..=p {
        for row in a.iter_mut() {
            for j in 0..=effective_order {
                row[j] = 0.0;
            }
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
        for r in 0..=p {
            row[r] *= factor;
        }
        factor *= (p - k) as f64;
    }
}

/// Convert homogeneous derivatives `[A_x, A_y, A_z, W]` into rational
/// position, first and second derivatives.
fn rational_derivatives(
    h0: [f64; 4],
    h1: [f64; 4],
    h2: [f64; 4],
) -> (Point3, Vector3, Vector3) {
    let w0 = h0[3];
    if w0 == 0.0 {
        return (Point3::ORIGIN, Vector3::ZERO, Vector3::ZERO);
    }
    let inv_w0 = 1.0 / w0;
    let a0 = Vector3::new(h0[0], h0[1], h0[2]);
    let a1 = Vector3::new(h1[0], h1[1], h1[2]);
    let a2 = Vector3::new(h2[0], h2[1], h2[2]);
    let w1 = h1[3];
    let w2 = h2[3];

    let position = a0 * inv_w0;
    let first = (a1 - position * w1) * inv_w0;
    let second = (a2 - first * (2.0 * w1) - position * w2) * inv_w0;
    (position.to_point(), first, second)
}

// ---------------------------------------------------------------------------
// Line
// ---------------------------------------------------------------------------

/// An infinite straight line parameterized by signed distance from `origin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub origin: Point3,
    pub direction: Direction3,
}

impl Line {
    /// Construct from an origin and unit direction.
    pub const fn new(origin: Point3, direction: Direction3) -> Self {
        Self { origin, direction }
    }

    /// Construct from two distinct points; returns `None` for coincident
    /// points.
    pub fn from_points(start: Point3, end: Point3) -> Option<Self> {
        let direction = (end - start).normalize()?;
        Some(Self {
            origin: start,
            direction,
        })
    }

    /// Point at signed distance `t`.
    pub fn point_at(self, t: f64) -> Point3 {
        self.origin + self.direction.as_vector() * t
    }
}

impl Curve for Line {
    fn domain(&self) -> (f64, f64) {
        (f64::NEG_INFINITY, f64::INFINITY)
    }

    fn eval(&self, t: f64) -> Point3 {
        self.point_at(t)
    }

    fn first_derivative(&self, _t: f64) -> Vector3 {
        self.direction.as_vector()
    }

    fn second_derivative(&self, _t: f64) -> Vector3 {
        Vector3::ZERO
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            origin: transform.transform_point(self.origin),
            direction: transform.transform_direction(self.direction),
        }
    }
}

// ---------------------------------------------------------------------------
// Circle and arc
// ---------------------------------------------------------------------------

/// A full circle parameterized by angle in `[0, 2*pi)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub center: Point3,
    pub normal: Direction3,
    pub x_axis: Direction3,
    pub radius: f64,
}

impl Circle {
    /// Construct a circle with a deterministic in-plane `x_axis`.
    pub fn new(center: Point3, normal: Direction3, radius: f64) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            center,
            normal,
            x_axis: default_x_axis(normal),
            radius,
        })
    }

    /// Construct a circle with an explicit in-plane `x_axis`, projected
    /// perpendicular to the normal.
    pub fn with_x_axis(
        center: Point3,
        normal: Direction3,
        x_axis: Direction3,
        radius: f64,
    ) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            center,
            normal,
            x_axis: perpendicular_x_axis(normal, x_axis)?,
            radius,
        })
    }

    /// The in-plane unit direction 90 degrees counter-clockwise from
    /// `x_axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.normal.cross(self.x_axis)
    }

    /// Build an arc on this circle.
    pub fn arc(self, start_angle: f64, sweep_angle: f64) -> Arc {
        Arc::new(self, start_angle, sweep_angle)
    }
}

impl Curve for Circle {
    fn domain(&self) -> (f64, f64) {
        (0.0, TAU)
    }

    fn eval(&self, t: f64) -> Point3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        self.center + (x * cos + y * sin) * self.radius
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        (y * cos - x * sin) * self.radius
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        (x * cos + y * sin) * -self.radius
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            center: transform.transform_point(self.center),
            normal: transform.transform_direction(self.normal),
            x_axis: transform.transform_direction(self.x_axis),
            radius: self.radius,
        }
    }
}

/// A circular arc parameterized by angle over `[start_angle, start_angle +
/// sweep_angle]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    pub circle: Circle,
    pub start_angle: f64,
    pub sweep_angle: f64,
}

impl Arc {
    /// Construct an arc of `circle` starting at `start_angle` radians and
    /// sweeping by `sweep_angle` radians.
    pub const fn new(circle: Circle, start_angle: f64, sweep_angle: f64) -> Self {
        Self {
            circle,
            start_angle,
            sweep_angle,
        }
    }

    /// Parameter at the end of the arc.
    pub fn end_angle(&self) -> f64 {
        self.start_angle + self.sweep_angle
    }
}

impl Curve for Arc {
    fn domain(&self) -> (f64, f64) {
        (self.start_angle, self.end_angle())
    }

    fn eval(&self, t: f64) -> Point3 {
        self.circle.eval(t)
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        self.circle.first_derivative(t)
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        self.circle.second_derivative(t)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            circle: self.circle.transformed(transform),
            start_angle: self.start_angle,
            sweep_angle: self.sweep_angle,
        }
    }
}

// ---------------------------------------------------------------------------
// Ellipse
// ---------------------------------------------------------------------------

/// An ellipse parameterized by eccentric angle in `[0, 2*pi)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ellipse {
    pub center: Point3,
    pub normal: Direction3,
    pub x_axis: Direction3,
    pub semi_major: f64,
    pub semi_minor: f64,
}

impl Ellipse {
    /// Construct an ellipse with a deterministic in-plane `x_axis`.
    pub fn new(
        center: Point3,
        normal: Direction3,
        semi_major: f64,
        semi_minor: f64,
    ) -> Option<Self> {
        if !(semi_major.is_finite()
            && semi_major > 0.0
            && semi_minor.is_finite()
            && semi_minor > 0.0)
        {
            return None;
        }
        Some(Self {
            center,
            normal,
            x_axis: default_x_axis(normal),
            semi_major,
            semi_minor,
        })
    }

    /// Construct an ellipse with an explicit in-plane `x_axis`, projected
    /// perpendicular to the normal.
    pub fn with_x_axis(
        center: Point3,
        normal: Direction3,
        x_axis: Direction3,
        semi_major: f64,
        semi_minor: f64,
    ) -> Option<Self> {
        if !(semi_major.is_finite()
            && semi_major > 0.0
            && semi_minor.is_finite()
            && semi_minor > 0.0)
        {
            return None;
        }
        Some(Self {
            center,
            normal,
            x_axis: perpendicular_x_axis(normal, x_axis)?,
            semi_major,
            semi_minor,
        })
    }

    /// The in-plane unit direction 90 degrees counter-clockwise from
    /// `x_axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.normal.cross(self.x_axis)
    }
}

impl Curve for Ellipse {
    fn domain(&self) -> (f64, f64) {
        (0.0, TAU)
    }

    fn eval(&self, t: f64) -> Point3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        self.center + x * (self.semi_major * cos) + y * (self.semi_minor * sin)
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        y * (self.semi_minor * cos) - x * (self.semi_major * sin)
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        (x * (self.semi_major * cos) + y * (self.semi_minor * sin)) * -1.0
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            center: transform.transform_point(self.center),
            normal: transform.transform_direction(self.normal),
            x_axis: transform.transform_direction(self.x_axis),
            semi_major: self.semi_major,
            semi_minor: self.semi_minor,
        }
    }
}

// ---------------------------------------------------------------------------
// Bezier
// ---------------------------------------------------------------------------

/// Evaluate a homogeneous Bezier curve by de Casteljau's algorithm.
fn eval_homogeneous_bezier(controls: &[[f64; 4]], t: f64) -> [f64; 4] {
    if controls.is_empty() {
        return [0.0; 4];
    }
    let mut work = controls.to_vec();
    let count = work.len();
    let one_minus_t = 1.0 - t;
    for level in 1..count {
        for i in 0..(count - level) {
            let a = work[i];
            let b = work[i + 1];
            for component in 0..4 {
                work[i][component] = a[component] * one_minus_t + b[component] * t;
            }
        }
    }
    work[0]
}

fn homogeneous_derivative_controls(controls: &[[f64; 4]], factor: f64) -> Vec<[f64; 4]> {
    if controls.len() < 2 {
        return Vec::new();
    }
    controls
        .windows(2)
        .map(|pair| {
            let mut out = [0.0; 4];
            for component in 0..4 {
                out[component] = (pair[1][component] - pair[0][component]) * factor;
            }
            out
        })
        .collect()
}

/// A polynomial or rational Bezier curve parameterized on `[0, 1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct BezierCurve {
    control_points: Vec<Point3>,
    weights: Option<Vec<f64>>,
}

impl BezierCurve {
    /// Construct a non-rational Bezier curve. Requires at least one finite
    /// control point.
    pub fn new(control_points: Vec<Point3>) -> Option<Self> {
        if control_points.is_empty()
            || !control_points.iter().all(|point| point.is_finite())
        {
            return None;
        }
        Some(Self {
            control_points,
            weights: None,
        })
    }

    /// Construct a rational Bezier curve with positive finite weights.
    pub fn rational(control_points: Vec<Point3>, weights: Vec<f64>) -> Option<Self> {
        if control_points.is_empty()
            || control_points.len() != weights.len()
            || !control_points.iter().all(|point| point.is_finite())
            || !weights
                .iter()
                .all(|weight| weight.is_finite() && *weight > 0.0)
        {
            return None;
        }
        Some(Self {
            control_points,
            weights: Some(weights),
        })
    }

    /// Polynomial degree (number of control points minus one).
    pub fn degree(&self) -> usize {
        self.control_points.len() - 1
    }

    /// Control points.
    pub fn control_points(&self) -> &[Point3] {
        &self.control_points
    }

    /// Rational weights, if any.
    pub fn weights(&self) -> Option<&[f64]> {
        self.weights.as_deref()
    }

    /// True when the curve carries non-unit weights.
    pub fn is_rational(&self) -> bool {
        self.weights.is_some()
    }

    fn homogeneous_controls(&self) -> Vec<[f64; 4]> {
        (0..self.control_points.len())
            .map(|index| {
                let weight = self
                    .weights
                    .as_ref()
                    .map_or(1.0, |weights| weights[index]);
                let point = self.control_points[index];
                [
                    point.x * weight,
                    point.y * weight,
                    point.z * weight,
                    weight,
                ]
            })
            .collect()
    }

    fn homogeneous_derivatives(&self, t: f64) -> ([f64; 4], [f64; 4], [f64; 4]) {
        let controls = self.homogeneous_controls();
        let degree = self.degree() as f64;
        let d0 = eval_homogeneous_bezier(&controls, t);
        let first_controls = homogeneous_derivative_controls(&controls, degree);
        let d1 = eval_homogeneous_bezier(&first_controls, t);
        let second_controls =
            homogeneous_derivative_controls(&first_controls, degree - 1.0);
        let d2 = eval_homogeneous_bezier(&second_controls, t);
        (d0, d1, d2)
    }
}

impl Curve for BezierCurve {
    fn domain(&self) -> (f64, f64) {
        (0.0, 1.0)
    }

    fn eval(&self, t: f64) -> Point3 {
        let controls = self.homogeneous_controls();
        let h0 = eval_homogeneous_bezier(&controls, t);
        if h0[3] == 0.0 {
            Point3::ORIGIN
        } else {
            Point3::new(h0[0] / h0[3], h0[1] / h0[3], h0[2] / h0[3])
        }
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        let (h0, h1, _) = self.homogeneous_derivatives(t);
        rational_derivatives(h0, h1, [0.0; 4]).1
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        let (h0, h1, h2) = self.homogeneous_derivatives(t);
        rational_derivatives(h0, h1, h2).2
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            control_points: self
                .control_points
                .iter()
                .map(|point| transform.transform_point(*point))
                .collect(),
            weights: self.weights.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// B-spline and NURBS curve
// ---------------------------------------------------------------------------

/// A clamped or periodic B-spline / NURBS curve in the Cox-de Boor form.
#[derive(Clone, Debug, PartialEq)]
pub struct BSplineCurve {
    degree: usize,
    knots: Vec<f64>,
    control_points: Vec<Point3>,
    weights: Option<Vec<f64>>,
}

impl BSplineCurve {
    /// Construct a non-rational B-spline curve.
    ///
    /// `knots` must have `control_points.len() + degree + 1` non-decreasing
    /// finite entries, and the curve domain must have positive length.
    pub fn new(degree: usize, knots: Vec<f64>, control_points: Vec<Point3>) -> Option<Self> {
        if !Self::valid(
            degree,
            &knots,
            control_points.len(),
        ) || !control_points.iter().all(|point| point.is_finite())
        {
            return None;
        }
        Some(Self {
            degree,
            knots,
            control_points,
            weights: None,
        })
    }

    /// Construct a rational B-spline (NURBS) curve with positive finite
    /// weights.
    pub fn rational(
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point3>,
        weights: Vec<f64>,
    ) -> Option<Self> {
        if !Self::valid(degree, &knots, control_points.len())
            || control_points.len() != weights.len()
            || !control_points.iter().all(|point| point.is_finite())
            || !weights
                .iter()
                .all(|weight| weight.is_finite() && *weight > 0.0)
        {
            return None;
        }
        Some(Self {
            degree,
            knots,
            control_points,
            weights: Some(weights),
        })
    }

    fn valid(degree: usize, knots: &[f64], control_count: usize) -> bool {
        if degree == 0
            || control_count < degree + 1
            || knots.len() != control_count + degree + 1
        {
            return false;
        }
        if !knots.iter().all(|knot| knot.is_finite())
            || knots.windows(2).any(|pair| pair[0] > pair[1])
        {
            return false;
        }
        let domain_start = knots[degree];
        let domain_end = knots[control_count];
        domain_start < domain_end
    }

    /// Polynomial degree.
    pub fn degree(&self) -> usize {
        self.degree
    }

    /// Knot vector.
    pub fn knots(&self) -> &[f64] {
        &self.knots
    }

    /// Control points.
    pub fn control_points(&self) -> &[Point3] {
        &self.control_points
    }

    /// Rational weights, if any.
    pub fn weights(&self) -> Option<&[f64]> {
        self.weights.as_deref()
    }

    /// True when the curve carries non-unit weights.
    pub fn is_rational(&self) -> bool {
        self.weights.is_some()
    }

    /// Affinely remap the knot vector so the curve domain becomes `[0, 1]`.
    pub fn normalized(&self) -> Self {
        let (start, end) = self.domain();
        let scale = end - start;
        let knots = self
            .knots
            .iter()
            .map(|knot| (knot - start) / scale)
            .collect();
        Self {
            degree: self.degree,
            knots,
            control_points: self.control_points.clone(),
            weights: self.weights.clone(),
        }
    }

    /// Reverse the parameter direction without changing the trace.
    pub fn reversed(&self) -> Self {
        let (start, end) = self.domain();
        let sum = start + end;
        let knots = self
            .knots
            .iter()
            .rev()
            .map(|knot| sum - knot)
            .collect();
        let control_points = self.control_points.iter().rev().copied().collect();
        let weights = self.weights.as_ref().map(|weights| {
            weights.iter().rev().copied().collect()
        });
        Self {
            degree: self.degree,
            knots,
            control_points,
            weights,
        }
    }

    /// Rows `0..=order` of the homogeneous derivatives, `order <= 2`.
    fn homogeneous_derivative_values(&self, t: f64, order: usize) -> [[f64; 4]; 3] {
        let (start, end) = self.domain();
        let u = t.clamp(start, end);
        let p = self.degree;
        let n = self.control_points.len() - 1;
        let span = find_span(n, p, u, &self.knots);
        if p > STACK_DEGREE {
            let ders = basis_derivatives(p, &self.knots, span, u, order);
            return self.blend(span, order, &ders);
        }
        let mut ders = [[0.0; STACK_DEGREE + 1]; 3];
        let mut ndu = [[0.0; STACK_DEGREE + 1]; STACK_DEGREE + 1];
        let mut a = [[0.0; STACK_DEGREE + 1]; 2];
        let mut left = [0.0; STACK_DEGREE + 1];
        let mut right = [0.0; STACK_DEGREE + 1];
        fill_basis_derivatives(
            p,
            &self.knots,
            span,
            u,
            order,
            &mut ders,
            &mut ndu,
            &mut a,
            &mut left,
            &mut right,
        );
        self.blend(span, order, &ders)
    }

    /// Weighted control-point sums for each derivative row of the basis.
    fn blend<R: std::ops::Index<usize, Output = f64>>(
        &self,
        span: usize,
        order: usize,
        ders: &[R],
    ) -> [[f64; 4]; 3] {
        let p = self.degree;
        let first = span - p;
        let mut out = [[0.0; 4]; 3];
        for k in 0..=order.min(p) {
            let mut sum = [0.0; 4];
            for r in 0..=p {
                let coefficient = ders[k][r];
                let index = first + r;
                let weight = self
                    .weights
                    .as_ref()
                    .map_or(1.0, |weights| weights[index]);
                let point = self.control_points[index];
                sum[0] += coefficient * point.x * weight;
                sum[1] += coefficient * point.y * weight;
                sum[2] += coefficient * point.z * weight;
                sum[3] += coefficient * weight;
            }
            out[k] = sum;
        }
        out
    }
}

impl Curve for BSplineCurve {
    fn domain(&self) -> (f64, f64) {
        let control_count = self.control_points.len();
        (self.knots[self.degree], self.knots[control_count])
    }

    fn eval(&self, t: f64) -> Point3 {
        let h0 = self.homogeneous_derivative_values(t, 0)[0];
        if h0[3] == 0.0 {
            Point3::ORIGIN
        } else {
            Point3::new(h0[0] / h0[3], h0[1] / h0[3], h0[2] / h0[3])
        }
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        let values = self.homogeneous_derivative_values(t, 1);
        rational_derivatives(values[0], values[1], [0.0; 4]).1
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        let values = self.homogeneous_derivative_values(t, 2);
        rational_derivatives(values[0], values[1], values[2]).2
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            degree: self.degree,
            knots: self.knots.clone(),
            control_points: self
                .control_points
                .iter()
                .map(|point| transform.transform_point(*point))
                .collect(),
            weights: self.weights.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Trimmed curve
// ---------------------------------------------------------------------------

/// A basis curve restricted to a finite parameter range `[start, end]`.
///
/// The parameter remains the basis curve parameter, so derivatives agree with
/// the untrimmed curve.
#[derive(Clone, Debug)]
pub struct TrimmedCurve<C> {
    pub curve: C,
    pub start: f64,
    pub end: f64,
}

impl<C: Curve> TrimmedCurve<C> {
    /// Restrict `curve` to `[start, end]`.
    pub const fn new(curve: C, start: f64, end: f64) -> Self {
        Self { curve, start, end }
    }
}

impl<C: Curve> Curve for TrimmedCurve<C> {
    fn domain(&self) -> (f64, f64) {
        (self.start, self.end)
    }

    fn eval(&self, t: f64) -> Point3 {
        self.curve.eval(t)
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        self.curve.first_derivative(t)
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        self.curve.second_derivative(t)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            curve: self.curve.transformed(transform),
            start: self.start,
            end: self.end,
        }
    }
}

// ---------------------------------------------------------------------------
// Helix
// ---------------------------------------------------------------------------

/// A circular helix parameterized by angle in radians around `axis`.
///
/// `pitch` is the axial advance per full turn. At `t = 0` the point lies in
/// the direction of `x_axis`; increasing `t` advances along `axis` by
/// `pitch * t / (2*pi)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Helix {
    pub axis: Axis3,
    pub x_axis: Direction3,
    pub radius: f64,
    pub pitch: f64,
}

impl Helix {
    /// Construct a helix with a deterministic perpendicular `x_axis`.
    pub fn new(axis: Axis3, radius: f64, pitch: f64) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0 && pitch.is_finite()) {
            return None;
        }
        Some(Self {
            axis,
            x_axis: default_x_axis(axis.direction),
            radius,
            pitch,
        })
    }

    /// Construct a helix with an explicit `x_axis`, projected perpendicular
    /// to the axis direction.
    pub fn with_x_axis(
        axis: Axis3,
        x_axis: Direction3,
        radius: f64,
        pitch: f64,
    ) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0 && pitch.is_finite()) {
            return None;
        }
        Some(Self {
            axis,
            x_axis: perpendicular_x_axis(axis.direction, x_axis)?,
            radius,
            pitch,
        })
    }

    fn y_axis(&self) -> Vector3 {
        self.axis.direction.cross(self.x_axis)
    }

    fn axial_advance(&self) -> f64 {
        self.pitch / TAU
    }
}

impl Curve for Helix {
    fn domain(&self) -> (f64, f64) {
        (f64::NEG_INFINITY, f64::INFINITY)
    }

    fn eval(&self, t: f64) -> Point3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let radial = x * cos + y * sin;
        self.axis.origin
            + radial * self.radius
            + self.axis.direction.as_vector() * (self.axial_advance() * t)
    }

    fn first_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        (y * cos - x * sin) * self.radius
            + self.axis.direction.as_vector() * self.axial_advance()
    }

    fn second_derivative(&self, t: f64) -> Vector3 {
        let (sin, cos) = t.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        (x * cos + y * sin) * -self.radius
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            axis: self.axis.transformed(transform),
            x_axis: transform.transform_direction(self.x_axis),
            radius: self.radius,
            pitch: self.pitch,
        }
    }
}



crate::snapshot_struct!(Line { origin, direction });
crate::snapshot_struct!(Circle { center, normal, x_axis, radius });
crate::snapshot_struct!(Arc { circle, start_angle, sweep_angle });
crate::snapshot_struct!(Ellipse { center, normal, x_axis, semi_major, semi_minor });
crate::snapshot_struct!(BezierCurve { control_points, weights });
crate::snapshot_struct!(BSplineCurve { degree, knots, control_points, weights });
crate::snapshot_struct!(Helix { axis, x_axis, radius, pitch });
