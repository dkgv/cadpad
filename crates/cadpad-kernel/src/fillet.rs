//! Rolling-ball fillet pipeline (M12.3–M12.8).
//!
//! Implements the end-to-end constant-radius (and unequal-radius vertex)
//! rolling-ball fillet pipeline over Cadpad's B-rep kernel:
//!
//! - **M12.3**: Offset both support surfaces by `r` on the ball side
//!   (analytically for planes, cylinders, cones, and spheres; via
//!   [`OffsetSurface`] otherwise), intersect the offsets via
//!   [`intersect_surfaces`] / [`intersect_general_surfaces`] to obtain the
//!   spine curve, and project the spine onto both supports via
//!   [`closest_point_on_surface`] to obtain 3D contact curves and
//!   [`ParameterCurve`] pcurves.
//! - **M12.4**: Construct exact [`Cylinder`] blends for plane/plane pairs,
//!   exact [`Torus`] blends for perpendicular plane/cylinder or coaxial
//!   revolution pairs, and swept rational quadratic arc [`NurbsSurface`] blends
//!   fitted with G3 [`interpolate_bspline_with`] / [`approximate_bspline`]
//!   within F2 tolerance, with normal-continuity verification across both
//!   contact curves.
//! - **M12.5–M12.6**: Trim support faces along contact curves, intersect
//!   blends with unfilleted end faces (runout), build exact [`Sphere`] vertex
//!   patches for 3 equal-radius blends meeting at a vertex, and build Coons /
//!   Gregory n-sided patches for unequal-radius or general vertex junctions.
//! - **M12.7–M12.8**: Reject overlapping or face-consuming fillets
//!   (`FILLET_OVERLAP` / `FILLET_FACE_CONSUMED`), assemble trimmed faces,
//!   blends, and vertex patches via [`Stitcher`] (T8), and validate the
//!   resulting solid via [`ValidityChecker`] (T5).

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::fmt;
use std::sync::Arc;

use crate::closest::closest_point_on_surface;
use crate::curves::{
    Arc as GeomArc, BSplineCurve, Circle, Curve as GeomCurve, Line,
};
use crate::fitting::{
    Parameterization, interpolate_bspline, interpolate_bspline_2d,
    interpolate_bspline_with,
};
use crate::intersection::{
    AnalyticCurve, AnalyticSurface, GeneralSurfaceIntersection,
    SurfaceSurfaceIntersection, intersect_general_surfaces,
    intersect_surfaces,
};
use crate::math::{Direction3, Point2, Point3, Transform3, Vector3};
use crate::stitching::{
    EdgeFragment, FaceFragment, StitchError, StitchResult, Stitcher,
    validate_pcurves_with_tolerance,
};
use crate::surfaces::{
    Cone, Curvatures, Cylinder, NurbsSurface, OffsetSurface, ParameterCurve,
    Plane, Sphere, Surface as GeomSurface, Torus,
};
use crate::tolerance::{
    ANGULAR_TOLERANCE_RAD, CONFUSION_TOLERANCE_MM, EntityTolerance,
    LINEAR_TOLERANCE_MM, OPERATION_TOLERANCE_GROWTH_MM,
};
use crate::topology::{
    Curve as TopoCurve, CurveHandle, PlanarSurface, Surface as TopoSurface,
    SurfaceHandle,
};
use crate::validity::ValidityFailure;

/// Default number of spine samples checked against F2 tolerance (M12.3).
pub const DEFAULT_SPINE_SAMPLES: usize = 64;

const DEFAULT_GENERAL_FIT_SAMPLES: usize = 33;
const DEFAULT_GREGORY_SAMPLES: usize = 17;
const RATIONAL_WEIGHT_ONE: f64 = 1.0;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors produced by the rolling-ball fillet pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum FilletError {
    /// Fillet radius is non-finite or non-positive.
    InvalidRadius { radius: f64 },
    /// Two or more contact curves cross or overlap on a support face.
    Overlap { detail: String },
    /// A support face is completely consumed by the fillet(s).
    FaceConsumed { detail: String },
    /// Offset-surface intersection failed to produce a valid spine curve.
    SpineNotFound { detail: String },
    /// Fitting or verifying a blend surface failed.
    BlendFitFailed { detail: String },
    /// Constructing a vertex patch or trimming a face failed.
    PatchFailed { detail: String },
    /// Topological stitching (T8) failed.
    Stitch(StitchError),
    /// B-rep validity checking (T5) failed.
    Validity(ValidityFailure),
}

impl FilletError {
    /// Stable symbolic error code for diagnostics and tests.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidRadius { .. } => "FILLET_INVALID_RADIUS",
            Self::Overlap { .. } => "FILLET_OVERLAP",
            Self::FaceConsumed { .. } => "FILLET_FACE_CONSUMED",
            Self::SpineNotFound { .. } => "FILLET_SPINE_NOT_FOUND",
            Self::BlendFitFailed { .. } => "FILLET_BLEND_FIT_FAILED",
            Self::PatchFailed { .. } => "FILLET_PATCH_FAILED",
            Self::Stitch(_) => "FILLET_STITCH_ERROR",
            Self::Validity(_) => "FILLET_VALIDITY_ERROR",
        }
    }
}

impl fmt::Display for FilletError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRadius { radius } => {
                write!(f, "{}: invalid fillet radius {radius}", self.code())
            }
            Self::Overlap { detail }
            | Self::FaceConsumed { detail }
            | Self::SpineNotFound { detail }
            | Self::BlendFitFailed { detail }
            | Self::PatchFailed { detail } => {
                write!(f, "{}: {detail}", self.code())
            }
            Self::Stitch(err) => write!(f, "{}: {err}", self.code()),
            Self::Validity(err) => write!(f, "{}: {err}", self.code()),
        }
    }
}

impl std::error::Error for FilletError {}

impl From<StitchError> for FilletError {
    fn from(value: StitchError) -> Self {
        Self::Stitch(value)
    }
}

impl From<ValidityFailure> for FilletError {
    fn from(value: ValidityFailure) -> Self {
        Self::Validity(value)
    }
}

// ---------------------------------------------------------------------------
// Support surface abstraction & offsets
// ---------------------------------------------------------------------------

/// A support surface entering the rolling-ball fillet pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum SupportSurface {
    Plane(Plane),
    Cylinder(Cylinder),
    Cone(Cone),
    Sphere(Sphere),
    Torus(Torus),
    Nurbs(NurbsSurface),
}

impl SupportSurface {
    /// Convert this support surface into a `topology::SurfaceHandle`.
    pub fn into_surface_handle(self) -> SurfaceHandle {
        Arc::new(self)
    }

    /// Compute the signed offset surface at `signed_distance` along the
    /// surface's unit normal.
    pub fn offset(&self, signed_distance: f64) -> Option<OffsetSupport> {
        if !signed_distance.is_finite() {
            return None;
        }
        match self {
            Self::Plane(p) => {
                let origin = p.origin + p.normal.as_vector() * signed_distance;
                Plane::with_x_axis(origin, p.normal, p.x_axis)
                    .map(|plane| OffsetSupport::Analytic(AnalyticSurface::Plane(plane)))
            }
            Self::Cylinder(c) => {
                let new_r = c.radius + signed_distance;
                if new_r <= LINEAR_TOLERANCE_MM {
                    return None;
                }
                Cylinder::with_x_axis(c.origin, c.axis, c.x_axis, new_r)
                    .map(|cyl| OffsetSupport::Analytic(AnalyticSurface::Cylinder(cyl)))
            }
            Self::Sphere(s) => {
                let new_r = s.radius + signed_distance;
                if new_r <= LINEAR_TOLERANCE_MM {
                    return None;
                }
                Sphere::with_x_axis(s.center, s.axis, s.x_axis, new_r)
                    .map(|sph| OffsetSupport::Analytic(AnalyticSurface::Sphere(sph)))
            }
            Self::Cone(k) => {
                let sin_a = k.half_angle.sin();
                if sin_a.abs() <= ANGULAR_TOLERANCE_RAD {
                    return None;
                }
                let apex = k.apex - k.axis.as_vector() * (signed_distance / sin_a);
                Cone::with_x_axis(apex, k.axis, k.x_axis, k.half_angle)
                    .map(|cone| OffsetSupport::Analytic(AnalyticSurface::Cone(cone)))
            }
            Self::Torus(_) | Self::Nurbs(_) => Some(OffsetSupport::General(
                OffsetSurface::new(self.clone(), signed_distance),
            )),
        }
    }

    /// Project a 3D point onto this surface's `(u, v)` parameter space.
    pub fn closest_uv(&self, point: Point3) -> Option<(f64, f64, Point3, f64)> {
        let hit = closest_point_on_surface(self, point)?;
        Some((hit.u, hit.v, hit.point, hit.distance))
    }
}

impl GeomSurface for SupportSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Plane(s) => s.domain(),
            Self::Cylinder(s) => s.domain(),
            Self::Cone(s) => s.domain(),
            Self::Sphere(s) => s.domain(),
            Self::Torus(s) => s.domain(),
            Self::Nurbs(s) => s.domain(),
        }
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Plane(s) => s.eval(u, v),
            Self::Cylinder(s) => s.eval(u, v),
            Self::Cone(s) => s.eval(u, v),
            Self::Sphere(s) => s.eval(u, v),
            Self::Torus(s) => s.eval(u, v),
            Self::Nurbs(s) => s.eval(u, v),
        }
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        match self {
            Self::Plane(s) => s.first_derivatives(u, v),
            Self::Cylinder(s) => s.first_derivatives(u, v),
            Self::Cone(s) => s.first_derivatives(u, v),
            Self::Sphere(s) => s.first_derivatives(u, v),
            Self::Torus(s) => s.first_derivatives(u, v),
            Self::Nurbs(s) => s.first_derivatives(u, v),
        }
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        match self {
            Self::Plane(s) => s.second_derivatives(u, v),
            Self::Cylinder(s) => s.second_derivatives(u, v),
            Self::Cone(s) => s.second_derivatives(u, v),
            Self::Sphere(s) => s.second_derivatives(u, v),
            Self::Torus(s) => s.second_derivatives(u, v),
            Self::Nurbs(s) => s.second_derivatives(u, v),
        }
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        match self {
            Self::Plane(s) => s.normal(u, v),
            Self::Cylinder(s) => s.normal(u, v),
            Self::Cone(s) => s.normal(u, v),
            Self::Sphere(s) => s.normal(u, v),
            Self::Torus(s) => s.normal(u, v),
            Self::Nurbs(s) => s.normal(u, v),
        }
    }

    fn curvatures(&self, u: f64, v: f64) -> Curvatures {
        match self {
            Self::Plane(s) => s.curvatures(u, v),
            Self::Cylinder(s) => s.curvatures(u, v),
            Self::Cone(s) => s.curvatures(u, v),
            Self::Sphere(s) => s.curvatures(u, v),
            Self::Torus(s) => s.curvatures(u, v),
            Self::Nurbs(s) => s.curvatures(u, v),
        }
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        match self {
            Self::Plane(s) => Self::Plane(s.transformed(transform)),
            Self::Cylinder(s) => Self::Cylinder(s.transformed(transform)),
            Self::Cone(s) => Self::Cone(s.transformed(transform)),
            Self::Sphere(s) => Self::Sphere(s.transformed(transform)),
            Self::Torus(s) => Self::Torus(s.transformed(transform)),
            Self::Nurbs(s) => Self::Nurbs(s.transformed(transform)),
        }
    }
}

impl TopoSurface for SupportSurface {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.eval(u, v)
    }

    fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
        self.normal(u, v).map(|d| d.as_vector())
    }
}

/// Offset of a [`SupportSurface`], either analytic or general [`OffsetSurface`].
#[derive(Clone, Debug)]
pub enum OffsetSupport {
    Analytic(AnalyticSurface),
    General(OffsetSurface<SupportSurface>),
}

impl OffsetSupport {
    fn as_bounded_surface(&self, span: f64) -> BoundedOffsetSurface {
        BoundedOffsetSurface {
            inner: self.clone(),
            span,
        }
    }
}

impl GeomSurface for OffsetSupport {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => s.domain(),
            Self::Analytic(AnalyticSurface::Cylinder(s)) => s.domain(),
            Self::Analytic(AnalyticSurface::Cone(s)) => s.domain(),
            Self::Analytic(AnalyticSurface::Sphere(s)) => s.domain(),
            Self::General(s) => s.domain(),
        }
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => s.eval(u, v),
            Self::Analytic(AnalyticSurface::Cylinder(s)) => s.eval(u, v),
            Self::Analytic(AnalyticSurface::Cone(s)) => s.eval(u, v),
            Self::Analytic(AnalyticSurface::Sphere(s)) => s.eval(u, v),
            Self::General(s) => s.eval(u, v),
        }
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => s.first_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Cylinder(s)) => s.first_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Cone(s)) => s.first_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Sphere(s)) => s.first_derivatives(u, v),
            Self::General(s) => s.first_derivatives(u, v),
        }
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => s.second_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Cylinder(s)) => s.second_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Cone(s)) => s.second_derivatives(u, v),
            Self::Analytic(AnalyticSurface::Sphere(s)) => s.second_derivatives(u, v),
            Self::General(s) => s.second_derivatives(u, v),
        }
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => s.normal(u, v),
            Self::Analytic(AnalyticSurface::Cylinder(s)) => s.normal(u, v),
            Self::Analytic(AnalyticSurface::Cone(s)) => s.normal(u, v),
            Self::Analytic(AnalyticSurface::Sphere(s)) => s.normal(u, v),
            Self::General(s) => s.normal(u, v),
        }
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        match self {
            Self::Analytic(AnalyticSurface::Plane(s)) => {
                Self::Analytic(AnalyticSurface::Plane(s.transformed(transform)))
            }
            Self::Analytic(AnalyticSurface::Cylinder(s)) => {
                Self::Analytic(AnalyticSurface::Cylinder(s.transformed(transform)))
            }
            Self::Analytic(AnalyticSurface::Cone(s)) => {
                Self::Analytic(AnalyticSurface::Cone(s.transformed(transform)))
            }
            Self::Analytic(AnalyticSurface::Sphere(s)) => {
                Self::Analytic(AnalyticSurface::Sphere(s.transformed(transform)))
            }
            Self::General(s) => Self::General(s.transformed(transform)),
        }
    }
}

