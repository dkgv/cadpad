//! World-space typed geometry helpers for the general (curved) boolean path.
//!
//! The general boolean works on the exact typed geometry behind topology
//! handles ([`SurfaceGeom`], [`CurveGeom`]) after applying occurrence
//! placements. This module provides the numeric kernels the pipeline needs
//! on top of that geometry: signed distances and gradients for every surface
//! family, curve–surface root finding, curve–curve crossing refinement,
//! projection of points onto two-surface intersections, iso-parameter seam
//! curves, and G7 pcurve construction (exact lines where the parameter-space
//! image is linear, cubic Hermite B-splines otherwise, refined until the
//! 32-sample consistency check holds).

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use crate::curves::{BSplineCurve, Circle, Curve as GeomCurve, Line};
use crate::geom::{CurveGeom, SurfaceGeom};
use crate::math::{Aabb3, Direction3, Point2, Point3, Transform3, Vector3};
use crate::spatial::expand_aabb;
use crate::surfaces::{ParameterCurve, Surface as GeomSurface};
use crate::tolerance::{
    ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, HELIX_LINE_MARGIN_MM, SECTION_SLOPE_STEP_RAD,
};

/// Linear coincidence tolerance of the general path.
pub(crate) const TOL: f64 = CONFUSION_TOLERANCE_MM;

/// Coincidence tolerance for parameter-space node positions.
pub(crate) fn uv_tol() -> f64 {
    CONFUSION_TOLERANCE_MM * 100.0
}

/// Ill-conditioning threshold for 2x2 normal equations.
fn det_floor() -> f64 {
    ANGULAR_TOLERANCE_RAD * 1.0e6
}

// ---------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------

/// Typed surface in world coordinates.
#[derive(Clone, Debug)]
pub(crate) struct WSurf {
    pub geom: SurfaceGeom,
}

impl WSurf {
    pub fn new(geom: SurfaceGeom) -> Self {
        Self { geom }
    }

    fn dyn_surface(&self) -> &dyn GeomSurface {
        match &self.geom {
            SurfaceGeom::Plane(s) => s,
            SurfaceGeom::Cylinder(s) => s,
            SurfaceGeom::Cone(s) => s,
            SurfaceGeom::Sphere(s) => s,
            SurfaceGeom::Torus(s) => s,
            SurfaceGeom::Nurbs(s) => s,
            SurfaceGeom::Helical(s) => s,
        }
    }

    pub fn is_plane(&self) -> bool {
        matches!(self.geom, SurfaceGeom::Plane(_))
    }

    pub fn period_u(&self) -> Option<f64> {
        match self.geom {
            SurfaceGeom::Cylinder(_)
            | SurfaceGeom::Cone(_)
            | SurfaceGeom::Sphere(_)
            | SurfaceGeom::Torus(_) => Some(TAU),
            _ => None,
        }
    }

    pub fn period_v(&self) -> Option<f64> {
        match self.geom {
            SurfaceGeom::Torus(_) => Some(TAU),
            _ => None,
        }
    }

    /// Parameter lines that collapse to a single 3D point (sphere poles,
    /// cone apex): `(low v, high v)`.
    pub fn singular_v(&self) -> (Option<f64>, Option<f64>) {
        match self.geom {
            SurfaceGeom::Sphere(_) => (Some(-FRAC_PI_2), Some(FRAC_PI_2)),
            SurfaceGeom::Cone(_) => (Some(0.0), None),
            _ => (None, None),
        }
    }

    pub fn eval(&self, uv: Point2) -> Point3 {
        self.geom.eval(uv.x, uv.y)
    }

    pub fn derivs(&self, uv: Point2) -> (Vector3, Vector3) {
        self.dyn_surface().first_derivatives(uv.x, uv.y)
    }

    pub fn second_derivs(&self, uv: Point2) -> (Vector3, Vector3, Vector3) {
        self.dyn_surface().second_derivatives(uv.x, uv.y)
    }

    /// Natural unit normal.
    pub fn normal(&self, uv: Point2) -> Option<Vector3> {
        self.geom.normal(uv.x, uv.y)
    }

    pub fn inverse(&self, p: Point3) -> Option<Point2> {
        self.geom.inverse(p).map(|(u, v)| Point2::new(u, v))
    }

    /// Signed distance, positive on the side the natural normal points to.
    pub fn signed_distance(&self, p: Point3) -> f64 {
        match &self.geom {
            SurfaceGeom::Plane(s) => (p - s.origin).dot(s.normal.as_vector()),
            SurfaceGeom::Cylinder(s) => {
                let d = p - s.origin;
                let a = s.axis.as_vector();
                (d - a * d.dot(a)).length() - s.radius
            }
            SurfaceGeom::Cone(s) => {
                let d = p - s.apex;
                let a = s.axis.as_vector();
                let h = d.dot(a);
                let rho = (d - a * h).length();
                let (sin_a, cos_a) = s.half_angle.sin_cos();
                rho * cos_a - h * sin_a
            }
            SurfaceGeom::Sphere(s) => (p - s.center).length() - s.radius,
            SurfaceGeom::Torus(s) => {
                let d = p - s.center;
                let a = s.axis.as_vector();
                let h = d.dot(a);
                let rho = (d - a * h).length();
                let dr = rho - s.major_radius;
                (dr * dr + h * h).sqrt() - s.minor_radius
            }
            SurfaceGeom::Nurbs(s) => {
                match crate::closest::closest_point_on_surface(s, p) {
                    Some(c) => {
                        let n = GeomSurface::normal(s, c.u, c.v)
                            .map(|d| d.as_vector())
                            .unwrap_or(Vector3::ZERO);
                        (p - c.point).dot(n)
                    }
                    None => f64::INFINITY,
                }
            }
            SurfaceGeom::Helical(s) => match s.inverse(p) {
                Some((u, v)) => {
                    let n = GeomSurface::normal(s, u, v)
                        .map(|d| d.as_vector())
                        .unwrap_or(Vector3::ZERO);
                    (p - GeomSurface::eval(s, u, v)).dot(n)
                }
                None => f64::INFINITY,
            },
        }
    }

    /// Unit gradient of [`WSurf::signed_distance`].
    pub fn gradient(&self, p: Point3) -> Option<Vector3> {
        match &self.geom {
            SurfaceGeom::Plane(s) => Some(s.normal.as_vector()),
            SurfaceGeom::Cylinder(s) => {
                let d = p - s.origin;
                let a = s.axis.as_vector();
                (d - a * d.dot(a)).normalize().map(|x| x.as_vector())
            }
            SurfaceGeom::Cone(s) => {
                let d = p - s.apex;
                let a = s.axis.as_vector();
                let radial = (d - a * d.dot(a)).normalize()?.as_vector();
                let (sin_a, cos_a) = s.half_angle.sin_cos();
                Some(radial * cos_a - a * sin_a)
            }
            SurfaceGeom::Sphere(s) => (p - s.center).normalize().map(|x| x.as_vector()),
            SurfaceGeom::Torus(s) => {
                let d = p - s.center;
                let a = s.axis.as_vector();
                let radial = (d - a * d.dot(a)).normalize()?.as_vector();
                let tube = s.center + radial * s.major_radius;
                (p - tube).normalize().map(|x| x.as_vector())
            }
            SurfaceGeom::Nurbs(s) => {
                let c = crate::closest::closest_point_on_surface(s, p)?;
                GeomSurface::normal(s, c.u, c.v).map(|d| d.as_vector())
            }
            SurfaceGeom::Helical(s) => {
                let (u, v) = s.inverse(p)?;
                GeomSurface::normal(s, u, v).map(|d| d.as_vector())
            }
        }
    }

    /// Exact curve of the iso-line `u = const` between `v0` and `v1`,
    /// parameterized so that the parameter is affine in `v`.
    pub fn iso_u(&self, u: f64, v0: f64, v1: f64) -> Option<(CurveGeom, f64, f64)> {
        match &self.geom {
            SurfaceGeom::Cylinder(s) => {
                let radial = radial_dir(s.x_axis.as_vector(), s.y_axis(), u);
                let line = Line::new(s.origin + radial * s.radius, s.axis);
                Some((CurveGeom::Line(line), v0, v1))
            }
            SurfaceGeom::Cone(s) => {
                let radial = radial_dir(s.x_axis.as_vector(), s.y_axis(), u);
                let dir = radial * s.half_angle.tan() + s.axis.as_vector();
                let len = dir.length();
                let line = Line::new(s.apex, dir.normalize()?);
                Some((CurveGeom::Line(line), v0 * len, v1 * len))
            }
            SurfaceGeom::Sphere(s) => {
                let radial = radial_dir(s.x_axis.as_vector(), s.y_axis(), u);
                let normal = Direction3::new(radial.cross(s.axis.as_vector()))?;
                let circle =
                    Circle::with_x_axis(s.center, normal, Direction3::new(radial)?, s.radius)?;
                Some((CurveGeom::Circle(circle), v0, v1))
            }
            SurfaceGeom::Torus(s) => {
                let radial = radial_dir(s.x_axis.as_vector(), s.y_axis(), u);
                let normal = Direction3::new(radial.cross(s.axis.as_vector()))?;
                let circle = Circle::with_x_axis(
                    s.center + radial * s.major_radius,
                    normal,
                    Direction3::new(radial)?,
                    s.minor_radius,
                )?;
                Some((CurveGeom::Circle(circle), v0, v1))
            }
            _ => None,
        }
    }

