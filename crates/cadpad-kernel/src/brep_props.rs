//! Exact mass and face properties of arbitrary B-rep topology (Q1 general).
//!
//! Volume, area, centroid and inertia are surface integrals over trimmed
//! faces. Each face integral over its trimmed parameter domain D is reduced
//! by Green's theorem to boundary integrals along the face's trimming loops
//! (pcurves, or edge samples inverted with
//! [`crate::geom::SurfaceGeom::inverse`]), evaluated with adaptive
//! Gauss–Legendre quadrature, so results for analytic solids match closed
//! forms to relative `1e-9` rather than tessellation accuracy.
//!
//! # Method
//!
//! * Volume moments use the divergence theorem with the field `m(p) p`,
//!   `div(m p) = (3 + deg m) m`, so `∫ m dV = 1/(3 + deg m) ∮ m (p·N) dA` for
//!   the monomials up to degree two. Positions are taken relative to a
//!   reference point near the shape to keep translated solids well
//!   conditioned.
//! * A face integral `∬_D g du dv` becomes `∮ G dv` with
//!   `G(u, v) = ∫_{u_ref}^{u} g(s, v) ds` (or, for loops that wind around a
//!   periodic `u`, `-∮ H du` with `H(u, v) = ∫_{v_ref}^{v} g(u, s) ds`). The
//!   inner integral is a composite Gauss–Legendre rule, the loop integral is
//!   adaptive Gauss–Legendre per edge use.
//! * Loops are traced edge use by edge use; periodic parameters are unwrapped
//!   continuously (seam edges are traversed as two separate uses) and loop
//!   orientation is decided from the signed parameter-space area, not from
//!   the input direction.
//!
//! # Limits
//!
//! * Degenerate (zero length) edges on non-planar surfaces need a pcurve.
//! * Loops that wind a periodic parameter are supported when the other
//!   parameter is not periodic (cylinder/cone/sphere bands and caps); bands
//!   on a torus must use the seam representation.
//! * NURBS faces use closest-point inversion when no pcurve is attached, so
//!   their accuracy is that of the inversion.

use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

use crate::analysis::MassProperties;
use crate::curves::Curve as GeomCurve;
use crate::geom::{CurveGeom, SurfaceGeom, edge_curve_geom, face_surface_geom};
use crate::math::{Point3, Transform3, Vector3};
use crate::surfaces::{ParameterCurve, Plane, Surface as GeomSurface};
use crate::tolerance::{CONFUSION_TOLERANCE_MM, MAX_ENTITY_TOLERANCE_MM};
use crate::topology::{CurveHandle, Orientation, Shape, ShapeId, ShapeKind, Topology};

/// Exact properties of one face occurrence, in the root frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceProperties {
    pub face: ShapeId,
    /// Trimmed surface area (mm²).
    pub area: f64,
    /// Area centroid (mm).
    pub centroid: Point3,
    /// Total length of all boundary edges (mm).
    pub perimeter: f64,
    /// Outward unit normal for planar faces, `None` otherwise.
    pub plane_normal: Option<Vector3>,
}

/// Failure to integrate.
#[derive(Clone, Debug, PartialEq)]
pub enum BrepPropsError {
    MissingSurface(ShapeId),
    BadTrim { face: ShapeId, reason: String },
    Empty,
}

impl std::fmt::Display for BrepPropsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSurface(id) => write!(f, "PROPS_MISSING_SURFACE: face {id:?}"),
            Self::BadTrim { face, reason } => write!(f, "PROPS_BAD_TRIM: face {face:?}: {reason}"),
            Self::Empty => write!(f, "PROPS_EMPTY: no faces"),
        }
    }
}

impl std::error::Error for BrepPropsError {}

// ---------------------------------------------------------------------------
// Quadrature
// ---------------------------------------------------------------------------

/// Gauss–Legendre order used for every panel.
const GAUSS_ORDER: usize = 16;
/// Newton iteration cap when generating Gauss–Legendre nodes.
const NEWTON_ITERATIONS: usize = 64;
/// Equal sub-intervals every adaptive integral starts from.
const INITIAL_SPLITS: usize = 4;
/// Maximum bisection depth of the adaptive integrator.
const MAX_DEPTH: u32 = 14;
/// Relative agreement required between successive estimates.
const REL_TOL: f64 = 1024.0 * f64::EPSILON;
/// Components whose scale is below this fraction of the largest component's
/// are converged against that floor instead of their own scale. Integrands
/// that cancel by symmetry (e.g. a first moment over a full circle) leave
/// rounding noise of order `ε · max scale`, which a per-component relative
/// test never accepts, so every such edge bisected to `MAX_DEPTH`. With the
/// floor, a component at `1e-6` of the largest still converges to relative
/// `REL_TOL / (SCALE_FLOOR · 1e-6)` ≈ `1.5e-8` per edge, and far better in
/// practice because Gauss–Legendre converges geometrically.
const SCALE_FLOOR: f64 = 1.0 / 64.0;
/// Cap on composite panels of the inner (Green's theorem) integral.
const MAX_PANELS: usize = 4096;
/// Samples used to unwrap an inverted edge.
const TABLE_SEGMENTS: usize = 64;
/// Samples per edge use for the loop orientation test.
const POLYLINE_SAMPLES: usize = 32;
/// Number of integrands evaluated per face point.
const K: usize = 14;

struct Rule {
    nodes: Vec<f64>,
    weights: Vec<f64>,
}

fn legendre(n: usize, x: f64) -> (f64, f64) {
    let mut p0 = 1.0;
    let mut p1 = x;
    for k in 2..=n {
        let kf = k as f64;
        let p2 = ((2.0 * kf - 1.0) * x * p1 - (kf - 1.0) * p0) / kf;
        p0 = p1;
        p1 = p2;
    }
    let dp = n as f64 * (x * p1 - p0) / (x * x - 1.0);
    (p1, dp)
}

fn build_rule(n: usize) -> Rule {
    let mut nodes = Vec::with_capacity(n);
    let mut weights = Vec::with_capacity(n);
    for i in 0..n {
        let mut z = (PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
        for _ in 0..NEWTON_ITERATIONS {
            let (p, dp) = legendre(n, z);
            let dz = p / dp;
            z -= dz;
            if dz.abs() <= 4.0 * f64::EPSILON {
                break;
            }
        }
        let (_, dp) = legendre(n, z);
        nodes.push(z);
        weights.push(2.0 / ((1.0 - z * z) * dp * dp));
    }
    Rule { nodes, weights }
}

fn rule() -> &'static Rule {
    static RULE: OnceLock<Rule> = OnceLock::new();
    RULE.get_or_init(|| build_rule(GAUSS_ORDER))
}

/// Exact to degree 3: along a cylinder ruling the integrands are at most
/// quadratic.
fn cylinder_ruling_rule() -> &'static Rule {
    static RULE: OnceLock<Rule> = OnceLock::new();
    RULE.get_or_init(|| build_rule(2))
}

/// Exact to degree 5: along a cone ruling the integrands are at most cubic.
fn cone_ruling_rule() -> &'static Rule {
    static RULE: OnceLock<Rule> = OnceLock::new();
    RULE.get_or_init(|| build_rule(3))
}

type Panel<const N: usize> = ([f64; N], [f64; N]);

fn gl_panel<const N: usize>(
    rule: &Rule,
    a: f64,
    b: f64,
    f: &mut dyn FnMut(f64) -> Option<[f64; N]>,
) -> Option<Panel<N>> {
    let mid = 0.5 * (a + b);
    let half = 0.5 * (b - a);
    let mut value = [0.0; N];
    let mut l1 = [0.0; N];
    for (x, w) in rule.nodes.iter().zip(&rule.weights) {
        let y = f(mid + half * x)?;
        for k in 0..N {
            let term = w * half * y[k];
            value[k] += term;
            l1[k] += term.abs();
        }
    }
    Some((value, l1))
}