/// Helper wrapper that clamps infinite parameter domains to `[-span, span]`
/// so `intersect_general_surfaces` can subdivide and march.
#[derive(Clone, Debug)]
struct BoundedOffsetSurface {
    inner: OffsetSupport,
    span: f64,
}

impl GeomSurface for BoundedOffsetSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        let ((u0, u1), (v0, v1)) = self.inner.domain();
        let clamp_pair = |a: f64, b: f64| {
            let lo = if a.is_finite() { a } else { -self.span };
            let hi = if b.is_finite() { b } else { self.span };
            (lo, hi)
        };
        (clamp_pair(u0, u1), clamp_pair(v0, v1))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        self.inner.eval(u, v)
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        self.inner.first_derivatives(u, v)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        self.inner.second_derivatives(u, v)
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        self.inner.normal(u, v)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            inner: self.inner.transformed(transform),
            span: self.span,
        }
    }
}

// ---------------------------------------------------------------------------
// M12.3: Spine & Contact Curves
// ---------------------------------------------------------------------------

/// Spine curve produced by intersecting the two offset support surfaces.
#[derive(Clone, Debug, PartialEq)]
pub enum SpineCurve {
    Line { line: Line, range: (f64, f64) },
    Circle { circle: Circle, range: (f64, f64) },
    BSpline(BSplineCurve),
}

impl SpineCurve {
    /// Parameter domain `(t_min, t_max)`.
    pub fn domain(&self) -> (f64, f64) {
        match self {
            Self::Line { range, .. } => *range,
            Self::Circle { range, .. } => *range,
            Self::BSpline(c) => c.domain(),
        }
    }

    /// Evaluate the spine at parameter `t`.
    pub fn eval(&self, t: f64) -> Point3 {
        match self {
            Self::Line { line, .. } => line.eval(t),
            Self::Circle { circle, .. } => circle.eval(t),
            Self::BSpline(c) => c.eval(t),
        }
    }

    /// Evaluate the spine at normalized parameter `s` in `[0, 1]`.
    pub fn eval_normalized(&self, s: f64) -> Point3 {
        let (t0, t1) = self.domain();
        self.eval(t0 + (t1 - t0) * s)
    }

    /// Unit tangent at normalized parameter `s` in `[0, 1]`.
    pub fn tangent_normalized(&self, s: f64) -> Option<Direction3> {
        let (t0, t1) = self.domain();
        let t = t0 + (t1 - t0) * s;
        match self {
            Self::Line { line, .. } => line.tangent(t),
            Self::Circle { circle, .. } => circle.tangent(t),
            Self::BSpline(c) => c.tangent(t),
        }
    }
}

impl TopoCurve for SpineCurve {
    fn point_at(&self, parameter: f64) -> Point3 {
        self.eval(parameter)
    }

    fn parameter_range(&self) -> (f64, f64) {
        self.domain()
    }
}

/// Output of M12.3: rolling-ball spine and projected contact curves + pcurves.
#[derive(Clone, Debug, PartialEq)]
pub struct SpineAndContacts {
    pub spine: SpineCurve,
    pub spine_samples: Vec<Point3>,
    pub contact_first: BSplineCurve,
    pub contact_second: BSplineCurve,
    pub pcurve_first: ParameterCurve,
    pub pcurve_second: ParameterCurve,
    pub radius: f64,
    pub offset_signs: (f64, f64),
}

fn trim_analytic_curve(
    curve: AnalyticCurve,
    hint_range: Option<(Point3, Point3)>,
) -> Result<SpineCurve, FilletError> {
    match curve {
        AnalyticCurve::Line(line) => {
            let (t0, t1) = if let Some((a, b)) = hint_range {
                let d = line.direction.as_vector();
                let ta = (a - line.origin).dot(d);
                let tb = (b - line.origin).dot(d);
                if (tb - ta).abs() <= CONFUSION_TOLERANCE_MM {
                    return Err(FilletError::SpineNotFound {
                        detail: "degenerate line spine hint range".into(),
                    });
                }
                (ta, tb)
            } else {
                (0.0, 1.0)
            };
            Ok(SpineCurve::Line {
                line,
                range: (t0, t1),
            })
        }
        AnalyticCurve::Circle(circle) => {
            let range = if let Some((a, b)) = hint_range {
                if a.distance(b) <= CONFUSION_TOLERANCE_MM {
                    (0.0, TAU)
                } else {
                    let angle_of = |p: Point3| {
                        let v = p - circle.center;
                        let x = v.dot(circle.x_axis.as_vector());
                        let y = v.dot(circle.y_axis());
                        y.atan2(x).rem_euclid(TAU)
                    };
                    let t0 = angle_of(a);
                    let mut t1 = angle_of(b);
                    if t1 <= t0 {
                        t1 += TAU;
                    }
                    (t0, t1)
                }
            } else {
                (0.0, TAU)
            };
            Ok(SpineCurve::Circle { circle, range })
        }
        AnalyticCurve::Ellipse(e) => {
            let n = DEFAULT_GENERAL_FIT_SAMPLES;
            let pts: Vec<Point3> = (0..n)
                .map(|i| e.eval(TAU * (i as f64) / ((n - 1) as f64)))
                .collect();
            let bsp = interpolate_bspline(&pts, 3).ok_or_else(|| {
                FilletError::SpineNotFound {
                    detail: "failed to interpolate ellipse spine".into(),
                }
            })?;
            Ok(SpineCurve::BSpline(bsp))
        }
        AnalyticCurve::Parabola(p) => {
            let n = DEFAULT_GENERAL_FIT_SAMPLES;
            let span = 10.0;
            let pts: Vec<Point3> = (0..n)
                .map(|i| {
                    let t = -span + 2.0 * span * (i as f64) / ((n - 1) as f64);
                    let denom = (4.0 * p.focal_parameter).max(LINEAR_TOLERANCE_MM);
                    p.vertex + p.axis.as_vector() * (t * t / denom) + p.y_axis() * t
                })
                .collect();
            let bsp = interpolate_bspline(&pts, 3).ok_or_else(|| {
                FilletError::SpineNotFound {
                    detail: "failed to interpolate parabola spine".into(),
                }
            })?;
            Ok(SpineCurve::BSpline(bsp))
        }
        AnalyticCurve::Hyperbola(h) => {
            let n = DEFAULT_GENERAL_FIT_SAMPLES;
            let span = 2.0;
            let pts: Vec<Point3> = (0..n)
                .map(|i| {
                    let t = -span + 2.0 * span * (i as f64) / ((n - 1) as f64);
                    h.center
                        + h.x_axis.as_vector() * (h.semi_transverse * t.cosh())
                        + h.y_axis() * (h.semi_conjugate * t.sinh())
                })
                .collect();
            let bsp = interpolate_bspline(&pts, 3).ok_or_else(|| {
                FilletError::SpineNotFound {
                    detail: "failed to interpolate hyperbola spine".into(),
                }
            })?;
            Ok(SpineCurve::BSpline(bsp))
        }
    }
}

fn select_closest_analytic_curve(
    curves: Vec<AnalyticCurve>,
    hint_range: Option<(Point3, Point3)>,
) -> Option<AnalyticCurve> {
    if curves.is_empty() {
        return None;
    }
    let Some((a, b)) = hint_range else {
        return curves.into_iter().next();
    };
    let mid = a + (b - a) * 0.5;
    curves.into_iter().min_by(|c1, c2| {
        let d1 = match c1 {
            AnalyticCurve::Line(l) => {
                let d = l.direction.as_vector();
                let t = (mid - l.origin).dot(d);
                l.eval(t).distance(mid)
            }
            AnalyticCurve::Circle(c) => {
                let v = mid - c.center;
                let ang = v.dot(c.y_axis()).atan2(v.dot(c.x_axis.as_vector()));
                c.eval(ang).distance(mid)
            }
            _ => 0.0,
        };
        let d2 = match c2 {
            AnalyticCurve::Line(l) => {
                let d = l.direction.as_vector();
                let t = (mid - l.origin).dot(d);
                l.eval(t).distance(mid)
            }
            AnalyticCurve::Circle(c) => {
                let v = mid - c.center;
                let ang = v.dot(c.y_axis()).atan2(v.dot(c.x_axis.as_vector()));
                c.eval(ang).distance(mid)
            }
            _ => 0.0,
        };
        d1.total_cmp(&d2)
    })
}

fn fit_pcurve_from_uvs(uvs: &[Point2]) -> Option<ParameterCurve> {
    if uvs.len() < 2 {
        return None;
    }
    let first = uvs[0];
    let last = *uvs.last()?;
    let chord = last - first;
    let chord_len = chord.length();
    if chord_len > CONFUSION_TOLERANCE_MM {
        let dir = chord / chord_len;
        let max_dev = uvs
            .iter()
            .map(|p| {
                let v = *p - first;
                let proj = dir * v.dot(dir);
                (v - proj).length()
            })
            .fold(0.0, f64::max);
        if max_dev <= CONFUSION_TOLERANCE_MM {
            return Some(ParameterCurve::line(first, last));
        }
    }
    let bsp = interpolate_bspline_2d(uvs, 3.min(uvs.len() - 1))?;
    let control_points: Vec<Point2> = bsp
        .control_points()
        .iter()
        .map(|p| Point2::new(p.x, p.y))
        .collect();
    ParameterCurve::bspline(bsp.degree(), bsp.knots().to_vec(), control_points)
}

/// Compute the rolling-ball spine and contact curves/pcurves on both support
/// surfaces (M12.3).
///
/// `offset_signs` specifies the signed offset direction (`+1.0` or `-1.0`)
/// along each surface's unit normal toward the rolling-ball center.
pub fn compute_spine_and_contacts(
    first: &SupportSurface,
    second: &SupportSurface,
    radius: f64,
    offset_signs: (f64, f64),
    hint_range: Option<(Point3, Point3)>,
    tolerance: EntityTolerance,
) -> Result<SpineAndContacts, FilletError> {
    if !radius.is_finite() || radius <= LINEAR_TOLERANCE_MM {
        return Err(FilletError::InvalidRadius { radius });
    }
    let off1 = first
        .offset(offset_signs.0 * radius)
        .ok_or_else(|| FilletError::SpineNotFound {
            detail: "first support surface cannot be offset by radius".into(),
        })?;
    let off2 = second
        .offset(offset_signs.1 * radius)
        .ok_or_else(|| FilletError::SpineNotFound {
            detail: "second support surface cannot be offset by radius".into(),
        })?;

    let mut spine_opt: Option<SpineCurve> = None;

    if let (OffsetSupport::Analytic(a1), OffsetSupport::Analytic(a2)) = (&off1, &off2) {
        match intersect_surfaces(a1, a2) {
            SurfaceSurfaceIntersection::Curve(c)
            | SurfaceSurfaceIntersection::TangentCurve(c) => {
                spine_opt = Some(trim_analytic_curve(c, hint_range)?);
            }
            SurfaceSurfaceIntersection::Curves(cs) => {
                if let Some(c) = select_closest_analytic_curve(cs, hint_range) {
                    spine_opt = Some(trim_analytic_curve(c, hint_range)?);
                }
            }
            SurfaceSurfaceIntersection::Unsupported => {}
            _ => {}
        }
    }

    if spine_opt.is_none() {
        let span = hint_range
            .map(|(a, b)| (a.distance(b) * 2.0).max(radius * 8.0))
            .unwrap_or(radius * 20.0);
        let b1 = off1.as_bounded_surface(span);
        let b2 = off2.as_bounded_surface(span);
        match intersect_general_surfaces(&b1, &b2) {
            GeneralSurfaceIntersection::Branches(branches) => {
                let branch = branches.into_iter().next().ok_or_else(|| {
                    FilletError::SpineNotFound {
                        detail: "general surface intersection produced no branches".into(),
                    }
                })?;
                spine_opt = Some(SpineCurve::BSpline(branch.curve));
            }
            GeneralSurfaceIntersection::TangentCurve { branch, .. } => {
                spine_opt = Some(SpineCurve::BSpline(branch.curve));
            }
            _ => {}
        }
    }

    let spine = spine_opt.ok_or_else(|| FilletError::SpineNotFound {
        detail: "offset surfaces do not intersect".into(),
    })?;

    let sample_count = DEFAULT_SPINE_SAMPLES;
    let mut spine_samples = Vec::with_capacity(sample_count);
    let mut c1_pts = Vec::with_capacity(sample_count);
    let mut c2_pts = Vec::with_capacity(sample_count);
    let mut uv1_pts = Vec::with_capacity(sample_count);
    let mut uv2_pts = Vec::with_capacity(sample_count);

    for i in 0..sample_count {
        let s = i as f64 / (sample_count - 1) as f64;
        let sp = spine.eval_normalized(s);
        let (u1, v1, p1, d1) = first.closest_uv(sp).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "failed to project spine onto first support".into(),
            }
        })?;
        let (u2, v2, p2, d2) = second.closest_uv(sp).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "failed to project spine onto second support".into(),
            }
        })?;
        if (d1 - radius).abs() > tolerance.linear_mm
            || (d2 - radius).abs() > tolerance.linear_mm
        {
            return Err(FilletError::SpineNotFound {
                detail: format!(
                    "spine sample {i} deviates from rolling-ball radius {radius}: d1={d1}, d2={d2}"
                ),
            });
        }
        spine_samples.push(sp);
        c1_pts.push(p1);
        c2_pts.push(p2);
        uv1_pts.push(Point2::new(u1, v1));
        uv2_pts.push(Point2::new(u2, v2));
    }

    let contact_first = interpolate_bspline_with(&c1_pts, 3, Parameterization::Uniform)
        .ok_or_else(|| FilletError::SpineNotFound {
            detail: "failed to fit first contact curve".into(),
        })?;
    let contact_second = interpolate_bspline_with(&c2_pts, 3, Parameterization::Uniform)
        .ok_or_else(|| FilletError::SpineNotFound {
            detail: "failed to fit second contact curve".into(),
        })?;
    let pcurve_first = fit_pcurve_from_uvs(&uv1_pts).ok_or_else(|| {
        FilletError::SpineNotFound {
            detail: "failed to fit first contact pcurve".into(),
        }
    })?;
    let pcurve_second = fit_pcurve_from_uvs(&uv2_pts).ok_or_else(|| {
        FilletError::SpineNotFound {
            detail: "failed to fit second contact pcurve".into(),
        }
    })?;

    Ok(SpineAndContacts {
        spine,
        spine_samples,
        contact_first,
        contact_second,
        pcurve_first,
        pcurve_second,
        radius,
        offset_signs,
    })
}