    /// Exact curve of the iso-line `v = const` between `u0` and `u1`.
    pub fn iso_v(&self, v: f64, u0: f64, u1: f64) -> Option<(CurveGeom, f64, f64)> {
        match &self.geom {
            SurfaceGeom::Cylinder(s) => {
                let c = Circle::with_x_axis(
                    s.origin + s.axis.as_vector() * v,
                    s.axis,
                    s.x_axis,
                    s.radius,
                )?;
                Some((CurveGeom::Circle(c), u0, u1))
            }
            SurfaceGeom::Cone(s) => {
                let c = Circle::with_x_axis(
                    s.apex + s.axis.as_vector() * v,
                    s.axis,
                    s.x_axis,
                    v * s.half_angle.tan(),
                )?;
                Some((CurveGeom::Circle(c), u0, u1))
            }
            SurfaceGeom::Sphere(s) => {
                let c = Circle::with_x_axis(
                    s.center + s.axis.as_vector() * (s.radius * v.sin()),
                    s.axis,
                    s.x_axis,
                    s.radius * v.cos(),
                )?;
                Some((CurveGeom::Circle(c), u0, u1))
            }
            SurfaceGeom::Torus(s) => {
                let c = Circle::with_x_axis(
                    s.center + s.axis.as_vector() * (s.minor_radius * v.sin()),
                    s.axis,
                    s.x_axis,
                    s.major_radius + s.minor_radius * v.cos(),
                )?;
                Some((CurveGeom::Circle(c), u0, u1))
            }
            _ => None,
        }
    }

    pub fn transformed(&self, t: &Transform3) -> Self {
        let geom = match &self.geom {
            SurfaceGeom::Plane(s) => SurfaceGeom::Plane(s.transformed(t)),
            SurfaceGeom::Cylinder(s) => SurfaceGeom::Cylinder(s.transformed(t)),
            SurfaceGeom::Cone(s) => SurfaceGeom::Cone(s.transformed(t)),
            SurfaceGeom::Sphere(s) => SurfaceGeom::Sphere(s.transformed(t)),
            SurfaceGeom::Torus(s) => SurfaceGeom::Torus(s.transformed(t)),
            SurfaceGeom::Nurbs(s) => SurfaceGeom::Nurbs(s.transformed(t)),
            SurfaceGeom::Helical(s) => SurfaceGeom::Helical(s.transformed(t)),
        };
        Self { geom }
    }

    /// The same plane with the opposite normal and swapped parameter axes
    /// (`(u, v) -> (v, u)`), or `None` for non-planar surfaces.
    pub fn flipped_plane(&self) -> Option<Self> {
        match &self.geom {
            SurfaceGeom::Plane(p) => {
                let y = Direction3::new(p.y_axis())?;
                let flipped = crate::surfaces::Plane::with_x_axis(p.origin, -p.normal, y)?;
                Some(Self::new(SurfaceGeom::Plane(flipped)))
            }
            _ => None,
        }
    }

    /// Whether straight 3D segments lying on this surface map to straight
    /// parameter-space segments (planes, cylinder and cone generators).
    pub fn lines_are_straight_in_uv(&self) -> bool {
        matches!(
            self.geom,
            SurfaceGeom::Plane(_) | SurfaceGeom::Cylinder(_) | SurfaceGeom::Cone(_)
        )
    }

    /// Wrap `uv` so it is the periodic copy nearest `reference`.
    pub fn unwrap_near(&self, uv: Point2, reference: Point2) -> Point2 {
        let mut out = uv;
        if let Some(p) = self.period_u() {
            out.x = unwrap_value(out.x, reference.x, p);
        }
        if let Some(p) = self.period_v() {
            out.y = unwrap_value(out.y, reference.y, p);
        }
        out
    }

    /// Whether `v` lies on a singular parameter line.
    pub fn is_singular_v(&self, v: f64) -> bool {
        let (lo, hi) = self.singular_v();
        let eps = uv_tol();
        lo.is_some_and(|x| (v - x).abs() <= eps) || hi.is_some_and(|x| (v - x).abs() <= eps)
    }
}

fn radial_dir(x: Vector3, y: Vector3, u: f64) -> Vector3 {
    let (s, c) = u.sin_cos();
    x * c + y * s
}

/// Shift `value` by multiples of `period` to the copy nearest `reference`.
pub(crate) fn unwrap_value(value: f64, reference: f64, period: f64) -> f64 {
    let k = ((reference - value) / period).round();
    value + k * period
}

// ---------------------------------------------------------------------------
// Curves
// ---------------------------------------------------------------------------

/// Typed curve in world coordinates.
#[derive(Clone, Debug)]
pub(crate) struct WCurve {
    pub geom: CurveGeom,
}

impl WCurve {
    pub fn new(geom: CurveGeom) -> Self {
        Self { geom }
    }

    fn dyn_curve(&self) -> Option<&dyn GeomCurve> {
        match &self.geom {
            CurveGeom::Segment { .. } => None,
            CurveGeom::Line(c) => Some(c),
            CurveGeom::Circle(c) => Some(c),
            CurveGeom::Arc(c) => Some(c),
            CurveGeom::Ellipse(c) => Some(c),
            CurveGeom::Bezier(c) => Some(c),
            CurveGeom::BSpline(c) => Some(c),
            CurveGeom::Helix(c) => Some(c),
        }
    }

    pub fn eval(&self, t: f64) -> Point3 {
        self.geom.eval(t)
    }

    pub fn d1(&self, t: f64) -> Vector3 {
        match &self.geom {
            CurveGeom::Segment { start, end } => *end - *start,
            _ => self.dyn_curve().map_or(Vector3::ZERO, |c| c.first_derivative(t)),
        }
    }

    pub fn d2(&self, t: f64) -> Vector3 {
        match &self.geom {
            CurveGeom::Segment { .. } => Vector3::ZERO,
            _ => self.dyn_curve().map_or(Vector3::ZERO, |c| c.second_derivative(t)),
        }
    }

    pub fn is_straight(&self) -> bool {
        matches!(self.geom, CurveGeom::Segment { .. } | CurveGeom::Line(_))
    }

    /// Natural period of closed analytic curves.
    pub fn period(&self) -> Option<f64> {
        match self.geom {
            CurveGeom::Circle(_) | CurveGeom::Arc(_) | CurveGeom::Ellipse(_) => Some(TAU),
            _ => None,
        }
    }

    pub fn transformed(&self, t: &Transform3) -> Self {
        let geom = match &self.geom {
            CurveGeom::Segment { start, end } => CurveGeom::Segment {
                start: t.transform_point(*start),
                end: t.transform_point(*end),
            },
            CurveGeom::Line(c) => CurveGeom::Line(c.transformed(t)),
            CurveGeom::Circle(c) => CurveGeom::Circle(c.transformed(t)),
            CurveGeom::Arc(c) => CurveGeom::Arc(c.transformed(t)),
            CurveGeom::Ellipse(c) => CurveGeom::Ellipse(c.transformed(t)),
            CurveGeom::Bezier(c) => CurveGeom::Bezier(c.transformed(t)),
            CurveGeom::BSpline(c) => CurveGeom::BSpline(c.transformed(t)),
            CurveGeom::Helix(c) => CurveGeom::Helix(c.transformed(t)),
        };
        Self { geom }
    }

    /// Number of polyline segments used for topology decisions over
    /// `[t0, t1]`.
    pub fn sample_count(&self, t0: f64, t1: f64) -> usize {
        let span = (t1 - t0).abs();
        match &self.geom {
            CurveGeom::Segment { .. } | CurveGeom::Line(_) => 1,
            CurveGeom::Circle(_) | CurveGeom::Arc(_) | CurveGeom::Ellipse(_) | CurveGeom::Helix(_) => {
                ((span / (PI / 64.0)).ceil() as usize).clamp(4, 4096)
            }
            CurveGeom::Bezier(c) => (c.control_points().len() * 16).clamp(16, 512),
            CurveGeom::BSpline(c) => (c.control_points().len() * 4).clamp(32, 2048),
        }
    }

