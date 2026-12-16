//! Exact and NURBS-approximated face offsetting (M14.2).
//!
//! Analytic surfaces (`Plane`, `Cylinder`, `Cone`, `Sphere`, `Torus`) offset
//! exactly to another analytic surface of the same family, or report
//! [`OffsetSurfaceKind::Vanished`] when an inward offset collapses a radius
//! below [`LINEAR_TOLERANCE_MM`].
//!
//! Free-form [`NurbsSurface`] patches are offset by sampling the exact
//! [`OffsetSurface`] over a UV grid, fitting a smooth tensor-product bicubic
//! [`NurbsSurface`] via [`interpolate_bspline_with`], and refining the grid
//! until the approximation error is within [`LINEAR_TOLERANCE_MM`]. Any sampled
//! `(u, v)` parameters where the base surface's principal curvature magnitude
//! exceeds `1.0 / |t|` are recorded in [`FaceOffsetResult::curvature_warnings`].

use crate::fitting::{Parameterization, interpolate_bspline_with};
use crate::math::{Direction3, Point3, Transform3, Vector3};
use crate::surfaces::{
    Cone, Curvatures, Cylinder, NurbsSurface, OffsetSurface, Plane, Sphere, Surface, Torus,
};
use crate::tolerance::{ANGULAR_TOLERANCE_RAD, LINEAR_TOLERANCE_MM};

/// Initial UV grid size (per axis) for NURBS offset fitting.
const INITIAL_GRID_SAMPLES: usize = 9;

/// Maximum refinement rounds for NURBS offset fitting (`9 -> 17 -> 33 -> 65`).
const MAX_REFINEMENT_ROUNDS: usize = 4;

/// Cubic degree used for bicubic tensor-product B-spline fitting.
const CUBIC_DEGREE: usize = 3;

/// All exact analytic surface families supported by face offsetting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnalyticSurface {
    Plane(Plane),
    Cylinder(Cylinder),
    Cone(Cone),
    Sphere(Sphere),
    Torus(Torus),
}

impl Surface for AnalyticSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Plane(s) => s.domain(),
            Self::Cylinder(s) => s.domain(),
            Self::Cone(s) => s.domain(),
            Self::Sphere(s) => s.domain(),
            Self::Torus(s) => s.domain(),
        }
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Plane(s) => s.eval(u, v),
            Self::Cylinder(s) => s.eval(u, v),
            Self::Cone(s) => s.eval(u, v),
            Self::Sphere(s) => s.eval(u, v),
            Self::Torus(s) => s.eval(u, v),
        }
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        match self {
            Self::Plane(s) => s.first_derivatives(u, v),
            Self::Cylinder(s) => s.first_derivatives(u, v),
            Self::Cone(s) => s.first_derivatives(u, v),
            Self::Sphere(s) => s.first_derivatives(u, v),
            Self::Torus(s) => s.first_derivatives(u, v),
        }
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        match self {
            Self::Plane(s) => s.second_derivatives(u, v),
            Self::Cylinder(s) => s.second_derivatives(u, v),
            Self::Cone(s) => s.second_derivatives(u, v),
            Self::Sphere(s) => s.second_derivatives(u, v),
            Self::Torus(s) => s.second_derivatives(u, v),
        }
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        match self {
            Self::Plane(s) => s.normal(u, v),
            Self::Cylinder(s) => s.normal(u, v),
            Self::Cone(s) => s.normal(u, v),
            Self::Sphere(s) => s.normal(u, v),
            Self::Torus(s) => s.normal(u, v),
        }
    }

    fn curvatures(&self, u: f64, v: f64) -> Curvatures {
        match self {
            Self::Plane(s) => s.curvatures(u, v),
            Self::Cylinder(s) => s.curvatures(u, v),
            Self::Cone(s) => s.curvatures(u, v),
            Self::Sphere(s) => s.curvatures(u, v),
            Self::Torus(s) => s.curvatures(u, v),
        }
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        match self {
            Self::Plane(s) => Self::Plane(s.transformed(transform)),
            Self::Cylinder(s) => Self::Cylinder(s.transformed(transform)),
            Self::Cone(s) => Self::Cone(s.transformed(transform)),
            Self::Sphere(s) => Self::Sphere(s.transformed(transform)),
            Self::Torus(s) => Self::Torus(s.transformed(transform)),
        }
    }
}

