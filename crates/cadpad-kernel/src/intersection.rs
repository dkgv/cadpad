//! Curve–curve, curve–surface and analytic surface–surface intersections
//! (G5, G6.1).
//!
//! G5 covers the supported analytic curve pairs and finite-domain spline
//! curves. G6.1 dispatches closed-form surface–surface pairs among planes,
//! cylinders, cones and spheres. Degenerate, empty, tangent and coincident
//! outcomes are explicit enum variants; no routine returns NaN.

use std::f64::consts::{PI, TAU};

use crate::closest::closest_point_on_surface;
use crate::curves::{
    Arc, BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Line, basis_derivatives, find_span,
};
use crate::math::{Aabb3, Direction3, Point2, Point3, Vector3};
use crate::spatial::aabb_overlap;
use crate::surfaces::{Cone, Cylinder, ParameterCurve, Plane, Sphere, Surface};
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};

/// Angular classification tolerance derived from the F2 angular seed.
const ANG_TOL: f64 = ANGULAR_TOLERANCE_RAD * 64.0;

// ---------------------------------------------------------------------------
// Public result types (G5)
// ---------------------------------------------------------------------------

/// One isolatable curve–curve intersection point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveIntersectionPoint {
    /// Point in space.
    pub point: Point3,
    /// Parameter on the first curve (or line/curve argument).
    pub param_a: f64,
    /// Parameter on the second curve (or line/curve argument).
    pub param_b: f64,
    /// Distance residual to both curves.
    pub residual: f64,
}

/// Reason a curve pair overlaps along a whole piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveOverlap {
    CoincidentLines,
    CoincidentCircles,
    CurveOnCurve,
}

/// Outcome of a curve–curve intersection.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveCurveIntersection {
    Empty,
    Points(Vec<CurveIntersectionPoint>),
    Overlap(CurveOverlap),
    Unsupported,
}

/// One curve–surface intersection point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveSurfacePoint {
    pub point: Point3,
    pub curve_param: f64,
    pub surface_uv: (f64, f64),
    pub residual: f64,
}

/// Reason a curve lies on a surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveSurfaceOverlap {
    CurveOnPlane,
    CurveOnCylinder,
    CurveOnSphere,
}

/// Outcome of a curve–surface intersection.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveSurfaceIntersection {
    Empty,
    Points(Vec<CurveSurfacePoint>),
    Overlap(CurveSurfaceOverlap),
    Unsupported,
}

// ---------------------------------------------------------------------------
// Public result types (G6.1)
// ---------------------------------------------------------------------------

/// A parabola in 3D: local equation `Y^2 = 4 * focal_parameter * X` with `X`
/// along [`Parabola::axis`] and `Y` along `normal x axis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parabola {
    pub vertex: Point3,
    pub normal: Direction3,
    pub axis: Direction3,
    pub focal_parameter: f64,
}

impl Parabola {
    /// In-plane unit direction 90 degrees from `axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.normal.cross(self.axis)
    }
}

/// A hyperbola in 3D with transverse axis along [`Hyperbola::x_axis`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hyperbola {
    pub center: Point3,
    pub normal: Direction3,
    pub x_axis: Direction3,
    pub semi_transverse: f64,
    pub semi_conjugate: f64,
}

impl Hyperbola {
    /// In-plane unit direction 90 degrees from `x_axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.normal.cross(self.x_axis)
    }
}

/// A typed analytic intersection curve (G1 types plus the two conic sections
/// G1 does not carry).
#[derive(Clone, Debug, PartialEq)]
pub enum AnalyticCurve {
    Line(Line),
    Circle(Circle),
    Ellipse(Ellipse),
    Parabola(Parabola),
    Hyperbola(Hyperbola),
}

/// Two surfaces that coincide over an open region (G6.4 hand-off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceOverlap {
    CoincidentPlanes,
    CoincidentCylinders,
    CoincidentCones,
    CoincidentSpheres,
    CoincidentSurfaces,
}

/// Explicit overlap indication for a tangent intersection (G6.4 hand-off).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TangentEvidence {
    pub location: Point3,
    pub residual: f64,
}

/// Outcome of an analytic surface–surface intersection (G6.1).
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceSurfaceIntersection {
    Empty,
    Curve(AnalyticCurve),
    Curves(Vec<AnalyticCurve>),
    TangentCurve(AnalyticCurve),
    TangentPoint(Point3),
    Overlap(SurfaceOverlap),
    DegeneratePoint(Point3),
    DegenerateLines(Vec<Line>),
    Unsupported,
}

/// Analytic surface family understood by the G6.1 closed-form dispatch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnalyticSurface {
    Plane(Plane),
    Cylinder(Cylinder),
    Cone(Cone),
    Sphere(Sphere),
}