    /// Closest parameter in `[t0, t1]` (with `t0 <= t1`) to `p` and the
    /// distance to it.
    pub fn closest_param(&self, p: Point3, t0: f64, t1: f64) -> (f64, f64) {
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        match &self.geom {
            CurveGeom::Segment { start, end } => {
                let d = *end - *start;
                let len2 = d.length_squared();
                let t = if len2 > 0.0 {
                    ((p - *start).dot(d) / len2).clamp(lo, hi)
                } else {
                    lo
                };
                (t, self.eval(t).distance(p))
            }
            CurveGeom::Line(l) => {
                let t = (p - l.origin).dot(l.direction.as_vector()).clamp(lo, hi);
                (t, self.eval(t).distance(p))
            }
            CurveGeom::Circle(c) => {
                let t = closest_circle_angle(c, p, lo, hi, |t| self.eval(t));
                (t, self.eval(t).distance(p))
            }
            CurveGeom::Arc(a) => {
                let t = closest_circle_angle(&a.circle, p, lo, hi, |t| self.eval(t));
                (t, self.eval(t).distance(p))
            }
            _ => self.closest_param_numeric(p, lo, hi),
        }
    }

    /// True when `p` is certainly farther than `gap` from this B-spline: it lies
    /// that far outside the box of the control points, which contains the curve.
    pub fn hull_clear_of(&self, p: Point3, gap: f64) -> bool {
        let CurveGeom::BSpline(c) = &self.geom else {
            return false;
        };
        if c.weights().is_some_and(|w| w.iter().any(|w| *w <= 0.0)) {
            return false;
        }
        let points = c.control_points();
        let clear = |at: fn(&Point3) -> f64| {
            let v = at(&p);
            points.iter().all(|q| at(q) > v + gap) || points.iter().all(|q| at(q) < v - gap)
        };
        clear(|q| q.x) || clear(|q| q.y) || clear(|q| q.z)
    }

    fn closest_param_numeric(&self, p: Point3, lo: f64, hi: f64) -> (f64, f64) {
        let n = self.sample_count(lo, hi).max(16) * 2;
        let mut best_t = lo;
        let mut best_d = f64::INFINITY;
        let (first, last) = self.helix_samples_near(p, lo, hi, n).unwrap_or((0, n));
        for i in first..=last {
            let t = lo + (hi - lo) * (i as f64) / (n as f64);
            let d = self.eval(t).distance(p);
            if d < best_d {
                best_d = d;
                best_t = t;
            }
        }
        let mut t = best_t;
        for _ in 0..40 {
            let c = self.eval(t);
            let d1 = self.d1(t);
            let d2 = self.d2(t);
            let f = (c - p).dot(d1);
            let fp = d1.dot(d1) + (c - p).dot(d2);
            if fp.abs() <= f64::MIN_POSITIVE {
                break;
            }
            let next = (t - f / fp).clamp(lo, hi);
            if (next - t).abs() <= f64::EPSILON * (1.0 + t.abs()) {
                t = next;
                break;
            }
            t = next;
        }
        let d = self.eval(t).distance(p);
        if d <= best_d {
            (t, d)
        } else {
            (best_t, best_d)
        }
    }

    /// The samples of a long helix that can be nearest to `p`, out of `n` equal
    /// steps over `[lo, hi]`. Height along the axis is affine in the parameter
    /// and bounds the distance from below, so once one turn beside `p` has been
    /// measured, turns farther away in height than that cannot be nearer.
    fn helix_samples_near(&self, p: Point3, lo: f64, hi: f64, n: usize) -> Option<(usize, usize)> {
        let CurveGeom::Helix(h) = &self.geom else {
            return None;
        };
        let step = (hi - lo) / n as f64;
        let rise = h.pitch.abs() / TAU * step;
        if !(rise > 0.0 && rise.is_finite()) || hi - lo <= 2.0 * TAU {
            return None;
        }
        let height = (p - h.axis.origin).dot(h.axis.direction.as_vector());
        let level = (height * TAU / h.pitch - lo) / step;
        let clamp = |i: f64| i.clamp(0.0, n as f64) as usize;
        let turn = TAU / step;
        let nearest = (clamp(level - turn * 0.5)..=clamp(level + turn * 0.5))
            .map(|i| self.eval(lo + (hi - lo) * (i as f64) / (n as f64)).distance(p))
            .fold(f64::INFINITY, f64::min);
        let reach = (nearest + TOL) / rise + 1.0;
        Some((clamp((level - reach).floor()), clamp((level + reach).ceil())))
    }

    /// Axis-aligned box of `[t0, t1]` from a polyline, expanded by the
    /// maximal chord sagitta estimate.
    pub fn aabb(&self, t0: f64, t1: f64) -> Aabb3 {
        if let CurveGeom::Helix(helix) = &self.geom {
            return hex_aabb(helix, t0, t1);
        }
        let n = self.sample_count(t0, t1).max(1) * 2;
        let mut aabb = Aabb3::empty();
        let mut max_step = 0.0f64;
        let mut prev = self.eval(t0);
        aabb.include_point(prev);
        for i in 1..=n {
            let p = self.eval(t0 + (t1 - t0) * (i as f64) / (n as f64));
            max_step = max_step.max(p.distance(prev));
            aabb.include_point(p);
            prev = p;
        }
        if self.is_straight() {
            crate::spatial::expand_aabb(aabb, TOL)
        } else {
            crate::spatial::expand_aabb(aabb, max_step * 0.25 + TOL)
        }
    }
}

fn closest_circle_angle(
    c: &Circle,
    p: Point3,
    lo: f64,
    hi: f64,
    eval: impl Fn(f64) -> Point3,
) -> f64 {
    let d = p - c.center;
    let x = d.dot(c.x_axis.as_vector());
    let y = d.dot(c.y_axis());
    let theta = y.atan2(x);
    let k = ((lo - theta) / TAU).ceil();
    let cand = theta + k * TAU;
    if cand <= hi {
        return cand;
    }
    // Outside the arc: nearer endpoint.
    if eval(lo).distance(p) <= eval(hi).distance(p) {
        lo
    } else {
        hi
    }
}

// ---------------------------------------------------------------------------
// Root finding
// ---------------------------------------------------------------------------

fn bisect_root(f: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64, mut fa: f64) -> f64 {
    for _ in 0..200 {
        let m = 0.5 * (a + b);
        if m <= a || m >= b {
            break;
        }
        let fm = f(m);
        if fm == 0.0 {
            return m;
        }
        if (fa < 0.0) == (fm < 0.0) {
            a = m;
            fa = fm;
        } else {
            b = m;
        }
    }
    0.5 * (a + b)
}

fn golden_min(f: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    let g = 0.5 * (5.0f64.sqrt() - 1.0);
    let mut c = b - g * (b - a);
    let mut d = a + g * (b - a);
    let mut fc = f(c);
    let mut fd = f(d);
    for _ in 0..120 {
        if (b - a).abs() <= f64::EPSILON * (1.0 + a.abs() + b.abs()) {
            break;
        }
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - g * (b - a);
            fc = f(c);
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + g * (b - a);
            fd = f(d);
        }
    }
    0.5 * (a + b)
}

/// Parameters in `[t0, t1]` where `c` meets surface `s` (transversal
/// crossings and tangential touches). Returns an empty list when the curve
/// lies on the surface over the whole interval (overlap).
pub(crate) fn curve_surface_roots(c: &WCurve, t0: f64, t1: f64, s: &WSurf) -> Vec<f64> {
    let g = |t: f64| s.signed_distance(c.eval(t));
    let mut roots = Vec::new();
    if c.is_straight() && s.is_plane() {
        let g0 = g(t0);
        let g1 = g(t1);
        if g0.abs() <= TOL && g1.abs() <= TOL {
            return roots;
        }
        if g0.abs() <= TOL {
            roots.push(t0);
        } else if g1.abs() <= TOL {
            roots.push(t1);
        } else if (g0 < 0.0) != (g1 < 0.0) {
            roots.push(t0 + (t1 - t0) * g0 / (g0 - g1));
        }
        return roots;
    }
    let n = (c.sample_count(t0, t1) * 2).max(96);
    let ts: Vec<f64> = (0..=n)
        .map(|i| t0 + (t1 - t0) * (i as f64) / (n as f64))
        .collect();
    let gs: Vec<f64> = ts.iter().map(|&t| g(t)).collect();
    if gs.iter().all(|v| v.abs() <= TOL * 4.0) {
        return roots;
    }
    if let (CurveGeom::Line(line), SurfaceGeom::Helical(h)) = (&c.geom, &s.geom) {
        // Sampling skips turns of a long thread; solve for each one.
        roots = h.line_parameters(
            line.origin,
            line.direction,
            t0.min(t1),
            t0.max(t1),
            HELIX_LINE_MARGIN_MM,
        );
        roots.extend([t0, t1].into_iter().filter(|&t| g(t).abs() <= TOL));
        return distinct_roots(c, roots);
    }
    if gs[0].abs() <= TOL {
        roots.push(t0);
    }
    for i in 0..n {
        let (a, b) = (ts[i], ts[i + 1]);
        let (fa, fb) = (gs[i], gs[i + 1]);
        if fb.abs() <= TOL {
            roots.push(b);
            continue;
        }
        if fa.abs() <= TOL {
            continue;
        }
        if (fa < 0.0) != (fb < 0.0) {
            roots.push(bisect_root(&g, a, b, fa));
        }
    }
    // Tangential touches: local minima of |g| without a sign change.
    let abs_g = |t: f64| g(t).abs();
    for i in 1..n {
        let (fm, f0, fp) = (gs[i - 1], gs[i], gs[i + 1]);
        if (fm < 0.0) != (f0 < 0.0) || (f0 < 0.0) != (fp < 0.0) {
            continue;
        }
        if f0.abs() <= fm.abs() && f0.abs() <= fp.abs() && f0.abs() > TOL {
            let t = golden_min(&abs_g, ts[i - 1], ts[i + 1]);
            if abs_g(t) <= TOL {
                roots.push(t);
            }
        }
    }
    roots.retain(|&t| g(t).abs() <= TOL * 4.0);
    distinct_roots(c, roots)
}

