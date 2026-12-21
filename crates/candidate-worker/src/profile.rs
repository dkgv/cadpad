//! Sketch profiles (rectangle, circle, slot, polygon with circular bulges,
//! polygon-sampled Bezier and B-spline curves, including nested inner loops)
//! extruded along a principal axis or revolved a full turn about a principal
//! axis. Geometry is exact for the sampled boundary: boundary integrals give
//! analytic area, centroid, second moments and Pappus volumes/areas; meshes are
//! sampled deterministically from the same boundary curves.
use crate::WorkerError;
use crate::geometry::{
    Bounds, MassProperties, Mat3, TOL_MM, add, cross, distance, dot, normalize, scale, sha256_hex,
    sub,
};
use crate::mesh::circle_segments;
use crate::primitives::{
    Axis, CURVE_CIRCLE, CURVE_LINE, EdgeInfo, FaceInfo, SURFACE_CONE, SURFACE_CYLINDER,
    SURFACE_PLANE, SURFACE_TORUS,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::sync::{OnceLock, RwLock};

const EPS: f64 = 1.0e-9;

fn invalid(feature_id: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::invalid_parameter("profile", message.into()).feature(feature_id)
}

fn finite_number(value: &Value, feature_id: &str, what: &str) -> Result<f64, WorkerError> {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| invalid(feature_id, format!("{what} must be a finite number")))
}

fn point2(value: &Value, feature_id: &str, what: &str) -> Result<[f64; 2], WorkerError> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 2)
        .ok_or_else(|| invalid(feature_id, format!("{what} must be [x, y]")))?;
    Ok([
        finite_number(&items[0], feature_id, what)?,
        finite_number(&items[1], feature_id, what)?,
    ])
}

fn center_of(
    profile: &serde_json::Map<String, Value>,
    feature_id: &str,
) -> Result<[f64; 2], WorkerError> {
    match profile.get("center") {
        None | Some(Value::Null) => Ok([0.0, 0.0]),
        Some(value) => point2(value, feature_id, "profile center"),
    }
}

fn binom(n: u32, k: u32) -> f64 {
    if k > n {
        return 0.0;
    }
    let k = k.min(n - k);
    let mut out = 1.0;
    for i in 0..k {
        out = out * (n - i) as f64 / (i + 1) as f64;
    }
    out
}

fn pow(base: f64, exponent: u32) -> f64 {
    if exponent == 0 {
        1.0
    } else {
        base.powi(exponent as i32)
    }
}

/// Exact integral of `cos(t)^p sin(t)^q` over `[a, b]` using finite complex
/// exponentials. Only small integer powers are needed by boundary moments.
fn integrate_cos_sin(p: u32, q: u32, a: f64, b: f64) -> f64 {
    let denom = 2f64.powi((p + q) as i32);
    let (unit_re, unit_im) = match q % 4 {
        0 => (1.0, 0.0),
        1 => (0.0, -1.0),
        2 => (-1.0, 0.0),
        _ => (0.0, 1.0),
    };
    let mut result = 0.0;
    for u in 0..=p {
        for v in 0..=q {
            let n = (2 * u as i32 - p as i32) + (2 * v as i32 - q as i32);
            let mut coeff = binom(p, u) * binom(q, v) / denom;
            if (q - v) % 2 == 1 {
                coeff = -coeff;
            }
            let pr = coeff * unit_re;
            let pi = coeff * unit_im;
            let (ir, ii) = if n == 0 {
                (b - a, 0.0)
            } else {
                let nf = n as f64;
                (
                    ((nf * b).sin() - (nf * a).sin()) / nf,
                    ((nf * a).cos() - (nf * b).cos()) / nf,
                )
            };
            result += pr * ir - pi * ii;
        }
    }
    result
}

fn line_boundary_xy_dy(start: [f64; 2], end: [f64; 2], a: u32, q: u32) -> f64 {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    if dy == 0.0 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..=a {
        for j in 0..=q {
            let coeff = binom(a, i)
                * binom(q, j)
                * pow(start[0], a - i)
                * pow(dx, i)
                * pow(start[1], q - j)
                * pow(dy, j);
            sum += coeff / (i + j + 1) as f64;
        }
    }
    sum * dy
}

fn arc_boundary_xy_dy(
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
    a: u32,
    q: u32,
) -> f64 {
    let mut sum = 0.0;
    for i in 0..=a {
        let ci = binom(a, i) * pow(center[0], a - i) * pow(radius, i);
        for j in 0..=q {
            let cj = binom(q, j) * pow(center[1], q - j) * pow(radius, j);
            let coeff = ci * cj * radius;
            sum += coeff * integrate_cos_sin(i + 1, j, start_angle, start_angle + sweep);
        }
    }
    sum
}

fn angle_in_sweep(angle: f64, start: f64, sweep: f64) -> bool {
    if sweep.abs() >= TAU - 1.0e-9 {
        return true;
    }
    if sweep >= 0.0 {
        (angle - start).rem_euclid(TAU) <= sweep + 1.0e-9
    } else {
        (start - angle).rem_euclid(TAU) <= -sweep + 1.0e-9
    }
}

/// One boundary segment of a closed profile loop.
#[derive(Clone, Debug)]
pub enum ProfileSegment {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        start_angle: f64,
        sweep: f64,
        start: [f64; 2],
        end: [f64; 2],
    },
}

impl ProfileSegment {
    pub fn start(&self) -> [f64; 2] {
        match self {
            Self::Line { start, .. } | Self::Arc { start, .. } => *start,
        }
    }

    pub fn end(&self) -> [f64; 2] {
        match self {
            Self::Line { end, .. } | Self::Arc { end, .. } => *end,
        }
    }

    pub fn is_full_circle(&self) -> bool {
        match self {
            Self::Arc { sweep, .. } => (sweep.abs() - TAU).abs() <= 1.0e-9,
            Self::Line { .. } => false,
        }
    }

    pub fn is_arc(&self) -> bool {
        matches!(self, Self::Arc { .. })
    }

    pub fn radius(&self) -> Option<f64> {
        match self {
            Self::Arc { radius, .. } => Some(*radius),
            Self::Line { .. } => None,
        }
    }

    fn reversed(&self) -> Self {
        match self {
            Self::Line { start, end } => Self::Line {
                start: *end,
                end: *start,
            },
            Self::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => Self::Arc {
                center: *center,
                radius: *radius,
                start_angle: start_angle + sweep,
                sweep: -sweep,
                start: *end,
                end: *start,
            },
        }
    }

    pub fn point_at(&self, t: f64) -> [f64; 2] {
        match self {
            Self::Line { start, end } => [
                start[0] + (end[0] - start[0]) * t,
                start[1] + (end[1] - start[1]) * t,
            ],
            Self::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => {
                if t <= 0.0 {
                    return *start;
                }
                if t >= 1.0 {
                    return *end;
                }
                let angle = start_angle + sweep * t;
                let (sin, cos) = angle.sin_cos();
                [center[0] + radius * cos, center[1] + radius * sin]
            }
        }
    }

    pub fn length(&self) -> f64 {
        match self {
            Self::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                (dx * dx + dy * dy).sqrt()
            }
            Self::Arc { radius, sweep, .. } => radius * sweep.abs(),
        }
    }

    /// Outward 2D unit normal for a boundary traversed counter-clockwise for
    /// the outer loop or clockwise for an inner hole loop.
    pub fn outward_normal_at(&self, t: f64) -> [f64; 2] {
        match self {
            Self::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dx * dx + dy * dy).sqrt();
                if length <= EPS {
                    [0.0, -1.0]
                } else {
                    [dy / length, -dx / length]
                }
            }
            Self::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let _ = center;
                let _ = radius;
                let sign = if *sweep >= 0.0 { 1.0 } else { -1.0 };
                let angle = start_angle + sweep * t;
                let (sin, cos) = angle.sin_cos();
                [sign * cos, sign * sin]
            }
        }
    }

    pub fn support(&self, direction: [f64; 2]) -> f64 {
        let value = |p: [f64; 2]| p[0] * direction[0] + p[1] * direction[1];
        match self {
            Self::Line { start, end } => value(*start).max(value(*end)),
            Self::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => {
                let amplitude =
                    radius * (direction[0] * direction[0] + direction[1] * direction[1]).sqrt();
                let base = center[0] * direction[0] + center[1] * direction[1];
                let phase = direction[1].atan2(direction[0]);
                if angle_in_sweep(phase, *start_angle, *sweep) {
                    base + amplitude
                } else {
                    value(*start).max(value(*end))
                }
            }
        }
    }

    fn boundary_xy_dy(&self, a: u32, q: u32) -> f64 {
        match self {
            Self::Line { start, end } => line_boundary_xy_dy(*start, *end, a, q),
            Self::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => arc_boundary_xy_dy(*center, *radius, *start_angle, *sweep, a, q),
        }
    }

    /// Sample points along the segment, including both endpoints.
    pub fn sample_points(&self, deflection: f64) -> Vec<[f64; 2]> {
        match self {
            Self::Line { start, end } => vec![*start, *end],
            Self::Arc {
                radius,
                sweep,
                start,
                end,
                ..
            } => {
                let full = circle_segments(*radius, deflection);
                let steps = if self.is_full_circle() {
                    full
                } else {
                    ((full as f64 * sweep.abs() / TAU).ceil() as usize).max(1)
                };
                let mut points = Vec::with_capacity(steps + 1);
                for index in 0..=steps {
                    let t = index as f64 / steps as f64;
                    let point = if index == 0 {
                        *start
                    } else if index == steps {
                        *end
                    } else {
                        self.point_at(t)
                    };
                    points.push(point);
                }
                points
            }
        }
    }
}