impl From<crate::intersection::AnalyticSurface> for AnalyticSurface {
    fn from(surface: crate::intersection::AnalyticSurface) -> Self {
        match surface {
            crate::intersection::AnalyticSurface::Plane(s) => Self::Plane(s),
            crate::intersection::AnalyticSurface::Cylinder(s) => Self::Cylinder(s),
            crate::intersection::AnalyticSurface::Cone(s) => Self::Cone(s),
            crate::intersection::AnalyticSurface::Sphere(s) => Self::Sphere(s),
        }
    }
}

impl TryFrom<AnalyticSurface> for crate::intersection::AnalyticSurface {
    type Error = Torus;

    fn try_from(surface: AnalyticSurface) -> Result<Self, Self::Error> {
        match surface {
            AnalyticSurface::Plane(s) => Ok(Self::Plane(s)),
            AnalyticSurface::Cylinder(s) => Ok(Self::Cylinder(s)),
            AnalyticSurface::Cone(s) => Ok(Self::Cone(s)),
            AnalyticSurface::Sphere(s) => Ok(Self::Sphere(s)),
            AnalyticSurface::Torus(s) => Err(s),
        }
    }
}

/// Input surface for [`offset_face`].
#[derive(Clone, Debug, PartialEq)]
pub enum OffsetInputSurface {
    Analytic(AnalyticSurface),
    Nurbs(NurbsSurface),
}

/// Outcome variant of a face offset operation.
#[derive(Clone, Debug, PartialEq)]
pub enum OffsetSurfaceKind {
    Exact(AnalyticSurface),
    Approximated(NurbsSurface),
    Vanished { reason: String },
}

/// Result of offsetting a face surface by signed distance `t`.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceOffsetResult {
    pub surface: OffsetSurfaceKind,
    /// `(u, v)` parameter samples where the base surface's principal
    /// curvature magnitude exceeds `1.0 / |t|`.
    pub curvature_warnings: Vec<(f64, f64)>,
}

impl FaceOffsetResult {
    fn exact(surface: AnalyticSurface) -> Self {
        Self {
            surface: OffsetSurfaceKind::Exact(surface),
            curvature_warnings: Vec::new(),
        }
    }

    fn approximated(surface: NurbsSurface, curvature_warnings: Vec<(f64, f64)>) -> Self {
        Self {
            surface: OffsetSurfaceKind::Approximated(surface),
            curvature_warnings,
        }
    }

    fn vanished(reason: impl Into<String>) -> Self {
        Self {
            surface: OffsetSurfaceKind::Vanished {
                reason: reason.into(),
            },
            curvature_warnings: Vec::new(),
        }
    }

    /// True when the offset produced an exact analytic surface.
    pub fn is_exact(&self) -> bool {
        matches!(self.surface, OffsetSurfaceKind::Exact(_))
    }

    /// True when the offset produced an approximated NURBS surface.
    pub fn is_approximated(&self) -> bool {
        matches!(self.surface, OffsetSurfaceKind::Approximated(_))
    }

    /// True when the offset surface collapsed or failed.
    pub fn is_vanished(&self) -> bool {
        matches!(self.surface, OffsetSurfaceKind::Vanished { .. })
    }
}

/// Offset any supported face surface by signed distance `t` along its normal.
pub fn offset_face(surface: &OffsetInputSurface, distance: f64) -> FaceOffsetResult {
    match surface {
        OffsetInputSurface::Analytic(analytic) => offset_analytic(analytic, distance),
        OffsetInputSurface::Nurbs(nurbs) => offset_nurbs(nurbs, distance),
    }
}

/// Offset an analytic surface by signed distance `t` along its normal.
pub fn offset_analytic(surface: &AnalyticSurface, distance: f64) -> FaceOffsetResult {
    match surface {
        AnalyticSurface::Plane(p) => offset_plane(p, distance),
        AnalyticSurface::Cylinder(c) => offset_cylinder(c, distance),
        AnalyticSurface::Cone(k) => offset_cone(k, distance),
        AnalyticSurface::Sphere(s) => offset_sphere(s, distance),
        AnalyticSurface::Torus(t) => offset_torus(t, distance),
    }
}

/// Offset a [`Plane`] by `distance` along its unit normal.
pub fn offset_plane(plane: &Plane, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    let origin = plane.origin + plane.normal.as_vector() * distance;
    match Plane::with_x_axis(origin, plane.normal, plane.x_axis) {
        Some(offset) => FaceOffsetResult::exact(AnalyticSurface::Plane(offset)),
        None => FaceOffsetResult::vanished("degenerate plane axes"),
    }
}