/// Sort roots and drop repeats of the same point.
fn distinct_roots(c: &WCurve, mut roots: Vec<f64>) -> Vec<f64> {
    roots.sort_by(|a, b| a.total_cmp(b));
    let mut out: Vec<f64> = Vec::with_capacity(roots.len());
    for t in roots {
        if let Some(&last) = out.last() {
            if c.eval(t).distance(c.eval(last)) <= TOL {
                continue;
            }
        }
        out.push(t);
    }
    out
}

fn cos_range(lo: f64, hi: f64, phase: f64) -> (f64, f64) {
    if hi - lo >= TAU {
        return (-1.0, 1.0);
    }
    let c_lo = (lo - phase).cos();
    let c_hi = (hi - phase).cos();
    let mut min = c_lo.min(c_hi);
    let mut max = c_lo.max(c_hi);
    let mut top = phase + TAU * ((lo - phase) / TAU).ceil();
    top += TAU * ((lo - top) / TAU).ceil();
    if top <= hi + f64::EPSILON {
        max = 1.0;
    }
    let mut bottom = phase + PI;
    bottom += TAU * ((lo - bottom) / TAU).ceil();
    if bottom <= hi + f64::EPSILON {
        min = -1.0;
    }
    (min, max)
}

fn hex_aabb(helix: &crate::curves::Helix, t0: f64, t1: f64) -> Aabb3 {
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    let axis = helix.axis.direction.as_vector();
    let x = helix.x_axis.as_vector();
    let y = helix.axis.direction.cross(helix.x_axis);
    let center = helix.axis.origin;
    let advance = helix.pitch / TAU;
    let center_array = [center.x, center.y, center.z];
    let axis_array = [axis.x, axis.y, axis.z];
    let x_array = [x.x, x.y, x.z];
    let y_array = [y.x, y.y, y.z];
    let mut min = [0.0; 3];
    let mut max = [0.0; 3];
    for index in 0..3 {
        let eu = x_array[index];
        let ev = y_array[index];
        let amplitude = (eu * eu + ev * ev).sqrt();
        let (cos_min, cos_max) = if amplitude <= f64::EPSILON {
            (0.0, 0.0)
        } else {
            cos_range(lo, hi, ev.atan2(eu))
        };
        let radial_min = helix.radius * amplitude * cos_min;
        let radial_max = helix.radius * amplitude * cos_max;
        let axial_a = axis_array[index] * advance * lo;
        let axial_b = axis_array[index] * advance * hi;
        let (axial_min, axial_max) = if axial_a <= axial_b {
            (axial_a, axial_b)
        } else {
            (axial_b, axial_a)
        };
        min[index] = center_array[index] + radial_min + axial_min;
        max[index] = center_array[index] + radial_max + axial_max;
    }
    expand_aabb(
        Aabb3::from_points([
            Point3::new(min[0], min[1], min[2]),
            Point3::new(max[0], max[1], max[2]),
        ]),
        TOL * 4.0,
    )
}

fn boxes_separated(a: Aabb3, b: Aabb3, tolerance: f64) -> bool {
    a.min.x > b.max.x + tolerance
        || a.max.x + tolerance < b.min.x
        || a.min.y > b.max.y + tolerance
        || a.max.y + tolerance < b.min.y
        || a.min.z > b.max.z + tolerance
        || a.max.z + tolerance < b.min.z
}

/// The polyline [`curve_curve_points`] brackets a curve's crossings with,
/// kept while the same curve and range meet many others.
pub(crate) type CurveSamples = std::sync::OnceLock<std::sync::Arc<[(f64, Point3)]>>;

fn sample_curve(c: &WCurve, t0: f64, t1: f64) -> std::sync::Arc<[(f64, Point3)]> {
    let n = (c.sample_count(t0, t1) * 2).max(16);
    (0..=n)
        .map(|i| {
            let t = t0 + (t1 - t0) * (i as f64) / (n as f64);
            (t, c.eval(t))
        })
        .collect()
}

/// Parameter pairs where two curves cross (or touch) within tolerance.
/// Pairs where the curves run parallel (overlap) are skipped: overlap end
/// points are existing vertices.
#[cfg(test)]
pub(crate) fn curve_curve_points(
    a: &WCurve,
    a0: f64,
    a1: f64,
    b: &WCurve,
    b0: f64,
    b1: f64,
) -> Vec<(f64, f64)> {
    curve_curve_points_sampled((a, a0, a1, &CurveSamples::new()), (b, b0, b1, &CurveSamples::new()))
}

/// [`curve_curve_points`] with the samples kept for each curve and range.
pub(crate) fn curve_curve_points_sampled(
    (a, a0, a1, a_samples): (&WCurve, f64, f64, &CurveSamples),
    (b, b0, b1, b_samples): (&WCurve, f64, f64, &CurveSamples),
) -> Vec<(f64, f64)> {
    let whole = (b0, b1);
    if let (CurveGeom::Helix(ha), CurveGeom::Helix(hb)) = (&a.geom, &b.geom) {
        let da = ha.axis.direction.as_vector();
        let db = hb.axis.direction.as_vector();
        if da.cross(db).length() <= ANGULAR_TOLERANCE_RAD {
            let delta = hb.axis.origin - ha.axis.origin;
            let lateral = delta - da * delta.dot(da);
            if lateral.length() <= TOL * 4.0 && (ha.radius - hb.radius).abs() > TOL * 4.0 {
                return Vec::new();
            }
        }
    }
    if matches!(a.geom, CurveGeom::Helix(_)) || matches!(b.geom, CurveGeom::Helix(_)) {
        if boxes_separated(a.aabb(a0, a1), b.aabb(b0, b1), TOL * 4.0) {
            return Vec::new();
        }
    }
    // Axial height on a helix is affine in its parameter. Bound candidate
    // turns by the other curve's convex hull before sampling a long edge.
    let (b0, b1) = if let CurveGeom::Helix(h) = &b.geom
        && h.pitch.abs() > TOL
        && let Some(points) = match &a.geom {
            CurveGeom::BSpline(c) => Some(c.control_points().to_vec()),
            CurveGeom::Segment { start, end } => Some(vec![*start, *end]),
            _ => None,
        } {
        let axis = h.axis.direction.as_vector();
        let scale = TAU / h.pitch;
        let pad = 4.0 * TOL * scale.abs();
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for point in points {
            let t = (point - h.axis.origin).dot(axis) * scale;
            min = min.min(t - pad);
            max = max.max(t + pad);
        }
        let lo = min.max(b0.min(b1));
        let hi = max.min(b0.max(b1));
        if lo > hi {
            return Vec::new();
        }
        if b0 <= b1 { (lo, hi) } else { (hi, lo) }
    } else {
        (b0, b1)
    };
    let pa = a_samples.get_or_init(|| sample_curve(a, a0, a1));
    let narrowed;
    let pb = if (b0, b1) == whole {
        b_samples.get_or_init(|| sample_curve(b, b0, b1))
    } else {
        narrowed = sample_curve(b, b0, b1);
        &narrowed
    };
    let (na, nb) = (pa.len() - 1, pb.len() - 1);
    let lengths: Vec<_> = pb.windows(2).map(|w| w[0].1.distance(w[1].1)).collect();
    // Runs of `b` segments with their box and longest segment. A run clear of
    // an `a` segment by the largest limit in it has no candidate.
    const RUN: usize = 16;
    let runs: Vec<([f64; 3], [f64; 3], f64)> = (0..nb)
        .step_by(RUN)
        .map(|start| {
            let end = (start + RUN).min(nb);
            let mut low = [f64::INFINITY; 3];
            let mut high = [f64::NEG_INFINITY; 3];
            for (_, q) in &pb[start..=end] {
                for (axis, v) in [q.x, q.y, q.z].into_iter().enumerate() {
                    low[axis] = low[axis].min(v);
                    high[axis] = high[axis].max(v);
                }
            }
            (low, high, lengths[start..end].iter().copied().fold(0.0, f64::max))
        })
        .collect();
    let mut out: Vec<(f64, f64)> = Vec::new();
    for i in 0..na {
        let (ta0, p0) = pa[i];
        let (ta1, p1) = pa[i + 1];
        let la = p0.distance(p1);
        let near = |(low, high, longest): &([f64; 3], [f64; 3], f64)| {
            let limit = (la + longest) * 0.25 + TOL * 4.0;
            [(p0.x, p1.x), (p0.y, p1.y), (p0.z, p1.z)]
                .into_iter()
                .enumerate()
                .all(|(k, (u, v))| u.min(v) - high[k] <= limit && low[k] - u.max(v) <= limit)
        };
        for j in runs
            .iter()
            .enumerate()
            .filter(|(_, run)| near(run))
            .flat_map(|(run, _)| run * RUN..((run + 1) * RUN).min(nb))
        {
            let (tb0, q0) = pb[j];
            let (tb1, q1) = pb[j + 1];
            let limit = (la + lengths[j]) * 0.25 + TOL * 4.0;
            // Each coordinate gap is a lower bound on segment distance.
            // Reuse the refinement threshold so near contacts still reach the solver.
            let separated = |a: f64, b: f64, c: f64, d: f64| {
                a.min(b) - c.max(d) > limit || c.min(d) - a.max(b) > limit
            };
            if separated(p0.x, p1.x, q0.x, q1.x)
                || separated(p0.y, p1.y, q0.y, q1.y)
                || separated(p0.z, p1.z, q0.z, q1.z)
            {
                continue;
            }
            let (sa, sb, dist) = segment_segment_closest(p0, p1, q0, q1);
            if dist > limit {
                continue;
            }
            let ta = ta0 + (ta1 - ta0) * sa;
            let tb = tb0 + (tb1 - tb0) * sb;
            let refined = refine_curve_curve(a, ta, a0, a1, b, tb, b0, b1).or_else(|| {
                tangent_touch(a, (ta0, ta1), (a0, a1), b, (b0, b1))
            });
            if let Some((ra, rb)) = refined {
                let pt = a.eval(ra);
                if out.iter().any(|&(xa, _)| a.eval(xa).distance(pt) <= TOL * 4.0) {
                    continue;
                }
                out.push((ra, rb));
            }
        }
    }
    out
}