pub fn arc_segment_count(radius: f64, sweep: f64, deflection: f64) -> usize {
    arc_steps_for(radius, sweep, deflection)
}

fn arc_steps_for(radius: f64, sweep: f64, deflection: f64) -> usize {
    let full = circle_segments(radius, deflection);
    if (sweep.abs() - TAU).abs() <= 1.0e-9 {
        full
    } else {
        ((full as f64 * sweep.abs() / TAU).ceil() as usize).max(1)
    }
}

/// 16-point Gauss-Legendre quadrature nodes and weights on `[0, 1]` (positive half of `[-1, 1]`).
const GAUSS_LEGENDRE_16: [(f64, f64); 8] = [
    (0.0950125098376374401853193, 0.1894506104550684962853967),
    (0.2816035507792589132304605, 0.1826034150449235888667637),
    (0.4580167776572273863424194, 0.1691565193950025381893121),
    (0.6178762444026437484466718, 0.1495959888165767320815017),
    (0.7554044083550030338951012, 0.1246289712555338720524763),
    (0.8656312023878317438804679, 0.0951585116824927848099251),
    (0.9445750230732325760779884, 0.0622535239386478928628438),
    (0.9894009349916499325961542, 0.0271524594117540948517806),
];

fn gauss_integrate(a: f64, b: f64, mut f: impl FnMut(f64) -> f64) -> f64 {
    let half = 0.5 * (b - a);
    let mid = 0.5 * (a + b);
    let mut sum = 0.0;
    for &(node, weight) in &GAUSS_LEGENDRE_16 {
        let dx = half * node;
        sum += weight * (f(mid - dx) + f(mid + dx));
    }
    half * sum
}

/// Exact 2D parametric curve definition retained for `bezier` and `bspline` profiles.
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileCurve {
    Bezier {
        control_points: Vec<[f64; 2]>,
        closed: bool,
    },
    BSpline {
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<[f64; 2]>,
        closed: bool,
        periodic: bool,
    },
}

impl ProfileCurve {
    /// Evaluate the 2D curve at parameter `t` in `[0.0, 1.0]`.
    pub fn eval_at(&self, t: f64) -> [f64; 2] {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Bezier { control_points, .. } => eval_bezier(control_points, t),
            Self::BSpline {
                degree,
                knots,
                control_points,
                periodic,
                ..
            } => {
                let end_ctrl = if *periodic {
                    control_points.len() - *degree
                } else {
                    control_points.len()
                };
                let u_min = knots[*degree];
                let u_max = knots[end_ctrl];
                let u = u_min + t * (u_max - u_min);
                eval_bspline(control_points, knots, *degree, u)
            }
        }
    }

    /// Exact parametric derivative `dC/dt` at `t` in `[0.0, 1.0]`.
    pub fn derivative_at(&self, t: f64) -> [f64; 2] {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Bezier { control_points, .. } => eval_bezier_derivative(control_points, t),
            Self::BSpline {
                degree,
                knots,
                control_points,
                periodic,
                ..
            } => {
                let end_ctrl = if *periodic {
                    control_points.len() - *degree
                } else {
                    control_points.len()
                };
                let u_min = knots[*degree];
                let u_max = knots[end_ctrl];
                let span_u = u_max - u_min;
                let u = u_min + t * span_u;
                let du = eval_bspline_derivative(control_points, knots, *degree, u);
                [du[0] * span_u, du[1] * span_u]
            }
        }
    }

    /// Unit tangent vector at parameter `t` in `[0.0, 1.0]`.
    pub fn tangent_at(&self, t: f64) -> [f64; 2] {
        let d = self.derivative_at(t);
        let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
        if len <= 1.0e-15 {
            [1.0, 0.0]
        } else {
            [d[0] / len, d[1] / len]
        }
    }

    /// Return the closing straight chord `(end, start)` if the loop is closed and
    /// the curve endpoints do not already coincide.
    fn closing_chord(&self) -> Option<([f64; 2], [f64; 2])> {
        let (closed, periodic) = match self {
            Self::Bezier { closed, .. } => (*closed, false),
            Self::BSpline {
                closed, periodic, ..
            } => (*closed, *periodic),
        };
        if !closed || periodic {
            return None;
        }
        let start = self.eval_at(0.0);
        let end = self.eval_at(1.0);
        if points_identical(start, end) {
            None
        } else {
            Some((end, start))
        }
    }

    fn integrate_spans(&self, mut f: impl FnMut([f64; 2], [f64; 2]) -> f64) -> f64 {
        match self {
            Self::Bezier { control_points, .. } => {
                let degree = control_points.len().saturating_sub(1);
                let subspans = (degree / 4).max(4);
                let mut total = 0.0;
                for index in 0..subspans {
                    let t0 = index as f64 / subspans as f64;
                    let t1 = (index + 1) as f64 / subspans as f64;
                    total += gauss_integrate(t0, t1, |t| {
                        let p = eval_bezier(control_points, t);
                        let dp = eval_bezier_derivative(control_points, t);
                        f(p, dp)
                    });
                }
                total
            }
            Self::BSpline {
                degree,
                knots,
                control_points,
                periodic,
                ..
            } => {
                let end_ctrl = if *periodic {
                    control_points.len() - *degree
                } else {
                    control_points.len()
                };
                let mut total = 0.0;
                for k in *degree..end_ctrl {
                    let u0 = knots[k];
                    let u1 = knots[k + 1];
                    if u1 - u0 > 1.0e-15 {
                        total += gauss_integrate(u0, u1, |u| {
                            let p = eval_bspline(control_points, knots, *degree, u);
                            let dp = eval_bspline_derivative(control_points, knots, *degree, u);
                            f(p, dp)
                        });
                    }
                }
                total
            }
        }
    }

    /// Exact arc length of the parametric curve itself via Gauss-Legendre quadrature.
    pub fn arc_length(&self) -> f64 {
        self.integrate_spans(|_, dp| (dp[0] * dp[0] + dp[1] * dp[1]).sqrt())
    }

    /// Total perimeter of the closed loop (curve arc length plus closing chord if any).
    pub fn loop_length(&self) -> f64 {
        let mut total = self.arc_length();
        if let Some((end, start)) = self.closing_chord() {
            let dx = start[0] - end[0];
            let dy = start[1] - end[1];
            total += (dx * dx + dy * dy).sqrt();
        }
        total
    }

    /// Exact boundary integral `∮ x^a y^q dy` around the closed loop via Gauss-Legendre quadrature.
    pub fn boundary_xy_dy(&self, a: u32, q: u32) -> f64 {
        let mut total = self.integrate_spans(|p, dp| {
            p[0].powi(a as i32) * p[1].powi(q as i32) * dp[1]
        });
        if let Some((end, start)) = self.closing_chord() {
            total += line_boundary_xy_dy(end, start, a, q);
        }
        total
    }

    /// Exact signed area of the closed loop via Gauss-Legendre quadrature.
    pub fn signed_area(&self) -> f64 {
        self.boundary_xy_dy(1, 0)
    }

    /// Exact boundary integral `∮ x ds` around the closed loop (used for Pappus revolve area).
    pub fn boundary_radius_integral(&self) -> f64 {
        let mut total =
            self.integrate_spans(|p, dp| p[0] * (dp[0] * dp[0] + dp[1] * dp[1]).sqrt());
        if let Some((end, start)) = self.closing_chord() {
            let dx = start[0] - end[0];
            let dy = start[1] - end[1];
            let len = (dx * dx + dy * dy).sqrt();
            total += (end[0] + start[0]) * 0.5 * len;
        }
        total
    }

    /// Return the reversed curve with `reversed.eval_at(t) == self.eval_at(1.0 - t)`.
    pub fn reversed(&self) -> Self {
        match self {
            Self::Bezier {
                control_points,
                closed,
            } => Self::Bezier {
                control_points: control_points.iter().copied().rev().collect(),
                closed: *closed,
            },
            Self::BSpline {
                degree,
                knots,
                control_points,
                closed,
                periodic,
            } => {
                let u_min = knots[0];
                let u_max = *knots.last().unwrap_or(&1.0);
                let rev_knots = knots.iter().rev().map(|&k| u_max + u_min - k).collect();
                Self::BSpline {
                    degree: *degree,
                    knots: rev_knots,
                    control_points: control_points.iter().copied().rev().collect(),
                    closed: *closed,
                    periodic: *periodic,
                }
            }
        }
    }
}

type LoopCurveKey = Vec<[u64; 4]>;

fn loop_curve_key(segments: &[ProfileSegment]) -> LoopCurveKey {
    segments
        .iter()
        .map(|segment| {
            let s = segment.start();
            let e = segment.end();
            [s[0].to_bits(), s[1].to_bits(), e[0].to_bits(), e[1].to_bits()]
        })
        .collect()
}