/// Dispatch surface–surface intersection on the analytic surface types.
pub fn intersect_surfaces(
    first: &AnalyticSurface,
    second: &AnalyticSurface,
) -> SurfaceSurfaceIntersection {
    use AnalyticSurface::*;
    match (*first, *second) {
        (Plane(a), Plane(b)) => intersect_plane_plane(&a, &b),
        (Plane(p), Cylinder(c)) | (Cylinder(c), Plane(p)) => {
            intersect_plane_cylinder(&p, &c)
        }
        (Plane(p), Sphere(s)) | (Sphere(s), Plane(p)) => intersect_plane_sphere(&p, &s),
        (Plane(p), Cone(c)) | (Cone(c), Plane(p)) => intersect_plane_cone(&p, &c),
        (Cylinder(a), Cylinder(b)) => intersect_cylinder_cylinder(&a, &b),
        (Sphere(a), Sphere(b)) => intersect_sphere_sphere(&a, &b),
        (Cylinder(c), Cone(k)) | (Cone(k), Cylinder(c)) => {
            intersect_cylinder_cone(&c, &k)
        }
        (Sphere(s), Cylinder(c)) | (Cylinder(c), Sphere(s)) => {
            intersect_sphere_cylinder(&s, &c)
        }
        (Cone(k), Sphere(s)) | (Sphere(s), Cone(k)) => intersect_cone_sphere(&k, &s),
        (Cone(a), Cone(b)) => intersect_cone_cone(&a, &b),
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn relative_tol(scale: f64) -> f64 {
    ANG_TOL * scale.abs().max(1.0)
}

fn point_residual_on_line(point: Point3, line: &Line) -> f64 {
    let offset = point - line.origin;
    let direction = line.direction.as_vector();
    (offset - direction * offset.dot(direction)).length()
}

fn line_distance_sq(point: Point3, line: &Line) -> f64 {
    let offset = point - line.origin;
    let direction = line.direction.as_vector();
    let perpendicular = offset - direction * offset.dot(direction);
    perpendicular.length_squared()
}

fn parameter_on_line(point: Point3, line: &Line) -> f64 {
    (point - line.origin).dot(line.direction.as_vector())
}

fn angle_on_circle(point: Point3, circle: &Circle) -> f64 {
    let offset = point - circle.center;
    let x = offset.dot(circle.x_axis.as_vector());
    let y = offset.dot(circle.y_axis());
    y.atan2(x)
}

fn parameter_on_arc(arc: &Arc, angle: f64) -> Option<f64> {
    let start = arc.start_angle;
    let sweep = arc.sweep_angle;
    if sweep >= 0.0 {
        let mut delta = (angle - start).rem_euclid(TAU);
        if TAU - delta <= ANG_TOL {
            delta = 0.0;
        }
        if delta <= sweep + ANG_TOL {
            Some(start + delta.min(sweep))
        } else {
            None
        }
    } else {
        let magnitude = -sweep;
        let mut delta = (start - angle).rem_euclid(TAU);
        if TAU - delta <= ANG_TOL {
            delta = 0.0;
        }
        if delta <= magnitude + ANG_TOL {
            Some(start - delta.min(magnitude))
        } else {
            None
        }
    }
}

fn residual_on_circle(point: Point3, circle: &Circle) -> f64 {
    ((point - circle.center).length() - circle.radius).abs()
}

fn surface_uv_plane(point: Point3, plane: &Plane) -> (f64, f64) {
    let offset = point - plane.origin;
    (
        offset.dot(plane.x_axis.as_vector()),
        offset.dot(plane.y_axis()),
    )
}

fn surface_uv_cylinder(point: Point3, cylinder: &Cylinder) -> (f64, f64) {
    let offset = point - cylinder.origin;
    let axial = offset.dot(cylinder.axis.as_vector());
    let radial = offset - cylinder.axis.as_vector() * axial;
    let u = radial
        .dot(cylinder.y_axis())
        .atan2(radial.dot(cylinder.x_axis.as_vector()))
        .rem_euclid(TAU);
    (u, axial)
}

fn surface_uv_sphere(point: Point3, sphere: &Sphere) -> (f64, f64) {
    let offset = point - sphere.center;
    let axial = offset.dot(sphere.axis.as_vector());
    let radial = offset - sphere.axis.as_vector() * axial;
    let u = radial
        .dot(sphere.y_axis())
        .atan2(radial.dot(sphere.x_axis.as_vector()))
        .rem_euclid(TAU);
    let v = (axial / sphere.radius).clamp(-1.0, 1.0).asin();
    (u, v)
}

fn bisect<F: Fn(f64) -> f64>(function: &F, mut a: f64, mut b: f64, mut fa: f64, mut fb: f64) -> f64 {
    for _ in 0..120 {
        let mid = 0.5 * (a + b);
        let fm = function(mid);
        if fm == 0.0 || (b - a).abs() <= f64::EPSILON * (1.0 + mid.abs()) {
            return mid;
        }
        if (fa < 0.0) != (fm < 0.0) {
            b = mid;
            fb = fm;
        } else {
            a = mid;
            fa = fm;
        }
    }
    let _ = fb;
    0.5 * (a + b)
}

/// Find candidates where `f` changes sign and where `df` changes sign (local
/// extrema of `f`, which catches tangent roots). The caller filters candidates
/// by a geometric residual tolerance.
fn find_candidates<F, DF>(
    f: &F,
    df: &DF,
    t0: f64,
    t1: f64,
    samples: usize,
) -> Vec<f64>
where
    F: Fn(f64) -> f64,
    DF: Fn(f64) -> f64,
{
    if !(t0.is_finite() && t1.is_finite()) || t1 <= t0 {
        return Vec::new();
    }
    let count = samples.max(16);
    let mut ts = Vec::with_capacity(count + 1);
    let mut fs = Vec::with_capacity(count + 1);
    let mut dfs = Vec::with_capacity(count + 1);
    for index in 0..=count {
        let t = t0 + (t1 - t0) * (index as f64) / (count as f64);
        ts.push(t);
        fs.push(f(t));
        dfs.push(df(t));
    }
    let mut candidates = Vec::new();
    for index in 0..count {
        let a = ts[index];
        let b = ts[index + 1];
        let fa = fs[index];
        let fb = fs[index + 1];
        if fa == 0.0 {
            candidates.push(a);
        }
        if (fa < 0.0 && fb > 0.0) || (fa > 0.0 && fb < 0.0) {
            candidates.push(bisect(f, a, b, fa, fb));
        }
        let da = dfs[index];
        let db = dfs[index + 1];
        if da == 0.0 {
            candidates.push(a);
        }
        if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
            candidates.push(bisect(df, a, b, da, db));
        }
    }
    if *fs.last().unwrap_or(&1.0) == 0.0 {
        candidates.push(t1);
    }
    candidates
}

fn dedupe_by_point(
    mut entries: Vec<(f64, f64, Point3, f64)>,
    max_point_distance: f64,
) -> Vec<(f64, f64, Point3, f64)> {
    entries.sort_by(|left, right| {
        left.0
            .partial_cmp(&right.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut result: Vec<(f64, f64, Point3, f64)> = Vec::new();
    for entry in entries {
        let duplicate = result.iter().any(|existing| {
            existing.2.distance(entry.2) <= max_point_distance
                || (existing.0 - entry.0).abs() <= ANG_TOL * (1.0 + entry.0.abs())
        });
        if !duplicate {
            result.push(entry);
        }
    }
    result
}

// ---------------------------------------------------------------------------
// G5: analytic curve–curve intersections
// ---------------------------------------------------------------------------

/// Intersect two infinite lines.
pub fn intersect_line_line(first: &Line, second: &Line) -> CurveCurveIntersection {
    let u = first.direction.as_vector();
    let v = second.direction.as_vector();
    let cross = u.cross(v);
    let cross_len = cross.length();
    if cross_len <= ANG_TOL {
        let distance = point_residual_on_line(second.origin, first);
        if distance <= CONFUSION_TOLERANCE_MM {
            return CurveCurveIntersection::Overlap(CurveOverlap::CoincidentLines);
        }
        return CurveCurveIntersection::Empty;
    }
    let w = second.origin - first.origin;
    let s = w.cross(v).dot(cross) / cross.dot(cross);
    let t = w.cross(u).dot(cross) / cross.dot(cross);
    let p = first.point_at(s);
    let q = second.point_at(t);
    let residual = p.distance(q);
    if residual > CONFUSION_TOLERANCE_MM {
        return CurveCurveIntersection::Empty;
    }
    CurveCurveIntersection::Points(vec![CurveIntersectionPoint {
        point: p.midpoint(q),
        param_a: s,
        param_b: t,
        residual,
    }])
}

/// Intersect a line and a circle.
pub fn intersect_line_circle(line: &Line, circle: &Circle) -> CurveCurveIntersection {
    let direction = line.direction.as_vector();
    let offset = circle.center - line.origin;
    let along = offset.dot(direction);
    let closest = line.point_at(along);
    let radial = closest - circle.center;
    let distance = radial.length();
    let gap = distance - circle.radius;
    if gap > CONFUSION_TOLERANCE_MM {
        return CurveCurveIntersection::Empty;
    }
    if gap.abs() <= CONFUSION_TOLERANCE_MM {
        let residual = residual_on_circle(closest, circle);
        return CurveCurveIntersection::Points(vec![CurveIntersectionPoint {
            point: closest,
            param_a: along,
            param_b: angle_on_circle(closest, circle),
            residual,
        }]);
    }
    let half = (circle.radius * circle.radius - distance * distance).max(0.0).sqrt();
    let mut points = Vec::with_capacity(2);
    for sign in [-1.0_f64, 1.0_f64] {
        let parameter = along + sign * half;
        let point = line.point_at(parameter);
        points.push(CurveIntersectionPoint {
            point,
            param_a: parameter,
            param_b: angle_on_circle(point, circle),
            residual: residual_on_circle(point, circle),
        });
    }
    points.sort_by(|left, right| {
        left.param_a
            .partial_cmp(&right.param_a)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    CurveCurveIntersection::Points(points)
}

/// Intersect a line and an arc.
pub fn intersect_line_arc(line: &Line, arc: &Arc) -> CurveCurveIntersection {
    match intersect_line_circle(line, &arc.circle) {
        CurveCurveIntersection::Points(points) => {
            let mut filtered = Vec::new();
            for point in points {
                if let Some(arc_parameter) =
                    parameter_on_arc(arc, angle_on_circle(point.point, &arc.circle))
                {
                    filtered.push(CurveIntersectionPoint {
                        point: point.point,
                        param_a: point.param_a,
                        param_b: arc_parameter,
                        residual: residual_on_circle(point.point, &arc.circle),
                    });
                }
            }
            if filtered.is_empty() {
                CurveCurveIntersection::Empty
            } else {
                CurveCurveIntersection::Points(filtered)
            }
        }
        other => other,
    }
}

/// Intersect two circles (planar or in different planes).
pub fn intersect_circle_circle(first: &Circle, second: &Circle) -> CurveCurveIntersection {
    let normal_cross = first.normal.cross(second.normal);
    if normal_cross.length() <= ANG_TOL {
        let offset = second.center - first.center;
        let plane_offset = offset.dot(first.normal.as_vector()).abs();
        if plane_offset > CONFUSION_TOLERANCE_MM {
            return CurveCurveIntersection::Empty;
        }
        let distance = offset.length();
        if distance <= CONFUSION_TOLERANCE_MM {
            if (first.radius - second.radius).abs() <= CONFUSION_TOLERANCE_MM {
                return CurveCurveIntersection::Overlap(CurveOverlap::CoincidentCircles);
            }
            return CurveCurveIntersection::Empty;
        }
        let sum = first.radius + second.radius;
        let difference = (first.radius - second.radius).abs();
        if distance > sum + CONFUSION_TOLERANCE_MM
            || distance < difference - CONFUSION_TOLERANCE_MM
        {
            return CurveCurveIntersection::Empty;
        }
        let u = offset / distance;
        let a = (distance * distance + first.radius * first.radius
            - second.radius * second.radius)
            / (2.0 * distance);
        let h_sq = first.radius * first.radius - a * a;
        let base = first.center + u * a;
        let tangent = h_sq.abs() <= relative_tol(first.radius * first.radius)
            || distance - sum >= -CONFUSION_TOLERANCE_MM
            || distance - difference <= CONFUSION_TOLERANCE_MM;
        if tangent || h_sq <= 0.0 {
            let point = base;
            return CurveCurveIntersection::Points(vec![CurveIntersectionPoint {
                point,
                param_a: angle_on_circle(point, first),
                param_b: angle_on_circle(point, second),
                residual: residual_on_circle(point, first)
                    .max(residual_on_circle(point, second)),
            }]);
        }
        let h = h_sq.sqrt();
        let perp = first
            .normal
            .as_vector()
            .cross(u)
            .normalize()
            .unwrap_or(Direction3::X)
            .as_vector();
        let mut points = Vec::with_capacity(2);
        for sign in [-1.0_f64, 1.0_f64] {
            let point = base + perp * (sign * h);
            points.push(CurveIntersectionPoint {
                point,
                param_a: angle_on_circle(point, first),
                param_b: angle_on_circle(point, second),
                residual: residual_on_circle(point, first)
                    .max(residual_on_circle(point, second)),
            });
        }
        points.sort_by(|left, right| {
            left.point
                .x
                .partial_cmp(&right.point.x)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        CurveCurveIntersection::Points(points)
    } else {
        // Two circles in distinct planes: intersect the plane line with each.
        let Some(line) = plane_plane_intersection_line(
            &Plane {
                origin: first.center,
                normal: first.normal,
                x_axis: first.x_axis,
            },
            &Plane {
                origin: second.center,
                normal: second.normal,
                x_axis: second.x_axis,
            },
        ) else {
            return CurveCurveIntersection::Empty;
        };
        match intersect_line_circle(&line, first) {
            CurveCurveIntersection::Points(candidates) => {
                let mut result = Vec::new();
                for candidate in candidates {
                    if residual_on_circle(candidate.point, second) <= CONFUSION_TOLERANCE_MM {
                        result.push(CurveIntersectionPoint {
                            point: candidate.point,
                            param_a: angle_on_circle(candidate.point, first),
                            param_b: angle_on_circle(candidate.point, second),
                            residual: residual_on_circle(candidate.point, first)
                                .max(residual_on_circle(candidate.point, second)),
                        });
                    }
                }
                if result.is_empty() {
                    CurveCurveIntersection::Empty
                } else {
                    CurveCurveIntersection::Points(result)
                }
            }
            _ => CurveCurveIntersection::Empty,
        }
    }
}

/// Intersect a circle and an arc.
pub fn intersect_circle_arc(circle: &Circle, arc: &Arc) -> CurveCurveIntersection {
    match intersect_circle_circle(circle, &arc.circle) {
        CurveCurveIntersection::Points(points) => {
            let filtered: Vec<_> = points
                .into_iter()
                .filter(|point| {
                    parameter_on_arc(arc, angle_on_circle(point.point, &arc.circle)).is_some()
                })
                .collect();
            if filtered.is_empty() {
                CurveCurveIntersection::Empty
            } else {
                CurveCurveIntersection::Points(filtered)
            }
        }
        other => other,
    }
}

/// Intersect a line with any finite-domain curve (Bezier, B-spline, ellipse,
/// arc).
pub fn intersect_line_curve<C: Curve>(line: &Line, curve: &C) -> CurveCurveIntersection {
    let (t0, t1) = curve.domain();
    if !(t0.is_finite() && t1.is_finite()) {
        return CurveCurveIntersection::Unsupported;
    }
    let direction = line.direction.as_vector();
    let f = |t: f64| line_distance_sq(curve.eval(t), line);
    let df = |t: f64| {
        let point = curve.eval(t);
        let velocity = curve.first_derivative(t);
        let offset = point - line.origin;
        let perpendicular = offset - direction * offset.dot(direction);
        let perpendicular_velocity = velocity - direction * velocity.dot(direction);
        2.0 * perpendicular.dot(perpendicular_velocity)
    };
    // Detect a curve segment lying entirely on the line.
    let samples = 256usize;
    let mut max_residual = 0.0_f64;
    for index in 0..=samples {
        let t = t0 + (t1 - t0) * (index as f64) / (samples as f64);
        max_residual = max_residual.max(line_distance_sq(curve.eval(t), line).sqrt());
    }
    if max_residual <= CONFUSION_TOLERANCE_MM {
        return CurveCurveIntersection::Overlap(CurveOverlap::CurveOnCurve);
    }
    let candidates = find_candidates(&f, &df, t0, t1, 512);
    let mut entries = Vec::new();
    for t in candidates {
        let point = curve.eval(t);
        let residual = line_distance_sq(point, line).sqrt();
        if residual <= LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM) {
            entries.push((t, parameter_on_line(point, line), point, residual));
        }
    }
    let points = dedupe_by_point(entries, CONFUSION_TOLERANCE_MM)
        .into_iter()
        .map(|(t, s, point, residual)| CurveIntersectionPoint {
            point,
            param_a: s,
            param_b: t,
            residual,
        })
        .collect::<Vec<_>>();
    if points.is_empty() {
        CurveCurveIntersection::Empty
    } else {
        CurveCurveIntersection::Points(points)
    }
}

/// Intersect a line and a Bezier curve.
pub fn intersect_line_bezier(line: &Line, curve: &BezierCurve) -> CurveCurveIntersection {
    intersect_line_curve(line, curve)
}

/// Intersect a line and a B-spline/NURBS curve.
pub fn intersect_line_bspline(line: &Line, curve: &BSplineCurve) -> CurveCurveIntersection {
    intersect_line_curve(line, curve)
}

/// Intersect a circle with any finite-domain curve (Bezier, B-spline, ellipse,
/// arc).
pub fn intersect_circle_curve<C: Curve>(
    circle: &Circle,
    curve: &C,
) -> CurveCurveIntersection {
    let (t0, t1) = curve.domain();
    if !(t0.is_finite() && t1.is_finite()) {
        return CurveCurveIntersection::Unsupported;
    }
    let radius_sq = circle.radius * circle.radius;
    let f = |t: f64| {
        let offset = curve.eval(t) - circle.center;
        offset.length_squared() - radius_sq
    };
    let df = |t: f64| {
        let offset = curve.eval(t) - circle.center;
        let velocity = curve.first_derivative(t);
        2.0 * offset.dot(velocity)
    };
    let samples = 256usize;
    let mut max_residual = 0.0_f64;
    for index in 0..=samples {
        let t = t0 + (t1 - t0) * (index as f64) / (samples as f64);
        max_residual = max_residual.max(residual_on_circle(curve.eval(t), circle));
    }
    if max_residual <= CONFUSION_TOLERANCE_MM {
        return CurveCurveIntersection::Overlap(CurveOverlap::CurveOnCurve);
    }
    let candidates = find_candidates(&f, &df, t0, t1, 512);
    let mut entries = Vec::new();
    for t in candidates {
        let point = curve.eval(t);
        let residual = residual_on_circle(point, circle);
        if residual <= LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM) {
            entries.push((t, angle_on_circle(point, circle), point, residual));
        }
    }
    let points = dedupe_by_point(entries, CONFUSION_TOLERANCE_MM)
        .into_iter()
        .map(|(t, angle, point, residual)| CurveIntersectionPoint {
            point,
            param_a: angle,
            param_b: t,
            residual,
        })
        .collect::<Vec<_>>();
    if points.is_empty() {
        CurveCurveIntersection::Empty
    } else {
        CurveCurveIntersection::Points(points)
    }
}

/// Intersect a circle and a Bezier curve.
pub fn intersect_circle_bezier(
    circle: &Circle,
    curve: &BezierCurve,
) -> CurveCurveIntersection {
    intersect_circle_curve(circle, curve)
}

/// Intersect a circle and a B-spline/NURBS curve.
pub fn intersect_circle_bspline(
    circle: &Circle,
    curve: &BSplineCurve,
) -> CurveCurveIntersection {
    intersect_circle_curve(circle, curve)
}

// ---------------------------------------------------------------------------
// G5: curve–surface intersections
// ---------------------------------------------------------------------------

fn curve_surface_from_candidates<C: Curve, F, DF, R, UV>(
    curve: &C,
    t0: f64,
    t1: f64,
    f: F,
    df: DF,
    residual: R,
    uv: UV,
    overlap: CurveSurfaceOverlap,
) -> CurveSurfaceIntersection
where
    F: Fn(f64) -> f64,
    DF: Fn(f64) -> f64,
    R: Fn(f64) -> f64,
    UV: Fn(Point3) -> (f64, f64),
{
    let samples = 256usize;
    let mut max_residual = 0.0_f64;
    for index in 0..=samples {
        let t = t0 + (t1 - t0) * (index as f64) / (samples as f64);
        max_residual = max_residual.max(residual(t));
    }
    if max_residual <= CONFUSION_TOLERANCE_MM {
        return CurveSurfaceIntersection::Overlap(overlap);
    }
    let candidates = find_candidates(&f, &df, t0, t1, 512);
    let mut entries = Vec::new();
    for t in candidates {
        let res = residual(t);
        if res <= LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM) {
            let point = curve.eval(t);
            entries.push((t, 0.0, point, res));
        }
    }
    let points = dedupe_by_point(entries, CONFUSION_TOLERANCE_MM)
        .into_iter()
        .map(|(t, _, point, res)| CurveSurfacePoint {
            point,
            curve_param: t,
            surface_uv: uv(point),
            residual: res,
        })
        .collect::<Vec<_>>();
    if points.is_empty() {
        CurveSurfaceIntersection::Empty
    } else {
        CurveSurfaceIntersection::Points(points)
    }
}

/// Intersect a line and a plane.
pub fn intersect_line_plane(line: &Line, plane: &Plane) -> CurveSurfaceIntersection {
    let direction = line.direction.as_vector();
    let normal = plane.normal.as_vector();
    let denominator = direction.dot(normal);
    let numerator = (plane.origin - line.origin).dot(normal);
    if denominator.abs() <= ANG_TOL {
        if numerator.abs() <= CONFUSION_TOLERANCE_MM {
            return CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnPlane);
        }
        return CurveSurfaceIntersection::Empty;
    }
    let parameter = numerator / denominator;
    let point = line.point_at(parameter);
    CurveSurfaceIntersection::Points(vec![CurveSurfacePoint {
        point,
        curve_param: parameter,
        surface_uv: surface_uv_plane(point, plane),
        residual: 0.0,
    }])
}

/// Intersect a line and a sphere.
pub fn intersect_line_sphere(line: &Line, sphere: &Sphere) -> CurveSurfaceIntersection {
    let direction = line.direction.as_vector();
    let offset = sphere.center - line.origin;
    let along = offset.dot(direction);
    let closest = line.point_at(along);
    let distance = (closest - sphere.center).length();
    let gap = distance - sphere.radius;
    if gap > CONFUSION_TOLERANCE_MM {
        return CurveSurfaceIntersection::Empty;
    }
    if gap.abs() <= CONFUSION_TOLERANCE_MM {
        let residual = ((closest - sphere.center).length() - sphere.radius).abs();
        return CurveSurfaceIntersection::Points(vec![CurveSurfacePoint {
            point: closest,
            curve_param: along,
            surface_uv: surface_uv_sphere(closest, sphere),
            residual,
        }]);
    }
    let half = (sphere.radius * sphere.radius - distance * distance).max(0.0).sqrt();
    let mut points = Vec::with_capacity(2);
    for sign in [-1.0_f64, 1.0_f64] {
        let parameter = along + sign * half;
        let point = line.point_at(parameter);
        points.push(CurveSurfacePoint {
            point,
            curve_param: parameter,
            surface_uv: surface_uv_sphere(point, sphere),
            residual: ((point - sphere.center).length() - sphere.radius).abs(),
        });
    }
    points.sort_by(|left, right| {
        left.curve_param
            .partial_cmp(&right.curve_param)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    CurveSurfaceIntersection::Points(points)
}

/// Intersect a line and a cylinder.
pub fn intersect_line_cylinder(
    line: &Line,
    cylinder: &Cylinder,
) -> CurveSurfaceIntersection {
    let direction = line.direction.as_vector();
    let axis = cylinder.axis.as_vector();
    let direction_axial = direction.dot(axis);
    let direction_perp = direction - axis * direction_axial;
    let offset = line.origin - cylinder.origin;
    if direction_perp.length() <= ANG_TOL {
        let radial = offset - axis * offset.dot(axis);
        let distance = radial.length();
        if (distance - cylinder.radius).abs() <= CONFUSION_TOLERANCE_MM {
            return CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnCylinder);
        }
        return CurveSurfaceIntersection::Empty;
    }
    let offset_axial = offset.dot(axis);
    let a = direction_perp.length_squared();
    let b = 2.0 * (offset.dot(direction) - offset_axial * direction_axial);
    let c = offset.length_squared() - offset_axial * offset_axial;
    let closest_parameter = -b / (2.0 * a);
    let radial_min_sq = (c - b * b / (4.0 * a)).max(0.0);
    let radial_min = radial_min_sq.sqrt();
    let gap = radial_min - cylinder.radius;
    if gap > CONFUSION_TOLERANCE_MM {
        return CurveSurfaceIntersection::Empty;
    }
    let residual_at = |point: Point3| {
        let rel = point - cylinder.origin;
        let axial = rel.dot(axis);
        let radial = rel - axis * axial;
        (radial.length() - cylinder.radius).abs()
    };
    if gap.abs() <= CONFUSION_TOLERANCE_MM {
        let point = line.point_at(closest_parameter);
        return CurveSurfaceIntersection::Points(vec![CurveSurfacePoint {
            point,
            curve_param: closest_parameter,
            surface_uv: surface_uv_cylinder(point, cylinder),
            residual: residual_at(point),
        }]);
    }
    let half = ((cylinder.radius * cylinder.radius - radial_min_sq) / a).max(0.0).sqrt();
    let mut points = Vec::with_capacity(2);
    for sign in [-1.0_f64, 1.0_f64] {
        let parameter = closest_parameter + sign * half;
        let point = line.point_at(parameter);
        points.push(CurveSurfacePoint {
            point,
            curve_param: parameter,
            surface_uv: surface_uv_cylinder(point, cylinder),
            residual: residual_at(point),
        });
    }
    points.sort_by(|left, right| {
        left.curve_param
            .partial_cmp(&right.curve_param)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    CurveSurfaceIntersection::Points(points)
}

/// Solve `A cos t + B sin t + C = 0` for `t` in one period, returning points
/// at angle solutions or an all-solutions flag when the equation is
/// identically zero within tolerance.
fn solve_trig_equation(
    a: f64,
    b: f64,
    c: f64,
    value_tolerance: f64,
) -> (bool, Vec<f64>) {
    let amplitude = a.hypot(b);
    if amplitude <= value_tolerance {
        if c.abs() <= value_tolerance {
            return (true, Vec::new());
        }
        return (false, Vec::new());
    }
    let offset = -c / amplitude;
    if offset > 1.0 + value_tolerance / amplitude {
        return (false, Vec::new());
    }
    if offset < -1.0 - value_tolerance / amplitude {
        return (false, Vec::new());
    }
    let phase = b.atan2(a);
    if (amplitude - c.abs()).abs() <= value_tolerance {
        let angle = if -c >= 0.0 { phase } else { phase + PI };
        return (false, vec![angle.rem_euclid(TAU)]);
    }
    let clamped = offset.clamp(-1.0, 1.0);
    let delta = clamped.acos();
    let first = (phase + delta).rem_euclid(TAU);
    let second = (phase - delta).rem_euclid(TAU);
    let mut angles = vec![first, second];
    angles.sort_by(|left, right| {
        left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
    });
    (false, angles)
}

/// Intersect a circle and a plane.
pub fn intersect_circle_plane(
    circle: &Circle,
    plane: &Plane,
) -> CurveSurfaceIntersection {
    let normal = plane.normal.as_vector();
    let x = circle.x_axis.as_vector();
    let y = circle.y_axis();
    let h = (circle.center - plane.origin).dot(normal);
    let a = circle.radius * x.dot(normal);
    let b = circle.radius * y.dot(normal);
    let (all, angles) = solve_trig_equation(a, b, h, CONFUSION_TOLERANCE_MM);
    if all {
        return CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnPlane);
    }
    let mut points = Vec::new();
    for angle in angles {
        let point = circle.eval(angle);
        let residual = (point - plane.origin).dot(normal).abs();
        if residual <= LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM) {
            points.push(CurveSurfacePoint {
                point,
                curve_param: angle,
                surface_uv: surface_uv_plane(point, plane),
                residual,
            });
        }
    }
    if points.is_empty() {
        CurveSurfaceIntersection::Empty
    } else {
        CurveSurfaceIntersection::Points(points)
    }
}

/// Intersect a circle and a sphere.
pub fn intersect_circle_sphere(
    circle: &Circle,
    sphere: &Sphere,
) -> CurveSurfaceIntersection {
    let center_offset = circle.center - sphere.center;
    let x = circle.x_axis.as_vector();
    let y = circle.y_axis();
    let a = 2.0 * circle.radius * center_offset.dot(x);
    let b = 2.0 * circle.radius * center_offset.dot(y);
    let c = center_offset.length_squared() + circle.radius * circle.radius
        - sphere.radius * sphere.radius;
    let value_tolerance = 2.0 * sphere.radius * CONFUSION_TOLERANCE_MM
        + CONFUSION_TOLERANCE_MM * CONFUSION_TOLERANCE_MM;
    let (all, angles) = solve_trig_equation(a, b, c, value_tolerance);
    if all {
        return CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnSphere);
    }
    let mut points = Vec::new();
    for angle in angles {
        let point = circle.eval(angle);
        let residual = ((point - sphere.center).length() - sphere.radius).abs();
        if residual <= LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM) {
            points.push(CurveSurfacePoint {
                point,
                curve_param: angle,
                surface_uv: surface_uv_sphere(point, sphere),
                residual,
            });
        }
    }
    if points.is_empty() {
        CurveSurfaceIntersection::Empty
    } else {
        CurveSurfaceIntersection::Points(points)
    }
}

/// Intersect a circle and a cylinder.
pub fn intersect_circle_cylinder(
    circle: &Circle,
    cylinder: &Cylinder,
) -> CurveSurfaceIntersection {
    let cylindrical_residual = |point: Point3| {
        let rel = point - cylinder.origin;
        let axial = rel.dot(cylinder.axis.as_vector());
        let radial = rel - cylinder.axis.as_vector() * axial;
        (radial.length() - cylinder.radius).abs()
    };
    let residual_at = |t: f64| cylindrical_residual(circle.eval(t));
    let f = |t: f64| {
        let point = circle.eval(t);
        let rel = point - cylinder.origin;
        let axial = rel.dot(cylinder.axis.as_vector());
        let radial = rel - cylinder.axis.as_vector() * axial;
        radial.length_squared() - cylinder.radius * cylinder.radius
    };
    let df = |t: f64| {
        let point = circle.eval(t);
        let velocity = circle.first_derivative(t);
        let rel = point - cylinder.origin;
        let axis = cylinder.axis.as_vector();
        let radial_velocity = velocity - axis * velocity.dot(axis);
        let axial = rel.dot(axis);
        let radial = rel - axis * axial;
        2.0 * radial.dot(radial_velocity)
    };
    curve_surface_from_candidates(
        circle,
        0.0,
        TAU,
        f,
        df,
        residual_at,
        |point| surface_uv_cylinder(point, cylinder),
        CurveSurfaceOverlap::CurveOnCylinder,
    )
}

/// Intersect any finite-domain curve and a plane.
pub fn intersect_curve_plane<C: Curve>(
    curve: &C,
    plane: &Plane,
) -> CurveSurfaceIntersection {
    let (t0, t1) = curve.domain();
    if !(t0.is_finite() && t1.is_finite()) {
        return CurveSurfaceIntersection::Unsupported;
    }
    let normal = plane.normal.as_vector();
    let f = |t: f64| (curve.eval(t) - plane.origin).dot(normal);
    let df = |t: f64| curve.first_derivative(t).dot(normal);
    curve_surface_from_candidates(
        curve,
        t0,
        t1,
        f,
        df,
        |t| (curve.eval(t) - plane.origin).dot(normal).abs(),
        |point| surface_uv_plane(point, plane),
        CurveSurfaceOverlap::CurveOnPlane,
    )
}

/// Intersect any finite-domain curve and a sphere.
pub fn intersect_curve_sphere<C: Curve>(
    curve: &C,
    sphere: &Sphere,
) -> CurveSurfaceIntersection {
    let (t0, t1) = curve.domain();
    if !(t0.is_finite() && t1.is_finite()) {
        return CurveSurfaceIntersection::Unsupported;
    }
    let radius_sq = sphere.radius * sphere.radius;
    let f = |t: f64| {
        let offset = curve.eval(t) - sphere.center;
        offset.length_squared() - radius_sq
    };
    let df = |t: f64| {
        let offset = curve.eval(t) - sphere.center;
        2.0 * offset.dot(curve.first_derivative(t))
    };
    curve_surface_from_candidates(
        curve,
        t0,
        t1,
        f,
        df,
        |t| ((curve.eval(t) - sphere.center).length() - sphere.radius).abs(),
        |point| surface_uv_sphere(point, sphere),
        CurveSurfaceOverlap::CurveOnSphere,
    )
}

/// Intersect any finite-domain curve and a cylinder.
pub fn intersect_curve_cylinder<C: Curve>(
    curve: &C,
    cylinder: &Cylinder,
) -> CurveSurfaceIntersection {
    let (t0, t1) = curve.domain();
    if !(t0.is_finite() && t1.is_finite()) {
        return CurveSurfaceIntersection::Unsupported;
    }
    let axis = cylinder.axis.as_vector();
    let radius_sq = cylinder.radius * cylinder.radius;
    let f = |t: f64| {
        let rel = curve.eval(t) - cylinder.origin;
        let axial = rel.dot(axis);
        let radial = rel - axis * axial;
        radial.length_squared() - radius_sq
    };
    let df = |t: f64| {
        let point = curve.eval(t);
        let velocity = curve.first_derivative(t);
        let rel = point - cylinder.origin;
        let radial_velocity = velocity - axis * velocity.dot(axis);
        let radial = rel - axis * rel.dot(axis);
        2.0 * radial.dot(radial_velocity)
    };
    curve_surface_from_candidates(
        curve,
        t0,
        t1,
        f,
        df,
        |t| {
            let rel = curve.eval(t) - cylinder.origin;
            let axial = rel.dot(axis);
            let radial = rel - axis * axial;
            (radial.length() - cylinder.radius).abs()
        },
        |point| surface_uv_cylinder(point, cylinder),
        CurveSurfaceOverlap::CurveOnCylinder,
    )
}

// ---------------------------------------------------------------------------
// G6.1: analytic surface–surface intersections
// ---------------------------------------------------------------------------

/// Point on the intersection line of two non-parallel planes, if any.
fn plane_plane_intersection_line(first: &Plane, second: &Plane) -> Option<Line> {
    let n1 = first.normal.as_vector();
    let n2 = second.normal.as_vector();
    let raw_direction = n1.cross(n2);
    if raw_direction.length() <= ANG_TOL {
        return None;
    }
    let direction = raw_direction.normalize()?;
    let d1 = first.origin.to_vector().dot(n1);
    let d2 = second.origin.to_vector().dot(n2);
    let n1xn2 = n1.cross(n2);
    let denominator = n1xn2.length_squared();
    if denominator == 0.0 {
        return None;
    }
    let point = (n2.cross(n1xn2) * d1 + n1xn2.cross(n1) * d2) / denominator;
    Some(Line::new(point.to_point(), direction))
}

/// Intersect two planes.
pub fn intersect_plane_plane(
    first: &Plane,
    second: &Plane,
) -> SurfaceSurfaceIntersection {
    if first.normal.cross(second.normal).length() <= ANG_TOL {
        let offset = (second.origin - first.origin).dot(first.normal.as_vector());
        if offset.abs() <= CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Overlap(SurfaceOverlap::CoincidentPlanes);
        }
        return SurfaceSurfaceIntersection::Empty;
    }
    match plane_plane_intersection_line(first, second) {
        Some(line) => {
            let origin = point_on_line_in_plane(line, first);
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Line(Line::new(
                origin, line.direction,
            )))
        }
        None => SurfaceSurfaceIntersection::Empty,
    }
}

/// Re-base a line onto its intersection with the given plane so the returned
/// origin is rigid-motion stable and lies on the plane.
fn point_on_line_in_plane(line: Line, plane: &Plane) -> Point3 {
    let normal = plane.normal.as_vector();
    let denominator = line.direction.as_vector().dot(normal);
    if denominator.abs() <= ANG_TOL {
        return line.origin;
    }
    let parameter = (plane.origin - line.origin).dot(normal) / denominator;
    line.point_at(parameter)
}

/// Intersect a plane and a sphere.
pub fn intersect_plane_sphere(
    plane: &Plane,
    sphere: &Sphere,
) -> SurfaceSurfaceIntersection {
    let normal = plane.normal.as_vector();
    let signed = (sphere.center - plane.origin).dot(normal);
    let gap = signed.abs() - sphere.radius;
    if gap > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Empty;
    }
    let center = sphere.center - normal * signed;
    if gap.abs() <= CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::TangentPoint(center);
    }
    let radius = (sphere.radius * sphere.radius - signed * signed).max(0.0).sqrt();
    match Circle::with_x_axis(center, plane.normal, plane.x_axis, radius) {
        Some(circle) => SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle)),
        None => SurfaceSurfaceIntersection::Empty,
    }
}