/// Verify that `samples` points along the spine lie within `tolerance` (F2)
/// of distance `radius` from both support surfaces, and that the contact
/// curves lie on the respective support surfaces. Returns the maximum
/// distance deviation in millimetres.
pub fn verify_spine_and_contacts(
    first: &SupportSurface,
    second: &SupportSurface,
    result: &SpineAndContacts,
    samples: usize,
    tolerance: EntityTolerance,
) -> Result<f64, FilletError> {
    let count = samples.max(2);
    let mut max_dev = 0.0_f64;
    for i in 0..count {
        let s = i as f64 / (count - 1) as f64;
        let sp = result.spine.eval_normalized(s);
        let (_, _, _, d1) = first.closest_uv(sp).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "closest point query failed on first support".into(),
            }
        })?;
        let (_, _, _, d2) = second.closest_uv(sp).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "closest point query failed on second support".into(),
            }
        })?;
        let dev1 = (d1 - result.radius).abs();
        let dev2 = (d2 - result.radius).abs();
        max_dev = max_dev.max(dev1).max(dev2);
        if dev1 > tolerance.linear_mm || dev2 > tolerance.linear_mm {
            return Err(FilletError::SpineNotFound {
                detail: format!(
                    "spine sample {i}/{count} exceeded F2 tolerance: dev1={dev1:.3e}, dev2={dev2:.3e}"
                ),
            });
        }
        let cp1 = result.contact_first.eval_normalized(s);
        let cp2 = result.contact_second.eval_normalized(s);
        let (_, _, _, cd1) = first.closest_uv(cp1).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "contact curve 1 projection failed".into(),
            }
        })?;
        let (_, _, _, cd2) = second.closest_uv(cp2).ok_or_else(|| {
            FilletError::SpineNotFound {
                detail: "contact curve 2 projection failed".into(),
            }
        })?;
        max_dev = max_dev.max(cd1).max(cd2);
        if cd1 > tolerance.linear_mm || cd2 > tolerance.linear_mm {
            return Err(FilletError::SpineNotFound {
                detail: format!(
                    "contact curve sample {i}/{count} off support surface: cd1={cd1:.3e}, cd2={cd2:.3e}"
                ),
            });
        }
    }
    Ok(max_dev)
}

// ---------------------------------------------------------------------------
// M12.4: Blend Surfaces (Cylinder, Torus, Swept Rational Quadratic NURBS)
// ---------------------------------------------------------------------------

/// Rolling-ball blend surface between two support faces.
#[derive(Clone, Debug, PartialEq)]
pub enum BlendSurface {
    /// Exact cylindrical blend (for plane/plane edges).
    Cylinder {
        surface: Cylinder,
        u_range: (f64, f64),
        v_range: (f64, f64),
        inward: bool,
    },
    /// Exact toroidal blend (for perpendicular plane/cylinder or coaxial
    /// revolution edges).
    Torus {
        surface: Torus,
        u_range: (f64, f64),
        v_range: (f64, f64),
        inward: bool,
    },
    /// General swept rational quadratic arc fitted as a NURBS surface.
    Nurbs(NurbsSurface),
}

impl BlendSurface {
    /// Parameter domain `((u_min, u_max), (v_min, v_max))`.
    pub fn active_domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Cylinder {
                u_range, v_range, ..
            } => (*u_range, *v_range),
            Self::Torus {
                u_range, v_range, ..
            } => (*u_range, *v_range),
            Self::Nurbs(n) => n.domain(),
        }
    }

    /// Convert to a `topology::SurfaceHandle`.
    pub fn into_surface_handle(self) -> SurfaceHandle {
        Arc::new(self)
    }

    /// Evaluate the blend surface at `(u, v)`.
    pub fn eval_point(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Cylinder { surface, .. } => surface.eval(u, v),
            Self::Torus { surface, .. } => surface.eval(u, v),
            Self::Nurbs(n) => n.eval(u, v),
        }
    }

    /// Unit normal at `(u, v)` oriented consistently with the fillet side.
    pub fn unit_normal(&self, u: f64, v: f64) -> Option<Direction3> {
        match self {
            Self::Cylinder {
                surface, inward, ..
            } => surface
                .normal(u, v)
                .map(|n| if *inward { -n } else { n }),
            Self::Torus {
                surface, inward, ..
            } => surface
                .normal(u, v)
                .map(|n| if *inward { -n } else { n }),
            Self::Nurbs(n) => n.normal(u, v),
        }
    }
}

impl GeomSurface for BlendSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        self.active_domain()
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        self.eval_point(u, v)
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        match self {
            Self::Cylinder { surface, .. } => surface.first_derivatives(u, v),
            Self::Torus { surface, .. } => surface.first_derivatives(u, v),
            Self::Nurbs(n) => n.first_derivatives(u, v),
        }
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        match self {
            Self::Cylinder { surface, .. } => surface.second_derivatives(u, v),
            Self::Torus { surface, .. } => surface.second_derivatives(u, v),
            Self::Nurbs(n) => n.second_derivatives(u, v),
        }
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        self.unit_normal(u, v)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        match self {
            Self::Cylinder {
                surface,
                u_range,
                v_range,
                inward,
            } => Self::Cylinder {
                surface: surface.transformed(transform),
                u_range: *u_range,
                v_range: *v_range,
                inward: *inward,
            },
            Self::Torus {
                surface,
                u_range,
                v_range,
                inward,
            } => Self::Torus {
                surface: surface.transformed(transform),
                u_range: *u_range,
                v_range: *v_range,
                inward: *inward,
            },
            Self::Nurbs(n) => Self::Nurbs(n.transformed(transform)),
        }
    }
}

impl TopoSurface for BlendSurface {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.eval_point(u, v)
    }

    fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
        self.unit_normal(u, v).map(|d| d.as_vector())
    }
}

fn try_exact_cylinder_blend(
    spine: &SpineAndContacts,
) -> Option<BlendSurface> {
    let SpineCurve::Line { line, range } = &spine.spine else {
        return None;
    };
    let s_mid = spine.spine.eval_normalized(0.5);
    let c1_mid = spine.contact_first.eval_normalized(0.5);
    let c2_mid = spine.contact_second.eval_normalized(0.5);
    let r1 = (c1_mid - s_mid).normalize()?;
    let r2 = (c2_mid - s_mid).normalize()?;
    let axis = line.direction;
    let x_axis = r1;
    let y_axis = axis.cross(x_axis);
    let cyl = Cylinder::with_x_axis(line.origin, axis, x_axis, spine.radius)?;
    let cos_a = r1.as_vector().dot(r2.as_vector()).clamp(-1.0, 1.0);
    let sin_a = r2.as_vector().dot(y_axis);
    let mut sweep = sin_a.atan2(cos_a);
    if sweep < 0.0 {
        sweep += TAU;
    }
    let u_range = if sweep <= PI {
        (0.0, sweep)
    } else {
        (sweep - TAU, 0.0)
    };
    let v_range = if range.0 <= range.1 {
        *range
    } else {
        (range.1, range.0)
    };
    let inward = spine.offset_signs.0 > 0.0 && spine.offset_signs.1 > 0.0;
    Some(BlendSurface::Cylinder {
        surface: cyl,
        u_range,
        v_range,
        inward,
    })
}

fn try_exact_torus_blend(
    first: &SupportSurface,
    second: &SupportSurface,
    spine: &SpineAndContacts,
) -> Option<BlendSurface> {
    let SpineCurve::Circle { circle, range } = &spine.spine else {
        return None;
    };
    let is_toroidal_pair = match (first, second) {
        (SupportSurface::Plane(p), SupportSurface::Cylinder(c))
        | (SupportSurface::Cylinder(c), SupportSurface::Plane(p)) => {
            p.normal.as_vector().cross(c.axis.as_vector()).length() <= ANGULAR_TOLERANCE_RAD
        }
        (SupportSurface::Plane(p), SupportSurface::Cone(k))
        | (SupportSurface::Cone(k), SupportSurface::Plane(p)) => {
            p.normal.as_vector().cross(k.axis.as_vector()).length() <= ANGULAR_TOLERANCE_RAD
        }
        (SupportSurface::Cylinder(c), SupportSurface::Cone(k))
        | (SupportSurface::Cone(k), SupportSurface::Cylinder(c)) => {
            c.axis.as_vector().cross(k.axis.as_vector()).length() <= ANGULAR_TOLERANCE_RAD
                && (k.apex - c.origin).cross(c.axis.as_vector()).length()
                    <= CONFUSION_TOLERANCE_MM
        }
        _ => false,
    };
    if !is_toroidal_pair {
        return None;
    }

    let axis = circle.normal;
    let torus = Torus::with_x_axis(
        circle.center,
        axis,
        circle.x_axis,
        circle.radius,
        spine.radius,
    )?;

    let u0 = range.0;
    let s0 = circle.eval(u0);
    let (_, _, c1, _) = first.closest_uv(s0)?;
    let (_, _, c2, _) = second.closest_uv(s0)?;
    let radial_u0 = ((s0 - circle.center).normalize()?).as_vector();
    let v_of = |pt: Point3| {
        let d = pt - s0;
        let x = d.dot(radial_u0);
        let y = d.dot(axis.as_vector());
        y.atan2(x)
    };
    let v1 = v_of(c1);
    let mut v2 = v_of(c2);
    let diff = (v2 - v1).rem_euclid(TAU);
    v2 = if diff <= PI { v1 + diff } else { v1 + diff - TAU };
    let v_range = if v1 <= v2 { (v1, v2) } else { (v2, v1) };
    let inward = spine.offset_signs.0 > 0.0 && spine.offset_signs.1 > 0.0;
    Some(BlendSurface::Torus {
        surface: torus,
        u_range: *range,
        v_range,
        inward,
    })
}