fn loop_curve_registry() -> &'static RwLock<HashMap<LoopCurveKey, ProfileCurve>> {
    static REGISTRY: OnceLock<RwLock<HashMap<LoopCurveKey, ProfileCurve>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

fn register_loop_curve(segments: &[ProfileSegment], curve: ProfileCurve) {
    if let Ok(mut map) = loop_curve_registry().write() {
        map.insert(loop_curve_key(segments), curve);
    }
}

fn curve_for_segments(segments: &[ProfileSegment]) -> Option<ProfileCurve> {
    loop_curve_registry()
        .read()
        .ok()
        .and_then(|map| map.get(&loop_curve_key(segments)).cloned())
}

#[derive(Clone, Debug)]
pub struct ProfileLoop {
    pub segments: Vec<ProfileSegment>,
}

impl ProfileLoop {
    /// Return the exact retained parametric curve for this loop if it was parsed from
    /// a `bezier` or `bspline` profile.
    pub fn curve(&self) -> Option<ProfileCurve> {
        curve_for_segments(&self.segments)
    }

    fn boundary_xy_dy(&self, a: u32, q: u32) -> f64 {
        if let Some(curve) = self.curve() {
            return curve.boundary_xy_dy(a, q);
        }
        self.segments
            .iter()
            .map(|segment| segment.boundary_xy_dy(a, q))
            .sum()
    }

    fn signed_area(&self) -> f64 {
        self.boundary_xy_dy(1, 0)
    }

    fn reverse(&mut self) {
        let curve = self.curve();
        self.segments = self
            .segments
            .iter()
            .rev()
            .map(ProfileSegment::reversed)
            .collect();
        if let Some(curve) = curve {
            register_loop_curve(&self.segments, curve.reversed());
        }
    }

    fn ensure_orientation(&mut self, counter_clockwise: bool) {
        let area = self.signed_area();
        if (counter_clockwise && area < 0.0) || (!counter_clockwise && area > 0.0) {
            self.reverse();
        }
    }

    pub fn length(&self) -> f64 {
        if let Some(curve) = self.curve() {
            return curve.loop_length();
        }
        self.segments.iter().map(ProfileSegment::length).sum()
    }

    pub fn curved_length(&self) -> f64 {
        if let Some(curve) = self.curve() {
            return curve.arc_length();
        }
        self.segments
            .iter()
            .filter(|segment| segment.is_arc())
            .map(ProfileSegment::length)
            .sum()
    }

    pub fn support(&self, direction: [f64; 2]) -> f64 {
        self.segments
            .iter()
            .map(|segment| segment.support(direction))
            .fold(f64::NEG_INFINITY, f64::max)
    }

    pub fn bounds(&self) -> ([f64; 2], [f64; 2]) {
        let max = [self.support([1.0, 0.0]), self.support([0.0, 1.0])];
        let min = [-self.support([-1.0, 0.0]), -self.support([0.0, -1.0])];
        (min, max)
    }
}

impl ProfileSegment {
    fn support_min(&self, direction: [f64; 2]) -> f64 {
        -self.support([-direction[0], -direction[1]])
    }
}

/// Exact area moments of a 2D profile region (outer minus holes).
#[derive(Clone, Copy, Debug, Default)]
pub struct ProfileMoments {
    pub area: f64,
    pub qx: f64,
    pub qy: f64,
    pub ixx: f64,
    pub iyy: f64,
    pub ixy: f64,
    pub m30: f64,
    pub m12: f64,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub outer: ProfileLoop,
    pub holes: Vec<ProfileLoop>,
}

impl Profile {
    pub fn parse(value: &Value, feature_id: &str) -> Result<Self, WorkerError> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid(feature_id, "profile must be an object"))?;
        let mut outer = parse_loop(object, feature_id)?;
        outer.ensure_orientation(true);
        if outer.segments.is_empty() {
            return Err(invalid(feature_id, "profile has no boundary"));
        }
        if outer.signed_area() <= 1.0e-9 {
            return Err(invalid(feature_id, "profile encloses no area"));
        }
        let mut holes = Vec::new();
        if let Some(value) = object.get("holes") {
            let items = value
                .as_array()
                .ok_or_else(|| invalid(feature_id, "profile holes must be an array"))?;
            if items.len() > 32 {
                return Err(invalid(
                    feature_id,
                    "profile supports at most 32 inner loops",
                ));
            }
            for hole in items {
                let hole_object = hole
                    .as_object()
                    .ok_or_else(|| invalid(feature_id, "profile hole must be an object"))?;
                if hole_object
                    .get("holes")
                    .and_then(Value::as_array)
                    .is_some_and(|nested| !nested.is_empty())
                {
                    return Err(invalid(
                        feature_id,
                        "profile hole cannot contain further loops",
                    ));
                }
                let mut loop_value = parse_loop(hole_object, feature_id)?;
                loop_value.ensure_orientation(false);
                if loop_value.signed_area().abs() <= 1.0e-9 {
                    return Err(invalid(feature_id, "profile hole encloses no area"));
                }
                holes.push(loop_value);
            }
        }
        Ok(Self { outer, holes })
    }

    pub fn loops(&self) -> impl Iterator<Item = (&ProfileLoop, bool)> {
        std::iter::once((&self.outer, false)).chain(self.holes.iter().map(|hole| (hole, true)))
    }

    pub fn segment_count(&self) -> usize {
        self.loops()
            .map(|(loop_value, _)| loop_value.segments.len())
            .sum()
    }

    pub fn area(&self) -> f64 {
        self.moments().area
    }

    pub fn perimeter(&self) -> f64 {
        self.loops()
            .map(|(loop_value, _)| loop_value.length())
            .sum()
    }

    pub fn curved_perimeter(&self) -> f64 {
        self.loops()
            .map(|(loop_value, _)| loop_value.curved_length())
            .sum()
    }

    pub fn centroid(&self) -> [f64; 2] {
        let moments = self.moments();
        if moments.area.abs() <= 1.0e-15 {
            [0.0, 0.0]
        } else {
            [moments.qx / moments.area, moments.qy / moments.area]
        }
    }

    fn boundary_xy_dy(&self, a: u32, q: u32) -> f64 {
        self.loops()
            .map(|(loop_value, _)| loop_value.boundary_xy_dy(a, q))
            .sum()
    }

    fn moment(&self, p: u32, q: u32) -> f64 {
        self.boundary_xy_dy(p + 1, q) / (p + 1) as f64
    }

    pub fn moments(&self) -> ProfileMoments {
        ProfileMoments {
            area: self.moment(0, 0),
            qx: self.moment(1, 0),
            qy: self.moment(0, 1),
            ixx: self.moment(2, 0),
            iyy: self.moment(0, 2),
            ixy: self.moment(1, 1),
            m30: self.moment(3, 0),
            m12: self.moment(1, 2),
        }
    }

    pub fn bounds_2d(&self) -> ([f64; 2], [f64; 2]) {
        self.outer.bounds()
    }

    pub fn support(&self, direction: [f64; 2]) -> f64 {
        self.outer.support(direction)
    }

    pub fn support_min(&self, direction: [f64; 2]) -> f64 {
        -self.outer.support([-direction[0], -direction[1]])
    }

    pub fn sampled_loops(&self, deflection: f64) -> Vec<SampledLoop> {
        self.loops()
            .map(|(loop_value, is_hole)| {
                let mut segment_samples = Vec::with_capacity(loop_value.segments.len());
                let mut points = Vec::new();
                for segment in &loop_value.segments {
                    let samples = segment.sample_points(deflection);
                    for point in samples.iter().take(samples.len().saturating_sub(1)) {
                        let duplicate = points.last().is_some_and(|last: &[f64; 2]| {
                            (last[0] - point[0]).abs() <= 1.0e-12
                                && (last[1] - point[1]).abs() <= 1.0e-12
                        });
                        if !duplicate {
                            points.push(*point);
                        }
                    }
                    segment_samples.push(samples);
                }
                if points.len() > 1 {
                    let first = points[0];
                    let last = *points.last().unwrap();
                    if (first[0] - last[0]).abs() <= 1.0e-12
                        && (first[1] - last[1]).abs() <= 1.0e-12
                    {
                        points.pop();
                    }
                }
                SampledLoop {
                    is_hole,
                    points,
                    segment_samples,
                }
            })
            .collect()
    }

    pub fn fingerprint_json(&self) -> Value {
        let loop_json = |loop_value: &ProfileLoop| -> Value {
            json!(
                loop_value
                    .segments
                    .iter()
                    .map(|segment| match segment {
                        ProfileSegment::Line { start, end } => json!({"line": [start, end]}),
                        ProfileSegment::Arc {
                            center,
                            radius,
                            start_angle,
                            sweep,
                            ..
                        } => json!({"arc": [center, radius, start_angle, sweep]}),
                    })
                    .collect::<Vec<_>>()
            )
        };
        json!({
            "outer": loop_json(&self.outer),
            "holes": self.holes.iter().map(loop_json).collect::<Vec<_>>(),
        })
    }
}