/// An isolated tangential contact between two analytic curves: the point
/// where they touch with parallel tangents and separate on both sides, as a
/// line touching a circle does. Newton refinement cannot converge there
/// (its Jacobian is singular), so minimise the distance along `a` within the
/// sample segment `[s0, s1]` and its neighbours instead. Curves that run
/// along each other are not touches and yield `None`.
fn tangent_touch(
    a: &WCurve,
    (s0, s1): (f64, f64),
    (a0, a1): (f64, f64),
    b: &WCurve,
    (b0, b1): (f64, f64),
) -> Option<(f64, f64)> {
    let analytic = |c: &WCurve| {
        matches!(
            c.geom,
            CurveGeom::Segment { .. } | CurveGeom::Line(_) | CurveGeom::Circle(_) | CurveGeom::Arc(_)
        )
    };
    // Two straight curves never touch tangentially without overlapping.
    if !analytic(a) || !analytic(b) || (a.is_straight() && b.is_straight()) {
        return None;
    }
    let (alo, ahi) = (a0.min(a1), a0.max(a1));
    let width = (s1 - s0).abs();
    if width <= 0.0 {
        return None;
    }
    let mut lo = (s0.min(s1) - width).max(alo);
    let mut hi = (s0.max(s1) + width).min(ahi);
    let gap = |t: f64| b.closest_param(a.eval(t), b0, b1).1;
    // Golden-section search; the distance is unimodal near a touch.
    let ratio = 0.5 * (5.0_f64.sqrt() - 1.0);
    let mut x1 = hi - ratio * (hi - lo);
    let mut x2 = lo + ratio * (hi - lo);
    let (mut f1, mut f2) = (gap(x1), gap(x2));
    // Stop once the bracket spans well under the confusion tolerance.
    let speed = a.d1(0.5 * (lo + hi)).length().max(f64::MIN_POSITIVE);
    for _ in 0..100 {
        if (hi - lo) * speed <= TOL * 0.01 {
            break;
        }
        if f1 <= f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - ratio * (hi - lo);
            f1 = gap(x1);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + ratio * (hi - lo);
            f2 = gap(x2);
        }
    }
    let mut ta = 0.5 * (lo + hi);
    let (_, distance) = b.closest_param(a.eval(ta), b0, b1);
    if distance > TOL * 4.0 {
        return None;
    }
    let probe = 0.25 * width;
    // Distance is flat to second order at a touch, so its minimiser is only
    // located to about the square root of the noise. The angle between the
    // tangents changes linearly through the touch: bisect on it instead, so
    // every sample pair near one touch reports the same point.
    if let Some(t) = tangent_alignment_root(a, b, (b0, b1), ta, probe, (alo, ahi)) {
        if b.closest_param(a.eval(t), b0, b1).1 <= TOL * 4.0 {
            ta = t;
        }
    }
    let (tb, _) = b.closest_param(a.eval(ta), b0, b1);
    // Isolated: the curves must part again on every side that exists.
    let mut sides = 0;
    for t in [ta - probe, ta + probe] {
        if t < alo || t > ahi {
            continue;
        }
        if gap(t) <= TOL * 4.0 {
            return None;
        }
        sides += 1;
    }
    (sides > 0).then_some((ta, tb))
}

/// The parameter on `a` near `ta` where `a`'s tangent turns through the
/// direction of `b`'s tangent at the closest point, found by bisection.
fn tangent_alignment_root(
    a: &WCurve,
    b: &WCurve,
    (b0, b1): (f64, f64),
    ta: f64,
    reach: f64,
    (alo, ahi): (f64, f64),
) -> Option<f64> {
    let unit = |v: Vector3| {
        let length = v.length();
        (length > 0.0).then(|| v * (1.0 / length))
    };
    let tb = b.closest_param(a.eval(ta), b0, b1).0;
    let ub = unit(b.d1(tb))?;
    // The bending direction of the curved operand, normal to the tangent.
    let bend = if a.is_straight() { b.d2(tb) } else { a.d2(ta) };
    let normal = unit(bend - ub * bend.dot(ub))?;
    let misalignment = |t: f64| {
        let ua = unit(a.d1(t))?;
        let ub = unit(b.d1(b.closest_param(a.eval(t), b0, b1).0))?;
        let ub = if ua.dot(ub) < 0.0 { ub * -1.0 } else { ub };
        Some((ua - ub).dot(normal))
    };
    let (mut lo, mut hi) = ((ta - reach).max(alo), (ta + reach).min(ahi));
    let (mut f_lo, f_hi) = (misalignment(lo)?, misalignment(hi)?);
    if f_lo == 0.0 {
        return Some(lo);
    }
    if f_lo.signum() == f_hi.signum() {
        return None;
    }
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        let f_mid = misalignment(mid)?;
        if f_mid == 0.0 {
            return Some(mid);
        }
        if f_mid.signum() == f_lo.signum() {
            lo = mid;
            f_lo = f_mid;
        } else {
            hi = mid;
        }
    }
    Some(0.5 * (lo + hi))
}

#[allow(clippy::too_many_arguments)]
fn refine_curve_curve(
    a: &WCurve,
    mut ta: f64,
    a0: f64,
    a1: f64,
    b: &WCurve,
    mut tb: f64,
    b0: f64,
    b1: f64,
) -> Option<(f64, f64)> {
    let (alo, ahi) = (a0.min(a1), a0.max(a1));
    let (blo, bhi) = (b0.min(b1), b0.max(b1));
    for _ in 0..60 {
        let r = a.eval(ta) - b.eval(tb);
        if r.length() <= TOL * 0.01 {
            break;
        }
        let da = a.d1(ta);
        let db = -b.d1(tb);
        let m00 = da.dot(da);
        let m01 = da.dot(db);
        let m11 = db.dot(db);
        let det = m00 * m11 - m01 * m01;
        if det <= det_floor() * m00 * m11 {
            // Parallel tangents: overlap or tangency; accept only an exact touch.
            break;
        }
        let r0 = -da.dot(r);
        let r1 = -db.dot(r);
        let dx = (r0 * m11 - r1 * m01) / det;
        let dy = (m00 * r1 - m01 * r0) / det;
        ta = (ta + dx).clamp(alo, ahi);
        tb = (tb + dy).clamp(blo, bhi);
    }
    let da = a.d1(ta);
    let db = b.d1(tb);
    let cross = da.cross(db).length();
    if cross <= det_floor().sqrt() * da.length() * db.length() {
        return None;
    }
    if a.eval(ta).distance(b.eval(tb)) <= TOL * 4.0 {
        Some((ta, tb))
    } else {
        None
    }
}