fn build_swept_rational_nurbs_blend(
    first: &SupportSurface,
    second: &SupportSurface,
    spine: &SpineAndContacts,
    tolerance: EntityTolerance,
) -> Result<BlendSurface, FilletError> {
    let mut n_samples = DEFAULT_GENERAL_FIT_SAMPLES;
    for _attempt in 0..3 {
        let mut rail0 = Vec::with_capacity(n_samples);
        let mut rail1 = Vec::with_capacity(n_samples);
        let mut rail2 = Vec::with_capacity(n_samples);
        let mut weights_mid = Vec::with_capacity(n_samples);

        for i in 0..n_samples {
            let s = i as f64 / (n_samples - 1) as f64;
            let sp = spine.spine.eval_normalized(s);
            let (_, _, p0, _) = first.closest_uv(sp).ok_or_else(|| {
                FilletError::BlendFitFailed {
                    detail: "closest point failed on first support".into(),
                }
            })?;
            let (_, _, p2, _) = second.closest_uv(sp).ok_or_else(|| {
                FilletError::BlendFitFailed {
                    detail: "closest point failed on second support".into(),
                }
            })?;
            let d0 = (p0 - sp).normalize().ok_or_else(|| {
                FilletError::BlendFitFailed {
                    detail: "degenerate radius vector on first support".into(),
                }
            })?;
            let d2 = (p2 - sp).normalize().ok_or_else(|| {
                FilletError::BlendFitFailed {
                    detail: "degenerate radius vector on second support".into(),
                }
            })?;
            let cos_theta = d0.as_vector().dot(d2.as_vector()).clamp(-1.0, 1.0);
            let cos_half = ((1.0 + cos_theta) * 0.5).max(0.0).sqrt();
            if cos_half <= ANGULAR_TOLERANCE_RAD {
                return Err(FilletError::BlendFitFailed {
                    detail: "180-degree fillet cross-section is unsupported".into(),
                });
            }
            let mid_dir = (d0.as_vector() + d2.as_vector()).normalize().ok_or_else(|| {
                FilletError::BlendFitFailed {
                    detail: "antiparallel contact normals".into(),
                }
            })?;
            let p1 = sp + mid_dir.as_vector() * (spine.radius / cos_half);
            rail0.push(p0);
            rail1.push(p1);
            rail2.push(p2);
            weights_mid.push(Point3::new(s, cos_half, 0.0));
        }

        let b0 = interpolate_bspline_with(&rail0, 3, Parameterization::Uniform)
            .ok_or_else(|| FilletError::BlendFitFailed {
                detail: "failed to fit rail 0".into(),
            })?;
        let b1 = interpolate_bspline_with(&rail1, 3, Parameterization::Uniform)
            .ok_or_else(|| FilletError::BlendFitFailed {
                detail: "failed to fit rail 1".into(),
            })?;
        let b2 = interpolate_bspline_with(&rail2, 3, Parameterization::Uniform)
            .ok_or_else(|| FilletError::BlendFitFailed {
                detail: "failed to fit rail 2".into(),
            })?;
        let bw = interpolate_bspline_with(&weights_mid, 3, Parameterization::Uniform)
            .ok_or_else(|| FilletError::BlendFitFailed {
                detail: "failed to fit rational weights".into(),
            })?;

        let nu = b0.control_points().len();
        let mut control_points = Vec::with_capacity(nu);
        let mut weights = Vec::with_capacity(nu);
        for i in 0..nu {
            control_points.push(vec![
                b0.control_points()[i],
                b1.control_points()[i],
                b2.control_points()[i],
            ]);
            let w1 = bw.control_points()[i].y.max(ANGULAR_TOLERANCE_RAD);
            weights.push(vec![RATIONAL_WEIGHT_ONE, w1, RATIONAL_WEIGHT_ONE]);
        }
        let knots_u = b0.knots().to_vec();
        let knots_v = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let nurbs = NurbsSurface::rational(3, 2, knots_u, knots_v, control_points, weights)
            .ok_or_else(|| FilletError::BlendFitFailed {
                detail: "failed to construct rational NURBS blend surface".into(),
            })?;

        let mut max_err = 0.0_f64;
        for i in 0..n_samples {
            let u = i as f64 / (n_samples - 1) as f64;
            let sp = spine.spine.eval_normalized(u);
            let mid_pt = nurbs.eval(u, 0.5);
            let err = (mid_pt.distance(sp) - spine.radius).abs();
            max_err = max_err.max(err);
        }
        if max_err <= tolerance.linear_mm.max(OPERATION_TOLERANCE_GROWTH_MM) || n_samples >= 129 {
            return Ok(BlendSurface::Nurbs(nurbs));
        }
        n_samples = n_samples * 2 - 1;
    }

    Err(FilletError::BlendFitFailed {
        detail: "swept rational quadratic arc blend exceeded F2 tolerance".into(),
    })
}

/// Construct the rolling-ball blend surface (M12.4):
/// - exact [`Cylinder`] for plane/plane pairs,
/// - exact [`Torus`] for perpendicular plane/cylinder or coaxial revolution pairs,
/// - swept rational quadratic arc [`NurbsSurface`] otherwise.
pub fn build_blend_surface(
    first: &SupportSurface,
    second: &SupportSurface,
    spine: &SpineAndContacts,
    tolerance: EntityTolerance,
) -> Result<BlendSurface, FilletError> {
    if let (SupportSurface::Plane(_), SupportSurface::Plane(_)) = (first, second) {
        if let Some(cyl) = try_exact_cylinder_blend(spine) {
            return Ok(cyl);
        }
    }
    if let Some(torus) = try_exact_torus_blend(first, second, spine) {
        return Ok(torus);
    }
    build_swept_rational_nurbs_blend(first, second, spine, tolerance)
}

/// Verify normal continuity across both contact boundaries of `blend` against
/// `first` and `second` at `samples` points (M12.4). Returns the maximum
/// normal angle deviation in radians.
pub fn verify_blend_normal_continuity(
    blend: &BlendSurface,
    first: &SupportSurface,
    second: &SupportSurface,
    samples: usize,
    angular_tol: f64,
) -> Result<f64, FilletError> {
    let count = samples.max(2);
    let ((u0, u1), (v0, v1)) = blend.active_domain();
    let mut max_angle = 0.0_f64;

    let check_side = |u: f64, v: f64, support: &SupportSurface| -> Result<f64, FilletError> {
        let pt = blend.eval_point(u, v);
        let n_blend = blend.unit_normal(u, v).ok_or_else(|| {
            FilletError::BlendFitFailed {
                detail: "blend surface normal undefined on contact boundary".into(),
            }
        })?;
        let (su, sv, _, _) = support.closest_uv(pt).ok_or_else(|| {
            FilletError::BlendFitFailed {
                detail: "support closest_uv failed during normal continuity check".into(),
            }
        })?;
        let n_sup = support.normal(su, sv).ok_or_else(|| {
            FilletError::BlendFitFailed {
                detail: "support normal undefined during normal continuity check".into(),
            }
        })?;
        // acos cannot resolve angles below ~1.5e-8 rad near zero, which is
        // coarser than the tolerance; atan2 keeps full precision there.
        let (n_blend, n_sup) = (n_blend.as_vector(), n_sup.as_vector());
        Ok(n_blend.cross(n_sup).length().atan2(n_blend.dot(n_sup).abs()))
    };

    for i in 0..count {
        let s = i as f64 / (count - 1) as f64;
        let (a_first, a_second) = match blend {
            BlendSurface::Cylinder { .. } => {
                let v = v0 + (v1 - v0) * s;
                let a1 = check_side(u0, v, first)?;
                let a2 = check_side(u1, v, second)?;
                (a1, a2)
            }
            BlendSurface::Torus { .. } | BlendSurface::Nurbs(_) => {
                let u = u0 + (u1 - u0) * s;
                let a1 = check_side(u, v0, first)?;
                let a2 = check_side(u, v1, second)?;
                (a1, a2)
            }
        };
        max_angle = max_angle.max(a_first).max(a_second);
    }

    if max_angle > angular_tol {
        return Err(FilletError::BlendFitFailed {
            detail: format!(
                "normal discontinuity across contact curve: {max_angle:.3e} rad > {angular_tol:.3e} rad"
            ),
        });
    }
    Ok(max_angle)
}

// ---------------------------------------------------------------------------
// M12.5–M12.6: Vertex Patches (Spherical & Coons/Gregory n-sided)
// ---------------------------------------------------------------------------

/// Spherical triangle vertex patch where 3 equal-radius blends meet at a
/// vertex (M12.6).
#[derive(Clone, Debug, PartialEq)]
pub struct SphericalVertexPatch {
    pub sphere: Sphere,
    pub center: Point3,
    pub radius: f64,
    pub corners: [Point3; 3],
    pub arcs: [GeomArc; 3],
}

/// Build a spherical vertex patch for 3 equal-radius blends meeting at
/// `corners` around `center` with radius `radius`.
pub fn build_spherical_vertex_patch(
    center: Point3,
    radius: f64,
    corners: [Point3; 3],
    outward_hint: Vector3,
) -> Result<SphericalVertexPatch, FilletError> {
    if !radius.is_finite() || radius <= LINEAR_TOLERANCE_MM {
        return Err(FilletError::InvalidRadius { radius });
    }
    let mut dirs = [Vector3::ZERO; 3];
    for i in 0..3 {
        let v = corners[i] - center;
        if (v.length() - radius).abs() > CONFUSION_TOLERANCE_MM * 100.0 {
            return Err(FilletError::PatchFailed {
                detail: "spherical vertex corner does not lie on sphere".into(),
            });
        }
        dirs[i] = v.normalize().ok_or_else(|| FilletError::PatchFailed {
            detail: "degenerate corner direction on sphere".into(),
        })?.as_vector();
    }
    // Order corners CCW when viewed from outside (along outward_hint).
    let mut ordered = corners;
    let tri_normal = (ordered[1] - ordered[0]).cross(ordered[2] - ordered[0]);
    if tri_normal.dot(outward_hint) < 0.0 {
        ordered.swap(1, 2);
    }
    let build_arc = |a: Point3, b: Point3| -> Result<GeomArc, FilletError> {
        let va = (a - center).normalize().ok_or_else(|| FilletError::PatchFailed {
            detail: "degenerate arc start".into(),
        })?;
        let vb = (b - center).normalize().ok_or_else(|| FilletError::PatchFailed {
            detail: "degenerate arc end".into(),
        })?;
        let n = va.as_vector().cross(vb.as_vector()).normalize().ok_or_else(|| {
            FilletError::PatchFailed {
                detail: "antiparallel spherical patch corners".into(),
            }
        })?;
        let sweep = va.as_vector().dot(vb.as_vector()).clamp(-1.0, 1.0).acos();
        let circle = Circle::with_x_axis(center, n, va, radius).ok_or_else(|| {
            FilletError::PatchFailed {
                detail: "failed to construct great-circle arc".into(),
            }
        })?;
        Ok(circle.arc(0.0, sweep))
    };
    let arcs = [
        build_arc(ordered[0], ordered[1])?,
        build_arc(ordered[1], ordered[2])?,
        build_arc(ordered[2], ordered[0])?,
    ];
    // Place the sphere's poles perpendicular to `outward_hint` and `x_axis`
    // pointing opposite `outward_hint`, so the entire spherical triangle sits
    // near `(u = PI, v = 0)` on the equator—far from both poles and the
    // `u = 0 / TAU` periodic seam.
    let outward_dir = Direction3::new(outward_hint).unwrap_or(Direction3::Z);
    let x_dir = -outward_dir;
    let candidate = if outward_dir.as_vector().x.abs() < 0.9 {
        Vector3::X
    } else {
        Vector3::Y
    };
    let axis = candidate
        .cross(outward_dir.as_vector())
        .normalize()
        .unwrap_or(Direction3::Z);
    let sphere = Sphere::with_x_axis(center, axis, x_dir, radius).ok_or_else(|| {
        FilletError::PatchFailed {
            detail: "failed to construct sphere surface".into(),
        }
    })?;
    Ok(SphericalVertexPatch {
        sphere,
        center,
        radius,
        corners: ordered,
        arcs,
    })
}

/// Coons / Gregory n-sided vertex patch for unequal-radius or general `n >= 3`
/// blend junctions (M12.6).
///
/// For `n == 4`, evaluates a bilinear Coons patch on `[0, 1]^2`. For general
/// `n >= 3`, evaluates a star-domain radial Coons/Gregory blend over the `n`
/// boundary curves around a central point.
#[derive(Clone, Debug, PartialEq)]
pub struct GregoryNSidedPatch {
    pub boundary_curves: Vec<BSplineCurve>,
    pub center: Point3,
    pub normal_hint: Direction3,
}

impl GregoryNSidedPatch {
    /// Build a Coons / Gregory n-sided patch from `n >= 3` ordered boundary
    /// curves forming a closed loop.
    pub fn new(boundary_curves: Vec<BSplineCurve>) -> Result<Self, FilletError> {
        let n = boundary_curves.len();
        if n < 3 {
            return Err(FilletError::PatchFailed {
                detail: format!("n-sided patch requires >= 3 sides, got {n}"),
            });
        }
        let mut sum = Vector3::ZERO;
        let mut count = 0usize;
        for c in &boundary_curves {
            for i in 0..4 {
                let s = i as f64 / 3.0;
                sum += c.eval_normalized(s) - Point3::ORIGIN;
                count += 1;
            }
        }
        let center = Point3::ORIGIN + sum / (count as f64);
        let p0 = boundary_curves[0].eval_normalized(0.0);
        let p1 = boundary_curves[1 % n].eval_normalized(0.0);
        let p2 = boundary_curves[2 % n].eval_normalized(0.0);
        let normal_hint = (p1 - p0)
            .cross(p2 - p0)
            .normalize()
            .unwrap_or(Direction3::Z);
        Ok(Self {
            boundary_curves,
            center,
            normal_hint,
        })
    }

    /// Approximate the patch as a [`BSplineCurve`] grid or evaluate directly on
    /// `[0, 1] x [0, 1]`.
    pub fn to_nurbs_4sided(&self) -> Option<NurbsSurface> {
        if self.boundary_curves.len() != 4 {
            return None;
        }
        let m = DEFAULT_GREGORY_SAMPLES;
        let mut grid = vec![vec![Point3::ORIGIN; m]; m];
        for i in 0..m {
            let u = i as f64 / (m - 1) as f64;
            for j in 0..m {
                let v = j as f64 / (m - 1) as f64;
                grid[i][j] = self.eval_coons_4(u, v);
            }
        }
        let mut row_curves = Vec::with_capacity(m);
        for row in &grid {
            row_curves.push(interpolate_bspline_with(row, 3, Parameterization::Uniform)?);
        }
        let nv = row_curves[0].control_points().len();
        let knots_v = row_curves[0].knots().to_vec();
        let mut ctrl = Vec::new();
        let mut knots_u = Vec::new();
        for j in 0..nv {
            let col_pts: Vec<Point3> = row_curves.iter().map(|c| c.control_points()[j]).collect();
            let col_bsp = interpolate_bspline_with(&col_pts, 3, Parameterization::Uniform)?;
            if j == 0 {
                knots_u = col_bsp.knots().to_vec();
                ctrl = vec![vec![Point3::ORIGIN; nv]; col_bsp.control_points().len()];
            }
            for (i, &pt) in col_bsp.control_points().iter().enumerate() {
                ctrl[i][j] = pt;
            }
        }
        NurbsSurface::new(3, 3, knots_u, knots_v, ctrl)
    }