/// Intersect a plane and a cylinder.
pub fn intersect_plane_cylinder(
    plane: &Plane,
    cylinder: &Cylinder,
) -> SurfaceSurfaceIntersection {
    let normal = plane.normal.as_vector();
    let axis = cylinder.axis.as_vector();
    let alignment = normal.dot(axis);
    let cross_len = normal.cross(axis).length();
    if cross_len <= ANG_TOL {
        // Plane perpendicular to the cylinder axis: a circle.
        let parameter = (plane.origin - cylinder.origin).dot(normal) / alignment;
        let center = cylinder.origin + axis * parameter;
        return match Circle::with_x_axis(
            center,
            plane.normal,
            cylinder.x_axis,
            cylinder.radius,
        ) {
            Some(circle) => {
                SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle))
            }
            None => SurfaceSurfaceIntersection::Empty,
        };
    }
    if alignment.abs() <= ANG_TOL {
        // Plane parallel to the cylinder axis: zero, one or two lines.
        let signed = (plane.origin - cylinder.origin).dot(normal);
        let distance = signed.abs();
        if distance > cylinder.radius + CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Empty;
        }
        let radial_offset = normal * signed;
        let tangent = (distance - cylinder.radius).abs() <= CONFUSION_TOLERANCE_MM;
        let direction = cylinder.axis;
        if tangent {
            let base = cylinder.origin + radial_offset;
            return SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Line(
                Line::new(base, direction),
            ));
        }
        let remaining = cylinder.radius * cylinder.radius - distance * distance;
        let height = remaining.max(0.0).sqrt();
        let perpendicular = match direction
            .cross(plane.normal)
            .normalize()
        {
            Some(direction) => direction.as_vector(),
            None => return SurfaceSurfaceIntersection::Empty,
        };
        let first = Line::new(
            cylinder.origin + radial_offset + perpendicular * height,
            direction,
        );
        let second = Line::new(
            cylinder.origin + radial_offset - perpendicular * height,
            direction,
        );
        return SurfaceSurfaceIntersection::Curves(vec![
            AnalyticCurve::Line(first),
            AnalyticCurve::Line(second),
        ]);
    }
    // Oblique cut: an ellipse.
    let parameter = (plane.origin - cylinder.origin).dot(normal) / alignment;
    let center = cylinder.origin + axis * parameter;
    let projected = axis - normal * alignment;
    let Some(x_axis) = projected.normalize() else {
        return SurfaceSurfaceIntersection::Empty;
    };
    let semi_major = cylinder.radius / alignment.abs();
    let semi_minor = cylinder.radius;
    match Ellipse::with_x_axis(
        center,
        plane.normal,
        x_axis,
        semi_major,
        semi_minor,
    ) {
        Some(ellipse) => {
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Ellipse(ellipse))
        }
        None => SurfaceSurfaceIntersection::Empty,
    }
}

fn plane_cone_eigen(
    a: f64,
    b: f64,
    c: f64,
) -> (f64, f64, (f64, f64), (f64, f64)) {
    // Matrix [[a, b/2], [b/2, c]].
    let trace = a + c;
    let diff = a - c;
    let discriminant = (diff * diff + b * b).sqrt();
    let lambda1 = 0.5 * (trace + discriminant);
    let lambda2 = 0.5 * (trace - discriminant);
    let b_scale = b.abs().max(1.0);
    let (e1, e2) = if b.abs() <= ANG_TOL * b_scale {
        if a >= c {
            ((1.0, 0.0), (0.0, 1.0))
        } else {
            ((0.0, 1.0), (-1.0, 0.0))
        }
    } else {
        let v1 = (b, 2.0 * (lambda1 - a));
        let length = v1.0.hypot(v1.1);
        let unit = (v1.0 / length, v1.1 / length);
        (unit, (-unit.1, unit.0))
    };
    (lambda1, lambda2, e1, e2)
}

/// Intersect a plane and a cone, returning a circle, ellipse, parabola,
/// hyperbola, degenerate point/lines or empty.
pub fn intersect_plane_cone(
    plane: &Plane,
    cone: &Cone,
) -> SurfaceSurfaceIntersection {
    let x = plane.x_axis.as_vector();
    let y = plane.y_axis();
    let axis = cone.axis.as_vector();
    let half = cone.half_angle;
    let tan_sq = half.tan() * half.tan();
    if !tan_sq.is_finite() {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let sec_sq = 1.0 + tan_sq;
    let d0 = plane.origin - cone.apex;
    let d0_axis = d0.dot(axis);
    let ax = axis.dot(x);
    let ay = axis.dot(y);
    let qua = 1.0 - sec_sq * ax * ax;
    let qub = 2.0 * (x.dot(y) - sec_sq * ax * ay);
    let quc = 1.0 - sec_sq * ay * ay;
    let lin_d = 2.0 * (d0.dot(x) - sec_sq * d0_axis * ax);
    let lin_e = 2.0 * (d0.dot(y) - sec_sq * d0_axis * ay);
    let constant = d0.dot(d0) - sec_sq * d0_axis * d0_axis;
    let (lambda1, lambda2, e1, e2) = plane_cone_eigen(qua, qub, quc);
    let linear1 = lin_d * e1.0 + lin_e * e1.1;
    let linear2 = lin_d * e2.0 + lin_e * e2.1;
    let det = lambda1 * lambda2;
    let det_scale = (qua * qua + quc * quc + qub * qub).max(1.0);
    let det_tol = ANG_TOL * det_scale;
    let direction_from_uv = |u: f64, v: f64| -> Option<Direction3> {
        (x * u + y * v).normalize()
    };
    let point_from_uv = |u: f64, v: f64| -> Point3 {
        plane.origin + x * u + y * v
    };
    if det.abs() <= det_tol {
        // Parabola or degenerate case: one eigenvalue is zero.
        let (lambda_n, linear_n, e_n, e_z) = if lambda1.abs() >= lambda2.abs() {
            (lambda1, linear1, e1, e2)
        } else {
            (lambda2, linear2, e2, e1)
        };
        if lambda_n.abs() <= det_tol {
            return SurfaceSurfaceIntersection::Empty;
        }
        let linear_z = lin_d * e_z.0 + lin_e * e_z.1;
        let xi_v = -linear_n / (2.0 * lambda_n);
        let shifted = constant - linear_n * linear_n / (4.0 * lambda_n);
        let linear_scale = (lin_d.abs() + lin_e.abs()).max(1.0);
        let linear_tol = ANG_TOL * linear_scale;
        if linear_z.abs() <= linear_tol {
            let value = -shifted / lambda_n;
            let value_tol = relative_tol(shifted.abs() + lambda_n.abs());
            let Some(direction) = direction_from_uv(e_z.0, e_z.1) else {
                return SurfaceSurfaceIntersection::Empty;
            };
            if value < -value_tol {
                return SurfaceSurfaceIntersection::Empty;
            }
            if value.abs() <= value_tol {
                let vertex = point_from_uv(e_n.0 * xi_v, e_n.1 * xi_v);
                let line = Line::new(vertex, direction);
                return SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Line(line));
            }
            let offset = value.max(0.0).sqrt();
            let first = point_from_uv(
                e_n.0 * (xi_v + offset),
                e_n.1 * (xi_v + offset),
            );
            let second = point_from_uv(
                e_n.0 * (xi_v - offset),
                e_n.1 * (xi_v - offset),
            );
            return SurfaceSurfaceIntersection::DegenerateLines(vec![
                Line::new(first, direction),
                Line::new(second, direction),
            ]);
        }
        let eta_v = -shifted / linear_z;
        let vertex = point_from_uv(
            e_n.0 * xi_v + e_z.0 * eta_v,
            e_n.1 * xi_v + e_z.1 * eta_v,
        );
        if (vertex - cone.apex).dot(axis) < -CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Empty;
        }
        let curvature = -lambda_n / linear_z;
        let axis_sign = if curvature > 0.0 { 1.0 } else { -1.0 };
        let Some(direction) = direction_from_uv(e_z.0 * axis_sign, e_z.1 * axis_sign)
        else {
            return SurfaceSurfaceIntersection::Empty;
        };
        let focal_parameter = (linear_z / (4.0 * lambda_n)).abs();
        return SurfaceSurfaceIntersection::Curve(AnalyticCurve::Parabola(Parabola {
            vertex,
            normal: plane.normal,
            axis: direction,
            focal_parameter,
        }));
    }
    if det > det_tol {
        // Central conic with equal-sign eigenvalues: ellipse, point or empty.
        let xi_c = -linear1 / (2.0 * lambda1);
        let eta_c = -linear2 / (2.0 * lambda2);
        let shifted = constant
            - linear1 * linear1 / (4.0 * lambda1)
            - linear2 * linear2 / (4.0 * lambda2);
        let center = point_from_uv(
            e1.0 * xi_c + e2.0 * eta_c,
            e1.1 * xi_c + e2.1 * eta_c,
        );
        if (center - cone.apex).dot(axis) < -CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Empty;
        }
        let r1_sq = -shifted / lambda1;
        let r2_sq = -shifted / lambda2;
        let radius_tol = relative_tol(shifted.abs() / lambda1.abs().max(lambda2.abs()))
            .max(ANG_TOL);
        if r1_sq <= radius_tol && r2_sq <= radius_tol {
            if shifted.abs() <= relative_tol(constant.abs() + 1.0) {
                return SurfaceSurfaceIntersection::DegeneratePoint(center);
            }
            return SurfaceSurfaceIntersection::Empty;
        }
        if r1_sq <= 0.0 || r2_sq <= 0.0 {
            return SurfaceSurfaceIntersection::Empty;
        }
        let radius1 = r1_sq.sqrt();
        let radius2 = r2_sq.sqrt();
        let (Some(dir1), Some(dir2)) = (
            direction_from_uv(e1.0, e1.1),
            direction_from_uv(e2.0, e2.1),
        ) else {
            return SurfaceSurfaceIntersection::Empty;
        };
        if (radius1 - radius2).abs() <= relative_tol(radius1.max(radius2)) {
            let radius = 0.5 * (radius1 + radius2);
            return match Circle::with_x_axis(center, plane.normal, dir1, radius) {
                Some(circle) => {
                    SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle))
                }
                None => SurfaceSurfaceIntersection::Empty,
            };
        }
        let (x_axis, semi_major, semi_minor) = if radius1 >= radius2 {
            (dir1, radius1, radius2)
        } else {
            (dir2, radius2, radius1)
        };
        return match Ellipse::with_x_axis(
            center,
            plane.normal,
            x_axis,
            semi_major,
            semi_minor,
        ) {
            Some(ellipse) => {
                SurfaceSurfaceIntersection::Curve(AnalyticCurve::Ellipse(ellipse))
            }
            None => SurfaceSurfaceIntersection::Empty,
        };
    }
    // det < -det_tol: opposite eigenvalue signs, hyperbola or two lines.
    let xi_c = -linear1 / (2.0 * lambda1);
    let eta_c = -linear2 / (2.0 * lambda2);
    let shifted = constant
        - linear1 * linear1 / (4.0 * lambda1)
        - linear2 * linear2 / (4.0 * lambda2);
    let center = point_from_uv(
        e1.0 * xi_c + e2.0 * eta_c,
        e1.1 * xi_c + e2.1 * eta_c,
    );
    let constant_scale = constant.abs() + linear1 * linear1 + linear2 * linear2 + 1.0;
    if shifted.abs() <= ANG_TOL * constant_scale {
        let ratio = (-lambda1 / lambda2).max(0.0).sqrt();
        let (Some(dir_a), Some(dir_b)) = (
            direction_from_uv(e1.0 + e2.0 * ratio, e1.1 + e2.1 * ratio),
            direction_from_uv(e1.0 - e2.0 * ratio, e1.1 - e2.1 * ratio),
        ) else {
            return SurfaceSurfaceIntersection::Empty;
        };
        return SurfaceSurfaceIntersection::DegenerateLines(vec![
            Line::new(center, dir_a),
            Line::new(center, dir_b),
        ]);
    }
    let r1_sq = -shifted / lambda1;
    let r2_sq = -shifted / lambda2;
    let (x_axis_uv, semi_transverse, semi_conjugate) = if r1_sq > 0.0 {
        (e1, r1_sq.abs().sqrt(), r2_sq.abs().sqrt())
    } else {
        (e2, r2_sq.abs().sqrt(), r1_sq.abs().sqrt())
    };
    let Some(x_axis) = direction_from_uv(x_axis_uv.0, x_axis_uv.1) else {
        return SurfaceSurfaceIntersection::Empty;
    };
    // The quadratic describes both nappes. The hyperbola evaluator uses
    // positive cosh, so direct its transverse axis toward the physical cone.
    let x_axis = if x_axis.as_vector().dot(axis) < 0.0 {
        -x_axis
    } else {
        x_axis
    };
    SurfaceSurfaceIntersection::Curve(AnalyticCurve::Hyperbola(Hyperbola {
        center,
        normal: plane.normal,
        x_axis,
        semi_transverse,
        semi_conjugate,
    }))
}