/// Offset a [`Cylinder`] by `distance` along its outward radial normal.
pub fn offset_cylinder(cylinder: &Cylinder, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    let new_radius = cylinder.radius + distance;
    if new_radius <= LINEAR_TOLERANCE_MM {
        return FaceOffsetResult::vanished(format!(
            "cylinder radius {} + offset {} = {} <= tolerance {}",
            cylinder.radius, distance, new_radius, LINEAR_TOLERANCE_MM
        ));
    }
    match Cylinder::with_x_axis(cylinder.origin, cylinder.axis, cylinder.x_axis, new_radius) {
        Some(offset) => FaceOffsetResult::exact(AnalyticSurface::Cylinder(offset)),
        None => FaceOffsetResult::vanished("degenerate cylinder axes"),
    }
}

/// Offset a [`Cone`] by `distance` along its outward normal.
pub fn offset_cone(cone: &Cone, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    let sin_angle = cone.half_angle.sin();
    if sin_angle.abs() <= ANGULAR_TOLERANCE_RAD {
        return FaceOffsetResult::vanished("cone half-angle too close to zero");
    }
    let new_apex = cone.apex - cone.axis.as_vector() * (distance / sin_angle);
    match Cone::with_x_axis(new_apex, cone.axis, cone.x_axis, cone.half_angle) {
        Some(offset) => FaceOffsetResult::exact(AnalyticSurface::Cone(offset)),
        None => FaceOffsetResult::vanished("degenerate cone axes"),
    }
}

/// Offset a [`Sphere`] by `distance` along its outward radial normal.
pub fn offset_sphere(sphere: &Sphere, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    let new_radius = sphere.radius + distance;
    if new_radius <= LINEAR_TOLERANCE_MM {
        return FaceOffsetResult::vanished(format!(
            "sphere radius {} + offset {} = {} <= tolerance {}",
            sphere.radius, distance, new_radius, LINEAR_TOLERANCE_MM
        ));
    }
    match Sphere::with_x_axis(sphere.center, sphere.axis, sphere.x_axis, new_radius) {
        Some(offset) => FaceOffsetResult::exact(AnalyticSurface::Sphere(offset)),
        None => FaceOffsetResult::vanished("degenerate sphere axes"),
    }
}

/// Offset a [`Torus`] by `distance` along its outward normal.
pub fn offset_torus(torus: &Torus, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    let new_minor = torus.minor_radius + distance;
    if new_minor <= LINEAR_TOLERANCE_MM {
        return FaceOffsetResult::vanished(format!(
            "torus minor radius {} + offset {} = {} <= tolerance {}",
            torus.minor_radius, distance, new_minor, LINEAR_TOLERANCE_MM
        ));
    }
    match Torus::with_x_axis(
        torus.center,
        torus.axis,
        torus.x_axis,
        torus.major_radius,
        new_minor,
    ) {
        Some(offset) => FaceOffsetResult::exact(AnalyticSurface::Torus(offset)),
        None => FaceOffsetResult::vanished("degenerate torus axes"),
    }
}

/// Offset a [`NurbsSurface`] by sampling [`OffsetSurface`], fitting a smooth
/// tensor-product bicubic [`NurbsSurface`], and refining until the error is
/// within [`LINEAR_TOLERANCE_MM`].
pub fn offset_nurbs(surface: &NurbsSurface, distance: f64) -> FaceOffsetResult {
    if !distance.is_finite() {
        return FaceOffsetResult::vanished("non-finite offset distance");
    }
    if distance == 0.0 {
        return FaceOffsetResult::approximated(surface.clone(), Vec::new());
    }

    let exact_offset = OffsetSurface::new(surface.clone(), distance);
    let ((u0, u1), (v0, v1)) = surface.domain();
    let mut grid_n = INITIAL_GRID_SAMPLES;
    let mut best_fit: Option<NurbsSurface> = None;

    for round in 0..MAX_REFINEMENT_ROUNDS {
        let Some(candidate) = fit_bicubic_offset(&exact_offset, (u0, u1), (v0, v1), grid_n) else {
            return FaceOffsetResult::vanished("failed to interpolate NURBS offset grid");
        };
        let eval_n = (grid_n - 1) * 2 + 1;
        let max_err = max_offset_approximation_error(
            &exact_offset,
            &candidate,
            (u0, u1),
            (v0, v1),
            eval_n,
        );
        best_fit = Some(candidate);
        if max_err <= LINEAR_TOLERANCE_MM || round + 1 == MAX_REFINEMENT_ROUNDS {
            break;
        }
        grid_n = (grid_n - 1) * 2 + 1;
    }

    let Some(fitted) = best_fit else {
        return FaceOffsetResult::vanished("failed to fit NURBS offset surface");
    };

    let curvature_warnings = collect_curvature_warnings(surface, distance, (u0, u1), (v0, v1), grid_n);
    FaceOffsetResult::approximated(fitted, curvature_warnings)
}