/// Closest points between segments `p0p1` and `q0q1`: `(s, t, distance)`.
pub(crate) fn segment_segment_closest(
    p0: Point3,
    p1: Point3,
    q0: Point3,
    q1: Point3,
) -> (f64, f64, f64) {
    let d1 = p1 - p0;
    let d2 = q1 - q0;
    let r = p0 - q0;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);
    let (s, t);
    if a <= f64::MIN_POSITIVE && e <= f64::MIN_POSITIVE {
        return (0.0, 0.0, p0.distance(q0));
    }
    if a <= f64::MIN_POSITIVE {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = d1.dot(r);
        if e <= f64::MIN_POSITIVE {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s0 = if denom > f64::MIN_POSITIVE {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t0 = (b * s0 + f) / e;
            if t0 < 0.0 {
                t0 = 0.0;
                s0 = (-c / a).clamp(0.0, 1.0);
            } else if t0 > 1.0 {
                t0 = 1.0;
                s0 = ((b - c) / a).clamp(0.0, 1.0);
            }
            s = s0;
            t = t0;
        }
    }
    let pa = p0 + d1 * s;
    let pb = q0 + d2 * t;
    (s, t, pa.distance(pb))
}

/// Project `p` onto the intersection of two surfaces (minimum-norm Newton).
pub(crate) fn refine_on_two_surfaces(mut p: Point3, s1: &WSurf, s2: &WSurf) -> Option<Point3> {
    for _ in 0..40 {
        let g1 = s1.signed_distance(p);
        let g2 = s2.signed_distance(p);
        if g1.abs() <= TOL * 0.01 && g2.abs() <= TOL * 0.01 {
            return Some(p);
        }
        let n1 = s1.gradient(p)?;
        let n2 = s2.gradient(p)?;
        let c = n1.dot(n2);
        let det = 1.0 - c * c;
        if det <= det_floor() {
            break;
        }
        let alpha = (g1 - c * g2) / det;
        let beta = (g2 - c * g1) / det;
        p = p - n1 * alpha - n2 * beta;
    }
    if s1.signed_distance(p).abs() <= TOL && s2.signed_distance(p).abs() <= TOL {
        Some(p)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Hermite B-splines (exact-node cubic fits)
// ---------------------------------------------------------------------------

fn hermite_knots(n: usize) -> Vec<f64> {
    let mut knots = vec![0.0; 4];
    for i in 1..(n - 1) {
        let s = i as f64 / (n - 1) as f64;
        knots.extend_from_slice(&[s, s, s]);
    }
    knots.extend_from_slice(&[1.0; 4]);
    knots
}

/// Cubic C1 B-spline through `points` (uniform parameters on `[0, 1]`) with
/// derivatives `tangents` (with respect to that parameter).
pub(crate) fn hermite_bspline_3d(points: &[Point3], tangents: &[Vector3]) -> Option<BSplineCurve> {
    let n = points.len();
    if n < 2 || tangents.len() != n {
        return None;
    }
    let h = 1.0 / (n - 1) as f64;
    let mut cps = Vec::with_capacity(3 * (n - 1) + 1);
    cps.push(points[0]);
    for i in 0..(n - 1) {
        cps.push(points[i] + tangents[i] * (h / 3.0));
        cps.push(points[i + 1] - tangents[i + 1] * (h / 3.0));
        cps.push(points[i + 1]);
    }
    BSplineCurve::new(3, hermite_knots(n), cps)
}

fn hermite_pcurve(points: &[Point2], tangents: &[(f64, f64)]) -> Option<ParameterCurve> {
    let n = points.len();
    if n < 2 || tangents.len() != n {
        return None;
    }
    let h = 1.0 / (n - 1) as f64;
    let mut cps = Vec::with_capacity(3 * (n - 1) + 1);
    cps.push(points[0]);
    for i in 0..(n - 1) {
        let (a, b) = (points[i], points[i + 1]);
        let (ta, tb) = (tangents[i], tangents[i + 1]);
        cps.push(Point2::new(a.x + ta.0 * h / 3.0, a.y + ta.1 * h / 3.0));
        cps.push(Point2::new(b.x - tb.0 * h / 3.0, b.y - tb.1 * h / 3.0));
        cps.push(b);
    }
    ParameterCurve::bspline(3, hermite_knots(n), cps)
}

/// Parameter-space image of `c(t)` for `t` in `[t0, t1]`, continuous and
/// positioned so the first point is the periodic copy nearest `start_hint`.
pub(crate) fn uv_samples(
    s: &WSurf,
    c: &WCurve,
    t0: f64,
    t1: f64,
    n: usize,
    start_hint: Option<Point2>,
) -> Option<Vec<Point2>> {
    let n = n.max(1);
    let mut raw: Vec<Option<Point2>> = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = t0 + (t1 - t0) * (i as f64) / (n as f64);
        raw.push(s.inverse(c.eval(t)));
    }
    let mut out: Vec<Point2> = Vec::with_capacity(n + 1);
    // Find the first non-singular sample to anchor `u` at singular points.
    let anchor = raw
        .iter()
        .flatten()
        .find(|uv| !s.is_singular_v(uv.y))
        .copied()
        .or_else(|| raw.iter().flatten().next().copied())?;
    let mut prev = match start_hint {
        Some(h) => s.unwrap_near(anchor, h),
        None => anchor,
    };
    for uv in raw {
        let mut uv = uv?;
        if s.is_singular_v(uv.y) {
            uv.x = prev.x;
        }
        let uv = s.unwrap_near(uv, prev);
        out.push(uv);
        prev = uv;
    }
    // Re-anchor so the first point is nearest the hint.
    if let Some(h) = start_hint {
        let first = out[0];
        let shifted = s.unwrap_near(first, h);
        let (du, dv) = (shifted.x - first.x, shifted.y - first.y);
        if du != 0.0 || dv != 0.0 {
            for p in &mut out {
                p.x += du;
                p.y += dv;
            }
        }
        // A start on a singular line takes its `u` from the hint.
        if s.is_singular_v(out[0].y) {
            out[0].x = h.x;
        }
    }
    // A singular end point takes its `u` from its neighbour.
    let len = out.len();
    if len >= 2 && s.is_singular_v(out[len - 1].y) {
        out[len - 1].x = out[len - 2].x;
    }
    Some(out)
}

/// Build a G7 pcurve for `c` over `[t0, t1]` on `s`, parameterized along the
/// curve's forward direction and positioned at the copy nearest
/// `start_hint`.
pub(crate) fn fit_pcurve(
    s: &WSurf,
    c: &WCurve,
    t0: f64,
    t1: f64,
    start_hint: Option<Point2>,
) -> Option<ParameterCurve> {
    let target = TOL * 0.5;
    let base = uv_samples(s, c, t0, t1, 64, start_hint)?;
    let uv0 = base[0];
    let uv1 = *base.last()?;
    // Exact line pcurve when the image is affine in the curve parameter.
    let mut linear = true;
    for k in 0..=64 {
        let f = k as f64 / 64.0;
        let uv = Point2::new(uv0.x + (uv1.x - uv0.x) * f, uv0.y + (uv1.y - uv0.y) * f);
        let t = t0 + (t1 - t0) * f;
        if s.eval(uv).distance(c.eval(t)) > target {
            linear = false;
            break;
        }
    }
    if linear {
        return Some(ParameterCurve::line(uv0, uv1));
    }
    let mut best: Option<ParameterCurve> = None;
    // A curve fitted with many spans needs as many here to follow it.
    let most = match &c.geom {
        CurveGeom::BSpline(curve) => (curve.control_points().len() / 3).next_power_of_two(),
        _ => 0,
    }
    .clamp(256, 1024);
    let mut n = 16usize;
    while n <= most {
        let pts = uv_samples(s, c, t0, t1, n, Some(uv0))?;
        let mut tangents = Vec::with_capacity(pts.len());
        for (i, uv) in pts.iter().enumerate() {
            let t = t0 + (t1 - t0) * (i as f64) / (n as f64);
            let dc = c.d1(t) * (t1 - t0);
            let (su, sv) = s.derivs(*uv);
            let m00 = su.dot(su);
            let m01 = su.dot(sv);
            let m11 = sv.dot(sv);
            let det = m00 * m11 - m01 * m01;
            let tan = if det > det_floor() * (m00 * m11).max(f64::MIN_POSITIVE) {
                let r0 = su.dot(dc);
                let r1 = sv.dot(dc);
                ((r0 * m11 - r1 * m01) / det, (m00 * r1 - m01 * r0) / det)
            } else {
                // Singular parameterization: finite differences.
                let h = 1.0 / n as f64;
                let (a, b) = if i == 0 {
                    (pts[0], pts[1])
                } else if i + 1 == pts.len() {
                    (pts[i - 1], pts[i])
                } else {
                    (pts[i - 1], pts[i + 1])
                };
                let span = if i == 0 || i + 1 == pts.len() { h } else { 2.0 * h };
                ((b.x - a.x) / span, (b.y - a.y) / span)
            };
            tangents.push(tan);
        }
        let pc = hermite_pcurve(&pts, &tangents)?;
        let mut ok = true;
        for i in 0..n {
            for frac in [0.25, 0.5, 0.75] {
                let sp = (i as f64 + frac) / n as f64;
                let uv = pc.eval_normalized(sp);
                let t = t0 + (t1 - t0) * sp;
                if s.eval(uv).distance(c.eval(t)) > target {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
        }
        best = Some(pc);
        if ok {
            break;
        }
        n *= 2;
    }
    best
}

/// Refit a marched intersection branch into a cubic B-spline whose points
/// lie on both surfaces within the F2 tolerance.
pub(crate) fn refit_intersection_curve(
    guess: &dyn Fn(f64) -> Point3,
    s1: &WSurf,
    s2: &WSurf,
    closed: bool,
) -> Option<BSplineCurve> {
    let target = TOL * 0.5;
    let mut n = 32usize;
    let mut best = None;
    while n <= 256 {
        let mut pts = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let s = i as f64 / n as f64;
            let g = guess(s);
            pts.push(refine_on_two_surfaces(g, s1, s2).unwrap_or(g));
        }
        if closed {
            pts[n] = pts[0];
        }
        let mut tangents = Vec::with_capacity(n + 1);
        let h = 1.0 / n as f64;
        for i in 0..=n {
            let prev = if i > 0 {
                pts[i - 1]
            } else if closed {
                pts[n - 1]
            } else {
                pts[0]
            };
            let next = if i < n {
                pts[i + 1]
            } else if closed {
                pts[1]
            } else {
                pts[n]
            };
            let chord = next - prev;
            let steps = if (i == 0 || i == n) && !closed { 1.0 } else { 2.0 };
            let speed = chord.length() / (steps * h);
            let dir = match (s1.gradient(pts[i]), s2.gradient(pts[i])) {
                (Some(a), Some(b)) => a.cross(b).normalize().map(|d| d.as_vector()),
                _ => None,
            };
            let dir = match dir {
                Some(d) if d.dot(chord) >= 0.0 => d,
                Some(d) => -d,
                None => chord.normalize().map_or(Vector3::ZERO, |d| d.as_vector()),
            };
            tangents.push(dir * speed);
        }
        let curve = hermite_bspline_3d(&pts, &tangents)?;
        let mut ok = true;
        for i in 0..n {
            let sp = (i as f64 + 0.5) / n as f64;
            let p = GeomCurve::eval(&curve, sp);
            if s1.signed_distance(p).abs() > target || s2.signed_distance(p).abs() > target {
                ok = false;
                break;
            }
        }
        best = Some(curve);
        if ok {
            break;
        }
        n *= 2;
    }
    best
}

/// Fit a closed curve given by `point_at` over `[0, 2 pi]`, which must also be
/// smooth a little beyond both ends. Samples are spread by arc length plus
/// turning angle, so a tight bend gets its share of the parameter range.
/// `None` when the fit does not reach the F2 tolerance on both surfaces.
fn fit_closed_section(
    point_at: &dyn Fn(f64) -> Point3,
    s1: &WSurf,
    s2: &WSurf,
) -> Option<BSplineCurve> {
    const GRID: usize = 16384;
    let cell = TAU / GRID as f64;
    let points: Vec<Point3> = (0..=GRID).map(|i| point_at(cell * i as f64)).collect();
    let chords: Vec<Vector3> = points.windows(2).map(|w| w[1] - w[0]).collect();
    let length: f64 = chords.iter().map(|chord| chord.length()).sum();
    if !(length.is_finite() && length > 0.0) {
        return None;
    }
    let turn = |a: Vector3, b: Vector3| a.cross(b).length().atan2(a.dot(b));
    // Parameter density at the grid angles. The square root widens the dense
    // zone around a bend, whose flanks are the hardest part to fit.
    let density: Vec<f64> = (0..=GRID)
        .map(|i| {
            // The curve may have a corner where it closes: stay off it.
            let i = i.clamp(1, GRID - 1);
            let (before, after) = (chords[i - 1], chords[i]);
            let run = (before.length() + after.length()) / (2.0 * length);
            let bend = turn(before, after) / TAU;
            (run + 0.3 * bend + 3.0 * (run * bend).sqrt()) / cell
        })
        .collect();
    let mut reached = vec![0.0; GRID + 1];
    for i in 0..GRID {
        reached[i + 1] = reached[i] + 0.5 * (density[i] + density[i + 1]) * cell;
    }
    let total = reached[GRID];
    let target = TOL * 0.5;
    let mut n = 32usize;
    while n <= 1024 {
        let mut nodes = Vec::with_capacity(n + 1);
        let mut tangents = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let goal = total * i as f64 / n as f64;
            let k = reached.partition_point(|&r| r <= goal).clamp(1, GRID) - 1;
            let f = ((goal - reached[k]) / (reached[k + 1] - reached[k])).clamp(0.0, 1.0);
            let angle = cell * (k as f64 + f);
            let rate = total / (density[k] + (density[k + 1] - density[k]) * f);
            nodes.push(point_at(angle));
            let slope = (point_at(angle + SECTION_SLOPE_STEP_RAD) - point_at(angle - SECTION_SLOPE_STEP_RAD)) / (2.0 * SECTION_SLOPE_STEP_RAD);
            tangents.push(slope * rate);
        }
        nodes[n] = nodes[0];
        let curve = hermite_bspline_3d(&nodes, &tangents)?;
        let fits = (0..n).all(|i| {
            [0.25, 0.5, 0.75].iter().all(|f| {
                let p = GeomCurve::eval(&curve, (i as f64 + f) / n as f64);
                s1.signed_distance(p).abs() <= target && s2.signed_distance(p).abs() <= target
            })
        });
        if fits {
            return Some(curve);
        }
        n *= 2;
    }
    None
}

/// Closed intersection curves of two cylinders with crossing directions.
///
/// Along a ruling of the thinner cylinder, at angle `psi` from the common
/// normal of the axes, the other cylinder is met where
/// `root^2 = R^2 - (d + r cos psi)^2`, with `d` the distance between the axes.
/// Factoring that expression keeps it exact where it vanishes, which is where
/// marching along the curve breaks down:
/// - the thinner cylinder passes right through: one loop per sign of `root`;
/// - it leaves the other's side: a single loop turning where `root` is zero;
/// - it touches the other's side from within: two loops sharing that point.
///
/// `None` leaves the pair to the general solver: other surfaces, nearly
/// parallel axes, equal cylinders with meeting axes, outer contact, or a bend
/// too tight to fit.
pub(crate) fn crossing_cylinder_curves(first: &WSurf, second: &WSurf) -> Option<Vec<BSplineCurve>> {
    const MIN_AXIS_SINE: f64 = 0.02;
    let (SurfaceGeom::Cylinder(a), SurfaceGeom::Cylinder(b)) = (&first.geom, &second.geom) else {
        return None;
    };
    let (thin, wide) = if a.radius <= b.radius { (a, b) } else { (b, a) };
    let (axis, other) = (thin.axis.as_vector(), wide.axis.as_vector());
    let cross = axis.cross(other);
    let sine = cross.length();
    if sine < MIN_AXIS_SINE {
        return None;
    }
    let apart = thin.origin - wide.origin;
    let mut normal = cross / sine;
    if apart.dot(normal) < 0.0 {
        normal = -normal;
    }
    let distance = apart.dot(normal);
    let (r, big) = (thin.radius, wide.radius);
    if distance > r + big + TOL {
        return Some(Vec::new());
    }
    if distance > r + big - TOL || distance + big - r <= TOL {
        return None;
    }
    let side = axis.cross(normal);
    let along = normal.cross(other);
    let along_axis = axis.dot(along);
    let point = |psi: f64, root: f64| {
        let base = thin.origin + (normal * psi.cos() + side * psi.sin()) * r;
        base + axis * ((root - (base - wide.origin).dot(along)) / along_axis)
    };
    let high = (big - distance) / r;
    let low = (-big - distance) / r;
    let clearance = big - distance - r;
    let mut curves = Vec::new();
    if clearance.abs() <= TOL {
        for sign in [1.0, -1.0] {
            let at = |t: f64| {
                let root = 2.0_f64.sqrt() * (0.5 * t).sin() * (t.cos() - low).max(0.0).sqrt();
                point(t, sign * r * root)
            };
            curves.push(fit_closed_section(&at, first, second)?);
        }
    } else if clearance > 0.0 {
        for sign in [1.0, -1.0] {
            let at = |t: f64| {
                let c = -t.cos();
                point(PI + t, sign * r * ((high - c) * (c - low)).max(0.0).sqrt())
            };
            curves.push(fit_closed_section(&at, first, second)?);
        }
    } else {
        let start = high.clamp(-1.0, 1.0).acos();
        let half = PI - start;
        let at = |t: f64| {
            let (up, down) = ((0.5 * t).sin().powi(2), (0.5 * t).cos().powi(2));
            let psi = start + 2.0 * half * up;
            let turning = 2.0 * (half * up).sin() * (half * down).sin() * (psi.cos() - low);
            point(psi, r * turning.max(0.0).sqrt() * t.sin().signum())
        };
        curves.push(fit_closed_section(&at, first, second)?);
    }
    Some(curves)
}

/// Surface view restricted to a parameter box (for the general marcher).
pub(crate) struct BoundedSurf<'a> {
    pub surf: &'a WSurf,
    pub domain: ((f64, f64), (f64, f64)),
}