/// Intersect two spheres.
pub fn intersect_sphere_sphere(
    first: &Sphere,
    second: &Sphere,
) -> SurfaceSurfaceIntersection {
    let offset = second.center - first.center;
    let distance = offset.length();
    if distance <= CONFUSION_TOLERANCE_MM {
        if (first.radius - second.radius).abs() <= CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Overlap(SurfaceOverlap::CoincidentSpheres);
        }
        return SurfaceSurfaceIntersection::Empty;
    }
    let sum = first.radius + second.radius;
    let difference = (first.radius - second.radius).abs();
    if distance > sum + CONFUSION_TOLERANCE_MM
        || distance < difference - CONFUSION_TOLERANCE_MM
    {
        return SurfaceSurfaceIntersection::Empty;
    }
    let direction = offset / distance;
    let Some(unit) = direction.normalize() else {
        return SurfaceSurfaceIntersection::Empty;
    };
    let external = (distance - sum).abs() <= CONFUSION_TOLERANCE_MM;
    let internal = (distance - difference).abs() <= CONFUSION_TOLERANCE_MM;
    if external || internal {
        let positive = first.center + direction * first.radius;
        let negative = first.center - direction * first.radius;
        let point = if (positive.distance(second.center) - second.radius).abs()
            <= (negative.distance(second.center) - second.radius).abs()
        {
            positive
        } else {
            negative
        };
        return SurfaceSurfaceIntersection::TangentPoint(point);
    }
    let a = (distance * distance + first.radius * first.radius
        - second.radius * second.radius)
        / (2.0 * distance);
    let center = first.center + direction * a;
    let radius = (first.radius * first.radius - a * a).max(0.0).sqrt();
    match Circle::new(center, unit, radius) {
        Some(circle) => SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle)),
        None => SurfaceSurfaceIntersection::Empty,
    }
}

/// Intersect two cylinders whose axes are parallel. Non-parallel pairs are
/// handed to the general marching algorithm (G6.2).
pub fn intersect_cylinder_cylinder(
    first: &Cylinder,
    second: &Cylinder,
) -> SurfaceSurfaceIntersection {
    let axis = first.axis.as_vector();
    if first.axis.cross(second.axis).length() > ANG_TOL {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let offset = second.origin - first.origin;
    let along = offset.dot(axis);
    let radial = offset - axis * along;
    let distance = radial.length();
    if distance <= CONFUSION_TOLERANCE_MM {
        if (first.radius - second.radius).abs() <= CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Overlap(
                SurfaceOverlap::CoincidentCylinders,
            );
        }
        return SurfaceSurfaceIntersection::Empty;
    }
    let sum = first.radius + second.radius;
    let difference = (first.radius - second.radius).abs();
    if distance > sum + CONFUSION_TOLERANCE_MM
        || distance < difference - CONFUSION_TOLERANCE_MM
    {
        return SurfaceSurfaceIntersection::Empty;
    }
    let Some(unit) = (radial / distance).normalize() else {
        return SurfaceSurfaceIntersection::Empty;
    };
    let a = (distance * distance + first.radius * first.radius
        - second.radius * second.radius)
        / (2.0 * distance);
    let h_sq = first.radius * first.radius - a * a;
    let base = first.origin + radial * (a / distance);
    let external = (distance - sum).abs() <= CONFUSION_TOLERANCE_MM;
    let internal = (distance - difference).abs() <= CONFUSION_TOLERANCE_MM;
    if external || internal || h_sq <= 0.0 {
        return SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Line(
            Line::new(base, first.axis),
        ));
    }
    let perpendicular = match first.axis.cross(unit).normalize() {
        Some(direction) => direction.as_vector(),
        None => return SurfaceSurfaceIntersection::Empty,
    };
    let height = h_sq.sqrt();
    let line1 = Line::new(base + perpendicular * height, first.axis);
    let line2 = Line::new(base - perpendicular * height, first.axis);
    SurfaceSurfaceIntersection::Curves(vec![
        AnalyticCurve::Line(line1),
        AnalyticCurve::Line(line2),
    ])
}

/// Intersect a cylinder and a cone with coaxial axes.
pub fn intersect_cylinder_cone(
    cylinder: &Cylinder,
    cone: &Cone,
) -> SurfaceSurfaceIntersection {
    if cylinder.axis.cross(cone.axis).length() > ANG_TOL {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let axis = cylinder.axis.as_vector();
    let offset = cone.apex - cylinder.origin;
    let perpendicular = offset - axis * offset.dot(axis);
    if perpendicular.length() > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let sign = if cone.axis.dot(cylinder.axis) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let apex_coordinate = offset.dot(axis);
    let tan_half = cone.half_angle.tan();
    if tan_half <= 0.0 || !tan_half.is_finite() {
        return SurfaceSurfaceIntersection::Empty;
    }
    let coordinate = apex_coordinate + cylinder.radius * sign / tan_half;
    let center = cylinder.origin + axis * coordinate;
    match Circle::new(center, cylinder.axis, cylinder.radius) {
        Some(circle) => SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle)),
        None => SurfaceSurfaceIntersection::Empty,
    }
}

/// Intersect a sphere and a cylinder with coaxial axes.
pub fn intersect_sphere_cylinder(
    sphere: &Sphere,
    cylinder: &Cylinder,
) -> SurfaceSurfaceIntersection {
    let axis = cylinder.axis.as_vector();
    let offset = sphere.center - cylinder.origin;
    let axial = offset.dot(axis);
    let perpendicular = offset - axis * axial;
    if perpendicular.length() > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let difference = cylinder.radius - sphere.radius;
    if difference > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Empty;
    }
    let center_at = |coordinate: f64| cylinder.origin + axis * coordinate;
    if difference.abs() <= CONFUSION_TOLERANCE_MM {
        let center = center_at(axial);
        return match Circle::new(center, cylinder.axis, cylinder.radius) {
            Some(circle) => {
                SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Circle(circle))
            }
            None => SurfaceSurfaceIntersection::Empty,
        };
    }
    let height_sq = sphere.radius * sphere.radius
        - cylinder.radius * cylinder.radius;
    if height_sq <= relative_tol(sphere.radius * sphere.radius) {
        let center = center_at(axial);
        return match Circle::new(center, cylinder.axis, cylinder.radius) {
            Some(circle) => {
                SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Circle(circle))
            }
            None => SurfaceSurfaceIntersection::Empty,
        };
    }
    let height = height_sq.max(0.0).sqrt();
    let mut circles = Vec::with_capacity(2);
    for coordinate in [axial + height, axial - height] {
        if let Some(circle) =
            Circle::new(center_at(coordinate), cylinder.axis, cylinder.radius)
        {
            circles.push(AnalyticCurve::Circle(circle));
        }
    }
    if circles.is_empty() {
        SurfaceSurfaceIntersection::Empty
    } else {
        SurfaceSurfaceIntersection::Curves(circles)
    }
}

/// Intersect a cone and a sphere with coaxial axes.
pub fn intersect_cone_sphere(
    cone: &Cone,
    sphere: &Sphere,
) -> SurfaceSurfaceIntersection {
    let axis = cone.axis.as_vector();
    let offset = sphere.center - cone.apex;
    let signed_distance = offset.dot(axis);
    let perpendicular = offset - axis * signed_distance;
    if perpendicular.length() > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let tan_half = cone.half_angle.tan();
    let sec_sq = 1.0 + tan_half * tan_half;
    let discriminant_quarter = sec_sq * sphere.radius * sphere.radius
        - tan_half * tan_half * signed_distance * signed_distance;
    let scale = (sec_sq * sphere.radius * sphere.radius)
        .max(tan_half * tan_half * signed_distance * signed_distance)
        .max(1.0);
    let disc_tol = ANG_TOL * scale;
    if discriminant_quarter < -disc_tol {
        return SurfaceSurfaceIntersection::Empty;
    }
    let circle_at = |axial: f64| -> Option<AnalyticCurve> {
        if axial < -CONFUSION_TOLERANCE_MM {
            return None;
        }
        let axial = axial.max(0.0);
        let radius = axial * tan_half;
        if radius <= CONFUSION_TOLERANCE_MM {
            return None;
        }
        Circle::new(cone.apex + axis * axial, cone.axis, radius)
            .map(AnalyticCurve::Circle)
    };
    if discriminant_quarter.abs() <= disc_tol {
        let axial = signed_distance / sec_sq;
        return match circle_at(axial) {
            Some(curve) => SurfaceSurfaceIntersection::TangentCurve(curve),
            None => {
                if axial >= -CONFUSION_TOLERANCE_MM {
                    SurfaceSurfaceIntersection::DegeneratePoint(cone.apex)
                } else {
                    SurfaceSurfaceIntersection::Empty
                }
            }
        };
    }
    let root = discriminant_quarter.max(0.0).sqrt();
    let mut curves = Vec::new();
    for axial in [
        (signed_distance + root) / sec_sq,
        (signed_distance - root) / sec_sq,
    ] {
        if let Some(curve) = circle_at(axial) {
            curves.push(curve);
        }
    }
    if curves.is_empty() {
        SurfaceSurfaceIntersection::Empty
    } else if curves.len() == 1 {
        SurfaceSurfaceIntersection::Curve(curves.remove(0))
    } else {
        SurfaceSurfaceIntersection::Curves(curves)
    }
}

/// Intersect two coaxial cones.
pub fn intersect_cone_cone(
    first: &Cone,
    second: &Cone,
) -> SurfaceSurfaceIntersection {
    let reference = first.axis.as_vector();
    if first.axis.cross(second.axis).length() > ANG_TOL {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let offset = second.apex - first.apex;
    let perpendicular = offset - reference * offset.dot(reference);
    if perpendicular.length() > CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Unsupported;
    }
    let sign1 = 1.0_f64;
    let sign2 = if second.axis.dot(first.axis) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let m1 = sign1 * first.half_angle.tan();
    let m2 = sign2 * second.half_angle.tan();
    let z1 = 0.0_f64;
    let z2 = offset.dot(reference);
    let b1 = z1 * m1;
    let b2 = z2 * m2;
    let denominator = m1 - m2;
    let denominator_tol = ANG_TOL * m1.abs().max(m2.abs()).max(1.0);
    if denominator.abs() <= denominator_tol {
        if (b1 - b2).abs() <= CONFUSION_TOLERANCE_MM {
            return SurfaceSurfaceIntersection::Overlap(SurfaceOverlap::CoincidentCones);
        }
        return SurfaceSurfaceIntersection::Empty;
    }
    let z = (b1 - b2) / denominator;
    let radius = m1 * z - b1;
    if radius < -CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::Empty;
    }
    let center = first.apex + reference * z;
    if radius <= CONFUSION_TOLERANCE_MM {
        return SurfaceSurfaceIntersection::DegeneratePoint(center);
    }
    match Circle::new(center, first.axis, radius) {
        Some(circle) => SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(circle)),
        None => SurfaceSurfaceIntersection::Empty,
    }
}


// ---------------------------------------------------------------------------
// Public result types & entry point (G6.2, G6.3, G6.4)
// ---------------------------------------------------------------------------

/// One marched branch of a general surface–surface intersection (G6.2, G6.3).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceIntersectionBranch {
    /// 3D B-spline curve representing the intersection branch.
    pub curve: BSplineCurve,
    /// Parameter-space curve on the first surface, synchronized in `[0, 1]`.
    pub pcurve_first: ParameterCurve,
    /// Parameter-space curve on the second surface, synchronized in `[0, 1]`.
    pub pcurve_second: ParameterCurve,
    /// True if the branch forms a closed loop in 3D.
    pub is_closed: bool,
}

/// Outcome of a general surface–surface intersection (G6.2, G6.3, G6.4).
#[derive(Clone, Debug, PartialEq)]
pub enum GeneralSurfaceIntersection {
    /// Surfaces do not intersect within their active domains.
    Empty,
    /// One or more transverse (or singularity-split) intersection branches.
    Branches(Vec<SurfaceIntersectionBranch>),
    /// Surfaces coincide over an open 2D region.
    Overlap(SurfaceOverlap),
    /// Surfaces are tangent at an isolated point.
    TangentPoint(TangentEvidence),
    /// Surfaces are tangent along a 1D curve.
    TangentCurve {
        branch: SurfaceIntersectionBranch,
        evidence: TangentEvidence,
    },
}

/// Intersect two general parametric surfaces using domain subdivision,
/// bounding-box rejection, Sederberg–Meyers normal-cone loop/singularity
/// detection, and curvature-adaptive predictor–corrector marching.
pub fn intersect_general_surfaces<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
) -> GeneralSurfaceIntersection {
    let Some((d1, d2)) = active_domains(first, second) else {
        return GeneralSurfaceIntersection::Empty;
    };

    if check_coincident(first, second, &d1, &d2) {
        return GeneralSurfaceIntersection::Overlap(SurfaceOverlap::CoincidentSurfaces);
    }

    let (seeds, singular_points) = collect_seeds_and_singularities(first, second, &d1, &d2);

    if seeds.is_empty() {
        return resolve_tangent_only(first, second, &d1, &d2, &singular_points);
    }

    let mut branches: Vec<SurfaceIntersectionBranch> = Vec::new();
    let mut marched_polylines: Vec<Vec<Point3>> = Vec::new();
    let base_scale = domain_spatial_scale(first, &d1).max(domain_spatial_scale(second, &d2));
    let dedup_tol = (base_scale * 0.01).max(LINEAR_TOLERANCE_MM * 1000.0);

    for seed in seeds {
        if point_near_polylines(seed.point, &marched_polylines, dedup_tol) {
            continue;
        }
        if let Some((branch, polyline)) =
            march_branch_from_seed(first, second, &d1, &d2, seed, &singular_points, base_scale)
        {
            marched_polylines.push(polyline);
            branches.push(branch);
        }
    }

    if branches.is_empty() {
        return resolve_tangent_only(first, second, &d1, &d2, &singular_points);
    }

    GeneralSurfaceIntersection::Branches(branches)
}

// ---------------------------------------------------------------------------
// Active domain bounding & periodicity
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Domain2D {
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    u_periodic: bool,
    v_periodic: bool,
}

impl Domain2D {
    fn clamp_uv(&self, u: f64, v: f64) -> (f64, f64) {
        let cu = if self.u_periodic {
            self.wrap_u(u)
        } else {
            u.clamp(self.u_min, self.u_max)
        };
        let cv = if self.v_periodic {
            self.wrap_v(v)
        } else {
            v.clamp(self.v_min, self.v_max)
        };
        (cu, cv)
    }

    fn wrap_u(&self, u: f64) -> f64 {
        let span = self.u_max - self.u_min;
        if span <= 0.0 {
            return self.u_min;
        }
        self.u_min + (u - self.u_min).rem_euclid(span)
    }

    fn wrap_v(&self, v: f64) -> f64 {
        let span = self.v_max - self.v_min;
        if span <= 0.0 {
            return self.v_min;
        }
        self.v_min + (v - self.v_min).rem_euclid(span)
    }

    fn is_inside_non_periodic(&self, u: f64, v: f64, margin: f64) -> bool {
        let u_ok = self.u_periodic || (u >= self.u_min - margin && u <= self.u_max + margin);
        let v_ok = self.v_periodic || (v >= self.v_min - margin && v <= self.v_max + margin);
        u_ok && v_ok
    }

    fn u_span(&self) -> f64 {
        (self.u_max - self.u_min).abs()
    }

    fn v_span(&self) -> f64 {
        (self.v_max - self.v_min).abs()
    }
}

fn is_axis_periodic<S: Surface>(
    surface: &S,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    test_u: bool,
) -> bool {
    if !u_min.is_finite() || !u_max.is_finite() || !v_min.is_finite() || !v_max.is_finite() {
        return false;
    }
    let samples = 3usize;
    for i in 0..samples {
        let frac = (i as f64 + 0.5) / samples as f64;
        let (p0, p1, n0, n1) = if test_u {
            let v = v_min + (v_max - v_min) * frac;
            (
                surface.eval(u_min, v),
                surface.eval(u_max, v),
                surface.normal(u_min, v),
                surface.normal(u_max, v),
            )
        } else {
            let u = u_min + (u_max - u_min) * frac;
            (
                surface.eval(u, v_min),
                surface.eval(u, v_max),
                surface.normal(u, v_min),
                surface.normal(u, v_max),
            )
        };
        if !p0.is_finite() || !p1.is_finite() || p0.distance(p1) > CONFUSION_TOLERANCE_MM * 10.0 {
            return false;
        }
        if let (Some(na), Some(nb)) = (n0, n1) {
            if na.cross(nb).length() > ANG_TOL * 100.0 || na.dot(nb) < 0.0 {
                return false;
            }
        }
    }
    true
}

fn point_from_vec(v: Vector3) -> Point3 {
    Point3::ORIGIN + v
}

fn midpoint3(a: Point3, b: Point3) -> Point3 {
    Point3::ORIGIN + (a.to_vector() + b.to_vector()) * 0.5
}