/// Adaptive Gauss–Legendre integral of a vector integrand over `[a, b]`
/// (`a > b` gives the negated integral), with the integral of its magnitude.
/// `None` when the integrand fails. A spline is only smooth between its
/// `knots`; starting from them spares bisecting down to each one.
fn adaptive<const N: usize>(
    rule: &Rule,
    a: f64,
    b: f64,
    knots: &[f64],
    rel_tol: f64,
    f: &mut dyn FnMut(f64) -> Option<[f64; N]>,
) -> Option<Panel<N>> {
    let mut total = [0.0; N];
    if a == b {
        return Some((total, total));
    }
    let mut scale = [0.0; N];
    let mut stack: Vec<(f64, f64, [f64; N], u32)> = Vec::new();
    let mut breaks: Vec<f64> = knots
        .iter()
        .copied()
        .filter(|t| a.min(b) < *t && *t < a.max(b))
        .collect();
    if breaks.len() + 1 < INITIAL_SPLITS {
        breaks.extend(
            (1..INITIAL_SPLITS).map(|i| a + (b - a) * (i as f64 / INITIAL_SPLITS as f64)),
        );
    }
    breaks.extend([a, b]);
    breaks.sort_by(f64::total_cmp);
    breaks.dedup();
    if a > b {
        breaks.reverse();
    }
    for span in breaks.windows(2) {
        let (lo, hi) = (span[0], span[1]);
        let (value, l1) = gl_panel(rule, lo, hi, f)?;
        for k in 0..N {
            scale[k] += l1[k];
        }
        stack.push((lo, hi, value, 0));
    }
    let magnitude = scale;
    let floor = scale.iter().fold(0.0_f64, |m, s| m.max(*s)) * SCALE_FLOOR;
    for s in &mut scale {
        *s = s.max(floor);
    }
    while let Some((lo, hi, coarse, depth)) = stack.pop() {
        let mid = 0.5 * (lo + hi);
        let (left, _) = gl_panel(rule, lo, mid, f)?;
        let (right, _) = gl_panel(rule, mid, hi, f)?;
        let mut sum = [0.0; N];
        let mut converged = true;
        for k in 0..N {
            sum[k] = left[k] + right[k];
            if (sum[k] - coarse[k]).abs() > rel_tol * scale[k] {
                converged = false;
            }
        }
        if converged || depth >= MAX_DEPTH {
            for k in 0..N {
                total[k] += sum[k];
            }
        } else {
            stack.push((lo, mid, left, depth + 1));
            stack.push((mid, hi, right, depth + 1));
        }
    }
    Some((total, magnitude))
}

// ---------------------------------------------------------------------------
// Geometry dispatch
// ---------------------------------------------------------------------------