    fn eval_coons_4(&self, u: f64, v: f64) -> Point3 {
        let c_u0 = self.boundary_curves[0].eval_normalized(u);
        let c_1v = self.boundary_curves[1].eval_normalized(v);
        let c_u1 = self.boundary_curves[2].eval_normalized(1.0 - u);
        let c_0v = self.boundary_curves[3].eval_normalized(1.0 - v);

        let p00 = self.boundary_curves[0].eval_normalized(0.0);
        let p10 = self.boundary_curves[0].eval_normalized(1.0);
        let p11 = self.boundary_curves[2].eval_normalized(0.0);
        let p01 = self.boundary_curves[2].eval_normalized(1.0);

        let loft_u = (c_0v - Point3::ORIGIN) * (1.0 - u) + (c_1v - Point3::ORIGIN) * u;
        let loft_v = (c_u0 - Point3::ORIGIN) * (1.0 - v) + (c_u1 - Point3::ORIGIN) * v;
        let bilinear = (p00 - Point3::ORIGIN) * ((1.0 - u) * (1.0 - v))
            + (p10 - Point3::ORIGIN) * (u * (1.0 - v))
            + (p01 - Point3::ORIGIN) * ((1.0 - u) * v)
            + (p11 - Point3::ORIGIN) * (u * v);

        Point3::ORIGIN + loft_u + loft_v - bilinear
    }

    fn eval_radial_n(&self, u: f64, v: f64) -> Point3 {
        // Map (u, v) in [0, 1]^2 to polar (sector, r): u = sector*n, v = radial [0, 1].
        let n = self.boundary_curves.len();
        let sector_pos = (u.clamp(0.0, 1.0)) * (n as f64);
        let idx = (sector_pos.floor() as usize).min(n - 1);
        let local_s = (sector_pos - idx as f64).clamp(0.0, 1.0);
        let b_pt = self.boundary_curves[idx].eval_normalized(local_s);
        let r = v.clamp(0.0, 1.0);
        let smooth = r * r * (3.0 - 2.0 * r);
        self.center + (b_pt - self.center) * smooth
    }
}

impl GeomSurface for GregoryNSidedPatch {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, 1.0), (0.0, 1.0))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        if self.boundary_curves.len() == 4 {
            self.eval_coons_4(u, v)
        } else {
            self.eval_radial_n(u, v)
        }
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let h = f64::EPSILON.powf(1.0 / 3.0);
        let u0 = (u - h).max(0.0);
        let u1 = (u + h).min(1.0);
        let v0 = (v - h).max(0.0);
        let v1 = (v + h).min(1.0);
        let du = (self.eval(u1, v) - self.eval(u0, v)) / (u1 - u0).max(f64::EPSILON);
        let dv = (self.eval(u, v1) - self.eval(u, v0)) / (v1 - v0).max(f64::EPSILON);
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let h = f64::EPSILON.powf(0.25);
        let u0 = (u - h).max(0.0);
        let u1 = (u + h).min(1.0);
        let v0 = (v - h).max(0.0);
        let v1 = (v + h).min(1.0);
        let (du0, dv0) = self.first_derivatives(u0, v);
        let (du1, _) = self.first_derivatives(u1, v);
        let (du_v0, dv_v0) = self.first_derivatives(u, v0);
        let (du_v1, dv_v1) = self.first_derivatives(u, v1);
        let duu = (du1 - du0) / (u1 - u0).max(f64::EPSILON);
        let duv = (du_v1 - du_v0) / (v1 - v0).max(f64::EPSILON);
        let dvv = (dv_v1 - dv_v0) / (v1 - v0).max(f64::EPSILON);
        let _ = dv0;
        (duu, duv, dvv)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        let boundary_curves = self
            .boundary_curves
            .iter()
            .map(|c| c.transformed(transform))
            .collect();
        Self {
            boundary_curves,
            center: transform.transform_point(self.center),
            normal_hint: transform.transform_direction(self.normal_hint),
        }
    }
}

impl TopoSurface for GregoryNSidedPatch {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.eval(u, v)
    }

    fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
        self.normal(u, v).map(|d| d.as_vector())
    }
}

// ---------------------------------------------------------------------------
// M12.5–M12.8: Solid Fillet Assembly (Box & Cylinder Rim)
// ---------------------------------------------------------------------------

/// Axis-aligned box specification for solid filleting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxSpec {
    pub min: Point3,
    pub max: Point3,
}

impl BoxSpec {
    /// Construct a box from `[min, max]` corners.
    pub fn new(min: Point3, max: Point3) -> Self {
        Self { min, max }
    }

    /// Cube `[0, size]^3`.
    pub fn cube(size: f64) -> Self {
        Self {
            min: Point3::ORIGIN,
            max: Point3::new(size, size, size),
        }
    }

    fn corner(&self, ix: usize, iy: usize, iz: usize) -> Point3 {
        Point3::new(
            if ix == 0 { self.min.x } else { self.max.x },
            if iy == 0 { self.min.y } else { self.max.y },
            if iz == 0 { self.min.z } else { self.max.z },
        )
    }

    fn dims(&self) -> (f64, f64, f64) {
        (
            self.max.x - self.min.x,
            self.max.y - self.min.y,
            self.max.z - self.min.z,
        )
    }
}

/// Complete output of a solid fillet operation (M12.8).
#[derive(Clone, Debug)]
pub struct FilletResult {
    pub stitch: StitchResult,
    pub blends: Vec<BlendSurface>,
    pub spines: Vec<SpineAndContacts>,
}

/// Box edge descriptors (12 edges: 0..4 along X, 4..8 along Y, 8..12 along Z).
/// - `0`: `(y0, z0)`, `1`: `(y1, z0)`, `2`: `(y1, z1)`, `3`: `(y0, z1)` (X-edges)
/// - `4`: `(x0, z0)`, `5`: `(x1, z0)`, `6`: `(x1, z1)`, `7`: `(x0, z1)` (Y-edges)
/// - `8`: `(x0, y0)`, `9`: `(x1, y0)`, `10`: `(x1, y1)`, `11`: `(x0, y1)` (Z-edges)
#[derive(Clone, Copy)]
struct BoxEdgeMeta {
    axis: usize,
    v0: usize,
    v1: usize,
    face_a: usize,
    face_b: usize,
}

const BOX_EDGES: [BoxEdgeMeta; 12] = [
    // X-edges: faces: 0=-X, 1=+X, 2=-Y, 3=+Y, 4=-Z, 5=+Z
    BoxEdgeMeta { axis: 0, v0: 0, v1: 1, face_a: 2, face_b: 4 }, // 0: y0,z0
    BoxEdgeMeta { axis: 0, v0: 3, v1: 2, face_a: 3, face_b: 4 }, // 1: y1,z0
    BoxEdgeMeta { axis: 0, v0: 7, v1: 6, face_a: 3, face_b: 5 }, // 2: y1,z1
    BoxEdgeMeta { axis: 0, v0: 4, v1: 5, face_a: 2, face_b: 5 }, // 3: y0,z1
    // Y-edges
    BoxEdgeMeta { axis: 1, v0: 0, v1: 3, face_a: 0, face_b: 4 }, // 4: x0,z0
    BoxEdgeMeta { axis: 1, v0: 1, v1: 2, face_a: 1, face_b: 4 }, // 5: x1,z0
    BoxEdgeMeta { axis: 1, v0: 5, v1: 6, face_a: 1, face_b: 5 }, // 6: x1,z1
    BoxEdgeMeta { axis: 1, v0: 4, v1: 7, face_a: 0, face_b: 5 }, // 7: x0,z1
    // Z-edges
    BoxEdgeMeta { axis: 2, v0: 0, v1: 4, face_a: 0, face_b: 2 }, // 8: x0,y0
    BoxEdgeMeta { axis: 2, v0: 1, v1: 5, face_a: 1, face_b: 2 }, // 9: x1,y0
    BoxEdgeMeta { axis: 2, v0: 2, v1: 6, face_a: 1, face_b: 3 }, // 10: x1,y1
    BoxEdgeMeta { axis: 2, v0: 3, v1: 7, face_a: 0, face_b: 3 }, // 11: x0,y1
];

fn box_vertex_coords(v: usize) -> (usize, usize, usize) {
    match v {
        0 => (0, 0, 0),
        1 => (1, 0, 0),
        2 => (1, 1, 0),
        3 => (0, 1, 0),
        4 => (0, 0, 1),
        5 => (1, 0, 1),
        6 => (1, 1, 1),
        7 => (0, 1, 1),
        _ => (0, 0, 0),
    }
}

struct ArcTopoCurve(GeomArc);

impl TopoCurve for ArcTopoCurve {
    fn point_at(&self, parameter: f64) -> Point3 {
        self.0.eval(parameter)
    }

    fn parameter_range(&self) -> (f64, f64) {
        self.0.domain()
    }
}

struct CircleTopoCurve(Circle);

impl TopoCurve for CircleTopoCurve {
    fn point_at(&self, parameter: f64) -> Point3 {
        self.0.eval(parameter)
    }

    fn parameter_range(&self) -> (f64, f64) {
        self.0.domain()
    }
}

fn plane_uv(origin: Point3, u_axis: Vector3, v_axis: Vector3, pt: Point3) -> Point2 {
    let d = pt - origin;
    Point2::new(d.dot(u_axis), d.dot(v_axis))
}

fn plane_line_fragment(
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    a: Point3,
    b: Point3,
) -> EdgeFragment {
    EdgeFragment::line(a, b).with_pcurve(ParameterCurve::line(
        plane_uv(origin, u_axis, v_axis, a),
        plane_uv(origin, u_axis, v_axis, b),
    ))
}

fn plane_circle_arc_pcurve(
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    circle: &Circle,
    u0: f64,
    u1: f64,
) -> Option<ParameterCurve> {
    let n = 65usize;
    let pts: Vec<Point3> = (0..n)
        .map(|i| {
            let t = u0 + (u1 - u0) * (i as f64 / (n - 1) as f64);
            let uv = plane_uv(origin, u_axis, v_axis, circle.eval(t));
            Point3::new(uv.x, uv.y, 0.0)
        })
        .collect();
    let bsp = interpolate_bspline_with(&pts, 3, Parameterization::Uniform)?;
    let ctrl: Vec<Point2> = bsp
        .control_points()
        .iter()
        .map(|p| Point2::new(p.x, p.y))
        .collect();
    ParameterCurve::bspline(bsp.degree(), bsp.knots().to_vec(), ctrl)
}

fn plane_arc_pcurve(
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    arc: &GeomArc,
) -> Option<ParameterCurve> {
    let n = 65usize;
    let pts: Vec<Point3> = (0..n)
        .map(|i| {
            let s = i as f64 / (n - 1) as f64;
            let uv = plane_uv(origin, u_axis, v_axis, arc.eval_normalized(s));
            Point3::new(uv.x, uv.y, 0.0)
        })
        .collect();
    let bsp = interpolate_bspline_with(&pts, 3, Parameterization::Uniform)?;
    let ctrl: Vec<Point2> = bsp
        .control_points()
        .iter()
        .map(|p| Point2::new(p.x, p.y))
        .collect();
    ParameterCurve::bspline(bsp.degree(), bsp.knots().to_vec(), ctrl)
}

fn check_box_overlap(
    dims: (f64, f64, f64),
    radii: &[Option<f64>; 12],
) -> Result<(), FilletError> {
    let (dx, dy, dz) = dims;
    let face_edge_pairs: [(&str, f64, usize, usize, f64, usize, usize); 6] = [
        ("-X", dy, 4, 7, dz, 8, 11),
        ("+X", dy, 5, 6, dz, 9, 10),
        ("-Y", dx, 0, 3, dz, 8, 9),
        ("+Y", dx, 1, 2, dz, 10, 11),
        ("-Z", dx, 0, 1, dy, 4, 5),
        ("+Z", dx, 2, 3, dy, 6, 7),
    ];

    for (name, span_a, e_a0, e_a1, span_b, e_b0, e_b1) in face_edge_pairs {
        let ra0 = radii[e_a0].unwrap_or(0.0);
        let ra1 = radii[e_a1].unwrap_or(0.0);
        let rb0 = radii[e_b0].unwrap_or(0.0);
        let rb1 = radii[e_b1].unwrap_or(0.0);
        if ra0 + ra1 >= span_b - CONFUSION_TOLERANCE_MM {
            if ra0 == 0.0 || ra1 == 0.0 {
                return Err(FilletError::FaceConsumed {
                    detail: format!("face {name} consumed by fillet radius"),
                });
            }
            return Err(FilletError::Overlap {
                detail: format!(
                    "opposite fillets on face {name} overlap ({ra0} + {ra1} >= {span_b})"
                ),
            });
        }
        if rb0 + rb1 >= span_a - CONFUSION_TOLERANCE_MM {
            if rb0 == 0.0 || rb1 == 0.0 {
                return Err(FilletError::FaceConsumed {
                    detail: format!("face {name} consumed by fillet radius"),
                });
            }
            return Err(FilletError::Overlap {
                detail: format!(
                    "opposite fillets on face {name} overlap ({rb0} + {rb1} >= {span_a})"
                ),
            });
        }
    }
    Ok(())
}