fn sample_surface_aabb<S: Surface>(
    surface: &S,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    grid: usize,
) -> Aabb3 {
    let mut aabb = Aabb3::empty();
    let count = grid.max(2);
    for iu in 0..count {
        let u = u_min + (u_max - u_min) * (iu as f64 / (count - 1) as f64);
        for iv in 0..count {
            let v = v_min + (v_max - v_min) * (iv as f64 / (count - 1) as f64);
            let p = surface.eval(u, v);
            if p.is_finite() {
                aabb.include_point(p);
            }
        }
    }
    aabb
}

fn bound_from_aabb<S: Surface>(surface: &S, aabb: &Aabb3) -> Option<((f64, f64), (f64, f64))> {
    if aabb.is_empty() {
        return None;
    }
    let min = aabb.min;
    let max = aabb.max;
    let diag = min.distance(max).max(1.0);
    let pad = diag * 0.15 + 1.0;
    let corners = [
        Point3::new(min.x - pad, min.y - pad, min.z - pad),
        Point3::new(max.x + pad, min.y - pad, min.z - pad),
        Point3::new(min.x - pad, max.y + pad, min.z - pad),
        Point3::new(max.x + pad, max.y + pad, min.z - pad),
        Point3::new(min.x - pad, min.y - pad, max.z + pad),
        Point3::new(max.x + pad, min.y - pad, max.z + pad),
        Point3::new(min.x - pad, max.y + pad, max.z + pad),
        Point3::new(max.x + pad, max.y + pad, max.z + pad),
        midpoint3(min, max),
    ];
    let ((raw_u0, raw_u1), (raw_v0, raw_v1)) = surface.domain();
    let mut u_lo = f64::INFINITY;
    let mut u_hi = f64::NEG_INFINITY;
    let mut v_lo = f64::INFINITY;
    let mut v_hi = f64::NEG_INFINITY;
    for corner in corners {
        if let Some(cp) = closest_point_on_surface(surface, corner) {
            u_lo = u_lo.min(cp.u);
            u_hi = u_hi.max(cp.u);
            v_lo = v_lo.min(cp.v);
            v_hi = v_hi.max(cp.v);
        }
    }
    if !u_lo.is_finite() || !v_lo.is_finite() {
        return None;
    }
    let u_margin = ((u_hi - u_lo) * 0.1).max(1.0);
    let v_margin = ((v_hi - v_lo) * 0.1).max(1.0);
    let u0 = if raw_u0.is_finite() { raw_u0 } else { u_lo - u_margin };
    let u1 = if raw_u1.is_finite() { raw_u1 } else { u_hi + u_margin };
    let v0 = if raw_v0.is_finite() { raw_v0 } else { v_lo - v_margin };
    let v1 = if raw_v1.is_finite() { raw_v1 } else { v_hi + v_margin };
    Some(((u0, u1), (v0, v1)))
}

struct AxialSpine {
    origin: Point3,
    direction: Vector3,
    radius: f64,
}

fn estimate_axial_spine<S: Surface>(surface: &S, u0: f64, u1: f64, v_ref: f64) -> Option<AxialSpine> {
    let samples = 12usize;
    let mut sum = Vector3::ZERO;
    let mut pts = Vec::with_capacity(samples);
    for i in 0..samples {
        let u = u0 + (u1 - u0) * (i as f64 / samples as f64);
        let p = surface.eval(u, v_ref);
        if !p.is_finite() {
            return None;
        }
        sum += p.to_vector();
        pts.push(p);
    }
    let origin = point_from_vec(sum / samples as f64);
    let mut radius = 0.0_f64;
    for p in pts {
        radius = radius.max(p.distance(origin));
    }
    let (_, dv) = surface.first_derivatives(0.5 * (u0 + u1), v_ref);
    let dir = dv.normalize()?.as_vector();
    Some(AxialSpine {
        origin,
        direction: dir,
        radius: radius.max(1.0),
    })
}

fn closest_line_parameters(o1: Point3, d1: Vector3, o2: Point3, d2: Vector3) -> (f64, f64, f64) {
    let r = o1 - o2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);
    let b = d1.dot(d2);
    let c = d1.dot(r);
    let denom = a * e - b * b;
    let (s, t) = if denom.abs() > ANG_TOL {
        ((b * f - c * e) / denom, (a * f - b * c) / denom)
    } else {
        (0.0, f / e.max(1.0))
    };
    let p1 = o1 + d1 * s;
    let p2 = o2 + d2 * t;
    (s, t, p1.distance(p2))
}

fn active_domains<S1: Surface, S2: Surface>(first: &S1, second: &S2) -> Option<(Domain2D, Domain2D)> {
    let ((u1_0, u1_1), (v1_0, v1_1)) = first.domain();
    let ((u2_0, u2_1), (v2_0, v2_1)) = second.domain();
    let f1 = u1_0.is_finite() && u1_1.is_finite() && v1_0.is_finite() && v1_1.is_finite();
    let f2 = u2_0.is_finite() && u2_1.is_finite() && v2_0.is_finite() && v2_1.is_finite();

    let ((au1_0, au1_1), (av1_0, av1_1), (au2_0, au2_1), (av2_0, av2_1)) = if f1 && f2 {
        ((u1_0, u1_1), (v1_0, v1_1), (u2_0, u2_1), (v2_0, v2_1))
    } else if f1 && !f2 {
        let box1 = sample_surface_aabb(first, u1_0, u1_1, v1_0, v1_1, 16);
        let (bu2, bv2) = bound_from_aabb(second, &box1)?;
        ((u1_0, u1_1), (v1_0, v1_1), bu2, bv2)
    } else if !f1 && f2 {
        let box2 = sample_surface_aabb(second, u2_0, u2_1, v2_0, v2_1, 16);
        let (bu1, bv1) = bound_from_aabb(first, &box2)?;
        (bu1, bv1, (u2_0, u2_1), (v2_0, v2_1))
    } else {
        // Both surfaces have at least one unbounded parameter.
        let (b1, b2) = bound_two_unbounded(first, second)?;
        (b1.0, b1.1, b2.0, b2.1)
    };

    let u1_per = is_axis_periodic(first, au1_0, au1_1, av1_0, av1_1, true);
    let v1_per = is_axis_periodic(first, au1_0, au1_1, av1_0, av1_1, false);
    let u2_per = is_axis_periodic(second, au2_0, au2_1, av2_0, av2_1, true);
    let v2_per = is_axis_periodic(second, au2_0, au2_1, av2_0, av2_1, false);

    Some((
        Domain2D {
            u_min: au1_0,
            u_max: au1_1,
            v_min: av1_0,
            v_max: av1_1,
            u_periodic: u1_per,
            v_periodic: v1_per,
        },
        Domain2D {
            u_min: au2_0,
            u_max: au2_1,
            v_min: av2_0,
            v_max: av2_1,
            u_periodic: u2_per,
            v_periodic: v2_per,
        },
    ))
}

fn bound_two_unbounded<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
) -> Option<(((f64, f64), (f64, f64)), ((f64, f64), (f64, f64)))> {
    let ((u1_0, u1_1), (v1_0, v1_1)) = first.domain();
    let ((u2_0, u2_1), (v2_0, v2_1)) = second.domain();
    let u1_fin = u1_0.is_finite() && u1_1.is_finite();
    let v1_fin = v1_0.is_finite() && v1_1.is_finite();
    let u2_fin = u2_0.is_finite() && u2_1.is_finite();
    let v2_fin = v2_0.is_finite() && v2_1.is_finite();

    if u1_fin && !v1_fin && u2_fin && !v2_fin {
        let v1_ref = if v1_0.is_finite() { v1_0 + 1.0 } else { 0.0 };
        let v2_ref = if v2_0.is_finite() { v2_0 + 1.0 } else { 0.0 };
        let s1 = estimate_axial_spine(first, u1_0, u1_1, v1_ref)?;
        let s2 = estimate_axial_spine(second, u2_0, u2_1, v2_ref)?;
        let (t1, t2, dist) = closest_line_parameters(s1.origin, s1.direction, s2.origin, s2.direction);
        let sin_theta = s1.direction.cross(s2.direction).length();
        let half_span = if sin_theta > ANG_TOL * 100.0 {
            ((s1.radius + s2.radius + dist) / sin_theta) * 1.5 + 2.0
        } else {
            (s1.radius + s2.radius) * 4.0 + 10.0
        };
        let bv1 = (
            if v1_0.is_finite() { (t1 - half_span).max(v1_0) } else { t1 - half_span },
            if v1_1.is_finite() { (t1 + half_span).min(v1_1) } else { t1 + half_span },
        );
        let bv2 = (
            if v2_0.is_finite() { (t2 - half_span).max(v2_0) } else { t2 - half_span },
            if v2_1.is_finite() { (t2 + half_span).min(v2_1) } else { t2 + half_span },
        );
        return Some((((u1_0, u1_1), bv1), ((u2_0, u2_1), bv2)));
    }

    // One axial (u finite, v infinite) and one planar (u, v infinite):
    if u1_fin && !v1_fin && !u2_fin && !v2_fin {
        return bound_axial_against_planar(first, second, u1_0, u1_1, v1_0, v1_1);
    }
    if u2_fin && !v2_fin && !u1_fin && !v1_fin {
        let (b2, b1) = bound_axial_against_planar(second, first, u2_0, u2_1, v2_0, v2_1)?;
        return Some((b1, b2));
    }

    // Fallback: finite window around origin, then bound the other.
    let clamp_axis = |a: f64, b: f64| -> (f64, f64) {
        if a.is_finite() && b.is_finite() {
            (a, b)
        } else if a.is_finite() {
            (a, a + 20.0)
        } else if b.is_finite() {
            (b - 20.0, b)
        } else {
            (-10.0, 10.0)
        }
    };
    let b1 = (clamp_axis(u1_0, u1_1), clamp_axis(v1_0, v1_1));
    let aabb1 = sample_surface_aabb(first, b1.0.0, b1.0.1, b1.1.0, b1.1.1, 12);
    let b2 = bound_from_aabb(second, &aabb1)
        .unwrap_or_else(|| (clamp_axis(u2_0, u2_1), clamp_axis(v2_0, v2_1)));
    Some((b1, b2))
}

fn bound_axial_against_planar<S1: Surface, S2: Surface>(
    axial: &S1,
    planar: &S2,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
) -> Option<(((f64, f64), (f64, f64)), ((f64, f64), (f64, f64)))> {
    let v_ref = if v0.is_finite() { v0 + 1.0 } else { 0.0 };
    let spine = estimate_axial_spine(axial, u0, u1, v_ref)?;
    let p_origin = planar.eval(0.0, 0.0);
    let p_normal = planar.normal(0.0, 0.0)?.as_vector();
    let denom = spine.direction.dot(p_normal);
    let (v_lo, v_hi) = if denom.abs() > ANG_TOL * 100.0 {
        let t_hit = (p_origin - spine.origin).dot(p_normal) / denom;
        let span = (spine.radius / denom.abs()) * 1.5 + 2.0;
        (t_hit - span, t_hit + span)
    } else {
        let t_proj = (p_origin - spine.origin).dot(spine.direction);
        let span = spine.radius * 4.0 + 10.0;
        (t_proj - span, t_proj + span)
    };
    let bv = (
        if v0.is_finite() { v_lo.max(v0) } else { v_lo },
        if v1.is_finite() { v_hi.min(v1) } else { v_hi },
    );
    let aabb = sample_surface_aabb(axial, u0, u1, bv.0, bv.1, 16);
    let b2 = bound_from_aabb(planar, &aabb)?;
    Some((((u0, u1), bv), b2))
}

fn domain_spatial_scale<S: Surface>(surface: &S, dom: &Domain2D) -> f64 {
    let aabb = sample_surface_aabb(surface, dom.u_min, dom.u_max, dom.v_min, dom.v_max, 5);
    if aabb.is_empty() {
        1.0
    } else {
        aabb.min.distance(aabb.max).max(1.0)
    }
}

// ---------------------------------------------------------------------------
// Coincidence check (G6.4)
// ---------------------------------------------------------------------------

fn check_coincident<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
) -> bool {
    if d1.u_span() <= CONFUSION_TOLERANCE_MM || d1.v_span() <= CONFUSION_TOLERANCE_MM {
        return false;
    }
    let grid = 5usize;
    let tol = LINEAR_TOLERANCE_MM * 16.0;
    let ang_tol = ANG_TOL * 64.0;
    let all_on = |a: &S1, da: &Domain2D, b: &S2| -> bool {
        for iu in 0..grid {
            let fu = 0.1 + 0.8 * (iu as f64 / (grid - 1) as f64);
            let u = da.u_min + da.u_span() * fu;
            for iv in 0..grid {
                let fv = 0.1 + 0.8 * (iv as f64 / (grid - 1) as f64);
                let v = da.v_min + da.v_span() * fv;
                let p = a.eval(u, v);
                let Some(n1) = a.normal(u, v) else {
                    return false;
                };
                let Some(cp) = closest_point_on_surface(b, p) else {
                    return false;
                };
                if cp.distance > tol {
                    return false;
                }
                let Some(n2) = b.normal(cp.u, cp.v) else {
                    return false;
                };
                if n1.cross(n2).length() > ang_tol {
                    return false;
                }
            }
        }
        true
    };
    if all_on(first, d1, second) {
        return true;
    }
    let _ = d2;
    false
}

// ---------------------------------------------------------------------------
// Patches, AABB, and Sederberg–Meyers normal cones (G6.2, G6.3)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct NormalCone {
    axis: Vector3,
    half_angle: f64,
    valid: bool,
}

fn normal_cones_overlap(a: &NormalCone, b: &NormalCone) -> bool {
    if !a.valid || !b.valid {
        return true;
    }
    if a.half_angle + b.half_angle >= std::f64::consts::FRAC_PI_2 {
        return true;
    }
    let dot = a.axis.dot(b.axis).clamp(-1.0, 1.0);
    let theta = dot.acos();
    let anti = PI - theta;
    theta.min(anti) <= a.half_angle + b.half_angle + ANG_TOL
}

#[derive(Clone, Copy, Debug)]
struct SurfacePatch {
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    bounds: Aabb3,
    cone: NormalCone,
}

impl SurfacePatch {
    fn mid(&self) -> (f64, f64) {
        (0.5 * (self.u_min + self.u_max), 0.5 * (self.v_min + self.v_max))
    }
}

fn build_patch<S: Surface>(
    surface: &S,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
) -> SurfacePatch {
    let grid = 4usize;
    let mut aabb = Aabb3::empty();
    let mut max_uu = 0.0_f64;
    let mut max_uv = 0.0_f64;
    let mut max_vv = 0.0_f64;
    let mut normals = Vec::with_capacity(grid * grid);
    let mut valid_normals = true;

    for iu in 0..grid {
        let u = u_min + (u_max - u_min) * (iu as f64 / (grid - 1) as f64);
        for iv in 0..grid {
            let v = v_min + (v_max - v_min) * (iv as f64 / (grid - 1) as f64);
            let p = surface.eval(u, v);
            if p.is_finite() {
                aabb.include_point(p);
            }
            let (duu, duv, dvv) = surface.second_derivatives(u, v);
            max_uu = max_uu.max(duu.length());
            max_uv = max_uv.max(duv.length());
            max_vv = max_vv.max(dvv.length());
            match surface.normal(u, v) {
                Some(n) => normals.push(n.as_vector()),
                None => valid_normals = false,
            }
        }
    }

    let du_cell = (u_max - u_min) / (grid - 1) as f64;
    let dv_cell = (v_max - v_min) / (grid - 1) as f64;
    let taylor_pad = 0.125
        * (du_cell * du_cell * max_uu
            + 2.0 * du_cell * dv_cell * max_uv
            + dv_cell * dv_cell * max_vv)
        + LINEAR_TOLERANCE_MM * 64.0;
    if !aabb.is_empty() {
        let pad = Vector3::new(taylor_pad, taylor_pad, taylor_pad);
        if let Some(expanded) = Aabb3::from_min_max(aabb.min - pad, aabb.max + pad) {
            aabb = expanded;
        }
    }

    let cone = if !valid_normals || normals.is_empty() {
        NormalCone {
            axis: Vector3::Z,
            half_angle: PI,
            valid: false,
        }
    } else {
        let mut sum = Vector3::ZERO;
        for n in &normals {
            sum += *n;
        }
        match sum.normalize() {
            Some(axis) => {
                let axis_v = axis.as_vector();
                let mut max_angle = 0.0_f64;
                for n in &normals {
                    let ang = axis_v.dot(*n).clamp(-1.0, 1.0).acos();
                    max_angle = max_angle.max(ang);
                }
                // Small safety margin for normal variation between sample points.
                let half_angle = (max_angle * 1.15 + 0.01).min(PI);
                NormalCone {
                    axis: axis_v,
                    half_angle,
                    valid: true,
                }
            }
            None => NormalCone {
                axis: Vector3::Z,
                half_angle: PI,
                valid: false,
            },
        }
    };

    SurfacePatch {
        u_min,
        u_max,
        v_min,
        v_max,
        bounds: aabb,
        cone,
    }
}

fn subdivide_patch<S: Surface>(surface: &S, p: &SurfacePatch) -> [SurfacePatch; 4] {
    let um = 0.5 * (p.u_min + p.u_max);
    let vm = 0.5 * (p.v_min + p.v_max);
    [
        build_patch(surface, p.u_min, um, p.v_min, vm),
        build_patch(surface, um, p.u_max, p.v_min, vm),
        build_patch(surface, p.u_min, um, vm, p.v_max),
        build_patch(surface, um, p.u_max, vm, p.v_max),
    ]
}

// ---------------------------------------------------------------------------
// Linear algebra & Newton projection / correction
// ---------------------------------------------------------------------------