impl GeomSurface for BoundedSurf<'_> {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        self.domain
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        self.surf.eval(Point2::new(u, v))
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        self.surf.derivs(Point2::new(u, v))
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        self.surf.second_derivs(Point2::new(u, v))
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        self.surf.normal(Point2::new(u, v)).and_then(Direction3::new)
    }

    fn transformed(&self, _transform: &Transform3) -> Self {
        Self {
            surf: self.surf,
            domain: self.domain,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::HelicalSurface;

    fn wave(offset: Point3) -> WCurve {
        let points: Vec<Point3> = (0..40)
            .map(|i| {
                let x = f64::from(i);
                Point3::new(offset.x + x, offset.y + (x * 0.8).sin() * 2.0, offset.z)
            })
            .collect();
        let mut knots = vec![0.0; 4];
        knots.extend((1..37).map(|i| f64::from(i) / 37.0));
        knots.extend([1.0; 4]);
        WCurve::new(CurveGeom::BSpline(
            crate::curves::BSplineCurve::new(3, knots, points).unwrap(),
        ))
    }

    /// The box shortcut may only reject points beyond the gap.
    #[test]
    fn hull_rejection_never_drops_a_near_point() {
        let curve = wave(Point3::new(0.0, 0.0, 0.0));
        for i in 0..=200 {
            let p = curve.eval(f64::from(i) / 200.0);
            for (dy, dz) in [(0.0, 0.0), (0.009, 0.0), (0.0, -0.009)] {
                assert!(!curve.hull_clear_of(Point3::new(p.x, p.y + dy, p.z + dz), 0.01));
            }
        }
        assert!(curve.hull_clear_of(Point3::new(10.0, 0.0, 1.0), 0.01));
    }

    /// Skipping runs of distant segments keeps every crossing.
    #[test]
    fn a_line_meets_every_half_wave_of_a_long_spline() {
        let curve = wave(Point3::new(0.0, 0.0, 0.0));
        let line = WCurve::new(CurveGeom::Segment {
            start: Point3::new(1.0, 0.0, 0.0),
            end: Point3::new(38.0, 0.0, 0.0),
        });
        let signs: Vec<bool> = (0..=20_000)
            .map(|i| curve.eval(f64::from(i) / 20_000.0))
            .filter(|p| p.x > 1.0 && p.x < 38.0)
            .map(|p| p.y > 0.0)
            .collect();
        let expected = signs.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(expected > 5);
        assert_eq!(curve_curve_points(&line, 0.0, 1.0, &curve, 0.0, 1.0).len(), expected);
        assert_eq!(curve_curve_points(&curve, 0.0, 1.0, &line, 0.0, 1.0).len(), expected);
    }

    /// A ray near the axis of a long thread crosses one flank once per turn.
    #[test]
    fn a_ray_meets_every_turn_of_a_long_thread() {
        let unit = |x, y, z| Direction3::new(Vector3::new(x, y, z)).unwrap();
        let (turns, lead) = (72, 2.0);
        let flank = HelicalSurface::new(
            crate::math::Axis3::new(Point3::new(0.0, 0.0, 0.0), unit(1.0, 0.0, 0.0)),
            unit(0.0, 1.0, 0.0),
            5.2,
            lead,
            1.0,
            f64::from(turns) * lead,
            [[-0.3, 1.44], [2.8, 0.96]],
        )
        .unwrap();
        let ray = WCurve::new(CurveGeom::Line(crate::curves::Line::new(
            Point3::new(-10.0, 6.0, 0.5),
            unit(1.0, 0.001, 0.0),
        )));
        let roots = curve_surface_roots(&ray, 0.0, 170.0, &WSurf::new(SurfaceGeom::Helical(flank)));
        assert_eq!(roots.len(), turns as usize);
        assert!(roots.windows(2).all(|w| (w[1] - w[0] - lead).abs() < 0.01));
    }
}

#[cfg(test)]
mod crossing_cylinder_tests {
    use super::*;
    use crate::surfaces::Cylinder;

    #[test]
    fn crossing_cylinder_curves_lie_on_both_and_close() {
        let cylinder = |origin: Point3, axis: Vector3, radius: f64| {
            let axis = Direction3::new(axis).unwrap();
            WSurf::new(SurfaceGeom::Cylinder(
                Cylinder::new(origin, axis, radius).unwrap(),
            ))
        };
        let wide = cylinder(Point3::ORIGIN, Vector3::Z, 5.0);
        for axis in [Vector3::X, Vector3::new(1.0, 0.0, 0.7), Vector3::new(0.3, 0.0, -1.0)] {
            for (radius, apart, loops) in [
                (4.0, 0.0, 2),
                (4.0, 0.95, 2),
                (4.0, 1.0, 2),
                (4.0, -1.05, 1),
                (4.0, 6.0, 1),
                (4.99, 0.0, 2),
                (5.0, 0.5, 1),
                (4.0, 9.5, 0),
            ] {
                let thin = cylinder(Point3::new(2.0, apart, -1.0), axis, radius);
                for (first, second) in [(&thin, &wide), (&wide, &thin)] {
                    let curves = crossing_cylinder_curves(first, second)
                        .unwrap_or_else(|| panic!("radius {radius}, apart {apart}, axis {axis:?}"));
                    assert_eq!(curves.len(), loops, "radius {radius}, apart {apart}");
                    for curve in &curves {
                        let at = |s: f64| GeomCurve::eval(curve, s);
                        assert!(at(0.0).distance(at(1.0)) <= TOL);
                        for i in 0..=3000 {
                            let p = at(f64::from(i) / 3000.0);
                            assert!(first.signed_distance(p).abs() <= TOL);
                            assert!(second.signed_distance(p).abs() <= TOL);
                        }
                    }
                }
            }
        }
        // Left to the general solver.
        assert!(crossing_cylinder_curves(&cylinder(Point3::ORIGIN, Vector3::X, 5.0), &wide).is_none());
        assert!(crossing_cylinder_curves(&cylinder(Point3::ORIGIN, Vector3::Z, 4.0), &wide).is_none());
    }

    #[test]
    fn nearest_helix_point_is_the_same_as_from_every_sample() {
        for pitch in [1.5, -1.5, 12.0] {
            let helix = crate::curves::Helix::with_x_axis(
                crate::math::Axis3::new(Point3::new(1.0, -2.0, 3.0), Direction3::Y),
                Direction3::Z,
                4.0,
                pitch,
            )
            .unwrap();
            let curve = WCurve::new(CurveGeom::Helix(helix));
            let (lo, hi) = (-3.0, 60.0 * TAU);
            let n = curve.sample_count(lo, hi).max(16) * 2;
            for i in 0..60 {
                let k = f64::from(i);
                // On the thread, on the axis, far aside and beyond both ends.
                let p = curve.eval(k * 7.3 - 30.0)
                    + Vector3::new((k * 1.7).sin(), (k * 0.9).cos(), (k * 2.3).sin()) * (k * 0.4);
                let every = (0..=n)
                    .map(|i| curve.eval(lo + (hi - lo) * (i as f64) / (n as f64)).distance(p))
                    .fold(f64::INFINITY, f64::min);
                let (first, last) = curve.helix_samples_near(p, lo, hi, n).unwrap();
                let near = (first..=last)
                    .map(|i| curve.eval(lo + (hi - lo) * (i as f64) / (n as f64)).distance(p))
                    .fold(f64::INFINITY, f64::min);
                assert_eq!(near, every, "pitch {pitch}, point {i}");
            }
        }
    }
}