pub struct SampledLoop {
    pub is_hole: bool,
    pub points: Vec<[f64; 2]>,
    pub segment_samples: Vec<Vec<[f64; 2]>>,
}

fn circle_through(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<([f64; 2], f64)> {
    let determinant = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if determinant.abs() <= 1.0e-12 {
        return None;
    }
    let a2 = a[0] * a[0] + a[1] * a[1];
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    let center = [
        (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / determinant,
        (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / determinant,
    ];
    let radius = ((a[0] - center[0]).powi(2) + (a[1] - center[1]).powi(2)).sqrt();
    Some((center, radius))
}

fn arc_sweep(center: [f64; 2], start: [f64; 2], mid: [f64; 2], end: [f64; 2]) -> (f64, f64) {
    let angle = |point: [f64; 2]| (point[1] - center[1]).atan2(point[0] - center[0]);
    let a = angle(start);
    let m = angle(mid);
    let b = angle(end);
    let cross_value =
        (end[0] - start[0]) * (mid[1] - start[1]) - (end[1] - start[1]) * (mid[0] - start[0]);
    let normalized = |value: f64| value.rem_euclid(TAU);
    let mut sweep = normalized(b - a);
    if cross_value >= 0.0 {
        if sweep == 0.0 {
            sweep = TAU;
        }
        let mid_sweep = normalized(m - a);
        if mid_sweep > sweep {
            // The mid point is not on the counter-clockwise arc: the arc runs
            // clockwise the other way round.
            sweep -= TAU;
        }
    } else {
        sweep = -normalized(a - b);
        if sweep == 0.0 {
            sweep = -TAU;
        }
        let mid_sweep = normalized(a - m);
        if mid_sweep > -sweep {
            sweep = TAU + sweep;
        }
    }
    (a, sweep)
}

fn curve_points(
    profile: &serde_json::Map<String, Value>,
    feature_id: &str,
    what: &str,
) -> Result<Vec<[f64; 2]>, WorkerError> {
    let items = profile
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(feature_id, format!("{what} profile needs points")))?;
    let mut points = Vec::with_capacity(items.len());
    for item in items {
        points.push(point2(item, feature_id, &format!("{what} point"))?);
    }
    Ok(points)
}

fn points_close(a: [f64; 2], b: [f64; 2]) -> bool {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy <= 1.0e-12
}

fn points_identical(a: [f64; 2], b: [f64; 2]) -> bool {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy <= 1.0e-18
}

fn boolean_field(
    profile: &serde_json::Map<String, Value>,
    name: &str,
    default: bool,
    feature_id: &str,
    what: &str,
) -> Result<bool, WorkerError> {
    match profile.get(name) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid(
            feature_id,
            format!("{what} {name} must be a boolean"),
        )),
    }
}

/// A Bezier curve evaluated by de Casteljau's algorithm.
fn eval_bezier(points: &[[f64; 2]], t: f64) -> [f64; 2] {
    let mut work = points.to_vec();
    for level in (1..work.len()).rev() {
        for index in 0..level {
            let a = work[index];
            let b = work[index + 1];
            work[index] = [
                a[0] * (1.0 - t) + b[0] * t,
                a[1] * (1.0 - t) + b[1] * t,
            ];
        }
    }
    work[0]
}

fn eval_bezier_derivative(points: &[[f64; 2]], t: f64) -> [f64; 2] {
    if points.len() < 2 {
        return [0.0, 0.0];
    }
    let degree = (points.len() - 1) as f64;
    let diffs: Vec<[f64; 2]> = points
        .windows(2)
        .map(|pair| [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]])
        .collect();
    let d = eval_bezier(&diffs, t);
    [degree * d[0], degree * d[1]]
}

fn bspline_span(num_ctrl: usize, degree: usize, u: f64, knots: &[f64]) -> usize {
    let last = num_ctrl - 1;
    if u >= knots[num_ctrl] {
        return last;
    }
    if u <= knots[degree] {
        return degree.min(last);
    }
    let mut low = degree;
    let mut high = num_ctrl;
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid.min(last)
}

/// Evaluate one B-spline point with de Boor's algorithm.
fn eval_bspline(control: &[[f64; 2]], knots: &[f64], degree: usize, u: f64) -> [f64; 2] {
    if control.len() == 1 || degree == 0 {
        return control[0];
    }
    let p = degree;
    let span = bspline_span(control.len(), p, u, knots);
    let mut d: Vec<[f64; 2]> = (0..=p)
        .map(|j| control[span - p + j])
        .collect();
    for r in 1..=p {
        for j in (r..=p).rev() {
            let i = span - p + j;
            let denom = knots[i + p + 1 - r] - knots[i];
            let alpha = if denom.abs() <= 1.0e-15 {
                0.0
            } else {
                (u - knots[i]) / denom
            };
            d[j] = [
                d[j - 1][0] * (1.0 - alpha) + d[j][0] * alpha,
                d[j - 1][1] * (1.0 - alpha) + d[j][1] * alpha,
            ];
        }
    }
    d[p]
}

fn eval_bspline_derivative(
    control: &[[f64; 2]],
    knots: &[f64],
    degree: usize,
    u: f64,
) -> [f64; 2] {
    if degree == 0 || control.len() < 2 {
        return [0.0, 0.0];
    }
    let p = degree;
    let q_points: Vec<[f64; 2]> = (0..control.len() - 1)
        .map(|i| {
            let denom = knots[i + p + 1] - knots[i + 1];
            if denom.abs() <= 1.0e-15 {
                [0.0, 0.0]
            } else {
                let scale = p as f64 / denom;
                [
                    scale * (control[i + 1][0] - control[i][0]),
                    scale * (control[i + 1][1] - control[i][1]),
                ]
            }
        })
        .collect();
    let q_knots = &knots[1..knots.len() - 1];
    eval_bspline(&q_points, q_knots, p - 1, u)
}

fn clamped_bspline_knots(count: usize, degree: usize) -> Vec<f64> {
    let mut knots = vec![1.0; count + degree + 1];
    let interior = count.saturating_sub(degree + 1);
    for slot in knots.iter_mut().take(degree + 1) {
        *slot = 0.0;
    }
    for index in 0..interior {
        knots[degree + 1 + index] = (index + 1) as f64 / (interior + 1) as f64;
    }
    knots
}

fn polygon_loop_from_points(
    mut points: Vec<[f64; 2]>,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let mut cleaned: Vec<[f64; 2]> = Vec::with_capacity(points.len());
    for point in points.drain(..) {
        if cleaned
            .last()
            .is_none_or(|last| !points_identical(*last, point))
        {
            cleaned.push(point);
        }
    }
    while cleaned.len() > 1 && points_identical(cleaned[0], *cleaned.last().unwrap()) {
        cleaned.pop();
    }
    if cleaned.len() < 3 {
        return Err(invalid(feature_id, "profile encloses no area"));
    }
    let count = cleaned.len();
    let segments = (0..count)
        .map(|index| ProfileSegment::Line {
            start: cleaned[index],
            end: cleaned[(index + 1) % count],
        })
        .collect();
    Ok(ProfileLoop { segments })
}

fn parse_bezier_loop(
    profile: &serde_json::Map<String, Value>,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let points = curve_points(profile, feature_id, "bezier")?;
    if !(2..=64).contains(&points.len()) {
        return Err(invalid(
            feature_id,
            "bezier profile needs 2 to 64 control points",
        ));
    }
    let closed = boolean_field(profile, "closed", true, feature_id, "bezier")?;
    let first = points[0];
    let last = *points.last().unwrap();
    if !closed && !points_close(first, last) {
        return Err(invalid(
            feature_id,
            "bezier profile is open; set closed or repeat the first point",
        ));
    }
    let degree = points.len() - 1;
    let segments = (degree * 16).clamp(32, 256);
    let sampled: Vec<[f64; 2]> = (0..=segments)
        .map(|index| eval_bezier(&points, index as f64 / segments as f64))
        .collect();
    let loop_value = polygon_loop_from_points(sampled, feature_id)?;
    register_loop_curve(
        &loop_value.segments,
        ProfileCurve::Bezier {
            control_points: points,
            closed,
        },
    );
    Ok(loop_value)
}