fn solve_3x3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for row in (col + 1)..3 {
            let val = a[row][col].abs();
            if val > best {
                best = val;
                pivot = row;
            }
        }
        if best <= f64::EPSILON * 16.0 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let inv = 1.0 / a[col][col];
        for row in (col + 1)..3 {
            let factor = a[row][col] * inv;
            for k in col..3 {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0; 3];
    for i in (0..3).rev() {
        let mut sum = b[i];
        for j in (i + 1)..3 {
            sum -= a[i][j] * x[j];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}

fn solve_4x4(mut a: [[f64; 4]; 4], mut b: [f64; 4]) -> Option<[f64; 4]> {
    for col in 0..4 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for row in (col + 1)..4 {
            let val = a[row][col].abs();
            if val > best {
                best = val;
                pivot = row;
            }
        }
        if best <= f64::EPSILON * 16.0 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let inv = 1.0 / a[col][col];
        for row in (col + 1)..4 {
            let factor = a[row][col] * inv;
            for k in col..4 {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0; 4];
    for i in (0..4).rev() {
        let mut sum = b[i];
        for j in (i + 1)..4 {
            sum -= a[i][j] * x[j];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}

fn local_project_onto_surface<S: Surface>(
    surface: &S,
    target: Point3,
    init_u: f64,
    init_v: f64,
    dom: &Domain2D,
) -> (f64, f64, Point3) {
    let mut u = init_u;
    let mut v = init_v;
    let step_tol = LINEAR_TOLERANCE_MM / 10_000.0;
    for _ in 0..25 {
        let p = surface.eval(u, v);
        let r = target - p;
        let (du, dv) = surface.first_derivatives(u, v);
        let g00 = du.dot(du);
        let g01 = du.dot(dv);
        let g11 = dv.dot(dv);
        let det = g00 * g11 - g01 * g01;
        if det.abs() <= f64::EPSILON * 16.0 {
            break;
        }
        let b0 = r.dot(du);
        let b1 = r.dot(dv);
        let delta_u = (b0 * g11 - b1 * g01) / det;
        let delta_v = (g00 * b1 - g01 * b0) / det;
        (u, v) = dom.clamp_uv(u + delta_u, v + delta_v);
        if (du * delta_u + dv * delta_v).length() <= step_tol {
            break;
        }
    }
    (u, v, surface.eval(u, v))
}

fn refine_intersection_point<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    mut state: [f64; 4],
    tangent_plane: Option<(Point3, Vector3)>,
) -> Option<([f64; 4], Point3, f64)> {
    let conv_tol = LINEAR_TOLERANCE_MM / 1000.0;
    for _ in 0..24 {
        let p1 = first.eval(state[0], state[1]);
        let p2 = second.eval(state[2], state[3]);
        if !p1.is_finite() || !p2.is_finite() {
            return None;
        }
        let r = p1 - p2;
        let err = r.length();
        let plane_err = tangent_plane
            .map(|(p_pred, dir)| (p1 - p_pred).dot(dir).abs())
            .unwrap_or(0.0);
        if err <= conv_tol && plane_err <= conv_tol {
            let mid = midpoint3(p1, p2);
            return Some((state, mid, err));
        }

        let (s1u, s1v) = first.first_derivatives(state[0], state[1]);
        let (s2u, s2v) = second.first_derivatives(state[2], state[3]);
        let cols = [s1u, s1v, -s2u, -s2v];

        let delta = if let Some((p_pred, dir)) = tangent_plane {
            let f3 = (p1 - p_pred).dot(dir);
            let mat = [
                [cols[0].x, cols[1].x, cols[2].x, cols[3].x],
                [cols[0].y, cols[1].y, cols[2].y, cols[3].y],
                [cols[0].z, cols[1].z, cols[2].z, cols[3].z],
                [dir.x * s1u.x + dir.y * s1u.y + dir.z * s1u.z,
                 dir.x * s1v.x + dir.y * s1v.y + dir.z * s1v.z,
                 0.0,
                 0.0],
            ];
            solve_4x4(mat, [-r.x, -r.y, -r.z, -f3])
                .or_else(|| min_norm_3x4(&cols, r))?
        } else {
            min_norm_3x4(&cols, r)?
        };

        let next0 = state[0] + delta[0];
        let next1 = state[1] + delta[1];
        let next2 = state[2] + delta[2];
        let next3 = state[3] + delta[3];
        if !next0.is_finite() || !next1.is_finite() || !next2.is_finite() || !next3.is_finite() {
            return None;
        }
        (state[0], state[1]) = d1.clamp_uv(next0, next1);
        (state[2], state[3]) = d2.clamp_uv(next2, next3);
    }

    let p1 = first.eval(state[0], state[1]);
    let p2 = second.eval(state[2], state[3]);
    let err = p1.distance(p2);
    if err <= LINEAR_TOLERANCE_MM * 0.25 {
        let mid = midpoint3(p1, p2);
        Some((state, mid, err))
    } else {
        None
    }
}

fn min_norm_3x4(cols: &[Vector3; 4], r: Vector3) -> Option<[f64; 4]> {
    let mut jjt = [[0.0; 3]; 3];
    for c in cols {
        let v = [c.x, c.y, c.z];
        for i in 0..3 {
            for j in 0..3 {
                jjt[i][j] += v[i] * v[j];
            }
        }
    }
    let trace = jjt[0][0] + jjt[1][1] + jjt[2][2];
    let damp = trace * (f64::EPSILON * 64.0) + f64::EPSILON * 64.0;
    jjt[0][0] += damp;
    jjt[1][1] += damp;
    jjt[2][2] += damp;
    let w = solve_3x3(jjt, [r.x, r.y, r.z])?;
    let wv = Vector3::new(w[0], w[1], w[2]);
    Some([
        -cols[0].dot(wv),
        -cols[1].dot(wv),
        -cols[2].dot(wv),
        -cols[3].dot(wv),
    ])
}

fn refine_singular_or_tangent_point<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    mut state: [f64; 4],
) -> Option<([f64; 4], Point3, f64)> {
    // Damped Gauss-Newton on ||S1(u1, v1) - S2(u2, v2)||^2.
    for _ in 0..24 {
        let p1 = first.eval(state[0], state[1]);
        let p2 = second.eval(state[2], state[3]);
        if !p1.is_finite() || !p2.is_finite() {
            return None;
        }
        let r = p1 - p2;
        let err = r.length();
        let (s1u, s1v) = first.first_derivatives(state[0], state[1]);
        let (s2u, s2v) = second.first_derivatives(state[2], state[3]);
        let cols = [s1u, s1v, -s2u, -s2v];
        let mut jtj = [[0.0; 4]; 4];
        let mut grad = [0.0; 4];
        for i in 0..4 {
            grad[i] = -cols[i].dot(r);
            for j in 0..4 {
                jtj[i][j] = cols[i].dot(cols[j]);
            }
        }
        let trace = jtj[0][0] + jtj[1][1] + jtj[2][2] + jtj[3][3];
        let damp = trace * ANG_TOL + LINEAR_TOLERANCE_MM;
        for i in 0..4 {
            jtj[i][i] += damp;
        }
        let Some(delta) = solve_4x4(jtj, grad) else {
            break;
        };
        let step_len = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2] + delta[3] * delta[3]).sqrt();
        (state[0], state[1]) = d1.clamp_uv(state[0] + delta[0], state[1] + delta[1]);
        (state[2], state[3]) = d2.clamp_uv(state[2] + delta[2], state[3] + delta[3]);
        if step_len <= LINEAR_TOLERANCE_MM / 1000.0 && err <= LINEAR_TOLERANCE_MM {
            break;
        }
    }
    let p1 = first.eval(state[0], state[1]);
    let p2 = second.eval(state[2], state[3]);
    let err = p1.distance(p2);
    if err <= LINEAR_TOLERANCE_MM * 16.0 {
        let mid = midpoint3(p1, p2);
        Some((state, mid, err))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Subdivision, boundary/loop seeding, & singularity isolation (G6.2, G6.3)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct SeedPoint {
    state: [f64; 4],
    point: Point3,
}

#[derive(Clone, Copy, Debug)]
struct SingularPoint {
    state: [f64; 4],
    point: Point3,
    residual: f64,
}

fn collect_seeds_and_singularities<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
) -> (Vec<SeedPoint>, Vec<SingularPoint>) {
    let init_n = 6usize;
    let mut patches1 = Vec::with_capacity(init_n * init_n);
    let mut patches2 = Vec::with_capacity(init_n * init_n);
    for iu in 0..init_n {
        let u0 = d1.u_min + d1.u_span() * (iu as f64 / init_n as f64);
        let u1 = d1.u_min + d1.u_span() * ((iu + 1) as f64 / init_n as f64);
        for iv in 0..init_n {
            let v0 = d1.v_min + d1.v_span() * (iv as f64 / init_n as f64);
            let v1 = d1.v_min + d1.v_span() * ((iv + 1) as f64 / init_n as f64);
            patches1.push(build_patch(first, u0, u1, v0, v1));
        }
    }
    for iu in 0..init_n {
        let u0 = d2.u_min + d2.u_span() * (iu as f64 / init_n as f64);
        let u1 = d2.u_min + d2.u_span() * ((iu + 1) as f64 / init_n as f64);
        for iv in 0..init_n {
            let v0 = d2.v_min + d2.v_span() * (iv as f64 / init_n as f64);
            let v1 = d2.v_min + d2.v_span() * ((iv + 1) as f64 / init_n as f64);
            patches2.push(build_patch(second, u0, u1, v0, v1));
        }
    }

    let mut stack: Vec<(SurfacePatch, SurfacePatch, usize)> = Vec::new();
    for p1 in &patches1 {
        for p2 in &patches2 {
            if aabb_overlap(p1.bounds, p2.bounds) {
                stack.push((*p1, *p2, 0));
            }
        }
    }

    let max_depth = 4usize;
    let mut seeds: Vec<SeedPoint> = Vec::new();
    let mut singulars: Vec<SingularPoint> = Vec::new();
    let scale = domain_spatial_scale(first, d1).max(domain_spatial_scale(second, d2));
    let sing_dedup = (scale * 0.005).max(LINEAR_TOLERANCE_MM * 100.0);

    while let Some((p1, p2, depth)) = stack.pop() {
        if !aabb_overlap(p1.bounds, p2.bounds) {
            continue;
        }
        let cones_overlap = normal_cones_overlap(&p1.cone, &p2.cone);
        let need_refine =
            p1.cone.half_angle > 0.15 || p2.cone.half_angle > 0.15 || cones_overlap;
        if depth < max_depth && need_refine {
            // Subdivide the curvier (or alternating) patch to keep branching factor at 4.
            let split_first = if (p1.cone.half_angle - p2.cone.half_angle).abs() > 0.05 {
                p1.cone.half_angle >= p2.cone.half_angle
            } else {
                depth.is_multiple_of(2)
            };
            if split_first {
                for s1 in subdivide_patch(first, &p1) {
                    if aabb_overlap(s1.bounds, p2.bounds) {
                        stack.push((s1, p2, depth + 1));
                    }
                }
            } else {
                for s2 in subdivide_patch(second, &p2) {
                    if aabb_overlap(p1.bounds, s2.bounds) {
                        stack.push((p1, s2, depth + 1));
                    }
                }
            }
            continue;
        }

        // Leaf pair: seed on patch boundaries.
        seed_patch_edges(first, second, d1, d2, &p1, &p2, &mut seeds);
        // Also seed from p2's edges onto p1 (symmetric).
        seed_patch_edges_swapped(first, second, d1, d2, &p1, &p2, &mut seeds);

        // If normal cones overlap (Sederberg-Meyers), search interior for closed loops or singularities.
        if cones_overlap {
            seed_interior_and_singularities(
                first,
                second,
                d1,
                d2,
                &p1,
                &p2,
                &mut seeds,
                &mut singulars,
                sing_dedup,
            );
        }
    }

    (seeds, singulars)
}

fn signed_dist_on_second<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d2: &Domain2D,
    u1: f64,
    v1: f64,
    init_u2: f64,
    init_v2: f64,
) -> Option<(f64, f64, f64, f64)> {
    let p1 = first.eval(u1, v1);
    let (u2, v2, p2) = local_project_onto_surface(second, p1, init_u2, init_v2, d2);
    let n2 = second.normal(u2, v2)?.as_vector();
    Some(((p1 - p2).dot(n2), u2, v2, p1.distance(p2)))
}

#[allow(clippy::too_many_arguments)]
fn bisect_edge_and_refine<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    mut a: (f64, f64, f64, f64, f64), // (u1, v1, u2, v2, sd)
    mut b: (f64, f64, f64, f64, f64),
) -> Option<SeedPoint> {
    for _ in 0..20 {
        let mu1 = 0.5 * (a.0 + b.0);
        let mv1 = 0.5 * (a.1 + b.1);
        let iu2 = 0.5 * (a.2 + b.2);
        let iv2 = 0.5 * (a.3 + b.3);
        let (msd, mu2, mv2, _) = signed_dist_on_second(first, second, d2, mu1, mv1, iu2, iv2)?;
        if msd == 0.0 {
            a = (mu1, mv1, mu2, mv2, msd);
            break;
        }
        if (a.4 < 0.0) != (msd < 0.0) {
            b = (mu1, mv1, mu2, mv2, msd);
        } else {
            a = (mu1, mv1, mu2, mv2, msd);
        }
    }
    let init = [
        0.5 * (a.0 + b.0),
        0.5 * (a.1 + b.1),
        0.5 * (a.2 + b.2),
        0.5 * (a.3 + b.3),
    ];
    let (state, point, _) = refine_intersection_point(first, second, d1, d2, init, None)?;
    // Ensure transverse intersection (not a pure tangent point or tangent curve).
    let n1 = first.normal(state[0], state[1])?.as_vector();
    let n2 = second.normal(state[2], state[3])?.as_vector();
    if n1.cross(n2).length() <= ANGULAR_TOLERANCE_RAD * 1.0e9 {
        return None;
    }
    Some(SeedPoint { state, point })
}

fn is_transverse_sign_change(sd_a: f64, sd_b: f64) -> bool {
    (sd_a < -LINEAR_TOLERANCE_MM && sd_b > LINEAR_TOLERANCE_MM)
        || (sd_b < -LINEAR_TOLERANCE_MM && sd_a > LINEAR_TOLERANCE_MM)
}

fn seed_patch_edges<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    p1: &SurfacePatch,
    p2: &SurfacePatch,
    seeds: &mut Vec<SeedPoint>,
) {
    let (u2m, v2m) = p2.mid();
    let steps = 5usize;
    let edges = [
        ((p1.u_min, p1.v_min), (p1.u_max, p1.v_min)),
        ((p1.u_max, p1.v_min), (p1.u_max, p1.v_max)),
        ((p1.u_max, p1.v_max), (p1.u_min, p1.v_max)),
        ((p1.u_min, p1.v_max), (p1.u_min, p1.v_min)),
    ];
    for ((ua, va), (ub, vb)) in edges {
        let mut prev: Option<(f64, f64, f64, f64, f64)> = None;
        for i in 0..steps {
            let t = i as f64 / (steps - 1) as f64;
            let u1 = ua + (ub - ua) * t;
            let v1 = va + (vb - va) * t;
            let Some((sd, u2, v2, _)) = signed_dist_on_second(first, second, d2, u1, v1, u2m, v2m) else {
                prev = None;
                continue;
            };
            let cur = (u1, v1, u2, v2, sd);
            if let Some(p) = prev {
                if is_transverse_sign_change(p.4, sd) {
                    if let Some(seed) = bisect_edge_and_refine(first, second, d1, d2, p, cur) {
                        seeds.push(seed);
                    }
                }
            }
            prev = Some(cur);
        }
    }
}