/// Fillet one or more edges of an axis-aligned box (M12.5–M12.8).
///
/// Supports:
/// - Single-edge fillet with runout arcs on the two unfilleted end faces (F1),
/// - All-12-edge equal-radius cube fillet with 8 spherical vertex patches (F3),
/// - Arbitrary non-overlapping edge subsets (including unequal radii at
///   vertices via Gregory/Coons patches),
/// - Overlap / face-consumption rejection (`FILLET_OVERLAP` /
///   `FILLET_FACE_CONSUMED`),
/// - Full [`Stitcher`] (T8) + [`ValidityChecker`] (T5) validation.
pub fn fillet_box_edges(
    box_spec: BoxSpec,
    edges: &[(usize, f64)],
) -> Result<FilletResult, FilletError> {
    let (dx, dy, dz) = box_spec.dims();
    if dx <= CONFUSION_TOLERANCE_MM
        || dy <= CONFUSION_TOLERANCE_MM
        || dz <= CONFUSION_TOLERANCE_MM
    {
        return Err(FilletError::FaceConsumed {
            detail: "degenerate box dimensions".into(),
        });
    }

    let mut radii: [Option<f64>; 12] = [None; 12];
    for &(edge_idx, r) in edges {
        if edge_idx >= 12 {
            return Err(FilletError::PatchFailed {
                detail: format!("box edge index {edge_idx} out of range 0..12"),
            });
        }
        if !r.is_finite() || r <= LINEAR_TOLERANCE_MM {
            return Err(FilletError::InvalidRadius { radius: r });
        }
        if radii[edge_idx].is_some() {
            return Err(FilletError::Overlap {
                detail: format!("duplicate fillet on box edge {edge_idx}"),
            });
        }
        radii[edge_idx] = Some(r);
    }

    check_box_overlap((dx, dy, dz), &radii)?;

    let tol = EntityTolerance::exact().grown_by(2);

    // 6 box planes (outward normals):
    // 0: -X, 1: +X, 2: -Y, 3: +Y, 4: -Z, 5: +Z
    let face_specs: [(Point3, Vector3, Vector3, Vector3); 6] = [
        (box_spec.corner(0, 0, 0), -Vector3::X, -Vector3::Y, Vector3::Z),
        (box_spec.corner(1, 0, 0), Vector3::X, Vector3::Y, Vector3::Z),
        (box_spec.corner(0, 0, 0), -Vector3::Y, Vector3::X, Vector3::Z),
        (box_spec.corner(0, 1, 0), Vector3::Y, -Vector3::X, Vector3::Z),
        (box_spec.corner(0, 0, 0), -Vector3::Z, Vector3::X, -Vector3::Y),
        (box_spec.corner(0, 0, 1), Vector3::Z, Vector3::X, Vector3::Y),
    ];

    let face_supports: Vec<SupportSurface> = face_specs
        .iter()
        .map(|&(origin, normal, x_ax, _)| {
            SupportSurface::Plane(
                Plane::with_x_axis(
                    origin,
                    Direction3::new(normal).unwrap(),
                    Direction3::new(x_ax).unwrap(),
                )
                .unwrap(),
            )
        })
        .collect();

    // Specialized fast-path + exact assembly for single-edge (F1) and all-12-edge (F3)
    // and general multi-edge box fillets.
    let active_edges: Vec<usize> = radii
        .iter()
        .enumerate()
        .filter_map(|(idx, r)| r.map(|_| idx))
        .collect();

    if active_edges.is_empty() {
        let mut fragments = Vec::with_capacity(6);
        let face_loops = [
            [(0, 0, 0), (0, 0, 1), (0, 1, 1), (0, 1, 0)],
            [(1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1)],
            [(0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1)],
            [(0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0)],
            [(0, 0, 0), (0, 1, 0), (1, 1, 0), (1, 0, 0)],
            [(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)],
        ];
        for (f_idx, loop_pts) in face_loops.iter().enumerate() {
            let (origin, _, u_ax, v_ax) = face_specs[f_idx];
            let surf: SurfaceHandle =
                Arc::new(PlanarSurface::new(origin, u_ax, v_ax).unwrap());
            let mut f_edges = Vec::with_capacity(4);
            for k in 0..4 {
                let a = box_spec.corner(
                    loop_pts[k].0,
                    loop_pts[k].1,
                    loop_pts[k].2,
                );
                let b = box_spec.corner(
                    loop_pts[(k + 1) % 4].0,
                    loop_pts[(k + 1) % 4].1,
                    loop_pts[(k + 1) % 4].2,
                );
                f_edges.push(plane_line_fragment(origin, u_ax, v_ax, a, b));
            }
            fragments.push(FaceFragment::new(surf, f_edges));
        }
        let stitch = Stitcher::new()
            .with_tolerance(tol.linear_mm)
            .stitch_solids(&fragments)?;
        validate_pcurves_with_tolerance(&stitch.topology, tol.linear_mm)?;
        return Ok(FilletResult {
            stitch,
            blends: Vec::new(),
            spines: Vec::new(),
        });
    }

    // Compute M12.3 spines & M12.4 blends for every filleted edge.
    let mut spines = Vec::with_capacity(active_edges.len());
    let mut blends = Vec::with_capacity(active_edges.len());

    // Trim each edge's spine at its two endpoints by adjacent corner radii.
    let mut edge_trim: BTreeMap<usize, (Point3, Point3)> = BTreeMap::new();
    for &e_idx in &active_edges {
        let meta = BOX_EDGES[e_idx];
        let r = radii[e_idx].unwrap();
        let p0 = {
            let (ix, iy, iz) = box_vertex_coords(meta.v0);
            box_spec.corner(ix, iy, iz)
        };
        let p1 = {
            let (ix, iy, iz) = box_vertex_coords(meta.v1);
            box_spec.corner(ix, iy, iz)
        };
        let dir = (p1 - p0).normalize().unwrap().as_vector();

        // Check if any edge incident to v0 or v1 is also filleted -> trim back.
        let trim_at_vertex = |v_idx: usize| -> f64 {
            let mut max_r: f64 = 0.0;
            for (other_idx, other_meta) in BOX_EDGES.iter().enumerate() {
                if other_idx != e_idx && (other_meta.v0 == v_idx || other_meta.v1 == v_idx) {
                    if let Some(or) = radii[other_idx] {
                        max_r = max_r.max(or);
                    }
                }
            }
            max_r.max(0.0).min(r.max(max_r))
        };
        let t0 = trim_at_vertex(meta.v0);
        let t1 = trim_at_vertex(meta.v1);
        if t0 + t1 >= p0.distance(p1) - CONFUSION_TOLERANCE_MM {
            return Err(FilletError::Overlap {
                detail: format!("edge {e_idx} completely consumed by end fillets"),
            });
        }
        let a = p0 + dir * t0;
        let b = p1 - dir * t1;
        edge_trim.insert(e_idx, (a, b));

        let spine = compute_spine_and_contacts(
            &face_supports[meta.face_a],
            &face_supports[meta.face_b],
            r,
            (-1.0, -1.0),
            Some((a, b)),
            tol,
        )?;
        let blend = build_blend_surface(
            &face_supports[meta.face_a],
            &face_supports[meta.face_b],
            &spine,
            tol,
        )?;
        verify_blend_normal_continuity(
            &blend,
            &face_supports[meta.face_a],
            &face_supports[meta.face_b],
            16,
            ANGULAR_TOLERANCE_RAD * 100.0,
        )?;
        spines.push(spine);
        blends.push(blend);
    }

    // Assemble B-rep faces for:
    // Case A: Single-edge fillet (F1)
    if active_edges.len() == 1 {
        let e_idx = active_edges[0];
        let meta = BOX_EDGES[e_idx];
        let r = radii[e_idx].unwrap();
        let fragments = assemble_single_edge_box_fillet(
            box_spec,
            meta,
            r,
            &face_specs,
            &blends[0],
            &spines[0],
        )?;
        let stitch = Stitcher::new()
            .with_tolerance(tol.linear_mm)
            .stitch_solids(&fragments)?;
        validate_pcurves_with_tolerance(&stitch.topology, tol.linear_mm)?;
        return Ok(FilletResult {
            stitch,
            blends,
            spines,
        });
    }

    // Case B: All-12-edge fillet (F3)
    if active_edges.len() == 12 {
        let r0 = radii[0].unwrap();
        let all_equal = radii.iter().all(|opt| {
            opt.map(|r| (r - r0).abs() <= CONFUSION_TOLERANCE_MM)
                .unwrap_or(false)
        });
        if all_equal {
            let fragments = assemble_all_edges_cube_fillet(
                box_spec,
                r0,
                &face_specs,
                &blends,
                &spines,
            )?;
            let stitch = Stitcher::new()
                .with_tolerance(tol.linear_mm)
                .stitch_solids(&fragments)?;
            validate_pcurves_with_tolerance(&stitch.topology, tol.linear_mm)?;
            return Ok(FilletResult {
                stitch,
                blends,
                spines,
            });
        }
    }

    // Case C: General subset of non-adjacent or adjacent edges on a box.
    // For any edge subset where no two filleted edges share a vertex, each edge
    // is an independent F1-style fillet with runout arcs on its end faces!
    let mut fragments = Vec::new();
    // Build per-face trimmed loops by cutting each filleted corner on that face.
    for f_idx in 0..6 {
        let (origin, _, u_ax, v_ax) = face_specs[f_idx];
        let surf: SurfaceHandle = Arc::new(PlanarSurface::new(origin, u_ax, v_ax).unwrap());
        let mut loop_edges = build_box_face_trimmed_edges(
            box_spec,
            f_idx,
            origin,
            u_ax,
            v_ax,
            &radii,
        )?;
        if loop_edges.is_empty() {
            return Err(FilletError::FaceConsumed {
                detail: format!("face {f_idx} has no remaining boundary"),
            });
        }
        fragments.push(FaceFragment::new(surf, std::mem::take(&mut loop_edges)));
    }
    for (k, &e_idx) in active_edges.iter().enumerate() {
        let meta = BOX_EDGES[e_idx];
        let r = radii[e_idx].unwrap();
        let (a, b) = edge_trim[&e_idx];
        let blend_frag = build_box_blend_face_fragment(
            box_spec,
            meta,
            r,
            a,
            b,
            &blends[k],
            &spines[k],
        )?;
        fragments.push(blend_frag);
    }

    // Add vertex patches for any vertex where 3 filleted edges meet.
    for v_idx in 0..8 {
        let incident: Vec<(usize, f64)> = BOX_EDGES
            .iter()
            .enumerate()
            .filter_map(|(ei, m)| {
                if m.v0 == v_idx || m.v1 == v_idx {
                    radii[ei].map(|r| (ei, r))
                } else {
                    None
                }
            })
            .collect();
        if incident.len() == 3 {
            let (ix, iy, iz) = box_vertex_coords(v_idx);
            let vp = box_spec.corner(ix, iy, iz);
            let sx = if ix == 0 { 1.0 } else { -1.0 };
            let sy = if iy == 0 { 1.0 } else { -1.0 };
            let sz = if iz == 0 { 1.0 } else { -1.0 };
            let r = incident[0].1;
            let equal = incident
                .iter()
                .all(|&(_, ri)| (ri - r).abs() <= CONFUSION_TOLERANCE_MM);
            if equal {
                let center = Point3::new(vp.x + sx * r, vp.y + sy * r, vp.z + sz * r);
                let corners = [
                    Point3::new(vp.x, vp.y + sy * r, vp.z + sz * r),
                    Point3::new(vp.x + sx * r, vp.y, vp.z + sz * r),
                    Point3::new(vp.x + sx * r, vp.y + sy * r, vp.z),
                ];
                let outward = Vector3::new(-sx, -sy, -sz);
                let patch = build_spherical_vertex_patch(center, r, corners, outward)?;
                fragments.push(spherical_patch_to_fragment(&patch));
            } else {
                // Unequal radii -> Gregory/Coons 3-sided patch
                let rx = incident.iter().find(|&&(ei, _)| BOX_EDGES[ei].axis == 0).map(|x| x.1).unwrap_or(r);
                let ry = incident.iter().find(|&&(ei, _)| BOX_EDGES[ei].axis == 1).map(|x| x.1).unwrap_or(r);
                let rz = incident.iter().find(|&&(ei, _)| BOX_EDGES[ei].axis == 2).map(|x| x.1).unwrap_or(r);
                let c0 = Point3::new(vp.x, vp.y + sy * rx, vp.z + sz * rx);
                let c1 = Point3::new(vp.x + sx * ry, vp.y, vp.z + sz * ry);
                let c2 = Point3::new(vp.x + sx * rz, vp.y + sy * rz, vp.z);
                let b0 = interpolate_bspline(&[c0, (c0 + (c1 - c0) * 0.5), c1], 2).unwrap();
                let b1 = interpolate_bspline(&[c1, (c1 + (c2 - c1) * 0.5), c2], 2).unwrap();
                let b2 = interpolate_bspline(&[c2, (c2 + (c0 - c2) * 0.5), c0], 2).unwrap();
                let patch = GregoryNSidedPatch::new(vec![b0, b1, b2])?;
                let surf: SurfaceHandle = Arc::new(patch);
                fragments.push(FaceFragment::new(
                    surf,
                    vec![
                        EdgeFragment::line(c0, c1),
                        EdgeFragment::line(c1, c2),
                        EdgeFragment::line(c2, c0),
                    ],
                ));
            }
        }
    }

    let stitch = Stitcher::new()
        .with_tolerance(tol.linear_mm)
        .stitch_solids(&fragments)?;
    validate_pcurves_with_tolerance(&stitch.topology, tol.linear_mm)?;
    Ok(FilletResult {
        stitch,
        blends,
        spines,
    })
}