fn parse_bspline_loop(
    profile: &serde_json::Map<String, Value>,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let mut points = curve_points(profile, feature_id, "bspline")?;
    if !(3..=128).contains(&points.len()) {
        return Err(invalid(
            feature_id,
            "bspline profile needs 3 to 128 points",
        ));
    }
    let degree = match profile.get("degree") {
        None => 3usize,
        Some(value) => {
            let value = value
                .as_f64()
                .filter(|degree| {
                    degree.is_finite() && degree.fract() == 0.0 && (2.0..=3.0).contains(degree)
                })
                .ok_or_else(|| invalid(feature_id, "bspline degree must be 2 or 3"))?;
            value as usize
        }
    };
    let periodic = boolean_field(profile, "periodic", false, feature_id, "bspline")?;
    let closed = boolean_field(profile, "closed", true, feature_id, "bspline")?;
    if periodic && !closed {
        return Err(invalid(
            feature_id,
            "periodic bspline profile cannot be open",
        ));
    }
    if periodic && points.len() > 3 && points_close(points[0], *points.last().unwrap()) {
        points.pop();
    }
    let first = points[0];
    let last = *points.last().unwrap();
    if !periodic && !closed && !points_close(first, last) {
        return Err(invalid(
            feature_id,
            "bspline profile is open; set closed, periodic or repeat the first point",
        ));
    }
    let count = points.len();
    let degree = degree.min(count - 1);
    if periodic {
        let extended: Vec<[f64; 2]> = (0..count + 2 * degree)
            .map(|index| {
                let source = (index as isize - degree as isize)
                    .rem_euclid(count as isize) as usize;
                points[source]
            })
            .collect();
        let num_ctrl = extended.len();
        let knots: Vec<f64> = (0..=num_ctrl + degree).map(|i| i as f64).collect();
        let total = (count * 16).clamp(64, 1024);
        let sampled: Vec<[f64; 2]> = (0..total)
            .map(|index| {
                let t = degree as f64
                    + (index as f64 / total as f64) * count as f64;
                eval_bspline(&extended, &knots, degree, t)
            })
            .collect();
        let loop_value = polygon_loop_from_points(sampled, feature_id)?;
        register_loop_curve(
            &loop_value.segments,
            ProfileCurve::BSpline {
                degree,
                knots,
                control_points: extended,
                closed,
                periodic: true,
            },
        );
        Ok(loop_value)
    } else {
        let knots = clamped_bspline_knots(count, degree);
        let spans = count - degree;
        let total = (spans * 16).clamp(32, 1024);
        let sampled: Vec<[f64; 2]> = (0..=total)
            .map(|index| {
                eval_bspline(
                    &points,
                    &knots,
                    degree,
                    index as f64 / total as f64,
                )
            })
            .collect();
        let loop_value = polygon_loop_from_points(sampled, feature_id)?;
        register_loop_curve(
            &loop_value.segments,
            ProfileCurve::BSpline {
                degree,
                knots,
                control_points: points,
                closed,
                periodic: false,
            },
        );
        Ok(loop_value)
    }
}

fn parse_loop(
    profile: &serde_json::Map<String, Value>,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let kind = profile
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(feature_id, "profile needs a kind"))?;
    let center = center_of(profile, feature_id)?;
    match kind {
        "rectangle" => {
            let size = profile
                .get("size")
                .and_then(Value::as_array)
                .filter(|items| items.len() == 2)
                .ok_or_else(|| {
                    invalid(feature_id, "rectangle profile needs size [width, height]")
                })?;
            let width = finite_number(&size[0], feature_id, "rectangle width")?;
            let height = finite_number(&size[1], feature_id, "rectangle height")?;
            if width <= 0.0 || height <= 0.0 {
                return Err(invalid(feature_id, "rectangle dimensions must be positive"));
            }
            let half = [width * 0.5, height * 0.5];
            let corners = [
                [center[0] - half[0], center[1] - half[1]],
                [center[0] + half[0], center[1] - half[1]],
                [center[0] + half[0], center[1] + half[1]],
                [center[0] - half[0], center[1] + half[1]],
            ];
            let segments = (0..4)
                .map(|index| ProfileSegment::Line {
                    start: corners[index],
                    end: corners[(index + 1) % 4],
                })
                .collect();
            Ok(ProfileLoop { segments })
        }
        "circle" => {
            let diameter = finite_number(
                profile
                    .get("diameter")
                    .ok_or_else(|| invalid(feature_id, "circle profile needs diameter"))?,
                feature_id,
                "circle diameter",
            )?;
            if diameter <= 0.0 {
                return Err(invalid(feature_id, "circle diameter must be positive"));
            }
            let radius = diameter * 0.5;
            let start = [center[0] + radius, center[1]];
            Ok(ProfileLoop {
                segments: vec![ProfileSegment::Arc {
                    center,
                    radius,
                    start_angle: 0.0,
                    sweep: TAU,
                    start,
                    end: start,
                }],
            })
        }
        "slot" => {
            let length = finite_number(
                profile
                    .get("length")
                    .ok_or_else(|| invalid(feature_id, "slot profile needs length"))?,
                feature_id,
                "slot length",
            )?;
            let width = finite_number(
                profile
                    .get("width")
                    .ok_or_else(|| invalid(feature_id, "slot profile needs width"))?,
                feature_id,
                "slot width",
            )?;
            if length <= 0.0 || width <= 0.0 || length < width {
                return Err(invalid(feature_id, "slot needs length >= width > 0"));
            }
            let radius = width * 0.5;
            let half = (length - width) * 0.5;
            let left = [center[0] - half, center[1]];
            let right = [center[0] + half, center[1]];
            let left_bottom = [left[0], center[1] - radius];
            let right_bottom = [right[0], center[1] - radius];
            let right_top = [right[0], center[1] + radius];
            let left_top = [left[0], center[1] + radius];
            Ok(ProfileLoop {
                segments: vec![
                    ProfileSegment::Line {
                        start: left_bottom,
                        end: right_bottom,
                    },
                    ProfileSegment::Arc {
                        center: right,
                        radius,
                        start_angle: -std::f64::consts::FRAC_PI_2,
                        sweep: std::f64::consts::PI,
                        start: right_bottom,
                        end: right_top,
                    },
                    ProfileSegment::Line {
                        start: right_top,
                        end: left_top,
                    },
                    ProfileSegment::Arc {
                        center: left,
                        radius,
                        start_angle: std::f64::consts::FRAC_PI_2,
                        sweep: std::f64::consts::PI,
                        start: left_top,
                        end: left_bottom,
                    },
                ],
            })
        }
        "polygon" => {
            let points_value = profile
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(feature_id, "polygon profile needs points"))?;
            if !(3..=4096).contains(&points_value.len()) {
                return Err(invalid(
                    feature_id,
                    "polygon profile needs 3 to 4096 points",
                ));
            }
            let mut points = Vec::with_capacity(points_value.len());
            for point in points_value {
                points.push(point2(point, feature_id, "polygon point")?);
            }
            let bulges: Vec<f64> = match profile.get("bulges") {
                None | Some(Value::Null) => vec![0.0; points.len()],
                Some(value) => {
                    let items = value
                        .as_array()
                        .ok_or_else(|| invalid(feature_id, "polygon bulges must be an array"))?;
                    if items.len() != points.len() {
                        return Err(invalid(
                            feature_id,
                            "polygon bulges must match the point count",
                        ));
                    }
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let bulge = finite_number(item, feature_id, "polygon bulge")?;
                        if bulge.abs() > 1.0e3 {
                            return Err(invalid(feature_id, "polygon bulge is out of range"));
                        }
                        out.push(bulge);
                    }
                    out
                }
            };
            let mut segments = Vec::with_capacity(points.len());
            for index in 0..points.len() {
                let start = points[index];
                let end = points[(index + 1) % points.len()];
                let bulge = bulges[index];
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let chord = (dx * dx + dy * dy).sqrt();
                if chord <= 1.0e-9 {
                    if bulge.abs() <= 1.0e-12 {
                        return Err(invalid(
                            feature_id,
                            "polygon profile has a zero-length segment",
                        ));
                    }
                    return Err(invalid(
                        feature_id,
                        "polygon profile has a zero-length arc segment",
                    ));
                }
                if bulge.abs() <= 1.0e-12 {
                    segments.push(ProfileSegment::Line { start, end });
                    continue;
                }
                let mid = [
                    (start[0] + end[0]) * 0.5 - dy * bulge * 0.5,
                    (start[1] + end[1]) * 0.5 + dx * bulge * 0.5,
                ];
                let (center, radius) = circle_through(start, mid, end).ok_or_else(|| {
                    invalid(feature_id, "polygon profile has a degenerate arc segment")
                })?;
                let (start_angle, sweep) = arc_sweep(center, start, mid, end);
                segments.push(ProfileSegment::Arc {
                    center,
                    radius,
                    start_angle,
                    sweep,
                    start,
                    end,
                });
            }
            Ok(ProfileLoop { segments })
        }
        "bezier" => parse_bezier_loop(profile, feature_id),
        "bspline" => parse_bspline_loop(profile, feature_id),
        other => Err(invalid(
            feature_id,
            format!("unsupported profile kind `{other}`"),
        )),
    }
}

/// 3D edge curve generated by extruding or revolving a profile.
#[derive(Clone, Debug)]
pub enum EdgeGeometry3D {
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    Arc {
        center: [f64; 3],
        e1: [f64; 3],
        e2: [f64; 3],
        radius: f64,
        start_angle: f64,
        sweep: f64,
    },
}

impl EdgeGeometry3D {
    pub fn type_code(&self) -> u32 {
        match self {
            Self::Line { .. } => CURVE_LINE,
            Self::Arc { .. } => CURVE_CIRCLE,
        }
    }