fn seed_patch_edges_swapped<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    p1: &SurfacePatch,
    p2: &SurfacePatch,
    seeds: &mut Vec<SeedPoint>,
) {
    let (u1m, v1m) = p1.mid();
    let steps = 5usize;
    let edges = [
        ((p2.u_min, p2.v_min), (p2.u_max, p2.v_min)),
        ((p2.u_max, p2.v_min), (p2.u_max, p2.v_max)),
        ((p2.u_max, p2.v_max), (p2.u_min, p2.v_max)),
        ((p2.u_min, p2.v_max), (p2.u_min, p2.v_min)),
    ];
    for ((ua, va), (ub, vb)) in edges {
        let mut prev: Option<(f64, f64, f64, f64, f64)> = None;
        for i in 0..steps {
            let t = i as f64 / (steps - 1) as f64;
            let u2 = ua + (ub - ua) * t;
            let v2 = va + (vb - va) * t;
            let Some((sd, u1, v1, _)) = signed_dist_on_second(second, first, d1, u2, v2, u1m, v1m) else {
                prev = None;
                continue;
            };
            let cur = (u2, v2, u1, v1, sd);
            if let Some(p) = prev {
                if is_transverse_sign_change(p.4, sd) {
                    if let Some(mut seed) = bisect_edge_and_refine(second, first, d2, d1, p, cur) {
                        seed.state = [seed.state[2], seed.state[3], seed.state[0], seed.state[1]];
                        seeds.push(seed);
                    }
                }
            }
            prev = Some(cur);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn seed_interior_and_singularities<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    p1: &SurfacePatch,
    p2: &SurfacePatch,
    seeds: &mut Vec<SeedPoint>,
    singulars: &mut Vec<SingularPoint>,
    sing_dedup: f64,
) {
    let grid = 5usize;
    let (u2m, v2m) = p2.mid();
    let mut samples: Vec<Vec<Option<(f64, f64, f64, f64, f64, f64)>>> =
        vec![vec![None; grid]; grid];
    let mut best_dist = f64::INFINITY;
    let mut best_state = [0.5 * (p1.u_min + p1.u_max), 0.5 * (p1.v_min + p1.v_max), u2m, v2m];

    for iu in 0..grid {
        let u1 = p1.u_min + (p1.u_max - p1.u_min) * (iu as f64 / (grid - 1) as f64);
        for iv in 0..grid {
            let v1 = p1.v_min + (p1.v_max - p1.v_min) * (iv as f64 / (grid - 1) as f64);
            if let Some((sd, u2, v2, dist)) =
                signed_dist_on_second(first, second, d2, u1, v1, u2m, v2m)
            {
                samples[iu][iv] = Some((u1, v1, u2, v2, sd, dist));
                if dist < best_dist {
                    best_dist = dist;
                    best_state = [u1, v1, u2, v2];
                }
            }
        }
    }

    // Interior sign changes -> closed loop seeds.
    for iu in 0..grid {
        for iv in 0..grid {
            let Some(a) = samples[iu][iv] else { continue; };
            for (nu, nv) in [(iu + 1, iv), (iu, iv + 1)] {
                if nu < grid && nv < grid {
                    if let Some(b) = samples[nu][nv] {
                        if is_transverse_sign_change(a.4, b.4) {
                            if let Some(seed) = bisect_edge_and_refine(
                                first,
                                second,
                                d1,
                                d2,
                                (a.0, a.1, a.2, a.3, a.4),
                                (b.0, b.1, b.2, b.3, b.4),
                            ) {
                                seeds.push(seed);
                            }
                        }
                    }
                }
            }
        }
    }

    // Singular / tangent point isolation.
    if let Some((state, point, residual)) =
        refine_singular_or_tangent_point(first, second, d1, d2, best_state)
    {
        if let (Some(n1), Some(n2)) = (
            first.normal(state[0], state[1]),
            second.normal(state[2], state[3]),
        ) {
            if n1.cross(n2).length() <= ANG_TOL * 1024.0
                && !singulars
                    .iter()
                    .any(|s| s.point.distance(point) <= sing_dedup)
            {
                singulars.push(SingularPoint {
                    state,
                    point,
                    residual,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Curvature-adaptive predictor–corrector marching (G6.2, G6.3)
// ---------------------------------------------------------------------------

struct MarchedDirection {
    points: Vec<Point3>,
    uv1: Vec<Point2>,
    uv2: Vec<Point2>,
    closed: bool,
}

fn unwrap_periodic(prev: f64, cur: f64, span: f64) -> f64 {
    if span <= 0.0 {
        return cur;
    }
    let mut val = cur;
    while val - prev > 0.5 * span {
        val -= span;
    }
    while val - prev < -0.5 * span {
        val += span;
    }
    val
}

fn solve_2x2_tangent(su: Vector3, sv: Vector3, target: Vector3) -> (f64, f64) {
    let g00 = su.dot(su);
    let g01 = su.dot(sv);
    let g11 = sv.dot(sv);
    let det = g00 * g11 - g01 * g01;
    if det.abs() <= f64::EPSILON * 16.0 {
        return (0.0, 0.0);
    }
    let b0 = target.dot(su);
    let b1 = target.dot(sv);
    ((b0 * g11 - b1 * g01) / det, (g00 * b1 - g01 * b0) / det)
}

fn march_one_direction<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    seed: SeedPoint,
    sign: f64,
    singulars: &[SingularPoint],
    base_scale: f64,
) -> MarchedDirection {
    let mut points = vec![seed.point];
    let mut uv1 = vec![Point2::new(seed.state[0], seed.state[1])];
    let mut uv2 = vec![Point2::new(seed.state[2], seed.state[3])];

    let mut cur_state = seed.state;
    let mut cur_point = seed.point;
    let mut prev_t: Option<Vector3> = None;
    let h_min = (base_scale / 10_000.0).max(LINEAR_TOLERANCE_MM * 100.0);
    let h_max = (base_scale * 0.012).max(h_min * 4.0);
    let mut prev_h = h_max * 0.5;
    let max_steps = 2500usize;
    let mut closed = false;

    for step_idx in 0..max_steps {
        let Some(n1) = first.normal(cur_state[0], cur_state[1]) else {
            break;
        };
        let Some(n2) = second.normal(cur_state[2], cur_state[3]) else {
            break;
        };
        let cross = n1.cross(n2);
        if cross.length() <= ANG_TOL * 64.0 {
            break;
        }
        let mut t_dir = cross.normalize().expect("non-zero cross").as_vector();
        if let Some(pt) = prev_t {
            if t_dir.dot(pt) < 0.0 {
                t_dir = -t_dir;
            }
        } else if sign < 0.0 {
            t_dir = -t_dir;
        }

        // Curvature-adaptive step size.
        let kappa_est = if let Some(pt) = prev_t {
            (t_dir - pt).length() / prev_h.max(h_min)
        } else {
            let k1 = first.curvatures(cur_state[0], cur_state[1]);
            let k2 = second.curvatures(cur_state[2], cur_state[3]);
            k1.principal.0
                .abs()
                .max(k1.principal.1.abs())
                .max(k2.principal.0.abs())
                .max(k2.principal.1.abs())
        };
        let mut h = ((LINEAR_TOLERANCE_MM * 20.0) / kappa_est.max(0.05).powi(3))
            .powf(0.25)
            .clamp(h_min, h_max);

        // Check if a singular point is ahead within 1.5 * h.
        let mut hit_singular: Option<SingularPoint> = None;
        for s in singulars {
            let to_s = s.point - cur_point;
            let dist = to_s.length();
            if step_idx > 2 && dist <= 1.6 * h && to_s.dot(t_dir) > 0.0 {
                hit_singular = Some(*s);
                break;
            }
        }
        if let Some(s) = hit_singular {
            let last_uv1 = *uv1.last().expect("non-empty");
            let last_uv2 = *uv2.last().expect("non-empty");
            let su1 = if d1.u_periodic {
                unwrap_periodic(last_uv1.x, s.state[0], d1.u_span())
            } else {
                s.state[0]
            };
            let sv1 = if d1.v_periodic {
                unwrap_periodic(last_uv1.y, s.state[1], d1.v_span())
            } else {
                s.state[1]
            };
            let su2 = if d2.u_periodic {
                unwrap_periodic(last_uv2.x, s.state[2], d2.u_span())
            } else {
                s.state[2]
            };
            let sv2 = if d2.v_periodic {
                unwrap_periodic(last_uv2.y, s.state[3], d2.v_span())
            } else {
                s.state[3]
            };
            points.push(s.point);
            uv1.push(Point2::new(su1, sv1));
            uv2.push(Point2::new(su2, sv2));
            break;
        }

        // Check for loop closure back to seed.
        if step_idx >= 6 {
            let to_seed = seed.point - cur_point;
            let dist_to_seed = to_seed.length();
            if dist_to_seed <= 1.5 * h && to_seed.dot(t_dir) > 0.0 {
                let last_uv1 = *uv1.last().expect("non-empty");
                let last_uv2 = *uv2.last().expect("non-empty");
                let su1 = if d1.u_periodic {
                    unwrap_periodic(last_uv1.x, seed.state[0], d1.u_span())
                } else {
                    seed.state[0]
                };
                let sv1 = if d1.v_periodic {
                    unwrap_periodic(last_uv1.y, seed.state[1], d1.v_span())
                } else {
                    seed.state[1]
                };
                let su2 = if d2.u_periodic {
                    unwrap_periodic(last_uv2.x, seed.state[2], d2.u_span())
                } else {
                    seed.state[2]
                };
                let sv2 = if d2.v_periodic {
                    unwrap_periodic(last_uv2.y, seed.state[3], d2.v_span())
                } else {
                    seed.state[3]
                };
                points.push(seed.point);
                uv1.push(Point2::new(su1, sv1));
                uv2.push(Point2::new(su2, sv2));
                closed = true;
                break;
            }
        }

        // Predictor + corrector with step-halving fallback.
        let (s1u, s1v) = first.first_derivatives(cur_state[0], cur_state[1]);
        let (s2u, s2v) = second.first_derivatives(cur_state[2], cur_state[3]);
        let mut accepted = None;
        for _ in 0..6 {
            let (du1, dv1) = solve_2x2_tangent(s1u, s1v, t_dir * h);
            let (du2, dv2) = solve_2x2_tangent(s2u, s2v, t_dir * h);
            let raw_u1 = cur_state[0] + du1;
            let raw_v1 = cur_state[1] + dv1;
            let raw_u2 = cur_state[2] + du2;
            let raw_v2 = cur_state[3] + dv2;
            let out_of_bounds = !d1.is_inside_non_periodic(raw_u1, raw_v1, 0.0)
                || !d2.is_inside_non_periodic(raw_u2, raw_v2, 0.0);
            if out_of_bounds {
                // Clip to domain boundary and stop.
                let alpha = boundary_clip_alpha(
                    cur_state,
                    [du1, dv1, du2, dv2],
                    d1,
                    d2,
                );
                let clipped_init = [
                    cur_state[0] + du1 * alpha,
                    cur_state[1] + dv1 * alpha,
                    cur_state[2] + du2 * alpha,
                    cur_state[3] + dv2 * alpha,
                ];
                let (cu1, cv1) = d1.clamp_uv(clipped_init[0], clipped_init[1]);
                let (cu2, cv2) = d2.clamp_uv(clipped_init[2], clipped_init[3]);
                if let Some((st, pt)) = refine_on_boundary(
                    first,
                    second,
                    d1,
                    d2,
                    [cu1, cv1, cu2, cv2],
                    raw_u1,
                    raw_v1,
                    raw_u2,
                    raw_v2,
                ) {
                    accepted = Some((st, pt, true));
                }
                break;
            }
            let (pu1, pv1) = d1.clamp_uv(raw_u1, raw_v1);
            let (pu2, pv2) = d2.clamp_uv(raw_u2, raw_v2);
            let p_pred = cur_point + t_dir * h;
            if let Some((st, pt, _)) = refine_intersection_point(
                first,
                second,
                d1,
                d2,
                [pu1, pv1, pu2, pv2],
                Some((p_pred, t_dir)),
            ) {
                if pt.distance(cur_point) > LINEAR_TOLERANCE_MM {
                    accepted = Some((st, pt, false));
                    break;
                }
            }
            h *= 0.5;
        }

        let Some((next_state, next_point, hit_boundary)) = accepted else {
            break;
        };
        let last_uv1 = *uv1.last().expect("non-empty");
        let last_uv2 = *uv2.last().expect("non-empty");
        let uu1 = if d1.u_periodic {
            unwrap_periodic(last_uv1.x, next_state[0], d1.u_span())
        } else {
            next_state[0]
        };
        let vv1 = if d1.v_periodic {
            unwrap_periodic(last_uv1.y, next_state[1], d1.v_span())
        } else {
            next_state[1]
        };
        let uu2 = if d2.u_periodic {
            unwrap_periodic(last_uv2.x, next_state[2], d2.u_span())
        } else {
            next_state[2]
        };
        let vv2 = if d2.v_periodic {
            unwrap_periodic(last_uv2.y, next_state[3], d2.v_span())
        } else {
            next_state[3]
        };

        points.push(next_point);
        uv1.push(Point2::new(uu1, vv1));
        uv2.push(Point2::new(uu2, vv2));
        prev_t = Some(t_dir);
        prev_h = cur_point.distance(next_point).max(h_min);
        cur_state = next_state;
        cur_point = next_point;

        if hit_boundary {
            break;
        }
    }

    MarchedDirection {
        points,
        uv1,
        uv2,
        closed,
    }
}

#[allow(clippy::too_many_arguments)]
fn refine_on_boundary<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    mut state: [f64; 4],
    raw_u1: f64,
    raw_v1: f64,
    raw_u2: f64,
    raw_v2: f64,
) -> Option<([f64; 4], Point3)> {
    let mut fixed_idx: Option<(usize, f64)> = None;
    if !d1.u_periodic && raw_u1 <= d1.u_min {
        fixed_idx = Some((0, d1.u_min));
    } else if !d1.u_periodic && raw_u1 >= d1.u_max {
        fixed_idx = Some((0, d1.u_max));
    } else if !d1.v_periodic && raw_v1 <= d1.v_min {
        fixed_idx = Some((1, d1.v_min));
    } else if !d1.v_periodic && raw_v1 >= d1.v_max {
        fixed_idx = Some((1, d1.v_max));
    } else if !d2.u_periodic && raw_u2 <= d2.u_min {
        fixed_idx = Some((2, d2.u_min));
    } else if !d2.u_periodic && raw_u2 >= d2.u_max {
        fixed_idx = Some((2, d2.u_max));
    } else if !d2.v_periodic && raw_v2 <= d2.v_min {
        fixed_idx = Some((3, d2.v_min));
    } else if !d2.v_periodic && raw_v2 >= d2.v_max {
        fixed_idx = Some((3, d2.v_max));
    }

    if let Some((fidx, fval)) = fixed_idx {
        state[fidx] = fval;
        let free: [usize; 3] = match fidx {
            0 => [1, 2, 3],
            1 => [0, 2, 3],
            2 => [0, 1, 3],
            _ => [0, 1, 2],
        };
        let conv_tol = LINEAR_TOLERANCE_MM / 1000.0;
        for _ in 0..24 {
            let p1 = first.eval(state[0], state[1]);
            let p2 = second.eval(state[2], state[3]);
            let r = p1 - p2;
            if r.length() <= conv_tol {
                return Some((state, midpoint3(p1, p2)));
            }
            let (s1u, s1v) = first.first_derivatives(state[0], state[1]);
            let (s2u, s2v) = second.first_derivatives(state[2], state[3]);
            let cols = [s1u, s1v, -s2u, -s2v];
            let c0 = cols[free[0]];
            let c1 = cols[free[1]];
            let c2 = cols[free[2]];
            let mat = [
                [c0.x, c1.x, c2.x],
                [c0.y, c1.y, c2.y],
                [c0.z, c1.z, c2.z],
            ];
            let Some(delta) = solve_3x3(mat, [-r.x, -r.y, -r.z]) else {
                break;
            };
            state[free[0]] += delta[0];
            state[free[1]] += delta[1];
            state[free[2]] += delta[2];
            (state[0], state[1]) = d1.clamp_uv(state[0], state[1]);
            (state[2], state[3]) = d2.clamp_uv(state[2], state[3]);
            state[fidx] = fval;
        }
        let p1 = first.eval(state[0], state[1]);
        let p2 = second.eval(state[2], state[3]);
        if p1.distance(p2) <= LINEAR_TOLERANCE_MM {
            return Some((state, midpoint3(p1, p2)));
        }
    }

    refine_intersection_point(first, second, d1, d2, state, None).map(|(st, pt, _)| (st, pt))
}

fn boundary_clip_alpha(
    state: [f64; 4],
    delta: [f64; 4],
    d1: &Domain2D,
    d2: &Domain2D,
) -> f64 {
    let mut alpha = 1.0_f64;
    let clip = |val: f64, dv: f64, min: f64, max: f64, periodic: bool, alpha: &mut f64| {
        if periodic || dv == 0.0 {
            return;
        }
        if val + dv < min {
            *alpha = (*alpha).min(((min - val) / dv).clamp(0.0, 1.0));
        } else if val + dv > max {
            *alpha = (*alpha).min(((max - val) / dv).clamp(0.0, 1.0));
        }
    };
    clip(state[0], delta[0], d1.u_min, d1.u_max, d1.u_periodic, &mut alpha);
    clip(state[1], delta[1], d1.v_min, d1.v_max, d1.v_periodic, &mut alpha);
    clip(state[2], delta[2], d2.u_min, d2.u_max, d2.u_periodic, &mut alpha);
    clip(state[3], delta[3], d2.v_min, d2.v_max, d2.v_periodic, &mut alpha);
    alpha
}

fn march_branch_from_seed<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    seed: SeedPoint,
    singulars: &[SingularPoint],
    base_scale: f64,
) -> Option<(SurfaceIntersectionBranch, Vec<Point3>)> {
    let fwd = march_one_direction(first, second, d1, d2, seed, 1.0, singulars, base_scale);
    let (pts, uv1_pts, uv2_pts, is_closed) = if fwd.closed {
        (fwd.points, fwd.uv1, fwd.uv2, true)
    } else {
        let bwd = march_one_direction(first, second, d1, d2, seed, -1.0, singulars, base_scale);
        let mut pts = Vec::with_capacity(bwd.points.len() + fwd.points.len());
        let mut uv1 = Vec::with_capacity(pts.capacity());
        let mut uv2 = Vec::with_capacity(pts.capacity());
        for i in (1..bwd.points.len()).rev() {
            pts.push(bwd.points[i]);
            uv1.push(bwd.uv1[i]);
            uv2.push(bwd.uv2[i]);
        }
        pts.extend_from_slice(&fwd.points);
        for &p in &fwd.uv1 {
            let last = *uv1.last().unwrap_or(&p);
            let ux = if d1.u_periodic { unwrap_periodic(last.x, p.x, d1.u_span()) } else { p.x };
            let vy = if d1.v_periodic { unwrap_periodic(last.y, p.y, d1.v_span()) } else { p.y };
            uv1.push(Point2::new(ux, vy));
        }
        for &p in &fwd.uv2 {
            let last = *uv2.last().unwrap_or(&p);
            let ux = if d2.u_periodic { unwrap_periodic(last.x, p.x, d2.u_span()) } else { p.x };
            let vy = if d2.v_periodic { unwrap_periodic(last.y, p.y, d2.v_span()) } else { p.y };
            uv2.push(Point2::new(ux, vy));
        }
        (pts, uv1, uv2, false)
    };

    if pts.len() < 4 {
        return None;
    }

    let branch = fit_branch_curves(first, second, d1, d2, &pts, &uv1_pts, &uv2_pts, is_closed)?;
    Some((branch, pts))
}

#[allow(clippy::too_many_arguments)]
fn fit_branch_curves<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    pts: &[Point3],
    uv1_pts: &[Point2],
    uv2_pts: &[Point2],
    is_closed: bool,
) -> Option<SurfaceIntersectionBranch> {
    // Resample the marched polyline to uniform arc-length spacing and project
    // each sample onto S1 ∩ S2 so cubic B-spline interpolation is smooth and
    // within LINEAR_TOLERANCE_MM everywhere.
    // Resample the marched polyline to uniform arc-length spacing using a normal-plane
    // constraint so spacing is smooth and cubic B-spline interpolation is within LINEAR_TOLERANCE_MM.
    let mut cum_len = vec![0.0_f64; pts.len()];
    for i in 1..pts.len() {
        cum_len[i] = cum_len[i - 1] + pts[i - 1].distance(pts[i]);
    }
    let total_len = *cum_len.last()?;
    let target_n = if total_len <= CONFUSION_TOLERANCE_MM {
        pts.len()
    } else {
        (pts.len() * 2).clamp(200, 260)
    };

    let mut work_pts: Vec<Point3> = Vec::with_capacity(target_n);
    let mut work_uv1: Vec<Point2> = Vec::with_capacity(target_n);
    let mut work_uv2: Vec<Point2> = Vec::with_capacity(target_n);

    if total_len <= CONFUSION_TOLERANCE_MM || pts.len() <= 4 {
        work_pts = pts.to_vec();
        work_uv1 = uv1_pts.to_vec();
        work_uv2 = uv2_pts.to_vec();
    } else {
        let mut seg_idx = 0usize;
        for i in 0..target_n {
            let target_s = total_len * (i as f64 / (target_n - 1) as f64);
            while seg_idx + 2 < cum_len.len() && cum_len[seg_idx + 1] < target_s {
                seg_idx += 1;
            }
            let s0 = cum_len[seg_idx];
            let s1 = cum_len[seg_idx + 1];
            let alpha = if s1 > s0 {
                ((target_s - s0) / (s1 - s0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let p_target = midpoint3(pts[seg_idx], pts[seg_idx])
                + (pts[seg_idx + 1] - pts[seg_idx]) * alpha;
            let seg_dir = (pts[seg_idx + 1] - pts[seg_idx]).normalize().map(|d| d.as_vector());
            let g_u1 = uv1_pts[seg_idx].x + (uv1_pts[seg_idx + 1].x - uv1_pts[seg_idx].x) * alpha;
            let g_v1 = uv1_pts[seg_idx].y + (uv1_pts[seg_idx + 1].y - uv1_pts[seg_idx].y) * alpha;
            let g_u2 = uv2_pts[seg_idx].x + (uv2_pts[seg_idx + 1].x - uv2_pts[seg_idx].x) * alpha;
            let g_v2 = uv2_pts[seg_idx].y + (uv2_pts[seg_idx + 1].y - uv2_pts[seg_idx].y) * alpha;

            if i == 0 || i + 1 == target_n {
                let idx = if i == 0 { 0 } else { pts.len() - 1 };
                work_pts.push(pts[idx]);
                work_uv1.push(uv1_pts[idx]);
                work_uv2.push(uv2_pts[idx]);
            } else if let Some((st, exact_pt, _)) = refine_intersection_point(
                first,
                second,
                d1,
                d2,
                [
                    d1.clamp_uv(g_u1, g_v1).0,
                    d1.clamp_uv(g_u1, g_v1).1,
                    d2.clamp_uv(g_u2, g_v2).0,
                    d2.clamp_uv(g_u2, g_v2).1,
                ],
                seg_dir.map(|d| (p_target, d)),
            ) {
                if work_pts
                    .last()
                    .is_none_or(|p: &Point3| p.distance(exact_pt) > CONFUSION_TOLERANCE_MM * 10.0)
                {
                    work_pts.push(exact_pt);
                    work_uv1.push(Point2::new(st[0], st[1]));
                    work_uv2.push(Point2::new(st[2], st[3]));
                }
            }
        }
    }
    if work_pts.len() < 4 {
        work_pts = pts.to_vec();
        work_uv1 = uv1_pts.to_vec();
        work_uv2 = uv2_pts.to_vec();
    }
    let degree = 3.min(work_pts.len() - 1);
    let curve = interpolate_bspline_banded(&work_pts, degree)?;

    // Fit pcurves with the exact same Centripetal parameterization and knots as `curve`.
    let degree = 3.min(work_pts.len() - 1);
    let mut unwrapped_uv1: Vec<Point2> = Vec::with_capacity(work_uv1.len());
    let mut unwrapped_uv2: Vec<Point2> = Vec::with_capacity(work_uv2.len());
    for &u1 in &work_uv1 {
        let (uu, vv) = if let Some(prev) = unwrapped_uv1.last().copied() {
            (
                if d1.u_periodic { unwrap_periodic(prev.x, u1.x, d1.u_span()) } else { u1.x },
                if d1.v_periodic { unwrap_periodic(prev.y, u1.y, d1.v_span()) } else { u1.y },
            )
        } else {
            (u1.x, u1.y)
        };
        unwrapped_uv1.push(Point2::new(uu, vv));
    }
    for &u2 in &work_uv2 {
        let (uu, vv) = if let Some(prev) = unwrapped_uv2.last().copied() {
            (
                if d2.u_periodic { unwrap_periodic(prev.x, u2.x, d2.u_span()) } else { u2.x },
                if d2.v_periodic { unwrap_periodic(prev.y, u2.y, d2.v_span()) } else { u2.y },
            )
        } else {
            (u2.x, u2.y)
        };
        unwrapped_uv2.push(Point2::new(uu, vv));
    }
    let params = centripetal_params(&work_pts);
    let pcurve_first = fit_pcurve_with_knots(&unwrapped_uv1, degree, curve.knots(), &params)?;
    let pcurve_second = fit_pcurve_with_knots(&unwrapped_uv2, degree, curve.knots(), &params)?;

    Some(SurfaceIntersectionBranch {
        curve,
        pcurve_first,
        pcurve_second,
        is_closed,
    })
}

fn interpolate_bspline_banded(points: &[Point3], degree: usize) -> Option<BSplineCurve> {
    let n = points.len();
    if degree == 0 || n < degree + 1 {
        return None;
    }
    let params = centripetal_params(points);
    let mut knots = vec![0.0_f64; n + degree + 1];
    for i in 0..=degree {
        knots[i] = 0.0;
        knots[n + i] = 1.0;
    }
    for j in 1..=(n - degree - 1) {
        let sum: f64 = params[j..(j + degree)].iter().sum();
        knots[degree + j] = sum / degree as f64;
    }

    let mut mat = vec![vec![0.0_f64; n]; n];
    let mut rhs = vec![[0.0_f64; 3]; n];
    for i in 0..n {
        let u = params[i];
        let span = find_span(n - 1, degree, u, &knots);
        let basis = basis_derivatives(degree, &knots, span, u, 0);
        let first = span - degree;
        for (offset, &coeff) in basis[0].iter().enumerate() {
            mat[i][first + offset] = coeff;
        }
        rhs[i] = [points[i].x, points[i].y, points[i].z];
    }
    for col in 0..n {
        let mut pivot = col;
        let mut best = mat[col][col].abs();
        let row_end = (col + degree + 2).min(n);
        for row in (col + 1)..row_end {
            let v = mat[row][col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best <= f64::EPSILON * 16.0 {
            return None;
        }
        if pivot != col {
            mat.swap(col, pivot);
            rhs.swap(col, pivot);
        }
        let inv = 1.0 / mat[col][col];
        let col_end = (col + 2 * degree + 2).min(n);
        for row in (col + 1)..row_end {
            let factor = mat[row][col] * inv;
            if factor == 0.0 {
                continue;
            }
            for k in col..col_end {
                mat[row][k] -= factor * mat[col][k];
            }
            rhs[row][0] -= factor * rhs[col][0];
            rhs[row][1] -= factor * rhs[col][1];
            rhs[row][2] -= factor * rhs[col][2];
        }
    }
    let mut ctrl = vec![Point3::ORIGIN; n];
    for i in (0..n).rev() {
        let mut sx = rhs[i][0];
        let mut sy = rhs[i][1];
        let mut sz = rhs[i][2];
        let col_end = (i + 2 * degree + 2).min(n);
        for j in (i + 1)..col_end {
            let m = mat[i][j];
            if m != 0.0 {
                sx -= m * ctrl[j].x;
                sy -= m * ctrl[j].y;
                sz -= m * ctrl[j].z;
            }
        }
        let inv = 1.0 / mat[i][i];
        ctrl[i] = Point3::new(sx * inv, sy * inv, sz * inv);
    }
    BSplineCurve::new(degree, knots, ctrl)
}

fn centripetal_params(points: &[Point3]) -> Vec<f64> {
    let n = points.len();
    let mut params = vec![0.0_f64; n];
    let mut total = 0.0_f64;
    for i in 1..n {
        total += points[i - 1].distance(points[i]).sqrt();
        params[i] = total;
    }
    if total > 0.0 {
        for p in &mut params[..n - 1] {
            *p /= total;
        }
        params[n - 1] = 1.0;
    }
    params
}

fn fit_pcurve_with_knots(
    uv_pts: &[Point2],
    degree: usize,
    knots: &[f64],
    params: &[f64],
) -> Option<ParameterCurve> {
    let n = uv_pts.len();
    if n < degree + 1 || knots.len() != n + degree + 1 || params.len() != n {
        return None;
    }
    let mut mat = vec![vec![0.0_f64; n]; n];
    let mut rhs = vec![[0.0_f64; 2]; n];
    for i in 0..n {
        let u = params[i];
        let span = find_span(n - 1, degree, u, knots);
        let basis = basis_derivatives(degree, knots, span, u, 0);
        let first = span - degree;
        for (offset, &coeff) in basis[0].iter().enumerate() {
            mat[i][first + offset] = coeff;
        }
        rhs[i] = [uv_pts[i].x, uv_pts[i].y];
    }
    // Gaussian elimination with partial pivoting (fast on sparse/banded B-spline matrix).
    for col in 0..n {
        let mut pivot = col;
        let mut best = mat[col][col].abs();
        for row in (col + 1)..(col + degree + 2).min(n) {
            let v = mat[row][col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best <= f64::EPSILON * 16.0 {
            return None;
        }
        if pivot != col {
            mat.swap(col, pivot);
            rhs.swap(col, pivot);
        }
        let inv = 1.0 / mat[col][col];
        let row_end = (col + degree + 2).min(n);
        let col_end = (col + 2 * degree + 2).min(n);
        for row in (col + 1)..row_end {
            let factor = mat[row][col] * inv;
            if factor == 0.0 {
                continue;
            }
            for k in col..col_end {
                mat[row][k] -= factor * mat[col][k];
            }
            rhs[row][0] -= factor * rhs[col][0];
            rhs[row][1] -= factor * rhs[col][1];
        }
    }
    let mut ctrl = vec![Point2::ORIGIN; n];
    for i in (0..n).rev() {
        let mut sx = rhs[i][0];
        let mut sy = rhs[i][1];
        let col_end = (i + 2 * degree + 2).min(n);
        for j in (i + 1)..col_end {
            let m = mat[i][j];
            if m != 0.0 {
                sx -= m * ctrl[j].x;
                sy -= m * ctrl[j].y;
            }
        }
        let inv = 1.0 / mat[i][i];
        ctrl[i] = Point2::new(sx * inv, sy * inv);
    }
    ParameterCurve::bspline(degree, knots.to_vec(), ctrl)
}

fn dist_point_to_segment(p: Point3, a: Point3, b: Point3) -> f64 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= f64::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn point_near_polylines(point: Point3, polylines: &[Vec<Point3>], tol: f64) -> bool {
    for poly in polylines {
        if poly.len() < 2 {
            continue;
        }
        for seg in poly.windows(2) {
            if dist_point_to_segment(point, seg[0], seg[1]) <= tol {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Tangent-only resolution (G6.4)
// ---------------------------------------------------------------------------

fn resolve_tangent_only<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    singulars: &[SingularPoint],
) -> GeneralSurfaceIntersection {
    if singulars.is_empty() {
        return GeneralSurfaceIntersection::Empty;
    }

    // Check if there is a 1D tangent curve (e.g. cylinder tangent to a plane)
    // by testing if a second-fundamental-form null direction stays on both surfaces.
    let s0 = singulars[0];
    if let Some(branch) = try_trace_tangent_curve(first, second, d1, d2, s0) {
        return GeneralSurfaceIntersection::TangentCurve {
            branch,
            evidence: TangentEvidence {
                location: s0.point,
                residual: s0.residual,
            },
        };
    }

    // Otherwise, return the best isolated tangent point with TangentEvidence.
    let best = singulars
        .iter()
        .min_by(|a, b| a.residual.total_cmp(&b.residual))
        .copied()
        .unwrap_or(s0);
    if best.residual <= LINEAR_TOLERANCE_MM * 16.0 {
        GeneralSurfaceIntersection::TangentPoint(TangentEvidence {
            location: best.point,
            residual: best.residual,
        })
    } else {
        GeneralSurfaceIntersection::Empty
    }
}

fn try_trace_tangent_curve<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    d1: &Domain2D,
    d2: &Domain2D,
    seed: SingularPoint,
) -> Option<SurfaceIntersectionBranch> {
    // Compute principal directions of both surfaces at seed, or test a ring of
    // candidate directions in the common tangent plane for zero normal curvature difference.
    let (s1u, s1v) = first.first_derivatives(seed.state[0], seed.state[1]);
    let n1 = first.normal(seed.state[0], seed.state[1])?.as_vector();
    let n2 = second.normal(seed.state[2], seed.state[3])?.as_vector();
    let sign_n = if n1.dot(n2) >= 0.0 { 1.0 } else { -1.0 };

    let (duu1, duv1, dvv1) = first.second_derivatives(seed.state[0], seed.state[1]);
    let ii_1 = [n1.dot(duu1), n1.dot(duv1), n1.dot(dvv1)];

    // Find direction in tangent plane minimizing |kappa_n1(d) - kappa_n2(d)|.
    let e1 = s1u.normalize()?.as_vector();
    let e2 = n1.cross(e1).normalize()?.as_vector();
    let mut best_dir: Option<Vector3> = None;
    let mut best_gap = f64::INFINITY;
    let angles = 36usize;
    for i in 0..angles {
        let theta = PI * (i as f64 / angles as f64);
        let dir = e1 * theta.cos() + e2 * theta.sin();
        let (du, dv) = solve_2x2_tangent(s1u, s1v, dir);
        let kn1 = ii_1[0] * du * du + 2.0 * ii_1[1] * du * dv + ii_1[2] * dv * dv;
        let (s2u, s2v) = second.first_derivatives(seed.state[2], seed.state[3]);
        let (du2, dv2) = solve_2x2_tangent(s2u, s2v, dir);
        let (duu2, duv2, dvv2) = second.second_derivatives(seed.state[2], seed.state[3]);
        let kn2 = sign_n * (n2.dot(duu2) * du2 * du2 + 2.0 * n2.dot(duv2) * du2 * dv2 + n2.dot(dvv2) * dv2 * dv2);
        let gap = (kn1 - kn2).abs();
        if gap < best_gap {
            best_gap = gap;
            best_dir = Some(dir);
        }
    }

    let dir = best_dir?;
    if best_gap > ANG_TOL * 1e6 {
        return None;
    }

    // Verify that stepping along +dir or -dir stays within LINEAR_TOLERANCE_MM of both surfaces.
    let base_scale = domain_spatial_scale(first, d1).max(domain_spatial_scale(second, d2));
    let step = (base_scale * 0.02).max(LINEAR_TOLERANCE_MM * 100.0);
    let mut valid_dir = false;
    for sgn in [1.0_f64, -1.0_f64] {
        let test_p = seed.point + dir * (step * sgn);
        let (_, _, tp1) = local_project_onto_surface(first, test_p, seed.state[0], seed.state[1], d1);
        let (_, _, tp2) = local_project_onto_surface(second, tp1, seed.state[2], seed.state[3], d2);
        if tp1.distance(tp2) <= LINEAR_TOLERANCE_MM * 10.0
            && tp1.distance(seed.point) >= step * 0.25
        {
            valid_dir = true;
            break;
        }
    }
    if !valid_dir {
        return None;
    }

    // Trace forward and backward along the verified tangent direction.
    let trace_dir = |sign_dir: f64| -> (Vec<Point3>, Vec<Point2>, Vec<Point2>) {
        let mut pts = vec![seed.point];
        let mut uv1 = vec![Point2::new(seed.state[0], seed.state[1])];
        let mut uv2 = vec![Point2::new(seed.state[2], seed.state[3])];
        let mut cur_st = seed.state;
        let mut cur_p = seed.point;
        let mut cur_d = dir * sign_dir;
        for _ in 0..200 {
            let (s1u, s1v) = first.first_derivatives(cur_st[0], cur_st[1]);
            let (du1, dv1) = solve_2x2_tangent(s1u, s1v, cur_d * step);
            let raw_u1 = cur_st[0] + du1;
            let raw_v1 = cur_st[1] + dv1;
            if !d1.is_inside_non_periodic(raw_u1, raw_v1, 0.0) {
                break;
            }
            let (nu1, nv1) = d1.clamp_uv(raw_u1, raw_v1);
            let np1 = first.eval(nu1, nv1);
            let (nu2, nv2, np2) = local_project_onto_surface(second, np1, cur_st[2], cur_st[3], d2);
            if np1.distance(np2) > LINEAR_TOLERANCE_MM * 10.0 {
                break;
            }
            let Some(new_d) = (np1 - cur_p).normalize() else {
                break;
            };
            cur_d = new_d.as_vector();
            cur_p = midpoint3(np1, np2);
            cur_st = [nu1, nv1, nu2, nv2];
            pts.push(cur_p);
            uv1.push(Point2::new(nu1, nv1));
            uv2.push(Point2::new(nu2, nv2));
        }
        (pts, uv1, uv2)
    };

    let (fwd_p, fwd_u1, fwd_u2) = trace_dir(1.0);
    let (bwd_p, bwd_u1, bwd_u2) = trace_dir(-1.0);
    let mut pts = Vec::with_capacity(bwd_p.len() + fwd_p.len());
    let mut uv1 = Vec::with_capacity(pts.capacity());
    let mut uv2 = Vec::with_capacity(pts.capacity());
    for i in (1..bwd_p.len()).rev() {
        pts.push(bwd_p[i]);
        uv1.push(bwd_u1[i]);
        uv2.push(bwd_u2[i]);
    }
    pts.extend_from_slice(&fwd_p);
    uv1.extend_from_slice(&fwd_u1);
    uv2.extend_from_slice(&fwd_u2);
    if pts.len() < 4 {
        return None;
    }
    fit_branch_curves(first, second, d1, d2, &pts, &uv1, &uv2, false)
}