fn surface_d1(surface: &SurfaceGeom, u: f64, v: f64) -> (Vector3, Vector3) {
    match surface {
        SurfaceGeom::Plane(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Cylinder(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Cone(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Sphere(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Torus(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Nurbs(s) => GeomSurface::first_derivatives(s, u, v),
        SurfaceGeom::Helical(s) => GeomSurface::first_derivatives(s, u, v),
    }
}

/// Typed surface of a face; planar topology surfaces without typed geometry
/// are recognised by sampling their affine frame.
fn resolve_surface(topology: &Topology, face: Shape) -> Option<SurfaceGeom> {
    if let Some(geom) = face_surface_geom(topology, face) {
        return Some(geom);
    }
    let handle = topology.face_surface(face)?;
    let normal = handle.normal_at(0.0, 0.0)?.normalize()?;
    let origin = handle.point_at(0.0, 0.0);
    let x = handle.point_at(1.0, 0.0) - origin;
    let y = handle.point_at(0.0, 1.0) - origin;
    let corner = handle.point_at(1.0, 1.0) - origin;
    let probe = handle.point_at(2.0, -3.0) - origin;
    let tol = CONFUSION_TOLERANCE_MM;
    if (x.length() - 1.0).abs() > tol
        || (y.length() - 1.0).abs() > tol
        || x.dot(y).abs() > tol
        || (corner - (x + y)).length() > tol
        || (probe - (x * 2.0 - y * 3.0)).length() > tol
        || (normal.as_vector() - x.cross(y)).length() > tol
    {
        return None;
    }
    let plane = Plane::with_x_axis(origin, normal, x.normalize()?)?;
    Some(SurfaceGeom::Plane(plane))
}

enum EdgeCurve {
    Geom(CurveGeom),
    Handle(CurveHandle),
}

impl EdgeCurve {
    fn of(topology: &Topology, edge: Shape) -> Option<Self> {
        if let Some(geom) = edge_curve_geom(topology, edge) {
            return Some(Self::Geom(geom));
        }
        topology.edge_curve(edge).cloned().map(Self::Handle)
    }

    fn eval(&self, t: f64) -> Point3 {
        match self {
            Self::Geom(g) => g.eval(t),
            Self::Handle(h) => h.point_at(t),
        }
    }

    fn d1(&self, t: f64, range: (f64, f64)) -> Vector3 {
        match self {
            Self::Geom(g) => match g {
                CurveGeom::Segment { start, end } => *end - *start,
                CurveGeom::Line(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::Circle(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::Arc(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::Ellipse(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::Bezier(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::BSpline(c) => GeomCurve::first_derivative(c, t),
                CurveGeom::Helix(c) => GeomCurve::first_derivative(c, t),
            },
            Self::Handle(h) => {
                let lo_bound = range.0.min(range.1);
                let hi_bound = range.0.max(range.1);
                let span = hi_bound - lo_bound;
                let step = f64::EPSILON.cbrt() * if span > 0.0 { span } else { 1.0 };
                let lo = (t - step).max(lo_bound);
                let hi = (t + step).min(hi_bound);
                if hi > lo {
                    (h.point_at(hi) - h.point_at(lo)) / (hi - lo)
                } else {
                    Vector3::ZERO
                }
            }
        }
    }
}

fn edge_length_checked(topology: &Topology, edge: Shape) -> Option<f64> {
    let range = topology.edge_parameter_range(edge)?;
    let span = (range.1 - range.0).abs();
    let curve = EdgeCurve::of(topology, edge)?;
    let length = match &curve {
        EdgeCurve::Geom(CurveGeom::Segment { start, end }) => (*end - *start).length() * span,
        EdgeCurve::Geom(CurveGeom::Line(_)) => span,
        EdgeCurve::Geom(CurveGeom::Circle(c)) => c.radius * span,
        EdgeCurve::Geom(CurveGeom::Arc(a)) => a.circle.radius * span,
        // A helix is traversed at constant speed.
        EdgeCurve::Geom(CurveGeom::Helix(_)) => curve.d1(range.0, range).length() * span,
        _ => {
            let knots = match &curve {
                EdgeCurve::Geom(CurveGeom::BSpline(c)) => c.knots(),
                _ => &[],
            };
            let mut speed = |t: f64| Some([curve.d1(t, range).length()]);
            adaptive::<1>(rule(), range.0, range.1, knots, REL_TOL, &mut speed)?.0[0].abs()
        }
    };
    length.is_finite().then_some(length)
}

/// Exact arc length of an edge occurrence over its parameter range.
///
/// Closed forms for segments, lines, circles and arcs; adaptive
/// Gauss–Legendre of `|C'(t)|` otherwise. Returns `0.0` for edges without a
/// usable curve.
pub fn edge_length(topology: &Topology, edge: Shape) -> f64 {
    edge_length_checked(topology, edge).unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// Parameter-space curves
// ---------------------------------------------------------------------------

fn de_casteljau(points: &[(f64, f64)], t: f64) -> (f64, f64) {
    let mut work = points.to_vec();
    let count = work.len();
    for level in 1..count {
        for i in 0..(count - level) {
            work[i] = (
                work[i].0 * (1.0 - t) + work[i + 1].0 * t,
                work[i].1 * (1.0 - t) + work[i + 1].1 * t,
            );
        }
    }
    work.first().copied().unwrap_or((0.0, 0.0))
}

fn de_boor(q: usize, knots: &[f64], ctrl: &[(f64, f64)], t: f64) -> (f64, f64) {
    let n = ctrl.len();
    if n == 0 || knots.len() < n + q + 1 || n < q + 1 {
        return (0.0, 0.0);
    }
    let mut k = q;
    while k + 1 < n && t >= knots[k + 1] {
        k += 1;
    }
    let mut d: Vec<(f64, f64)> = (0..=q).map(|j| ctrl[j + k - q]).collect();
    for r in 1..=q {
        for j in (r..=q).rev() {
            let i = j + k - q;
            let denom = knots[i + q + 1 - r] - knots[i];
            let alpha = if denom > 0.0 { (t - knots[i]) / denom } else { 0.0 };
            d[j] = (
                (1.0 - alpha) * d[j - 1].0 + alpha * d[j].0,
                (1.0 - alpha) * d[j - 1].1 + alpha * d[j].1,
            );
        }
    }
    d[q]
}

/// Point and first derivative of a parameter-space curve.
fn pcurve_d(pc: &ParameterCurve, s: f64) -> ([f64; 2], [f64; 2]) {
    // Cubic Hermite fits have triple interior knots. Evaluate the active
    // Bezier span directly instead of rebuilding the whole derivative spline.
    if let ParameterCurve::BSpline {
        degree: 3,
        knots,
        control_points,
    } = pc
    {
        let i = knots.partition_point(|&k| k <= s).saturating_sub(1);
        if i >= 3
            && i < control_points.len()
            && i + 3 < knots.len()
            && knots[i - 2] == knots[i]
            && knots[i + 1] == knots[i + 3]
            && knots[i + 1] > knots[i]
        {
            let width = knots[i + 1] - knots[i];
            let t = (s - knots[i]) / width;
            let u = 1.0 - t;
            let span = &control_points[i - 3..=i];
            let component = |a: f64, b: f64, c: f64, d: f64| {
                let value = u * u * u * a + 3.0 * u * t * (u * b + t * c) + t * t * t * d;
                let slope =
                    3.0 * (u * u * (b - a) + 2.0 * u * t * (c - b) + t * t * (d - c)) / width;
                (value, slope)
            };
            let (x, dx) = component(span[0].x, span[1].x, span[2].x, span[3].x);
            let (y, dy) = component(span[0].y, span[1].y, span[2].y, span[3].y);
            return ([x, y], [dx, dy]);
        }
    }
    let point = pc.eval(s);
    let d = match pc {
        ParameterCurve::Line { start, end } => (end.x - start.x, end.y - start.y),
        ParameterCurve::Bezier { control_points } => {
            let n = control_points.len();
            if n < 2 {
                (0.0, 0.0)
            } else {
                let degree = (n - 1) as f64;
                let diffs: Vec<(f64, f64)> = control_points
                    .windows(2)
                    .map(|w| ((w[1].x - w[0].x) * degree, (w[1].y - w[0].y) * degree))
                    .collect();
                de_casteljau(&diffs, s)
            }
        }
        ParameterCurve::BSpline {
            degree,
            knots,
            control_points,
        } => {
            let p = *degree;
            let (d0, d1) = pc.domain();
            let t = s.clamp(d0, d1);
            let mut hodograph = Vec::with_capacity(control_points.len().saturating_sub(1));
            for i in 0..control_points.len().saturating_sub(1) {
                let denom = knots[i + p + 1] - knots[i + 1];
                let factor = if denom > 0.0 { p as f64 / denom } else { 0.0 };
                hodograph.push((
                    (control_points[i + 1].x - control_points[i].x) * factor,
                    (control_points[i + 1].y - control_points[i].y) * factor,
                ));
            }
            de_boor(p - 1, &knots[1..knots.len() - 1], &hodograph, t)
        }
    };
    ([point.x, point.y], [d.0, d.1])
}

fn wrap_diff(x: f64) -> f64 {
    x - TAU * (x / TAU).round()
}

fn snap_period(delta: f64, periodic: bool) -> f64 {
    if periodic {
        TAU * (delta / TAU).round()
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Edge uses in parameter space
// ---------------------------------------------------------------------------

/// Edge curve inverted onto the surface with continuous periodic unwrapping.
struct InvSource<'a> {
    surface: &'a SurfaceGeom,
    curve: EdgeCurve,
    to_face: Transform3,
    range: (f64, f64),
    periodic: (bool, bool),
    table: Vec<(f64, f64)>,
}

fn fill_singular(values: &mut [f64], singular: &[bool]) {
    let source = values.to_vec();
    let n = source.len();
    for i in 0..n {
        if !singular[i] {
            continue;
        }
        for d in 1..n {
            if i + d < n && !singular[i + d] {
                values[i] = source[i + d];
                break;
            }
            if i >= d && !singular[i - d] {
                values[i] = source[i - d];
                break;
            }
        }
    }
}

impl<'a> InvSource<'a> {
    fn new(
        surface: &'a SurfaceGeom,
        curve: EdgeCurve,
        to_face: Transform3,
        range: (f64, f64),
    ) -> Option<Self> {
        let periodic = surface.periodic();
        let mut us = Vec::with_capacity(TABLE_SEGMENTS + 1);
        let mut vs = Vec::with_capacity(TABLE_SEGMENTS + 1);
        let mut singular = Vec::with_capacity(TABLE_SEGMENTS + 1);
        for i in 0..=TABLE_SEGMENTS {
            let t = range.0 + (range.1 - range.0) * (i as f64 / TABLE_SEGMENTS as f64);
            let p = to_face.transform_point(curve.eval(t));
            let (u, v) = surface.inverse(p)?;
            if !(u.is_finite() && v.is_finite()) {
                return None;
            }
            singular.push(
                periodic.0 && surface_d1(surface, u, v).0.length() <= CONFUSION_TOLERANCE_MM,
            );
            us.push(u);
            vs.push(v);
        }
        fill_singular(&mut us, &singular);
        let mut table: Vec<(f64, f64)> = Vec::with_capacity(us.len());
        for i in 0..us.len() {
            let (mut u, mut v) = (us[i], vs[i]);
            if let Some(&(pu, pv)) = table.last() {
                if periodic.0 {
                    u = pu + wrap_diff(u - pu);
                }
                if periodic.1 {
                    v = pv + wrap_diff(v - pv);
                }
            }
            table.push((u, v));
        }
        Some(Self {
            surface,
            curve,
            to_face,
            range,
            periodic,
            table,
        })
    }

    fn uv_at(&self, t: f64) -> Option<(f64, f64)> {
        let span = self.range.1 - self.range.0;
        let frac = if span != 0.0 {
            ((t - self.range.0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let index = ((frac * TABLE_SEGMENTS as f64).round() as usize).min(TABLE_SEGMENTS);
        let (ref_u, ref_v) = self.table[index];
        let p = self.to_face.transform_point(self.curve.eval(t));
        let (iu, iv) = self.surface.inverse(p)?;
        if !(iu.is_finite() && iv.is_finite()) {
            return None;
        }
        let u = if self.periodic.0 {
            if surface_d1(self.surface, iu, iv).0.length() <= CONFUSION_TOLERANCE_MM {
                ref_u
            } else {
                ref_u + wrap_diff(iu - ref_u)
            }
        } else {
            iu
        };
        let v = if self.periodic.1 {
            ref_v + wrap_diff(iv - ref_v)
        } else {
            iv
        };
        Some((u, v))
    }

    fn raw_at(&self, t: f64) -> Option<[f64; 4]> {
        let (u, v) = self.uv_at(t)?;
        let (su, sv) = surface_d1(self.surface, u, v);
        let c1 = self.to_face.transform_vector(self.curve.d1(t, self.range));
        let e = su.dot(su);
        let f = su.dot(sv);
        let g = sv.dot(sv);
        let det = e * g - f * f;
        if !(det > 0.0) || !det.is_finite() {
            return None;
        }
        let a = c1.dot(su);
        let b = c1.dot(sv);
        Some([u, v, (g * a - f * b) / det, (e * b - f * a) / det])
    }
}

enum Source<'a> {
    Pcurve(&'a ParameterCurve),
    Inverse(InvSource<'a>),
}

struct EdgeUse<'a> {
    source: Source<'a>,
    /// Parameter at the forward start of the underlying edge/pcurve.
    a: f64,
    /// Parameter at the forward end.
    b: f64,
    reversed: bool,
    /// Periodic lift applied to keep the loop continuous.
    shift: (f64, f64),
}

impl EdgeUse<'_> {
    /// True when `(u, v)` on a plane is affine in the edge parameter.
    fn is_affine_on_plane(&self) -> bool {
        match &self.source {
            Source::Pcurve(pc) => matches!(pc, ParameterCurve::Line { .. }),
            Source::Inverse(src) => matches!(
                src.curve,
                EdgeCurve::Geom(CurveGeom::Segment { .. } | CurveGeom::Line(_))
            ),
        }
    }

    /// `[u, v, du/dp, dv/dp]` before the loop shift.
    fn raw_at(&self, p: f64) -> Option<[f64; 4]> {
        match &self.source {
            Source::Pcurve(pc) => {
                let (pt, d) = pcurve_d(pc, p);
                Some([pt[0], pt[1], d[0], d[1]])
            }
            Source::Inverse(src) => src.raw_at(p),
        }
    }

    /// Raw `(u, v)` at the traversal start or end of this use.
    fn endpoint(&self, traversal_start: bool) -> Option<(f64, f64)> {
        let at_forward_end = traversal_start == self.reversed;
        match &self.source {
            Source::Pcurve(pc) => {
                let p = if at_forward_end { self.b } else { self.a };
                let pt = pc.eval(p);
                Some((pt.x, pt.y))
            }
            Source::Inverse(src) => {
                let index = if at_forward_end { TABLE_SEGMENTS } else { 0 };
                src.table.get(index).copied()
            }
        }
    }
}

struct Loop<'a> {
    uses: Vec<EdgeUse<'a>>,
    outer: bool,
    winding: (i64, i64),
    area: f64,
}

// ---------------------------------------------------------------------------
// Face integrals
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Form {
    /// `∮ G dv`, inner integral along `u`.
    Dv,
    /// `-∮ H du`, inner integral along `v`.
    Du,
}

struct FaceCtx<'a> {
    surface: &'a SurfaceGeom,
    placement: Transform3,
    shift: Vector3,
    sign: f64,
    width_u: f64,
    width_v: f64,
    plane: Option<PlaneFrame>,
}

/// What stays constant over a planar face, in the root frame relative to the
/// integration origin.
struct PlaneFrame {
    origin: Vector3,
    su: Vector3,
    sv: Vector3,
    area: f64,
    pn: f64,
}

impl PlaneFrame {
    fn of(surface: &SurfaceGeom, placement: Transform3, shift: Vector3, sign: f64) -> Option<Self> {
        let SurfaceGeom::Plane(plane) = surface else {
            return None;
        };
        let (su, sv) = surface_d1(surface, 0.0, 0.0);
        let local = su.cross(sv);
        let origin = placement.transform_vector(plane.origin.to_vector()) + shift;
        let n = placement.transform_vector(local) * sign;
        Some(Self {
            origin,
            su: placement.transform_vector(su),
            sv: placement.transform_vector(sv),
            area: local.length(),
            pn: origin.dot(n),
        })
    }

    /// Closed form of the full inner integral: position is affine in the
    /// integration parameter and everything else is constant.
    fn inner<const N: usize>(&self, along_u: bool, fixed: f64, from: f64, to: f64) -> [f64; N] {
        let delta = to - from;
        let (e, f) = if along_u {
            (self.su, self.sv)
        } else {
            (self.sv, self.su)
        };
        let mid = self.origin + e * (from + 0.5 * delta) + f * fixed;
        let c = [mid.x, mid.y, mid.z];
        let e = [e.x, e.y, e.z];
        let spread = delta * delta / 12.0;
        let mut g = [0.0; N];
        g[0] = delta * self.area;
        for i in 0..3 {
            g[1 + i] = delta * c[i] * self.area;
            g[5 + i] = delta * c[i] * self.pn / 4.0;
        }
        g[4] = delta * self.pn / 3.0;
        for (k, (i, j)) in [(0, 0), (1, 1), (2, 2), (0, 1), (1, 2), (2, 0)]
            .into_iter()
            .enumerate()
        {
            g[8 + k] = delta * (c[i] * c[j] + e[i] * e[j] * spread) * self.pn / 5.0;
        }
        g
    }
}

/// Width of one composite Gauss–Legendre panel of the inner integral along
/// `u` (`along_u`) or `v`.
///
/// A helical surface winds once per `lead` of its axial `u` parameter, so a
/// width proportional to the span alone puts many turns in one panel on a long
/// thread (72 turns at `span / 8` lost about 2% of the volume). Bounding the
/// `u` width by half a lead keeps every panel within half a turn whatever the
/// thread length; `MAX_PANELS` then caps this at 2048 turns. The ruling
/// parameter `v` is straight and keeps the span-based width.
fn panel_width(surface: &SurfaceGeom, along_u: bool, periodic: bool, domain: (f64, f64)) -> f64 {
    if periodic {
        return TAU / 8.0;
    }
    let span = domain.1 - domain.0;
    if !span.is_finite() || span <= 0.0 {
        return f64::INFINITY;
    }
    match surface {
        SurfaceGeom::Nurbs(_) => span / 16.0,
        SurfaceGeom::Helical(helical) if along_u => (span / 8.0).min(0.5 * helical.lead),
        SurfaceGeom::Helical(h) => {
            // Along a ruling the radius is linear. Keep the ratio of
            // endpoint radii within two on each quadrature panel.
            let r0 = h.radius + h.profile[0][0];
            let r1 = h.radius + h.profile[1][0];
            span / ((r1 - r0).abs() / r0.min(r1)).ceil().max(1.0)
        }
        _ => span / 4.0,
    }
}

impl FaceCtx<'_> {
    /// Area, area moments, volume and volume moments integrands at `(u, v)`.
    /// `N = 1` computes only signed volume; `N = K` computes every component.
    fn integrand<const N: usize>(&self, u: f64, v: f64) -> [f64; N] {
        let (p, n) = self.point_and_normal(u, v);
        self.moments(p, n)
    }

    /// The point relative to the integration origin and the signed, unscaled
    /// normal `Su × Sv`, both in the root frame.
    fn point_and_normal(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (su, sv) = surface_d1(self.surface, u, v);
        let n = self.placement.transform_vector(su.cross(sv)) * self.sign;
        let p = self
            .placement
            .transform_vector(self.surface.eval(u, v).to_vector())
            + self.shift;
        (p, n)
    }

    fn moments<const N: usize>(&self, p: Vector3, n: Vector3) -> [f64; N] {
        let pn = p.dot(n);
        let mut g = [0.0; N];
        if N == 1 {
            g[0] = pn / 3.0;
            return g;
        }
        // Placements are rigid, so the root frame keeps the area element.
        let area = n.length();
        let c = [p.x, p.y, p.z];
        g[0] = area;
        for i in 0..3 {
            g[1 + i] = c[i] * area;
            g[5 + i] = c[i] * pn / 4.0;
        }
        g[4] = pn / 3.0;
        g[8] = c[0] * c[0] * pn / 5.0;
        g[9] = c[1] * c[1] * pn / 5.0;
        g[10] = c[2] * c[2] * pn / 5.0;
        g[11] = c[0] * c[1] * pn / 5.0;
        g[12] = c[1] * c[2] * pn / 5.0;
        g[13] = c[2] * c[0] * pn / 5.0;
        g
    }

    /// `∫_{from}^{to}` of the integrand along `u` (at `v = fixed`) or along
    /// `v` (at `u = fixed`) by composite Gauss–Legendre.
    fn inner<const N: usize>(&self, along_u: bool, fixed: f64, from: f64, to: f64) -> [f64; N] {
        let delta = to - from;
        let mut acc = [0.0; N];
        if delta == 0.0 || !delta.is_finite() {
            return acc;
        }
        if N != 1
            && let Some(plane) = &self.plane
        {
            return plane.inner(along_u, fixed, from, to);
        }
        if N == 1
            && let SurfaceGeom::Plane(plane) = self.surface
        {
            // The plane's signed distance to the integration origin is
            // constant. Evaluating it once also avoids cancellation noise
            // when the plane passes directly through the origin.
            let p = self.placement.transform_vector(plane.origin.to_vector()) + self.shift;
            let normal = self.placement.transform_vector(plane.normal.as_vector());
            acc[0] = delta * p.dot(normal) * self.sign / 3.0;
            return acc;
        }
        if N == 1
            && along_u
            && let SurfaceGeom::Helical(h) = self.surface
        {
            // At fixed v the radius is constant. Relative to the helix origin,
            // p·(Su × Sv) is affine in u, so its mean is its midpoint value.
            // The translation adds a constant axial term and a rotating normal
            // whose transverse mean is its midpoint times sinc(half sweep).
            let mid = from + delta * 0.5;
            let (su, sv) = surface_d1(self.surface, mid, fixed);
            let normal = su.cross(sv);
            let axis = h.axis.direction.as_vector();
            let transverse = normal - axis * normal.dot(axis);
            let half = std::f64::consts::PI * delta / h.lead;
            let sinc = if half == 0.0 { 1.0 } else { half.sin() / half };
            let offset = self.placement.transform_vector(h.axis.origin.to_vector()) + self.shift;
            let correction =
                offset.dot(self.placement.transform_vector(transverse)) * (sinc - 1.0) * self.sign
                    / 3.0;
            acc[0] = delta * (self.integrand::<1>(mid, fixed)[0] + correction);
            return acc;
        }
        // Along a helical ruling both the point and `Su × Sv` are affine in
        // `v`: the radius and axial offset are linear, `Sv` is constant. Two
        // evaluations therefore fix the integrand at every node.
        let ends = match self.surface {
            SurfaceGeom::Helical(_) if N != 1 && !along_u => {
                Some([self.point_and_normal(fixed, from), self.point_and_normal(fixed, to)])
            }
            _ => None,
        };
        let width = if along_u { self.width_u } else { self.width_v };
        let panels = if width.is_finite() {
            ((delta.abs() / width).ceil() as usize).clamp(1, MAX_PANELS)
        } else {
            1
        };
        let h = delta / panels as f64;
        // Cylinder and cone rulings are polynomial in `v`, so a low-order
        // rule is exact on the single panel their unbounded `v` gets. A cone's
        // area element is `|v|`, so not across the apex.
        let ruling = match self.surface {
            SurfaceGeom::Cylinder(_) if !along_u => Some(cylinder_ruling_rule()),
            SurfaceGeom::Cone(_) if N != 1 && !along_u && from * to >= 0.0 => {
                Some(cone_ruling_rule())
            }
            _ => None,
        };
        let rule = ruling.unwrap_or_else(rule);
        for i in 0..panels {
            let a = from + h * i as f64;
            let mid = a + 0.5 * h;
            let half = 0.5 * h;
            for (x, w) in rule.nodes.iter().zip(&rule.weights) {
                let s = mid + half * x;
                let g = if let Some([(p0, n0), (p1, n1)]) = ends {
                    let t = (s - from) / delta;
                    self.moments::<N>(p0 + (p1 - p0) * t, n0 + (n1 - n0) * t)
                } else if along_u {
                    self.integrand::<N>(s, fixed)
                } else {
                    self.integrand::<N>(fixed, s)
                };
                for k in 0..N {
                    acc[k] += w * half * g[k];
                }
            }
        }
        acc
    }
}

fn bad(face: ShapeId, reason: &str) -> BrepPropsError {
    BrepPropsError::BadTrim {
        face,
        reason: reason.to_string(),
    }
}

/// Trace one wire of `face` into edge uses in the face's local frame.
fn build_uses<'a>(
    topology: &'a Topology,
    face: Shape,
    surface: &'a SurfaceGeom,
    wire: Shape,
) -> Result<Vec<EdgeUse<'a>>, BrepPropsError> {
    let id = face.id();
    let edges = topology
        .wire_edges(wire)
        .ok_or_else(|| bad(id, "wire record missing"))?;
    let wire_reversed = wire.orientation().is_reversed();
    let ordered: Vec<(Shape, bool)> = if wire_reversed {
        edges
            .iter()
            .rev()
            .map(|e| (*e, !e.orientation().is_reversed()))
            .collect()
    } else {
        edges
            .iter()
            .map(|e| (*e, e.orientation().is_reversed()))
            .collect()
    };
    let is_plane = matches!(surface, SurfaceGeom::Plane(_));
    let mut uses = Vec::with_capacity(ordered.len());
    for (edge, reversed) in ordered {
        let range = topology
            .edge_parameter_range(edge)
            .ok_or_else(|| bad(id, "edge record missing"))?;
        let orientation = if reversed {
            Orientation::Reversed
        } else {
            Orientation::Forward
        };
        let pcurve = topology.pcurve(id, edge.id(), orientation).or_else(|| {
            topology
                .edge_pcurves(id, edge.id())
                .into_iter()
                .next()
                .map(|binding| &binding.pcurve)
        });
        if let Some(pc) = pcurve {
            let (a, b) = pc.domain();
            uses.push(EdgeUse {
                source: Source::Pcurve(pc),
                a,
                b,
                reversed,
                shift: (0.0, 0.0),
            });
            continue;
        }
        let curve = EdgeCurve::of(topology, edge).ok_or_else(|| bad(id, "edge has no curve"))?;
        let degenerate = {
            let p0 = curve.eval(range.0);
            let pm = curve.eval(0.5 * (range.0 + range.1));
            let p1 = curve.eval(range.1);
            p0.distance(pm) <= CONFUSION_TOLERANCE_MM && p0.distance(p1) <= CONFUSION_TOLERANCE_MM
        };
        if degenerate {
            if is_plane {
                continue;
            }
            return Err(bad(id, "degenerate edge on a curved face needs a pcurve"));
        }
        let to_face = wire.placement().compose(edge.placement());
        let source = InvSource::new(surface, curve, to_face, range)
            .ok_or_else(|| bad(id, "edge could not be inverted onto the surface"))?;
        uses.push(EdgeUse {
            source: Source::Inverse(source),
            a: range.0,
            b: range.1,
            reversed,
            shift: (0.0, 0.0),
        });
    }
    Ok(uses)
}

/// Make consecutive uses continuous; returns the net winding of the loop.
fn assemble_loop(
    id: ShapeId,
    uses: &mut [EdgeUse<'_>],
    periodic: (bool, bool),
    singular_v: (Option<f64>, Option<f64>),
) -> Result<(i64, i64), BrepPropsError> {
    let mut previous: Option<(f64, f64)> = None;
    let mut first: Option<(f64, f64)> = None;
    for edge_use in uses.iter_mut() {
        let start = edge_use
            .endpoint(true)
            .ok_or_else(|| bad(id, "edge endpoints unavailable"))?;
        let end = edge_use
            .endpoint(false)
            .ok_or_else(|| bad(id, "edge endpoints unavailable"))?;
        let shift = match previous {
            Some(p) => (
                snap_period(p.0 - start.0, periodic.0),
                snap_period(p.1 - start.1, periodic.1),
            ),
            None => (0.0, 0.0),
        };
        edge_use.shift = shift;
        if first.is_none() {
            first = Some((start.0 + shift.0, start.1 + shift.1));
        }
        previous = Some((end.0 + shift.0, end.1 + shift.1));
    }
    let (Some(first), Some(last)) = (first, previous) else {
        return Ok((0, 0));
    };
    let tolerance = 100.0 * MAX_ENTITY_TOLERANCE_MM;
    let on_same_pole = [singular_v.0, singular_v.1]
        .into_iter()
        .flatten()
        .any(|vp| (first.1 - vp).abs() <= tolerance && (last.1 - vp).abs() <= tolerance);
    let mut winding = [0i64; 2];
    for (axis, (delta, is_periodic)) in [
        (last.0 - first.0, periodic.0),
        (last.1 - first.1, periodic.1),
    ]
    .into_iter()
    .enumerate()
    {
        if axis == 0 && on_same_pole {
            winding[0] = 0;
            continue;
        }
        let turns = if is_periodic { (delta / TAU).round() } else { 0.0 };
        if (delta - turns * TAU).abs() > tolerance {
            return Err(bad(id, "trimming loop does not close in parameter space"));
        }
        winding[axis] = turns as i64;
    }
    Ok((winding[0], winding[1]))
}

fn polyline_area(uses: &[EdgeUse<'_>]) -> f64 {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for edge_use in uses {
        let (start, end) = if edge_use.reversed {
            (edge_use.b, edge_use.a)
        } else {
            (edge_use.a, edge_use.b)
        };
        for i in 0..=POLYLINE_SAMPLES {
            let p = start + (end - start) * (i as f64 / POLYLINE_SAMPLES as f64);
            if let Some(r) = edge_use.raw_at(p) {
                points.push((r[0] + edge_use.shift.0, r[1] + edge_use.shift.1));
            }
        }
    }
    let mut twice = 0.0;
    for i in 0..points.len() {
        let (x0, y0) = points[i];
        let (x1, y1) = points[(i + 1) % points.len()];
        twice += x0 * y1 - x1 * y0;
    }
    0.5 * twice
}

/// Integrals of a face in the root frame relative to `origin`.
/// `N = K` returns `[area, ∫p dA (3), V, ∫p dV (3), ∫ppᵀ dV (6)]`;
/// `N = 1` returns only the signed volume `V`.
fn face_integrals<const N: usize>(
    topology: &Topology,
    face: Shape,
    origin: Point3,
) -> Result<[f64; N], BrepPropsError> {
    face_integrals_to(topology, face, origin, REL_TOL).map(|(total, _)| total)
}

/// `face_integrals` to a chosen relative tolerance, with the summed magnitude
/// of what was integrated.
fn face_integrals_to<const N: usize>(
    topology: &Topology,
    face: Shape,
    origin: Point3,
    rel_tol: f64,
) -> Result<Panel<N>, BrepPropsError> {
    let id = face.id();
    if topology.kind(id) != Some(ShapeKind::Face) {
        return Err(bad(id, "shape is not a face"));
    }
    let surface = resolve_surface(topology, face).ok_or(BrepPropsError::MissingSurface(id))?;
    let periodic = surface.periodic();
    let domain = surface.domain();
    let outer_wire = topology
        .face_outer_wire(face)
        .ok_or_else(|| bad(id, "face has no outer wire"))?;
    let mut wires = vec![(outer_wire, true)];
    for wire in topology.face_inner_wires(face).unwrap_or(&[]) {
        wires.push((*wire, false));
    }

    let singular_v = match &surface {
        SurfaceGeom::Sphere(_) => (Some(-std::f64::consts::FRAC_PI_2), Some(std::f64::consts::FRAC_PI_2)),
        SurfaceGeom::Cone(_) => (Some(0.0), None),
        _ => (None, None),
    };
    let mut loops: Vec<Loop<'_>> = Vec::with_capacity(wires.len());
    for (wire, outer) in wires {
        let mut uses = build_uses(topology, face, &surface, wire)?;
        if uses.is_empty() {
            continue;
        }
        let winding = assemble_loop(id, &mut uses, periodic, singular_v)?;
        let area = if winding == (0, 0) {
            polyline_area(&uses)
        } else {
            0.0
        };
        loops.push(Loop {
            uses,
            outer,
            winding,
            area,
        });
    }
    if loops.is_empty() {
        return Err(bad(id, "face has no usable trimming loop"));
    }

    let sum_a: i64 = loops.iter().map(|l| l.winding.0).sum();
    if loops.iter().any(|l| l.winding.1 != 0) {
        return Err(bad(id, "loop winds the second periodic parameter"));
    }
    let any_a = loops.iter().any(|l| l.winding.0 != 0);
    if any_a && periodic.1 {
        return Err(bad(id, "winding loops on a doubly periodic surface need seams"));
    }
    // Integrate along the straight rulings where the surface has them: that
    // takes a few evaluations, while integrating around it from the first turn
    // to every trim sample repeatedly traverses the entire thread. The signed
    // volume of a helical side has its own exact primitive.
    let ruled = match &surface {
        SurfaceGeom::Helical(_) => N != 1,
        SurfaceGeom::Cylinder(_) => true,
        _ => false,
    };
    let form = if any_a || ruled { Form::Du } else { Form::Dv };

    let first_start = loops[0].uses[0]
        .endpoint(true)
        .ok_or_else(|| bad(id, "edge endpoints unavailable"))?;
    let u_ref = first_start.0 + loops[0].uses[0].shift.0;
    let v_ref = if form == Form::Du {
        match sum_a {
            0 => first_start.1 + loops[0].uses[0].shift.1,
            1 | -1 => {
                let bound = if sum_a > 0 { domain.1.1 } else { domain.1.0 };
                if !bound.is_finite() {
                    return Err(bad(id, "winding loop bounds an unbounded face"));
                }
                bound
            }
            _ => return Err(bad(id, "unbalanced winding of trimming loops")),
        }
    } else {
        0.0
    };

    let placement = face.placement();
    let ctx = FaceCtx {
        surface: &surface,
        placement,
        shift: placement.translation() - origin.to_vector(),
        sign: if face.orientation().is_reversed() { -1.0 } else { 1.0 },
        width_u: panel_width(&surface, true, periodic.0, domain.0),
        width_v: panel_width(&surface, false, periodic.1, domain.1),
        plane: PlaneFrame::of(
            &surface,
            placement,
            placement.translation() - origin.to_vector(),
            if face.orientation().is_reversed() { -1.0 } else { 1.0 },
        ),
    };

    let rule = rule();
    let mut total = [0.0; N];
    let mut magnitude = [0.0; N];
    for l in &loops {
        let sigma = if l.winding != (0, 0) {
            1.0
        } else {
            let s = if l.area >= 0.0 { 1.0 } else { -1.0 };
            if l.outer { s } else { -s }
        };
        for edge_use in &l.uses {
            let shift = edge_use.shift;
            let mut f = |p: f64| -> Option<[f64; N]> {
                let [u0, v0, du, dv] = edge_use.raw_at(p)?;
                let (u, v) = (u0 + shift.0, v0 + shift.1);
                // The inner integral is multiplied by `dv` (or `du`); where
                // that is exactly zero, as along a straight trim of constant
                // `v` (or `u`), the costly inner quadrature contributes
                // nothing. Only an exact zero is skipped.
                let zero_weight = match form {
                    Form::Dv => dv == 0.0,
                    Form::Du => du == 0.0,
                };
                if zero_weight {
                    return Some([0.0; N]);
                }
                let (inner, weight) = match form {
                    Form::Dv => (ctx.inner::<N>(true, v, u_ref, u), dv),
                    Form::Du => (ctx.inner::<N>(false, u, v_ref, v), -du),
                };
                let mut out = [0.0; N];
                for k in 0..N {
                    out[k] = inner[k] * weight;
                }
                Some(out)
            };
            // On a plane an affine trim makes the whole integrand a cubic
            // at most, which one panel integrates exactly.
            let knots = match edge_use.source {
                Source::Pcurve(ParameterCurve::BSpline { knots, .. }) => knots.as_slice(),
                _ => &[],
            };
            let (part, size) = if ctx.plane.is_some() && edge_use.is_affine_on_plane() {
                gl_panel(rule, edge_use.a, edge_use.b, &mut f)
            } else {
                adaptive::<N>(rule, edge_use.a, edge_use.b, knots, rel_tol, &mut f)
            }
            .ok_or_else(|| bad(id, "edge could not be mapped into the face parameter space"))?;
            let direction = if edge_use.reversed { -sigma } else { sigma };
            for k in 0..N {
                total[k] += direction * part[k];
                magnitude[k] += size[k];
            }
        }
    }
    Ok((total, magnitude))
}

// ---------------------------------------------------------------------------
// Occurrence traversal
// ---------------------------------------------------------------------------

fn child_occurrence(parent: Shape, child: Shape) -> Shape {
    Shape::new(
        child.id(),
        parent.orientation().compose(child.orientation()),
        parent.placement().compose(child.placement()),
    )
}

fn collect_faces(topology: &Topology, shape: Shape, out: &mut Vec<Shape>) {
    let children: Vec<Shape> = match topology.kind(shape.id()) {
        Some(ShapeKind::Face) => {
            out.push(shape);
            return;
        }
        Some(ShapeKind::Shell) => topology.shell_faces(shape).unwrap_or(&[]).to_vec(),
        Some(ShapeKind::Solid) => topology.solid_shells(shape).unwrap_or(&[]).to_vec(),
        Some(ShapeKind::Compound) => topology.compound_children(shape).unwrap_or(&[]).to_vec(),
        _ => return,
    };
    for child in children {
        collect_faces(topology, child_occurrence(shape, child), out);
    }
}

/// A root-frame point on the boundary of `face`, used to condition integrals.
fn reference_point(topology: &Topology, face: Shape) -> Option<Point3> {
    let wire = topology.face_outer_wire(face)?;
    let edge = *topology.wire_edges(wire)?.first()?;
    let range = topology.edge_parameter_range(edge)?;
    let curve = EdgeCurve::of(topology, edge)?;
    let local = wire
        .placement()
        .compose(edge.placement())
        .transform_point(curve.eval(range.0));
    let point = face.placement().transform_point(local);
    point.is_finite().then_some(point)
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

fn integration_origin(topology: &Topology, faces: &[Shape]) -> Point3 {
    let mut sum = Vector3::ZERO;
    let mut count = 0usize;
    for face in faces {
        if let Some(p) = reference_point(topology, *face) {
            sum += p.to_vector();
            count += 1;
        }
    }
    if count > 0 {
        (sum / count as f64).to_point()
    } else {
        Point3::ORIGIN
    }
}

/// Exact signed volume of the closed solid(s) under `root`, without computing
/// area, centroids or inertia. Voids (inner shells) subtract.
pub fn topology_signed_volume(topology: &Topology, root: Shape) -> Result<f64, BrepPropsError> {
    let mut faces = Vec::new();
    collect_faces(topology, root, &mut faces);
    if faces.is_empty() {
        return Err(BrepPropsError::Empty);
    }
    let origin = integration_origin(topology, &faces);
    let mut volume = 0.0;
    for face in faces {
        volume += face_integrals::<1>(topology, face, origin)?[0];
    }
    Ok(volume)
}

/// Whether the signed volume under `root` is certainly above `threshold`, from
/// a coarse integral. `false` means undecided, not that the volume is smaller.
pub(crate) fn volume_clearly_above(topology: &Topology, root: Shape, threshold: f64) -> bool {
    let mut faces = Vec::new();
    collect_faces(topology, root, &mut faces);
    let origin = integration_origin(topology, &faces);
    let (mut volume, mut magnitude) = (0.0, 0.0);
    for face in faces {
        let Ok((value, size)) = face_integrals_to::<1>(topology, face, origin, crate::tolerance::VOLUME_SIGN_REL_TOL) else {
            return false;
        };
        volume += value[0];
        magnitude += size[0];
    }
    volume - threshold > crate::tolerance::VOLUME_SIGN_MARGIN * magnitude
}

/// Volume, area, centroid and inertia of the closed solid(s) under `root`.
/// Voids (inner shells) subtract. Coordinates are the root's frame.
pub fn topology_mass_properties(
    topology: &Topology,
    root: Shape,
) -> Result<MassProperties, BrepPropsError> {
    let mut faces = Vec::new();
    collect_faces(topology, root, &mut faces);
    if faces.is_empty() {
        return Err(BrepPropsError::Empty);
    }

    let origin = integration_origin(topology, &faces);

    let mut total = [0.0; K];
    for face in &faces {
        let part = face_integrals::<K>(topology, *face, origin)?;
        for k in 0..K {
            total[k] += part[k];
        }
    }

    let area = total[0];
    let volume = total[4];
    let rel = if volume != 0.0 {
        Vector3::new(total[5], total[6], total[7]) / volume
    } else if area != 0.0 {
        Vector3::new(total[1], total[2], total[3]) / area
    } else {
        Vector3::ZERO
    };
    let (xx, yy, zz, xy, yz, zx) = (total[8], total[9], total[10], total[11], total[12], total[13]);
    let d = [rel.x, rel.y, rel.z];
    let about_origin = [
        [yy + zz, -xy, -zx],
        [-xy, xx + zz, -yz],
        [-zx, -yz, xx + yy],
    ];
    let d2 = rel.length_squared();
    let mut inertia = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let kronecker = if i == j { d2 } else { 0.0 };
            inertia[i][j] = about_origin[i][j] - volume * (kronecker - d[i] * d[j]);
        }
    }
    Ok(MassProperties::new(
        volume,
        area,
        origin + rel,
        inertia,
    ))
}

/// Mass properties plus every face's area, centroid, perimeter and planar
/// normal, computed from a single adaptive integration pass with one common
/// origin.
pub fn topology_mass_and_face_properties(
    topology: &Topology,
    root: Shape,
) -> Result<(MassProperties, Vec<(ShapeId, FaceProperties)>), BrepPropsError> {
    let mut faces = Vec::new();
    collect_faces(topology, root, &mut faces);
    if faces.is_empty() {
        return Err(BrepPropsError::Empty);
    }
    let origin = integration_origin(topology, &faces);
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(faces.len())
        .min(8);
    let compute_face = |face: Shape| -> Result<(ShapeId, [f64; K], FaceProperties), BrepPropsError> {
        let integrals = face_integrals::<K>(topology, face, origin)?;
        let area = integrals[0];
        let centroid = if area != 0.0 {
            origin + Vector3::new(integrals[1], integrals[2], integrals[3]) / area
        } else {
            origin
        };
        let mut perimeter = 0.0;
        let mut wires = Vec::new();
        if let Some(outer) = topology.face_outer_wire(face) {
            wires.push(outer);
        }
        wires.extend(topology.face_inner_wires(face).unwrap_or(&[]).iter().copied());
        for wire in wires {
            for edge in topology.wire_edges(wire).unwrap_or(&[]) {
                perimeter += edge_length(topology, *edge);
            }
        }
        let plane_normal = match resolve_surface(topology, face) {
            Some(SurfaceGeom::Plane(plane)) => {
                let n = face.placement().transform_vector(plane.normal.as_vector());
                Some(if face.orientation().is_reversed() { -n } else { n })
            }
            _ => None,
        };
        let properties = FaceProperties {
            face: face.id(),
            area,
            centroid,
            perimeter,
            plane_normal,
        };
        Ok((face.id(), integrals, properties))
    };
    let computed = if workers <= 1 || faces.len() < 16 {
        faces
            .iter()
            .map(|face| compute_face(*face))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    let compute_face = &compute_face;
                    let faces = &faces;
                    scope.spawn(move || {
                        let mut local = Vec::new();
                        for index in (worker..faces.len()).step_by(workers) {
                            local.push(compute_face(faces[index])?);
                        }
                        Ok::<_, BrepPropsError>(local)
                    })
                })
                .collect();
            let mut combined = Vec::with_capacity(faces.len());
            for handle in handles {
                let local = handle
                    .join()
                    .unwrap_or_else(|_| Err(BrepPropsError::Empty))?;
                combined.extend(local);
            }
            combined.sort_by_key(|(id, _, _)| *id);
            Ok::<_, BrepPropsError>(combined)
        })?
    };
    let mut total = [0.0; K];
    let mut face_list = Vec::with_capacity(faces.len());
    for (id, integrals, properties) in computed {
        for k in 0..K {
            total[k] += integrals[k];
        }
        face_list.push((id, properties));
    }
    let area = total[0];
    let volume = total[4];
    let rel = if volume != 0.0 {
        Vector3::new(total[5], total[6], total[7]) / volume
    } else if area != 0.0 {
        Vector3::new(total[1], total[2], total[3]) / area
    } else {
        Vector3::ZERO
    };
    let (xx, yy, zz, xy, yz, zx) = (total[8], total[9], total[10], total[11], total[12], total[13]);
    let d = [rel.x, rel.y, rel.z];
    let about_origin = [
        [yy + zz, -xy, -zx],
        [-xy, xx + zz, -yz],
        [-zx, -yz, xx + yy],
    ];
    let d2 = rel.length_squared();
    let mut inertia = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let kronecker = if i == j { d2 } else { 0.0 };
            inertia[i][j] = about_origin[i][j] - volume * (kronecker - d[i] * d[j]);
        }
    }
    let mass = MassProperties::new(volume, area, origin + rel, inertia);
    Ok((mass, face_list))
}

/// Exact properties of one face occurrence (placement/orientation applied).
pub fn face_properties(topology: &Topology, face: Shape) -> Result<FaceProperties, BrepPropsError> {
    let id = face.id();
    if topology.kind(id) != Some(ShapeKind::Face) {
        return Err(bad(id, "shape is not a face"));
    }
    let origin = reference_point(topology, face).unwrap_or(Point3::ORIGIN);
    let integrals = face_integrals::<K>(topology, face, origin)?;
    let area = integrals[0];
    let centroid = if area != 0.0 {
        origin + Vector3::new(integrals[1], integrals[2], integrals[3]) / area
    } else {
        origin
    };

    let mut perimeter = 0.0;
    let mut wires = Vec::new();
    if let Some(outer) = topology.face_outer_wire(face) {
        wires.push(outer);
    }
    wires.extend(topology.face_inner_wires(face).unwrap_or(&[]).iter().copied());
    for wire in wires {
        for edge in topology.wire_edges(wire).unwrap_or(&[]) {
            perimeter += edge_length(topology, *edge);
        }
    }

    let plane_normal = match resolve_surface(topology, face) {
        Some(SurfaceGeom::Plane(plane)) => {
            let n = face.placement().transform_vector(plane.normal.as_vector());
            Some(if face.orientation().is_reversed() { -n } else { n })
        }
        _ => None,
    };

    Ok(FaceProperties {
        face: id,
        area,
        centroid,
        perimeter,
        plane_normal,
    })
}

#[cfg(test)]
mod helical_volume_tests {
    use super::*;
    use crate::math::{Axis3, Direction3};
    use crate::surfaces::HelicalSurface;

    #[test]
    fn axial_volume_matches_full_quadrature_on_partial_and_reversed_spans() {
        for handed in [-1.0, 1.0] {
            let surface = SurfaceGeom::Helical(
                HelicalSurface::new(
                    Axis3::new(Point3::new(8.0, 3.0, -4.0), Direction3::X),
                    Direction3::Y,
                    4.0,
                    1.5,
                    handed,
                    120.0,
                    [[0.2, -0.5], [1.1, 0.4]],
                )
                .unwrap(),
            );
            let ctx = FaceCtx {
                surface: &surface,
                placement: Transform3::IDENTITY,
                shift: Vector3::new(-1.0, 4.0, 12.0),
                sign: -1.0,
                width_u: 0.75,
                width_v: 0.125,
                plane: None,
            };
            for (a, b) in [(0.3, 0.4), (0.25, 109.9), (33.0, 2.1)] {
                let exact = ctx.inner::<1>(true, 0.37, a, b)[0];
                let reference = ctx.inner::<K>(true, 0.37, a, b)[4];
                assert!((exact - reference).abs() < 1e-10 * reference.abs().max(1.0));
            }
        }
    }

    #[test]
    fn ruling_integrals_match_full_quadrature() {
        for (handed, profile) in [
            (1.0, [[0.2, -0.5], [1.1, 0.4]]),
            (-1.0, [[1.4, 0.3], [-0.8, 0.3]]),
        ] {
            let surface = SurfaceGeom::Helical(
                HelicalSurface::new(
                    Axis3::new(Point3::new(8.0, 3.0, -4.0), Direction3::X),
                    Direction3::Y,
                    4.0,
                    1.5,
                    handed,
                    120.0,
                    profile,
                )
                .unwrap(),
            );
            let ctx = FaceCtx {
                surface: &surface,
                placement: Transform3::from_rotation(crate::math::Quaternion::from_axis_angle(
                    Direction3::Z,
                    0.7,
                )),
                shift: Vector3::new(-1.0, 4.0, 12.0),
                sign: -1.0,
                width_u: 0.75,
                width_v: 0.125,
                plane: None,
            };
            for (u, from, to) in [(0.3, 0.0, 1.0), (77.2, 0.9, 0.15), (119.0, 0.4, 0.41)] {
                let fast = ctx.inner::<K>(false, u, from, to);
                let (reference, size) = adaptive::<K>(rule(), from, to, &[], REL_TOL, &mut |v| {
                    Some(ctx.integrand::<K>(u, v))
                })
                .unwrap();
                for k in 0..K {
                    assert!((fast[k] - reference[k]).abs() <= 1e-12 * size[k].max(1.0), "{k}");
                }
            }
        }
    }
}