    pub fn curve_type(&self) -> &'static str {
        match self {
            Self::Line { .. } => "LINE",
            Self::Arc { .. } => "CIRCLE",
        }
    }

    pub fn length(&self) -> f64 {
        match self {
            Self::Line { start, end } => distance(*start, *end),
            Self::Arc { radius, sweep, .. } => radius * sweep.abs(),
        }
    }

    pub fn center(&self) -> [f64; 3] {
        match self {
            Self::Line { start, end } => scale(add(*start, *end), 0.5),
            Self::Arc { center, .. } => *center,
        }
    }

    pub fn radius(&self) -> Option<f64> {
        match self {
            Self::Arc { radius, .. } => Some(*radius),
            Self::Line { .. } => None,
        }
    }

    pub fn arc_point(&self, t: f64) -> [f64; 3] {
        match self {
            Self::Line { start, end } => add(*start, scale(sub(*end, *start), t)),
            Self::Arc {
                center,
                e1,
                e2,
                radius,
                start_angle,
                sweep,
            } => {
                let angle = start_angle + sweep * t;
                let (sin, cos) = angle.sin_cos();
                add(
                    *center,
                    add(scale(*e1, radius * cos), scale(*e2, radius * sin)),
                )
            }
        }
    }

    pub fn rotate(&self, rotation: Mat3) -> Self {
        match self {
            Self::Line { start, end } => Self::Line {
                start: rotation.mul_vec(*start),
                end: rotation.mul_vec(*end),
            },
            Self::Arc {
                center,
                e1,
                e2,
                radius,
                start_angle,
                sweep,
            } => Self::Arc {
                center: rotation.mul_vec(*center),
                e1: rotation.mul_vec(*e1),
                e2: rotation.mul_vec(*e2),
                radius: *radius,
                start_angle: *start_angle,
                sweep: *sweep,
            },
        }
    }

    pub fn support_rotated(&self, rotation: Mat3, direction: [f64; 3]) -> f64 {
        match self {
            Self::Line { start, end } => {
                dot(rotation.mul_vec(*start), direction).max(dot(rotation.mul_vec(*end), direction))
            }
            Self::Arc {
                center,
                e1,
                e2,
                radius,
                start_angle,
                sweep,
            } => {
                let center_rot = rotation.mul_vec(*center);
                let e1_rot = rotation.mul_vec(*e1);
                let e2_rot = rotation.mul_vec(*e2);
                let base = dot(center_rot, direction);
                let a = dot(e1_rot, direction) * radius;
                let b = dot(e2_rot, direction) * radius;
                let amplitude = (a * a + b * b).sqrt();
                let phase = b.atan2(a);
                if angle_in_sweep(phase, *start_angle, *sweep) {
                    base + amplitude
                } else {
                    let start = angle_point(*center, *e1, *e2, *radius, *start_angle);
                    let end = angle_point(*center, *e1, *e2, *radius, *start_angle + *sweep);
                    dot(rotation.mul_vec(start), direction)
                        .max(dot(rotation.mul_vec(end), direction))
                }
            }
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for (index, axis) in axes.iter().enumerate() {
            let negated = [-axis[0], -axis[1], -axis[2]];
            max[index] = self.support_rotated(rotation, *axis);
            min[index] = -self.support_rotated(rotation, negated);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn polyline_rotated(&self, rotation: Mat3, deflection: f64) -> Vec<[f64; 3]> {
        match self {
            Self::Line { start, end } => {
                vec![rotation.mul_vec(*start), rotation.mul_vec(*end)]
            }
            Self::Arc { radius, sweep, .. } => {
                let steps = arc_steps_for(*radius, *sweep, deflection);
                (0..=steps)
                    .map(|index| rotation.mul_vec(self.arc_point(index as f64 / steps as f64)))
                    .collect()
            }
        }
    }
}

fn angle_point(center: [f64; 3], e1: [f64; 3], e2: [f64; 3], radius: f64, angle: f64) -> [f64; 3] {
    let (sin, cos) = angle.sin_cos();
    add(
        center,
        add(scale(e1, radius * cos), scale(e2, radius * sin)),
    )
}

/// Apply a basis matrix with columns `(u, v, d)` to a centroidal inertia
/// tensor expressed in that local basis.
fn inertia_to_world(local: [[f64; 3]; 3], u: [f64; 3], v: [f64; 3], d: [f64; 3]) -> [[f64; 3]; 3] {
    let q = [[u[0], v[0], d[0]], [u[1], v[1], d[1]], [u[2], v[2], d[2]]];
    let mut out = [[0.0; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            let mut value = 0.0;
            for i in 0..3 {
                for j in 0..3 {
                    value += q[row][i] * local[i][j] * q[col][j];
                }
            }
            out[row][col] = value;
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct ExtrudeShape {
    pub profile: Profile,
    pub at: [f64; 3],
    pub axis: Axis,
    pub height: f64,
    pub start_offset: f64,
    pub feature_id: String,
}

impl ExtrudeShape {
    pub fn new(
        profile: Profile,
        at: [f64; 3],
        axis: Axis,
        height: f64,
        symmetric: bool,
        feature_id: &str,
    ) -> Self {
        Self {
            profile,
            at,
            axis,
            height,
            start_offset: if symmetric { -height * 0.5 } else { 0.0 },
            feature_id: feature_id.to_owned(),
        }
    }

    pub fn frame(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        match self.axis {
            Axis::Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Axis::NegZ => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
            Axis::X => ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
            Axis::NegX => ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
            Axis::Y => ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
            Axis::NegY => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
        }
    }

    pub fn s_range(&self) -> (f64, f64) {
        (self.start_offset, self.start_offset + self.height)
    }

    pub fn map_point(&self, uv: [f64; 2], s: f64) -> [f64; 3] {
        let (u, v, d) = self.frame();
        add(
            self.at,
            add(add(scale(u, uv[0]), scale(v, uv[1])), scale(d, s)),
        )
    }

    pub fn volume(&self) -> f64 {
        self.profile.area() * self.height
    }

    pub fn area(&self) -> f64 {
        2.0 * self.profile.area() + self.profile.perimeter() * self.height
    }

    pub fn mass_properties(&self) -> MassProperties {
        let moments = self.profile.moments();
        let area = moments.area;
        let cu = moments.qx / area;
        let cv = moments.qy / area;
        let h = self.height;
        let (s0, s1) = self.s_range();
        let sm = 0.5 * (s0 + s1);
        let volume = area * h;
        let (u, v, d) = self.frame();
        let centroid = add(self.at, add(add(scale(u, cu), scale(v, cv)), scale(d, sm)));
        let cuu = h * (moments.ixx - area * cu * cu);
        let cvv = h * (moments.iyy - area * cv * cv);
        let cuv = h * (moments.ixy - area * cu * cv);
        let cww = area * h * h * h / 12.0;
        let local = [
            [cvv + cww, -cuv, 0.0],
            [-cuv, cuu + cww, 0.0],
            [0.0, 0.0, cuu + cvv],
        ];
        MassProperties {
            volume,
            area: self.area(),
            centroid,
            inertia: inertia_to_world(local, u, v, d),
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let (u, v, d) = self.frame();
        let rot = |vector: [f64; 3]| rotation.mul_vec(vector);
        let ur = rot(u);
        let vr = rot(v);
        let dr = rot(d);
        let atr = rot(self.at);
        let (s0, s1) = self.s_range();
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for index in 0..3 {
            let direction = [ur[index], vr[index]];
            let axial = [s0 * dr[index], s1 * dr[index]];
            let low_axial = axial[0].min(axial[1]);
            let high_axial = axial[0].max(axial[1]);
            max[index] = atr[index] + self.profile.support(direction) + high_axial;
            min[index] = atr[index] + self.profile.support_min(direction) + low_axial;
        }
        Bounds::from_min_max(min, max)
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "extrude",
            "profile": self.profile.fingerprint_json(),
            "at": self.at,
            "axis": self.axis.as_str(),
            "height": self.height,
            "symmetric": self.start_offset.abs() > 0.0,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        2 + self.profile.segment_count()
    }

    fn cap_info(&self, index: usize) -> FaceInfo {
        let (_, _, d) = self.frame();
        let area = self.profile.area();
        let perimeter = self.profile.perimeter();
        let curved = self.profile.curved_perimeter();
        let centroid = self.profile.centroid();
        let (s, normal) = if index == 0 {
            (self.start_offset, scale(d, -1.0))
        } else {
            (self.start_offset + self.height, d)
        };
        FaceInfo {
            surface_type: "PLANE",
            type_code: SURFACE_PLANE,
            area,
            perimeter,
            curved_perimeter: curved,
            center: self.map_point(centroid, s),
            normal: Some(normal),
            radius: None,
            bottom_radius: None,
            top_radius: None,
        }
    }

    fn side_segment(&self, index: usize) -> Option<(&ProfileSegment, bool)> {
        let mut remaining = index;
        for (loop_value, is_hole) in self.profile.loops() {
            if remaining < loop_value.segments.len() {
                return Some((&loop_value.segments[remaining], is_hole));
            }
            remaining -= loop_value.segments.len();
        }
        None
    }

    fn side_face_index(segment_index: usize) -> usize {
        2 + segment_index
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        if index < 2 {
            return self.cap_info(index);
        }
        let (segment, _) = self
            .side_segment(index - 2)
            .expect("face index within range");
        let (u, v, d) = self.frame();
        let s0 = self.start_offset;
        let s1 = self.start_offset + self.height;
        let sm = 0.5 * (s0 + s1);
        match segment {
            ProfileSegment::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dx * dx + dy * dy).sqrt();
                let normal2 = [dy / length, -dx / length];
                let normal = normalize(add(scale(u, normal2[0]), scale(v, normal2[1])));
                let mid = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5];
                FaceInfo {
                    surface_type: "PLANE",
                    type_code: SURFACE_PLANE,
                    area: length * self.height,
                    perimeter: 2.0 * (length + self.height),
                    curved_perimeter: 0.0,
                    center: self.map_point(mid, sm),
                    normal: Some(normal),
                    radius: None,
                    bottom_radius: None,
                    top_radius: None,
                }
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let length = radius * sweep.abs();
                let full = segment.is_full_circle();
                let perimeter = if full {
                    2.0 * length
                } else {
                    2.0 * length + 2.0 * self.height
                };
                let center_uv = if full {
                    *center
                } else {
                    // Centroid of a circular arc: average of (cos, sin) over
                    // [start_angle, start_angle + sweep].
                    let avg_cos =
                        ((start_angle + sweep).sin() - start_angle.sin()) / sweep;
                    let avg_sin =
                        (start_angle.cos() - (start_angle + sweep).cos()) / sweep;
                    [center[0] + radius * avg_cos, center[1] + radius * avg_sin]
                };
                let _ = d;
                FaceInfo {
                    surface_type: "CYLINDER",
                    type_code: SURFACE_CYLINDER,
                    area: length * self.height,
                    perimeter,
                    curved_perimeter: 2.0 * length,
                    center: self.map_point(center_uv, sm),
                    normal: None,
                    radius: Some(*radius),
                    bottom_radius: None,
                    top_radius: None,
                }
            }
        }
    }

    pub fn supports_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let (u, v, d) = self.frame();
        let (s0, s1) = self.s_range();
        let direction2 = [dot(direction, u), dot(direction, v)];
        let axial_dot = dot(direction, d);
        let s = if axial_dot >= 0.0 { s1 } else { s0 };
        let uv = support_point_2d(&self.profile.outer, direction2);
        add(
            self.at,
            add(add(scale(u, uv[0]), scale(v, uv[1])), scale(d, s)),
        )
    }

    pub fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        let (u, v, _) = self.frame();
        let s0 = self.start_offset;
        let s1 = self.start_offset + self.height;
        let mut edges = Vec::new();
        for (loop_value, _) in self.profile.loops() {
            for segment in &loop_value.segments {
                for s in [s0, s1] {
                    edges.push(match segment {
                        ProfileSegment::Line { start, end } => EdgeGeometry3D::Line {
                            start: self.map_point(*start, s),
                            end: self.map_point(*end, s),
                        },
                        ProfileSegment::Arc {
                            center,
                            radius,
                            start_angle,
                            sweep,
                            ..
                        } => EdgeGeometry3D::Arc {
                            center: self.map_point(*center, s),
                            e1: u,
                            e2: v,
                            radius: *radius,
                            start_angle: *start_angle,
                            sweep: *sweep,
                        },
                    });
                }
            }
        }
        for (loop_value, _) in self.profile.loops() {
            if loop_value.segments.len() == 1 && loop_value.segments[0].is_full_circle() {
                continue;
            }
            for segment in &loop_value.segments {
                let point = segment.start();
                edges.push(EdgeGeometry3D::Line {
                    start: self.map_point(point, s0),
                    end: self.map_point(point, s1),
                });
            }
        }
        edges
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let geometry = self.edge_geometries()[index].clone();
        EdgeInfo {
            curve_type: geometry.curve_type(),
            type_code: geometry.type_code(),
            length: geometry.length(),
            center: geometry.center(),
            radius: geometry.radius(),
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.edge_geometries()[index].rotated_bounds(rotation)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 2 {
            let (u, v, d) = self.frame();
            let s = if index == 0 {
                self.start_offset
            } else {
                self.start_offset + self.height
            };
            let ur = rotation.mul_vec(u);
            let vr = rotation.mul_vec(v);
            let dr = rotation.mul_vec(d);
            let atr = rotation.mul_vec(self.at);
            let mut min = [0.0; 3];
            let mut max = [0.0; 3];
            for axis in 0..3 {
                let direction = [ur[axis], vr[axis]];
                let base = atr[axis] + s * dr[axis];
                max[axis] = base + self.profile.support(direction);
                min[axis] = base + self.profile.support_min(direction);
            }
            return Bounds::from_min_max(min, max);
        }
        let (segment, _) = self
            .side_segment(index - 2)
            .expect("face index within range");
        let (u, v, d) = self.frame();
        let ur = rotation.mul_vec(u);
        let vr = rotation.mul_vec(v);
        let dr = rotation.mul_vec(d);
        let atr = rotation.mul_vec(self.at);
        let (s0, s1) = self.s_range();
        let support2 = |direction: [f64; 2]| segment.support(direction);
        let support2_min = |direction: [f64; 2]| segment.support_min(direction);
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis in 0..3 {
            let direction = [ur[axis], vr[axis]];
            let axial = [s0 * dr[axis], s1 * dr[axis]];
            max[axis] = atr[axis] + support2(direction) + axial[0].max(axial[1]);
            min[axis] = atr[axis] + support2_min(direction) + axial[0].min(axial[1]);
        }
        let _ = d;
        Bounds::from_min_max(min, max)
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = vec![
            (format!("{}/start", self.feature_id), 0usize),
            (format!("{}/end", self.feature_id), 1usize),
        ];
        let (bounds_min, bounds_max) = self.profile.bounds_2d();
        let mut index = 0usize;
        for (loop_value, is_hole) in self.profile.loops() {
            for segment in &loop_value.segments {
                let face = Self::side_face_index(index);
                roles.push((format!("{}/side", self.feature_id), face));
                let interior_line = match segment {
                    ProfileSegment::Line { start, end } => {
                        let dx = end[0] - start[0];
                        let dy = end[1] - start[1];
                        if dx.abs() <= 1.0e-9 {
                            start[0] > bounds_min[0] + TOL_MM && start[0] < bounds_max[0] - TOL_MM
                        } else if dy.abs() <= 1.0e-9 {
                            start[1] > bounds_min[1] + TOL_MM && start[1] < bounds_max[1] - TOL_MM
                        } else {
                            false
                        }
                    }
                    ProfileSegment::Arc { .. } => false,
                };
                if is_hole || interior_line {
                    roles.push((format!("{}/inner", self.feature_id), face));
                }
                index += 1;
            }
        }
        roles
    }
}

fn support_point_2d(loop_value: &ProfileLoop, direction: [f64; 2]) -> [f64; 2] {
    let mut best = [0.0, 0.0];
    let mut best_value = f64::NEG_INFINITY;
    for segment in &loop_value.segments {
        let candidates = match segment {
            ProfileSegment::Line { start, end } => vec![*start, *end],
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => {
                let amplitude = (direction[0] * direction[0] + direction[1] * direction[1]).sqrt();
                let phase = direction[1].atan2(direction[0]);
                if angle_in_sweep(phase, *start_angle, *sweep) && amplitude > 0.0 {
                    vec![[
                        center[0] + radius * (phase.cos()),
                        center[1] + radius * (phase.sin()),
                    ]]
                } else {
                    vec![*start, *end]
                }
            }
        };
        for point in candidates {
            let value = point[0] * direction[0] + point[1] * direction[1];
            if value > best_value {
                best_value = value;
                best = point;
            }
        }
    }
    best
}

#[derive(Clone, Debug)]
pub struct RevolveShape {
    pub profile: Profile,
    pub at: [f64; 3],
    pub axis: Axis,
    pub feature_id: String,
    radial: [f64; 3],
    tangential: [f64; 3],
    axial: [f64; 3],
}

impl RevolveShape {
    pub fn new(
        profile: Profile,
        at: [f64; 3],
        axis: Axis,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let (min, _) = profile.bounds_2d();
        if min[0] < -1.0e-7 {
            return Err(WorkerError::invalid_parameter(
                "profile",
                format!(
                    "Feature `{feature_id}` revolve profile must not cross the axis (min x {:.6})",
                    min[0]
                ),
            )
            .feature(feature_id));
        }
        let axial = axis.direction();
        let radial = match axis {
            Axis::Z | Axis::NegZ | Axis::X | Axis::NegX => [0.0, 1.0, 0.0],
            Axis::Y | Axis::NegY => [0.0, 0.0, 1.0],
        };
        // For Z, use the X axis as the zero-angle radial direction.
        let radial = match axis {
            Axis::Z | Axis::NegZ => [1.0, 0.0, 0.0],
            _ => radial,
        };
        let tangential = cross(axial, radial);
        Ok(Self {
            profile,
            at,
            axis,
            feature_id: feature_id.to_owned(),
            radial,
            tangential,
            axial,
        })
    }

    pub fn radial(&self) -> [f64; 3] {
        self.radial
    }

    pub fn tangential(&self) -> [f64; 3] {
        self.tangential
    }

    pub fn axial(&self) -> [f64; 3] {
        self.axial
    }

    pub fn map_point(&self, uv: [f64; 2], theta: f64) -> [f64; 3] {
        let (sin, cos) = theta.sin_cos();
        let radial_dir = add(scale(self.radial, cos), scale(self.tangential, sin));
        add(
            self.at,
            add(scale(radial_dir, uv[0]), scale(self.axial, uv[1])),
        )
    }

    pub fn volume(&self) -> f64 {
        let moments = self.profile.moments();
        2.0 * std::f64::consts::PI * moments.qx
    }

    pub fn boundary_radius_integral(&self) -> f64 {
        let mut total = 0.0;
        for (loop_value, _) in self.profile.loops() {
            if let Some(curve) = loop_value.curve() {
                total += curve.boundary_radius_integral();
                continue;
            }
            for segment in &loop_value.segments {
                total += match segment {
                    ProfileSegment::Line { start, end } => {
                        let length = segment.length();
                        (start[0] + end[0]) * 0.5 * length
                    }
                    ProfileSegment::Arc {
                        center,
                        radius,
                        start_angle,
                        sweep,
                        ..
                    } => {
                        let sign = if *sweep >= 0.0 { 1.0 } else { -1.0 };
                        let delta = center[0] * sweep
                            + radius * ((start_angle + sweep).sin() - start_angle.sin());
                        sign * radius * delta
                    }
                };
            }
        }
        total.abs()
    }

    pub fn area(&self) -> f64 {
        2.0 * std::f64::consts::PI * self.boundary_radius_integral()
    }

    pub fn mass_properties(&self) -> MassProperties {
        let moments = self.profile.moments();
        let pi = std::f64::consts::PI;
        let qx = moments.qx;
        let volume = 2.0 * pi * qx;
        let axial_centroid = if qx.abs() <= 1.0e-15 {
            0.0
        } else {
            moments.ixy / qx
        };
        let centroid = add(self.at, scale(self.axial, axial_centroid));
        let axial_inertia = 2.0 * pi * moments.m30;
        let transverse_raw = pi * moments.m30 + 2.0 * pi * moments.m12;
        let transverse = transverse_raw - volume * axial_centroid * axial_centroid;
        let local = [
            [transverse, 0.0, 0.0],
            [0.0, transverse, 0.0],
            [0.0, 0.0, axial_inertia],
        ];
        MassProperties {
            volume,
            area: self.area(),
            centroid,
            inertia: inertia_to_world(local, self.radial, self.tangential, self.axial),
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> f64 {
        let axial = dot(direction, self.axial);
        let radial_part = sub(direction, scale(self.axial, axial));
        let radial_scale = dot(radial_part, radial_part).sqrt();
        self.profile.support([radial_scale, axial])
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let atr = rotation.mul_vec(self.at);
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for (index, axis) in axes.iter().enumerate() {
            let local = rotation.transpose().mul_vec(*axis);
            let axial = dot(local, self.axial);
            let radial_part = sub(local, scale(self.axial, axial));
            let radial_scale = dot(radial_part, radial_part).sqrt();
            max[index] = atr[index] + self.profile.support([radial_scale, axial]);
            min[index] = atr[index] - self.profile.support([radial_scale, -axial]);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "revolve",
            "profile": self.profile.fingerprint_json(),
            "at": self.at,
            "axis": self.axis.as_str(),
            "angle": 360.0,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        self.profile.segment_count()
    }

    fn segment_at(&self, index: usize) -> Option<(&ProfileSegment, bool)> {
        let mut remaining = index;
        for (loop_value, is_hole) in self.profile.loops() {
            if remaining < loop_value.segments.len() {
                return Some((&loop_value.segments[remaining], is_hole));
            }
            remaining -= loop_value.segments.len();
        }
        None
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let (segment, _) = self.segment_at(index).expect("face index within range");
        let pi = std::f64::consts::PI;
        match segment {
            ProfileSegment::Line { start, end } => {
                let dr = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dr * dr + dy * dy).sqrt();
                let n2 = if length > EPS {
                    [dy / length, -dr / length]
                } else {
                    [0.0, 0.0]
                };
                let mid_y = 0.5 * (start[1] + end[1]);
                if dy.abs() <= 1.0e-9 {
                    let radius0 = start[0].abs();
                    let radius1 = end[0].abs();
                    let area = pi * (radius1 * radius1 - radius0 * radius0).abs();
                    let mut perimeter = 0.0;
                    if radius0 > EPS {
                        perimeter += 2.0 * pi * radius0;
                    }
                    if radius1 > EPS {
                        perimeter += 2.0 * pi * radius1;
                    }
                    let normal = scale(self.axial, n2[1]);
                    FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area,
                        perimeter,
                        curved_perimeter: perimeter,
                        center: add(self.at, scale(self.axial, start[1])),
                        normal: (dot(normal, normal) > 0.0).then_some(normal),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    }
                } else if dr.abs() <= 1.0e-9 {
                    let radius = start[0].abs();
                    let height = dy.abs();
                    let circle = 2.0 * pi * radius;
                    FaceInfo {
                        surface_type: "CYLINDER",
                        type_code: SURFACE_CYLINDER,
                        area: circle * height,
                        perimeter: 2.0 * circle,
                        curved_perimeter: 2.0 * circle,
                        center: add(self.at, scale(self.axial, mid_y)),
                        normal: None,
                        radius: Some(radius),
                        bottom_radius: None,
                        top_radius: None,
                    }
                } else {
                    let radius0 = start[0].abs();
                    let radius1 = end[0].abs();
                    let slant = (dr * dr + dy * dy).sqrt();
                    let (bottom_radius, top_radius) = if start[1] <= end[1] {
                        (radius0, radius1)
                    } else {
                        (radius1, radius0)
                    };
                    let mut perimeter = 0.0;
                    if radius0 > EPS {
                        perimeter += 2.0 * pi * radius0;
                    }
                    if radius1 > EPS {
                        perimeter += 2.0 * pi * radius1;
                    }
                    let area = pi * (radius0 + radius1) * slant;
                    FaceInfo {
                        surface_type: "CONE",
                        type_code: SURFACE_CONE,
                        area,
                        perimeter,
                        curved_perimeter: perimeter,
                        center: add(self.at, scale(self.axial, mid_y)),
                        normal: None,
                        radius: None,
                        bottom_radius: Some(bottom_radius),
                        top_radius: Some(top_radius),
                    }
                }
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => {
                let sign = if *sweep >= 0.0 { 1.0 } else { -1.0 };
                let delta =
                    center[0] * sweep + radius * ((start_angle + sweep).sin() - start_angle.sin());
                let integral = (sign * radius * delta).abs();
                let area = 2.0 * pi * integral;
                let full = segment.is_full_circle();
                let perimeter = if full {
                    0.0
                } else {
                    2.0 * pi * (start[0].abs() + end[0].abs())
                };
                FaceInfo {
                    surface_type: "TORUS",
                    type_code: SURFACE_TORUS,
                    area,
                    perimeter,
                    curved_perimeter: perimeter,
                    center: add(self.at, scale(self.axial, center[1])),
                    normal: None,
                    radius: Some(*radius),
                    bottom_radius: None,
                    top_radius: None,
                }
            }
        }
    }

    pub fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        let mut edges = Vec::new();
        for (loop_value, _) in self.profile.loops() {
            if loop_value.segments.len() == 1 && loop_value.segments[0].is_full_circle() {
                continue;
            }
            for segment in &loop_value.segments {
                let vertex = segment.start();
                let radius = vertex[0];
                if radius <= EPS {
                    continue;
                }
                edges.push(EdgeGeometry3D::Arc {
                    center: add(self.at, scale(self.axial, vertex[1])),
                    e1: self.radial,
                    e2: self.tangential,
                    radius,
                    start_angle: 0.0,
                    sweep: TAU,
                });
            }
        }
        edges
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let geometry = self.edge_geometries()[index].clone();
        EdgeInfo {
            curve_type: geometry.curve_type(),
            type_code: geometry.type_code(),
            length: geometry.length(),
            center: geometry.center(),
            radius: geometry.radius(),
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.edge_geometries()[index].rotated_bounds(rotation)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let (segment, _) = self.segment_at(index).expect("face index within range");
        let atr = rotation.mul_vec(self.at);
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for (axis_index, axis) in axes.iter().enumerate() {
            let local = rotation.transpose().mul_vec(*axis);
            let axial = dot(local, self.axial);
            let radial_part = sub(local, scale(self.axial, axial));
            let radial_scale = dot(radial_part, radial_part).sqrt();
            max[axis_index] = atr[axis_index] + segment.support([radial_scale, axial]);
            min[axis_index] = atr[axis_index] - segment.support([radial_scale, -axial]);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let (_, outer_max) = self.profile.outer.bounds();
        let y_min = self.profile.bounds_2d().0[1];
        let _ = outer_max;
        let mut roles = Vec::new();
        for index in 0..self.face_count() {
            let info = self.face_info(index);
            match info.surface_type {
                "PLANE" => {
                    let (segment, _) = self.segment_at(index).unwrap();
                    let start = segment.start();
                    let end = segment.end();
                    let y = if (start[1] - end[1]).abs() <= 1.0e-9 {
                        start[1]
                    } else {
                        0.5 * (start[1] + end[1])
                    };
                    let role = if y <= y_min + 1.0e-6 { "start" } else { "end" };
                    roles.push((format!("{}/{}", self.feature_id, role), index));
                }
                _ => roles.push((format!("{}/side", self.feature_id), index)),
            }
        }
        roles
    }
}