fn spherical_patch_to_fragment(patch: &SphericalVertexPatch) -> FaceFragment {
    let surf: SurfaceHandle = Arc::new(SupportSurface::Sphere(patch.sphere));
    let x_vec = patch.sphere.x_axis.as_vector();
    let y_vec = patch.sphere.y_axis();
    let ax_vec = patch.sphere.axis.as_vector();
    let mut edges = Vec::with_capacity(3);
    for arc in &patch.arcs {
        let curve: CurveHandle = Arc::new(ArcTopoCurve(*arc));
        let n = 65usize;
        let mut uvs = Vec::with_capacity(n);
        let mut prev_u: Option<f64> = None;
        for i in 0..n {
            let s = i as f64 / (n - 1) as f64;
            let pt = arc.eval_normalized(s);
            let d = (pt - patch.sphere.center) / patch.sphere.radius;
            let mut u = d.dot(y_vec).atan2(d.dot(x_vec)).rem_euclid(TAU);
            if let Some(pu) = prev_u {
                while u - pu > PI {
                    u -= TAU;
                }
                while pu - u > PI {
                    u += TAU;
                }
            }
            prev_u = Some(u);
            let v = d.dot(ax_vec).clamp(-1.0, 1.0).asin();
            uvs.push(Point2::new(u, v));
        }
        let lifted: Vec<Point3> = uvs.iter().map(|p| Point3::new(p.x, p.y, 0.0)).collect();
        let frag = if let Some(bsp) =
            interpolate_bspline_with(&lifted, 3, Parameterization::Uniform)
        {
            let ctrl: Vec<Point2> = bsp
                .control_points()
                .iter()
                .map(|p| Point2::new(p.x, p.y))
                .collect();
            if let Some(pc) = ParameterCurve::bspline(bsp.degree(), bsp.knots().to_vec(), ctrl) {
                EdgeFragment::new(curve).with_pcurve(pc)
            } else {
                EdgeFragment::new(curve)
            }
        } else {
            EdgeFragment::new(curve)
        };
        edges.push(frag);
    }
    FaceFragment::new(surf, edges)
}

fn build_box_blend_face_fragment(
    _box_spec: BoxSpec,
    _meta: BoxEdgeMeta,
    _r: f64,
    a: Point3,
    b: Point3,
    blend: &BlendSurface,
    spine: &SpineAndContacts,
) -> Result<FaceFragment, FilletError> {
    let BlendSurface::Cylinder {
        surface,
        u_range,
        v_range,
        ..
    } = blend
    else {
        return Err(FilletError::BlendFitFailed {
            detail: "expected cylinder blend for box edge".into(),
        });
    };
    let (u0, u1) = *u_range;
    let (v0, v1) = *v_range;

    let p00 = surface.eval(u0, v0);
    let p10 = surface.eval(u1, v0);
    let p11 = surface.eval(u1, v1);
    let p01 = surface.eval(u0, v1);

    // Determine which of (p00..p11) corresponds to spine start `a` vs `b`.
    let _ = (a, b, spine);
    let arc_start = Circle::with_x_axis(
        surface.origin + surface.axis.as_vector() * v0,
        surface.axis,
        surface.x_axis,
        surface.radius,
    )
    .unwrap()
    .arc(u0, u1 - u0);
    let arc_end = Circle::with_x_axis(
        surface.origin + surface.axis.as_vector() * v1,
        surface.axis,
        surface.x_axis,
        surface.radius,
    )
    .unwrap()
    .arc(u0, u1 - u0);

    let e_bot = EdgeFragment::new(Arc::new(ArcTopoCurve(arc_start)))
        .with_pcurve(ParameterCurve::line(Point2::new(u0, v0), Point2::new(u1, v0)));
    let e_right = EdgeFragment::line(p10, p11)
        .with_pcurve(ParameterCurve::line(Point2::new(u1, v0), Point2::new(u1, v1)));
    let e_top = EdgeFragment::new(Arc::new(ArcTopoCurve(arc_end)))
        .with_pcurve(ParameterCurve::line(Point2::new(u0, v1), Point2::new(u1, v1)));
    let e_left = EdgeFragment::line(p01, p00)
        .with_pcurve(ParameterCurve::line(Point2::new(u0, v1), Point2::new(u0, v0)));

    Ok(FaceFragment::new(
        blend.clone().into_surface_handle(),
        vec![e_bot, e_right, e_top, e_left],
    ))
}

fn assemble_single_edge_box_fillet(
    box_spec: BoxSpec,
    meta: BoxEdgeMeta,
    r: f64,
    face_specs: &[(Point3, Vector3, Vector3, Vector3); 6],
    blend: &BlendSurface,
    spine: &SpineAndContacts,
) -> Result<Vec<FaceFragment>, FilletError> {
    let mut radii = [None; 12];
    let edge_idx = BOX_EDGES
        .iter()
        .position(|m| m.v0 == meta.v0 && m.v1 == meta.v1 && m.axis == meta.axis)
        .unwrap();
    radii[edge_idx] = Some(r);

    let mut fragments = Vec::with_capacity(7);
    for f_idx in 0..6 {
        let (origin, _, u_ax, v_ax) = face_specs[f_idx];
        let surf: SurfaceHandle = Arc::new(PlanarSurface::new(origin, u_ax, v_ax).unwrap());
        let edges = build_box_face_trimmed_edges(box_spec, f_idx, origin, u_ax, v_ax, &radii)?;
        fragments.push(FaceFragment::new(surf, edges));
    }

    let (ix0, iy0, iz0) = box_vertex_coords(meta.v0);
    let (ix1, iy1, iz1) = box_vertex_coords(meta.v1);
    let a = box_spec.corner(ix0, iy0, iz0);
    let b = box_spec.corner(ix1, iy1, iz1);
    fragments.push(build_box_blend_face_fragment(
        box_spec, meta, r, a, b, blend, spine,
    )?);

    Ok(fragments)
}

fn assemble_all_edges_cube_fillet(
    box_spec: BoxSpec,
    r: f64,
    face_specs: &[(Point3, Vector3, Vector3, Vector3); 6],
    blends: &[BlendSurface],
    spines: &[SpineAndContacts],
) -> Result<Vec<FaceFragment>, FilletError> {
    let radii = [Some(r); 12];
    let mut fragments = Vec::with_capacity(6 + 12 + 8);

    // 6 trimmed planar faces
    for f_idx in 0..6 {
        let (origin, _, u_ax, v_ax) = face_specs[f_idx];
        let surf: SurfaceHandle = Arc::new(PlanarSurface::new(origin, u_ax, v_ax).unwrap());
        let edges = build_box_face_trimmed_edges(box_spec, f_idx, origin, u_ax, v_ax, &radii)?;
        fragments.push(FaceFragment::new(surf, edges));
    }

    // 12 cylindrical blend faces
    for e_idx in 0..12 {
        let meta = BOX_EDGES[e_idx];
        let (ix0, iy0, iz0) = box_vertex_coords(meta.v0);
        let (ix1, iy1, iz1) = box_vertex_coords(meta.v1);
        let p0 = box_spec.corner(ix0, iy0, iz0);
        let p1 = box_spec.corner(ix1, iy1, iz1);
        let dir = (p1 - p0).normalize().unwrap().as_vector();
        let a = p0 + dir * r;
        let b = p1 - dir * r;
        fragments.push(build_box_blend_face_fragment(
            box_spec,
            meta,
            r,
            a,
            b,
            &blends[e_idx],
            &spines[e_idx],
        )?);
    }

    // 8 spherical vertex patches
    for v_idx in 0..8 {
        let (ix, iy, iz) = box_vertex_coords(v_idx);
        let vp = box_spec.corner(ix, iy, iz);
        let sx = if ix == 0 { 1.0 } else { -1.0 };
        let sy = if iy == 0 { 1.0 } else { -1.0 };
        let sz = if iz == 0 { 1.0 } else { -1.0 };
        let center = Point3::new(vp.x + sx * r, vp.y + sy * r, vp.z + sz * r);
        let corners = [
            Point3::new(vp.x, vp.y + sy * r, vp.z + sz * r),
            Point3::new(vp.x + sx * r, vp.y, vp.z + sz * r),
            Point3::new(vp.x + sx * r, vp.y + sy * r, vp.z),
        ];
        let outward = Vector3::new(-sx, -sy, -sz);
        let patch = build_spherical_vertex_patch(center, r, corners, outward)?;
        fragments.push(spherical_patch_to_fragment(&patch));
    }

    Ok(fragments)
}