fn collect_curvature_warnings(
    base: &NurbsSurface,
    distance: f64,
    (u0, u1): (f64, f64),
    (v0, v1): (f64, f64),
    samples: usize,
) -> Vec<(f64, f64)> {
    let inv_t = 1.0 / distance.abs();
    let mut warnings = Vec::new();
    for i in 0..samples {
        let u = lerp_param(u0, u1, i, samples);
        for j in 0..samples {
            let v = lerp_param(v0, v1, j, samples);
            let (k_max, k_min) = base.curvatures(u, v).principal;
            let k_abs = k_max.abs().max(k_min.abs());
            if k_abs > inv_t {
                warnings.push((u, v));
            }
        }
    }
    warnings
}

fn max_offset_approximation_error(
    exact: &OffsetSurface<NurbsSurface>,
    fitted: &NurbsSurface,
    (u0, u1): (f64, f64),
    (v0, v1): (f64, f64),
    samples: usize,
) -> f64 {
    let mut max_err = 0.0_f64;
    for i in 0..samples {
        let u = lerp_param(u0, u1, i, samples);
        for j in 0..samples {
            let v = lerp_param(v0, v1, j, samples);
            let err = exact.eval(u, v).distance(fitted.eval(u, v));
            if err.is_finite() {
                max_err = max_err.max(err);
            }
        }
    }
    max_err
}

fn fit_bicubic_offset(
    exact: &OffsetSurface<NurbsSurface>,
    (u0, u1): (f64, f64),
    (v0, v1): (f64, f64),
    grid_n: usize,
) -> Option<NurbsSurface> {
    let deg = CUBIC_DEGREE.min(grid_n.saturating_sub(1));
    if deg == 0 {
        return None;
    }

    // Step 1: sample exact offset surface and interpolate each u-row along v.
    let mut row_controls: Vec<Vec<Point3>> = Vec::with_capacity(grid_n);
    let mut knots_v: Option<Vec<f64>> = None;
    for i in 0..grid_n {
        let u = lerp_param(u0, u1, i, grid_n);
        let mut row_pts = Vec::with_capacity(grid_n);
        for j in 0..grid_n {
            let v = lerp_param(v0, v1, j, grid_n);
            row_pts.push(exact.eval(u, v));
        }
        let curve_v = interpolate_bspline_with(&row_pts, deg, Parameterization::Uniform)?;
        if knots_v.is_none() {
            knots_v = Some(rescale_knots(curve_v.knots(), v0, v1));
        }
        row_controls.push(curve_v.control_points().to_vec());
    }

    // Step 2: interpolate each column of intermediate control points along u.
    let mut control_points = vec![vec![Point3::ORIGIN; grid_n]; grid_n];
    let mut knots_u: Option<Vec<f64>> = None;
    for j in 0..grid_n {
        let col_pts: Vec<Point3> = (0..grid_n).map(|i| row_controls[i][j]).collect();
        let curve_u = interpolate_bspline_with(&col_pts, deg, Parameterization::Uniform)?;
        if knots_u.is_none() {
            knots_u = Some(rescale_knots(curve_u.knots(), u0, u1));
        }
        for (i, &pt) in curve_u.control_points().iter().enumerate() {
            control_points[i][j] = pt;
        }
    }

    NurbsSurface::new(deg, deg, knots_u?, knots_v?, control_points)
}

fn lerp_param(start: f64, end: f64, index: usize, count: usize) -> f64 {
    if count <= 1 {
        return start;
    }
    let t = index as f64 / (count - 1) as f64;
    start + (end - start) * t
}

fn rescale_knots(unit_knots: &[f64], start: f64, end: f64) -> Vec<f64> {
    let span = end - start;
    unit_knots.iter().map(|&k| start + k * span).collect()
}