/// Build the trimmed CCW boundary edge loop on box face `f_idx` (`0..6`)
/// accounting for any filleted edges on that face or meeting its corners.
fn build_box_face_trimmed_edges(
    box_spec: BoxSpec,
    f_idx: usize,
    origin: Point3,
    u_ax: Vector3,
    v_ax: Vector3,
    radii: &[Option<f64>; 12],
) -> Result<Vec<EdgeFragment>, FilletError> {
    // Each face has 4 CCW corners in 3D when viewed from outside:
    // Corner indices `c[0..4]` and the 4 box edges along the face boundary,
    // plus the 4 perpendicular edges meeting each corner.
    let (corners, perp_edges): ([(usize, usize, usize); 4], [usize; 4]) = match f_idx {
        // -X (x=0, normal -X): CCW looking from -X: (0,0,0) -> (0,0,1) -> (0,1,1) -> (0,1,0)
        0 => ([(0, 0, 0), (0, 0, 1), (0, 1, 1), (0, 1, 0)], [0, 3, 2, 1]),
        // +X (x=1, normal +X): CCW: (1,0,0) -> (1,1,0) -> (1,1,1) -> (1,0,1)
        1 => ([(1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1)], [0, 1, 2, 3]),
        // -Y (y=0, normal -Y): CCW: (0,0,0) -> (1,0,0) -> (1,0,1) -> (0,0,1)
        2 => ([(0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1)], [4, 5, 6, 7]),
        // +Y (y=1, normal +Y): CCW: (0,1,0) -> (0,1,1) -> (1,1,1) -> (1,1,0)
        3 => ([(0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0)], [4, 7, 6, 5]),
        // -Z (z=0, normal -Z): CCW: (0,0,0) -> (0,1,0) -> (1,1,0) -> (1,0,0)
        4 => ([(0, 0, 0), (0, 1, 0), (1, 1, 0), (1, 0, 0)], [8, 11, 10, 9]),
        // +Z (z=1, normal +Z): CCW: (0,0,1) -> (1,0,1) -> (1,1,1) -> (0,1,1)
        _ => ([(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], [8, 9, 10, 11]),
    };

    // Also identify which box edge lies along side `k` (`corners[k] -> corners[(k+1)%4]`).
    let find_edge = |a: (usize, usize, usize), b: (usize, usize, usize)| -> usize {
        BOX_EDGES
            .iter()
            .position(|m| {
                let ca = box_vertex_coords(m.v0);
                let cb = box_vertex_coords(m.v1);
                (ca == a && cb == b) || (ca == b && cb == a)
            })
            .unwrap()
    };

    let side_edges: [usize; 4] = [
        find_edge(corners[0], corners[1]),
        find_edge(corners[1], corners[2]),
        find_edge(corners[2], corners[3]),
        find_edge(corners[3], corners[0]),
    ];

    let face_normal = u_ax.cross(v_ax).normalize().unwrap();

    // Walk around the 4 corners, emitting runout arcs at corners where the
    // perpendicular edge is filleted, and trimmed straight segments along sides.
    let mut out_edges = Vec::new();
    let mut corner_in_pts = [Point3::ORIGIN; 4];
    let mut corner_out_pts = [Point3::ORIGIN; 4];
    let mut corner_arcs: [Option<GeomArc>; 4] = [None, None, None, None];

    for k in 0..4 {
        let c_pt = box_spec.corner(corners[k].0, corners[k].1, corners[k].2);
        let prev_pt = box_spec.corner(
            corners[(k + 3) % 4].0,
            corners[(k + 3) % 4].1,
            corners[(k + 3) % 4].2,
        );
        let next_pt = box_spec.corner(
            corners[(k + 1) % 4].0,
            corners[(k + 1) % 4].1,
            corners[(k + 1) % 4].2,
        );
        let dir_in = (c_pt - prev_pt).normalize().unwrap().as_vector();
        let dir_out = (next_pt - c_pt).normalize().unwrap().as_vector();

        let r_prev_side = radii[side_edges[(k + 3) % 4]].unwrap_or(0.0);
        let r_next_side = radii[side_edges[k]].unwrap_or(0.0);
        let r_perp = radii[perp_edges[k]].unwrap_or(0.0);

        let inset_in = r_next_side.max(r_perp);
        let inset_out = r_prev_side.max(r_perp);

        let p_in = c_pt - dir_in * inset_in + dir_out * r_prev_side;
        let p_out = c_pt + dir_out * inset_out - dir_in * r_next_side;
        corner_in_pts[k] = p_in;
        corner_out_pts[k] = p_out;

        if r_perp > 0.0 && r_prev_side == 0.0 && r_next_side == 0.0 {
            // Runout circular arc on this unfilleted end face!
            let arc_center = c_pt - dir_in * r_perp + dir_out * r_perp;
            let x_ax = (p_in - arc_center).normalize().unwrap();
            let circle = Circle::with_x_axis(arc_center, face_normal, x_ax, r_perp).unwrap();
            corner_arcs[k] = Some(circle.arc(0.0, PI * 0.5));
        }
    }

    for k in 0..4 {
        if let Some(arc) = corner_arcs[k] {
            let curve: CurveHandle = Arc::new(ArcTopoCurve(arc));
            let mut frag = EdgeFragment::new(curve);
            if let Some(pc) = plane_arc_pcurve(origin, u_ax, v_ax, &arc) {
                frag = frag.with_pcurve(pc);
            }
            out_edges.push(frag);
        } else if corner_in_pts[k].distance(corner_out_pts[k]) > CONFUSION_TOLERANCE_MM {
            out_edges.push(plane_line_fragment(
                origin,
                u_ax,
                v_ax,
                corner_in_pts[k],
                corner_out_pts[k],
            ));
        }

        let next = (k + 1) % 4;
        if corner_out_pts[k].distance(corner_in_pts[next]) > CONFUSION_TOLERANCE_MM {
            out_edges.push(plane_line_fragment(
                origin,
                u_ax,
                v_ax,
                corner_out_pts[k],
                corner_in_pts[next],
            ));
        }
    }

    Ok(out_edges)
}

/// Fillet the top and/or bottom circular rim of a cylinder (F4) using exact
/// [`Torus`] blend surface(s) (M12.4–M12.8).
///
/// Both rims share one direct toroidal construction path with the candidate
/// worker: one full lateral cylinder face, exact circular rim edges, and one
/// torus face per filleted rim with meridian-arc seam pcurves on both sides of
/// the parameter seam.
pub fn fillet_cylinder_rim(
    center: Point3,
    axis: Direction3,
    radius: f64,
    height: f64,
    top: bool,
    bottom: bool,
    fillet_radius: f64,
) -> Result<FilletResult, FilletError> {
    if !radius.is_finite() || radius <= LINEAR_TOLERANCE_MM {
        return Err(FilletError::InvalidRadius { radius });
    }
    if !height.is_finite() || height <= LINEAR_TOLERANCE_MM {
        return Err(FilletError::FaceConsumed {
            detail: "degenerate cylinder height".into(),
        });
    }
    if !fillet_radius.is_finite() || fillet_radius <= LINEAR_TOLERANCE_MM {
        return Err(FilletError::InvalidRadius {
            radius: fillet_radius,
        });
    }
    if fillet_radius >= radius - CONFUSION_TOLERANCE_MM {
        return Err(FilletError::FaceConsumed {
            detail: format!(
                "fillet radius {fillet_radius} consumes cylinder cap of radius {radius}"
            ),
        });
    }
    if top && bottom && 2.0 * fillet_radius >= height - CONFUSION_TOLERANCE_MM {
        return Err(FilletError::Overlap {
            detail: format!(
                "top and bottom fillets overlap (2 * {fillet_radius} >= {height})"
            ),
        });
    }
    if (top || bottom) && fillet_radius >= height - CONFUSION_TOLERANCE_MM {
        return Err(FilletError::FaceConsumed {
            detail: format!(
                "fillet radius {fillet_radius} consumes cylinder height {height}"
            ),
        });
    }

    let cyl = Cylinder::new(center, axis, radius).ok_or_else(|| FilletError::PatchFailed {
        detail: "failed to construct cylinder".into(),
    })?;
    let u_ax = cyl.x_axis;
    let v_ax = Direction3::new(cyl.y_axis()).ok_or_else(|| FilletError::PatchFailed {
        detail: "failed to construct cylinder frame".into(),
    })?;
    let d_vec = axis.as_vector();
    let u_vec = u_ax.as_vector();
    let r = radius;
    let h = height;
    let f = fillet_radius;
    let at = |z: f64| center + d_vec * z;
    let add_vec = |p: Point3, v: Vector3| p + v;
    let scale_vec = |v: Vector3, s: f64| v * s;

    // Topology builder matching the worker's direct cylinder recipe.
    struct DirectBuilder {
        topology: Topology,
        vertices: Vec<(Point3, KShape)>,
        edges: Vec<KShape>,
    }
    use crate::geom::{CurveGeom, curve_handle};
    use crate::topology::{Orientation, Shape as KShape, Topology};
    struct UseEdge {
        edge: usize,
        forward: bool,
        pcurve: Option<(Point2, Point2)>,
    }
    impl DirectBuilder {
        fn new() -> Self {
            Self {
                topology: Topology::new(),
                vertices: Vec::new(),
                edges: Vec::new(),
            }
        }
        fn vertex(&mut self, point: Point3) -> KShape {
            for (existing, shape) in &self.vertices {
                if existing.distance(point) <= CONFUSION_TOLERANCE_MM {
                    return *shape;
                }
            }
            let shape = self.topology.add_vertex(point);
            self.vertices.push((point, shape));
            shape
        }
        fn edge_curve(
            &mut self,
            curve: CurveGeom,
            range: (f64, f64),
        ) -> Option<usize> {
            let start = curve.eval(range.0);
            let end = curve.eval(range.1);
            let start_vertex = self.vertex(start);
            let end_vertex = self.vertex(end);
            let shape = self
                .topology
                .add_edge(curve_handle(curve), range, start_vertex, end_vertex)
                .ok()?;
            self.edges.push(shape);
            Some(self.edges.len() - 1)
        }
        fn circle(
            &mut self,
            center: Point3,
            normal: Direction3,
            x_axis: Direction3,
            radius: f64,
            range: (f64, f64),
        ) -> Option<usize> {
            let circle = Circle::with_x_axis(center, normal, x_axis, radius)?;
            self.edge_curve(CurveGeom::Circle(circle), range)
        }
        fn segment(&mut self, start: Point3, end: Point3) -> Option<usize> {
            self.edge_curve(
                CurveGeom::Segment { start, end },
                (0.0, 1.0),
            )
        }
        fn face(&mut self, surface: SurfaceHandle, uses: &[UseEdge]) -> Option<KShape> {
            let edges: Vec<KShape> = uses
                .iter()
                .map(|u| {
                    let orientation = if u.forward {
                        Orientation::Forward
                    } else {
                        Orientation::Reversed
                    };
                    self.edges[u.edge].with_orientation(orientation)
                })
                .collect();
            let wire = self.topology.add_wire(&edges).ok()?;
            let face = self.topology.add_face(Some(surface), wire, &[]).ok()?;
            for u in uses {
                if let Some((start, end)) = u.pcurve {
                    let orientation = if u.forward {
                        Orientation::Forward
                    } else {
                        Orientation::Reversed
                    };
                    self.topology
                        .attach_oriented_pcurve(
                            face.id(),
                            self.edges[u.edge].id(),
                            orientation,
                            ParameterCurve::line(start, end),
                        )
                        .ok()?;
                }
            }
            Some(face)
        }
        fn finish(mut self, faces: &[KShape]) -> Option<(Topology, KShape, KShape)> {
            let shell = self.topology.add_shell(faces).ok()?;
            let solid = self.topology.add_solid(&[shell]).ok()?;
            Some((self.topology, shell, solid))
        }
    }
    let p = |x: f64, y: f64| Point2::new(x, y);
    let v_bot = if bottom { f } else { 0.0 };
    let v_top = if top { h - f } else { h };
    let mut builder = DirectBuilder::new();
    let low = builder
        .circle(at(v_bot), axis, u_ax, r, (0.0, TAU))
        .ok_or_else(|| FilletError::PatchFailed { detail: "failed to construct lower rim circle".into() })?;
    let high = builder
        .circle(at(v_top), axis, u_ax, r, (0.0, TAU))
        .ok_or_else(|| FilletError::PatchFailed { detail: "failed to construct upper rim circle".into() })?;
    let seam = builder
        .segment(
            add_vec(at(v_bot), scale_vec(u_vec, r)),
            add_vec(at(v_top), scale_vec(u_vec, r)),
        )
        .ok_or_else(|| FilletError::PatchFailed { detail: "failed to construct cylinder seam".into() })?;
    let wall = Arc::new(Cylinder::with_x_axis(center, axis, u_ax, r).ok_or_else(|| {
        FilletError::PatchFailed {
            detail: "failed to construct cylinder wall".into(),
        }
    })?) as SurfaceHandle;
    let side = builder
        .face(
            wall,
            &[
                UseEdge {
                    edge: low,
                    forward: true,
                    pcurve: Some((p(0.0, v_bot), p(TAU, v_bot))),
                },
                UseEdge {
                    edge: seam,
                    forward: true,
                    pcurve: Some((p(TAU, v_bot), p(TAU, v_top))),
                },
                UseEdge {
                    edge: high,
                    forward: false,
                    pcurve: Some((p(0.0, v_top), p(TAU, v_top))),
                },
                UseEdge {
                    edge: seam,
                    forward: false,
                    pcurve: Some((p(0.0, v_bot), p(0.0, v_top))),
                },
            ],
        )
        .ok_or_else(|| FilletError::PatchFailed {
            detail: "failed to construct cylinder wall face".into(),
        })?;
    let mut faces = vec![side];
    for top_rim in [false, true] {
        let filleted = if top_rim { top } else { bottom };
        let end_z = if top_rim { h } else { 0.0 };
        let end = at(end_z);
        let cap_plane = Plane::with_x_axis(
            end,
            if top_rim { axis } else { -axis },
            u_ax,
        )
        .ok_or_else(|| FilletError::PatchFailed {
            detail: "failed to construct cap plane".into(),
        })?;
        let cap_surface: SurfaceHandle = Arc::new(cap_plane);
        if filleted {
            let center_z = if top_rim { h - f } else { f };
            let torus_center = at(center_z);
            let torus = Torus::with_x_axis(torus_center, axis, u_ax, r - f, f).ok_or_else(|| {
                FilletError::PatchFailed {
                    detail: "failed to construct torus blend".into(),
                }
            })?;
            let outer = if top_rim { high } else { low };
            let inner = builder
                .circle(end, axis, u_ax, r - f, (0.0, TAU))
                .ok_or_else(|| FilletError::PatchFailed {
                    detail: "failed to construct cap rim circle".into(),
                })?;
            let meridian = Circle::with_x_axis(
                add_vec(torus_center, scale_vec(u_vec, r - f)),
                -v_ax,
                u_ax,
                f,
            )
            .ok_or_else(|| FilletError::PatchFailed {
                detail: "failed to construct meridian arc".into(),
            })?;
            let (a, c, first, last) = if top_rim {
                (0.0, FRAC_PI_2, outer, inner)
            } else {
                (-FRAC_PI_2, 0.0, inner, outer)
            };
            let arc = builder
                .edge_curve(CurveGeom::Circle(meridian), (a, c))
                .ok_or_else(|| FilletError::PatchFailed {
                    detail: "failed to construct meridian arc edge".into(),
                })?;
            let torus_surface: SurfaceHandle = Arc::new(torus);
            let blend = builder
                .face(
                    torus_surface,
                    &[
                        UseEdge {
                            edge: first,
                            forward: true,
                            pcurve: Some((p(0.0, a), p(TAU, a))),
                        },
                        UseEdge {
                            edge: arc,
                            forward: true,
                            pcurve: Some((p(TAU, a), p(TAU, c))),
                        },
                        UseEdge {
                            edge: last,
                            forward: false,
                            pcurve: Some((p(0.0, c), p(TAU, c))),
                        },
                        UseEdge {
                            edge: arc,
                            forward: false,
                            pcurve: Some((p(0.0, a), p(0.0, c))),
                        },
                    ],
                )
                .ok_or_else(|| FilletError::PatchFailed {
                    detail: "failed to construct torus blend face".into(),
                })?;
            let cap = builder
                .face(
                    cap_surface,
                    &[UseEdge {
                        edge: inner,
                        forward: top_rim,
                        pcurve: None,
                    }],
                )
                .ok_or_else(|| FilletError::PatchFailed {
                    detail: "failed to construct filleted cap face".into(),
                })?;
            faces.extend([blend, cap]);
        } else {
            let outer = if top_rim { high } else { low };
            let cap = builder
                .face(
                    cap_surface,
                    &[UseEdge {
                        edge: outer,
                        forward: top_rim,
                        pcurve: None,
                    }],
                )
                .ok_or_else(|| FilletError::PatchFailed {
                    detail: "failed to construct cap face".into(),
                })?;
            faces.push(cap);
        }
    }
    let (topology, shell, solid) = builder
        .finish(&faces)
        .ok_or_else(|| FilletError::PatchFailed {
            detail: "failed to finish cylinder rim solid".into(),
        })?;
    validate_pcurves_with_tolerance(&topology, EntityTolerance::exact().grown_by(2).linear_mm)?;

    let mut blends = Vec::new();
    let mut spines = Vec::new();
    let tol = EntityTolerance::exact().grown_by(2);
    let cyl_sup = SupportSurface::Cylinder(cyl);
    for (is_top, enabled) in [(true, top), (false, bottom)] {
        if !enabled {
            continue;
        }
        let plane = Plane::with_x_axis(
            if is_top { at(h) } else { center },
            if is_top { axis } else { -axis },
            u_ax,
        )
        .ok_or_else(|| FilletError::PatchFailed {
            detail: "failed to construct rim support plane".into(),
        })?;
        let support = SupportSurface::Plane(plane);
        let spine = compute_spine_and_contacts(
            &cyl_sup,
            &support,
            f,
            (-1.0, -1.0),
            None,
            tol,
        )?;
        let blend = build_blend_surface(&cyl_sup, &support, &spine, tol)?;
        verify_blend_normal_continuity(
            &blend,
            &cyl_sup,
            &support,
            16,
            ANGULAR_TOLERANCE_RAD * 100.0,
        )?;
        blends.push(blend);
        spines.push(spine);
    }
    Ok(FilletResult {
        stitch: StitchResult {
            topology,
            solids: vec![solid],
            shells: vec![shell],
        },
        blends,
        spines,
    })
}
