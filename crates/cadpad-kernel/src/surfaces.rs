//! Analytic and free-form surfaces with differential geometry (G2).
//!
//! Every surface implements [`Surface`]. Parameter domains follow the natural
//! parameter of each type:
//!
//! - [`Plane`]: `(u, v)` is the in-plane coordinate along `x_axis` and
//!   `normal x x_axis`.
//! - [`Cylinder`], [`Cone`]: `u` is angle in radians, `v` is axial distance.
//! - [`Sphere`]: `u` is longitude and `v` is latitude in radians.
//! - [`Torus`]: `u` is the major angle and `v` the minor angle in radians.
//! - [`NurbsSurface`]: the tensor-product knot domains.
//! - [`ExtrusionSurface`]: `u` follows the profile curve, `v` is in `[0, 1]`.
//! - [`RevolutionSurface`]: `u` follows the profile curve, `v` is the angle
//!   in `[0, 2*pi]`.
//!
//! Normals always point along `S_u x S_v`. Curvatures use the shape operator
//! `S = -dN`; the principal curvatures are returned as `(k_max, k_min)` with
//! `k_max >= k_min`. For a convex surface with an outward normal this makes
//! the principal curvatures negative (for example `-1/R` on a sphere of
//! radius `R`).

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::curves::{
    Curve, basis_derivatives, default_x_axis, find_span, perpendicular_x_axis,
};
use crate::math::{
    Axis3, Direction3, Point2, Point3, Transform3, Vector2, Vector3,
};
use crate::tolerance::CONFUSION_TOLERANCE_MM;

// ---------------------------------------------------------------------------
// Surface trait and curvatures
// ---------------------------------------------------------------------------

/// Differential quantities of a regular surface point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curvatures {
    /// Principal curvatures `(k_max, k_min)` with `k_max >= k_min`.
    pub principal: (f64, f64),
    /// Gaussian curvature `k_max * k_min`.
    pub gaussian: f64,
    /// Mean curvature `(k_max + k_min) / 2`.
    pub mean: f64,
}

impl Curvatures {
    /// Build curvatures from two (not necessarily ordered) principal values.
    pub fn from_principal(first: f64, second: f64) -> Self {
        let (maximum, minimum) = if first >= second {
            (first, second)
        } else {
            (second, first)
        };
        Self {
            principal: (maximum, minimum),
            gaussian: first * second,
            mean: 0.5 * (first + second),
        }
    }
}

/// A parametric surface with derivatives up to second order.
pub trait Surface {
    /// Parameter domains `((u_min, u_max), (v_min, v_max))`.
    fn domain(&self) -> ((f64, f64), (f64, f64));

    /// Point `S(u, v)`.
    fn eval(&self, u: f64, v: f64) -> Point3;

    /// Partial derivatives `(S_u, S_v)`.
    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3);

    /// Second partial derivatives `(S_uu, S_uv, S_vv)`.
    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3);

    /// Unit normal `S_u x S_v` normalized, or `None` where the cross product
    /// vanishes.
    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        let (du, dv) = self.first_derivatives(u, v);
        du.cross(dv).normalize()
    }

    /// Gaussian, mean and principal curvatures from the first and second
    /// fundamental forms.
    fn curvatures(&self, u: f64, v: f64) -> Curvatures {
        let (du, dv) = self.first_derivatives(u, v);
        let (duu, duv, dvv) = self.second_derivatives(u, v);
        let cross = du.cross(dv);
        let area = cross.length();
        if area == 0.0 || !area.is_finite() {
            return Curvatures::from_principal(0.0, 0.0);
        }
        let n = cross / area;
        let second_u = n.dot(duu);
        let second_uv = n.dot(duv);
        let second_v = n.dot(dvv);
        let first_u = du.dot(du);
        let first_uv = du.dot(dv);
        let first_v = dv.dot(dv);
        let determinant = first_u * first_v - first_uv * first_uv;
        if determinant == 0.0 || !determinant.is_finite() {
            return Curvatures::from_principal(0.0, 0.0);
        }
        let gaussian = (second_u * second_v - second_uv * second_uv) / determinant;
        let mean = (second_u * first_v
            - 2.0 * second_uv * first_uv
            + second_v * first_u)
            / (2.0 * determinant);
        let root = (mean * mean - gaussian).max(0.0).sqrt();
        Curvatures::from_principal(mean + root, mean - root)
    }

    /// Rigidly transform the surface, preserving its parameterization.
    fn transformed(&self, transform: &Transform3) -> Self
    where
        Self: Sized;
}

// ---------------------------------------------------------------------------
// Plane
// ---------------------------------------------------------------------------

/// An infinite plane parameterized by orthonormal in-plane axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub origin: Point3,
    pub normal: Direction3,
    pub x_axis: Direction3,
}

impl Plane {
    /// Construct a plane with a deterministic in-plane `x_axis`.
    pub fn new(origin: Point3, normal: Direction3) -> Self {
        Self {
            origin,
            normal,
            x_axis: default_x_axis(normal),
        }
    }

    /// Construct a plane with an explicit in-plane `x_axis`, projected
    /// perpendicular to the normal.
    pub fn with_x_axis(
        origin: Point3,
        normal: Direction3,
        x_axis: Direction3,
    ) -> Option<Self> {
        Some(Self {
            origin,
            normal,
            x_axis: perpendicular_x_axis(normal, x_axis)?,
        })
    }

    /// The in-plane unit direction `normal x x_axis`.
    #[inline]
    pub fn y_axis(&self) -> Vector3 {
        self.normal.cross(self.x_axis)
    }

    /// Build a plane through a point with a normal aligned to a vector.
    pub fn from_point_normal(origin: Point3, normal: Vector3) -> Option<Self> {
        Some(Self::new(origin, normal.normalize()?))
    }
}

impl Surface for Plane {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        (
            (f64::NEG_INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::INFINITY),
        )
    }

    #[inline]
    fn eval(&self, u: f64, v: f64) -> Point3 {
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        self.origin + x * u + y * v
    }

    #[inline]
    fn first_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3) {
        (self.x_axis.as_vector(), self.y_axis())
    }

    fn second_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        (Vector3::ZERO, Vector3::ZERO, Vector3::ZERO)
    }

    fn normal(&self, _u: f64, _v: f64) -> Option<Direction3> {
        Some(self.normal)
    }

    fn curvatures(&self, _u: f64, _v: f64) -> Curvatures {
        Curvatures {
            principal: (0.0, 0.0),
            gaussian: 0.0,
            mean: 0.0,
        }
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            origin: transform.transform_point(self.origin),
            normal: transform.transform_direction(self.normal),
            x_axis: transform.transform_direction(self.x_axis),
        }
    }
}

// ---------------------------------------------------------------------------
// Cylinder
// ---------------------------------------------------------------------------

/// A right circular cylinder parameterized by angle `u` and axial distance
/// `v` from `origin` along `axis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cylinder {
    pub origin: Point3,
    pub axis: Direction3,
    pub x_axis: Direction3,
    pub radius: f64,
}

impl Cylinder {
    /// Construct a cylinder with a deterministic perpendicular `x_axis`.
    pub fn new(origin: Point3, axis: Direction3, radius: f64) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            origin,
            axis,
            x_axis: default_x_axis(axis),
            radius,
        })
    }

    /// Construct a cylinder with an explicit `x_axis`, projected
    /// perpendicular to the axis.
    pub fn with_x_axis(
        origin: Point3,
        axis: Direction3,
        x_axis: Direction3,
        radius: f64,
    ) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            origin,
            axis,
            x_axis: perpendicular_x_axis(axis, x_axis)?,
            radius,
        })
    }

    /// The circumferential unit direction 90 degrees counter-clockwise from
    /// `x_axis` around the axis.
    #[inline]
    pub fn y_axis(&self) -> Vector3 {
        self.axis.cross(self.x_axis)
    }
}

impl Surface for Cylinder {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, TAU), (f64::NEG_INFINITY, f64::INFINITY))
    }

    #[inline]
    fn eval(&self, u: f64, v: f64) -> Point3 {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        self.origin
            + (x * cos + y * sin) * self.radius
            + self.axis.as_vector() * v
    }

    #[inline]
    fn first_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        ((y * cos - x * sin) * self.radius, self.axis.as_vector())
    }

    fn second_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        ((x * cos + y * sin) * -self.radius, Vector3::ZERO, Vector3::ZERO)
    }

    fn normal(&self, u: f64, _v: f64) -> Option<Direction3> {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        Direction3::new(x * cos + y * sin)
    }

    fn curvatures(&self, _u: f64, _v: f64) -> Curvatures {
        Curvatures::from_principal(0.0, -1.0 / self.radius)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            origin: transform.transform_point(self.origin),
            axis: transform.transform_direction(self.axis),
            x_axis: transform.transform_direction(self.x_axis),
            radius: self.radius,
        }
    }
}

// ---------------------------------------------------------------------------
// Cone
// ---------------------------------------------------------------------------

/// A right circular cone with apex `apex`, opening along `axis` with
/// half-angle `half_angle` in `(0, pi/2)`.
///
/// Parameter `u` is angle and `v` is axial distance from the apex; the local
/// radius is `v * tan(half_angle)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cone {
    pub apex: Point3,
    pub axis: Direction3,
    pub x_axis: Direction3,
    pub half_angle: f64,
}

impl Cone {
    /// Construct a cone with a deterministic perpendicular `x_axis`.
    pub fn new(apex: Point3, axis: Direction3, half_angle: f64) -> Option<Self> {
        if !(half_angle.is_finite() && half_angle > 0.0 && half_angle < FRAC_PI_2) {
            return None;
        }
        Some(Self {
            apex,
            axis,
            x_axis: default_x_axis(axis),
            half_angle,
        })
    }

    /// Construct a cone with an explicit `x_axis`, projected perpendicular to
    /// the axis.
    pub fn with_x_axis(
        apex: Point3,
        axis: Direction3,
        x_axis: Direction3,
        half_angle: f64,
    ) -> Option<Self> {
        if !(half_angle.is_finite() && half_angle > 0.0 && half_angle < FRAC_PI_2) {
            return None;
        }
        Some(Self {
            apex,
            axis,
            x_axis: perpendicular_x_axis(axis, x_axis)?,
            half_angle,
        })
    }

    /// The circumferential unit direction.
    pub fn y_axis(&self) -> Vector3 {
        self.axis.cross(self.x_axis)
    }
}

impl Surface for Cone {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, TAU), (0.0, f64::INFINITY))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let radial = x * cos + y * sin;
        let radius = v * self.half_angle.tan();
        self.apex + radial * radius + self.axis.as_vector() * v
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let radial = x * cos + y * sin;
        let tangential = y * cos - x * sin;
        let tan_angle = self.half_angle.tan();
        (
            tangential * (v * tan_angle),
            radial * tan_angle + self.axis.as_vector(),
        )
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let radial = x * cos + y * sin;
        let tangential = y * cos - x * sin;
        let tan_angle = self.half_angle.tan();
        (
            radial * (-v * tan_angle),
            tangential * tan_angle,
            Vector3::ZERO,
        )
    }

    fn normal(&self, u: f64, _v: f64) -> Option<Direction3> {
        let (sin, cos) = u.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let radial = x * cos + y * sin;
        let (sin_angle, cos_angle) = self.half_angle.sin_cos();
        Direction3::new(radial * cos_angle - self.axis.as_vector() * sin_angle)
    }

    fn curvatures(&self, _u: f64, v: f64) -> Curvatures {
        let (sin_angle, cos_angle) = self.half_angle.sin_cos();
        let k_meridian = -(cos_angle * cos_angle) / (v * sin_angle);
        Curvatures::from_principal(k_meridian, 0.0)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            apex: transform.transform_point(self.apex),
            axis: transform.transform_direction(self.axis),
            x_axis: transform.transform_direction(self.x_axis),
            half_angle: self.half_angle,
        }
    }
}

// ---------------------------------------------------------------------------
// Sphere
// ---------------------------------------------------------------------------

/// A sphere with longitude `u` in `[0, 2*pi]` and latitude `v` in
/// `[-pi/2, pi/2]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sphere {
    pub center: Point3,
    pub axis: Direction3,
    pub x_axis: Direction3,
    pub radius: f64,
}

impl Sphere {
    /// Construct a sphere with a deterministic reference `x_axis`.
    pub fn new(center: Point3, axis: Direction3, radius: f64) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            center,
            axis,
            x_axis: default_x_axis(axis),
            radius,
        })
    }

    /// Construct a sphere with an explicit reference `x_axis`, projected
    /// perpendicular to the axis.
    pub fn with_x_axis(
        center: Point3,
        axis: Direction3,
        x_axis: Direction3,
        radius: f64,
    ) -> Option<Self> {
        if !(radius.is_finite() && radius > 0.0) {
            return None;
        }
        Some(Self {
            center,
            axis,
            x_axis: perpendicular_x_axis(axis, x_axis)?,
            radius,
        })
    }

    /// The reference unit direction 90 degrees from `x_axis` around `axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.axis.cross(self.x_axis)
    }
}

impl Surface for Sphere {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, TAU), (-FRAC_PI_2, FRAC_PI_2))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let radial = horizontal * cos_v + self.axis.as_vector() * sin_v;
        self.center + radial * self.radius
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let tangential = y * cos_u - x * sin_u;
        let du = tangential * (self.radius * cos_v);
        let dv = (self.axis.as_vector() * cos_v - horizontal * sin_v) * self.radius;
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let tangential = y * cos_u - x * sin_u;
        let radial = horizontal * cos_v + self.axis.as_vector() * sin_v;
        let duu = horizontal * (-self.radius * cos_v);
        let duv = tangential * (-self.radius * sin_v);
        let dvv = radial * -self.radius;
        (duu, duv, dvv)
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        Direction3::new(horizontal * cos_v + self.axis.as_vector() * sin_v)
    }

    fn curvatures(&self, _u: f64, _v: f64) -> Curvatures {
        Curvatures::from_principal(-1.0 / self.radius, -1.0 / self.radius)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            center: transform.transform_point(self.center),
            axis: transform.transform_direction(self.axis),
            x_axis: transform.transform_direction(self.x_axis),
            radius: self.radius,
        }
    }
}

// ---------------------------------------------------------------------------
// Torus
// ---------------------------------------------------------------------------

/// A torus with major radius `major_radius` and minor radius `minor_radius`.
///
/// Parameter `u` is the angle around the axis and `v` the angle around the
/// tube.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Torus {
    pub center: Point3,
    pub axis: Direction3,
    pub x_axis: Direction3,
    pub major_radius: f64,
    pub minor_radius: f64,
}

impl Torus {
    /// Construct a torus with a deterministic reference `x_axis`.
    pub fn new(
        center: Point3,
        axis: Direction3,
        major_radius: f64,
        minor_radius: f64,
    ) -> Option<Self> {
        if !(major_radius.is_finite()
            && major_radius > 0.0
            && minor_radius.is_finite()
            && minor_radius > 0.0)
        {
            return None;
        }
        Some(Self {
            center,
            axis,
            x_axis: default_x_axis(axis),
            major_radius,
            minor_radius,
        })
    }

    /// Construct a torus with an explicit reference `x_axis`, projected
    /// perpendicular to the axis.
    pub fn with_x_axis(
        center: Point3,
        axis: Direction3,
        x_axis: Direction3,
        major_radius: f64,
        minor_radius: f64,
    ) -> Option<Self> {
        if !(major_radius.is_finite()
            && major_radius > 0.0
            && minor_radius.is_finite()
            && minor_radius > 0.0)
        {
            return None;
        }
        Some(Self {
            center,
            axis,
            x_axis: perpendicular_x_axis(axis, x_axis)?,
            major_radius,
            minor_radius,
        })
    }

    /// The reference unit direction 90 degrees from `x_axis` around `axis`.
    pub fn y_axis(&self) -> Vector3 {
        self.axis.cross(self.x_axis)
    }
}

impl Surface for Torus {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, TAU), (0.0, TAU))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let ring = self.major_radius + self.minor_radius * cos_v;
        self.center
            + horizontal * ring
            + self.axis.as_vector() * (self.minor_radius * sin_v)
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let tangential = y * cos_u - x * sin_u;
        let ring = self.major_radius + self.minor_radius * cos_v;
        let du = tangential * ring;
        let dv = (self.axis.as_vector() * cos_v - horizontal * sin_v) * self.minor_radius;
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        let tangential = y * cos_u - x * sin_u;
        let ring = self.major_radius + self.minor_radius * cos_v;
        let duu = horizontal * -ring;
        let duv = tangential * (-self.minor_radius * sin_v);
        let dvv = (horizontal * cos_v + self.axis.as_vector() * sin_v)
            * -self.minor_radius;
        (duu, duv, dvv)
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();
        let x = self.x_axis.as_vector();
        let y = self.y_axis();
        let horizontal = x * cos_u + y * sin_u;
        Direction3::new(horizontal * cos_v + self.axis.as_vector() * sin_v)
    }

    fn curvatures(&self, _u: f64, v: f64) -> Curvatures {
        let (_, cos_v) = v.sin_cos();
        let ring = self.major_radius + self.minor_radius * cos_v;
        // The curvature along the major circle is -cos(v) / ring; the
        // curvature along the minor circle is -1 / r.
        let k_major = -cos_v / ring;
        let k_minor = -1.0 / self.minor_radius;
        Curvatures::from_principal(k_major, k_minor)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            center: transform.transform_point(self.center),
            axis: transform.transform_direction(self.axis),
            x_axis: transform.transform_direction(self.x_axis),
            major_radius: self.major_radius,
            minor_radius: self.minor_radius,
        }
    }
}

// ---------------------------------------------------------------------------
// NURBS surface
// ---------------------------------------------------------------------------

/// A tensor-product B-spline or rational NURBS surface.
///
/// `control_points[i][j]` is indexed with `i` along `u` and `j` along `v`.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurface {
    degree_u: usize,
    degree_v: usize,
    knots_u: Vec<f64>,
    knots_v: Vec<f64>,
    control_points: Vec<Vec<Point3>>,
    weights: Option<Vec<Vec<f64>>>,
}

impl NurbsSurface {
    /// Construct a non-rational tensor-product B-spline surface.
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        control_points: Vec<Vec<Point3>>,
    ) -> Option<Self> {
        if !Self::valid(
            degree_u,
            degree_v,
            &knots_u,
            &knots_v,
            &control_points,
        ) {
            return None;
        }
        Some(Self {
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            control_points,
            weights: None,
        })
    }

    /// Construct a rational tensor-product NURBS surface with positive finite
    /// weights.
    pub fn rational(
        degree_u: usize,
        degree_v: usize,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        control_points: Vec<Vec<Point3>>,
        weights: Vec<Vec<f64>>,
    ) -> Option<Self> {
        if !Self::valid(
            degree_u,
            degree_v,
            &knots_u,
            &knots_v,
            &control_points,
        ) {
            return None;
        }
        let nu = control_points.len();
        let nv = control_points[0].len();
        if weights.len() != nu
            || weights.iter().any(|row| row.len() != nv)
            || weights.iter().flatten().any(|weight| {
                !weight.is_finite() || *weight <= 0.0
            })
        {
            return None;
        }
        Some(Self {
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            control_points,
            weights: Some(weights),
        })
    }

    fn valid(
        degree_u: usize,
        degree_v: usize,
        knots_u: &[f64],
        knots_v: &[f64],
        control_points: &[Vec<Point3>],
    ) -> bool {
        if degree_u == 0 || degree_v == 0 {
            return false;
        }
        let nu = control_points.len();
        if nu < degree_u + 1 {
            return false;
        }
        let nv = control_points[0].len();
        if nv < degree_v + 1
            || control_points.iter().any(|row| row.len() != nv)
        {
            return false;
        }
        if control_points
            .iter()
            .flatten()
            .any(|point| !point.is_finite())
        {
            return false;
        }
        if !Self::valid_knots(knots_u, nu, degree_u)
            || !Self::valid_knots(knots_v, nv, degree_v)
        {
            return false;
        }
        true
    }

    fn valid_knots(knots: &[f64], control_count: usize, degree: usize) -> bool {
        knots.len() == control_count + degree + 1
            && knots.iter().all(|knot| knot.is_finite())
            && !knots.windows(2).any(|pair| pair[0] > pair[1])
            && knots[degree] < knots[control_count]
    }

    /// Polynomial degrees `(degree_u, degree_v)`.
    pub fn degrees(&self) -> (usize, usize) {
        (self.degree_u, self.degree_v)
    }

    /// Knot vectors `(knots_u, knots_v)`.
    pub fn knots(&self) -> (&[f64], &[f64]) {
        (&self.knots_u, &self.knots_v)
    }

    /// Control net `[i][j]`.
    pub fn control_points(&self) -> &[Vec<Point3>] {
        &self.control_points
    }

    /// Rational weights, if any.
    pub fn weights(&self) -> Option<&[Vec<f64>]> {
        self.weights.as_deref()
    }

    /// True when the surface carries non-unit weights.
    pub fn is_rational(&self) -> bool {
        self.weights.is_some()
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
        let nu = self.control_points.len() - 1;
        let nv = self.control_points[0].len() - 1;
        let span_u = find_span(nu, self.degree_u, u, &self.knots_u);
        let span_v = find_span(nv, self.degree_v, v, &self.knots_v);
        let basis_u =
            basis_derivatives(self.degree_u, &self.knots_u, span_u, u, order_u);
        let basis_v =
            basis_derivatives(self.degree_v, &self.knots_v, span_v, v, order_v);
        let first_u = span_u - self.degree_u;
        let first_v = span_v - self.degree_v;
        let mut h = [[[0.0; 4]; 3]; 3];
        for (r, i) in (first_u..=span_u).enumerate() {
            for (s, j) in (first_v..=span_v).enumerate() {
                let weight = self
                    .weights
                    .as_ref()
                    .map_or(1.0, |weights| weights[i][j]);
                let point = self.control_points[i][j];
                let homogeneous = [
                    point.x * weight,
                    point.y * weight,
                    point.z * weight,
                    weight,
                ];
                for a in 0..=order_u {
                    let coefficient_u = basis_u[a][r];
                    for b in 0..=order_v {
                        let coefficient = coefficient_u * basis_v[b][s];
                        for component in 0..4 {
                            h[a][b][component] += coefficient * homogeneous[component];
                        }
                    }
                }
            }
        }
        h
    }
}

fn rational_surface_point(h0: [f64; 4]) -> Point3 {
    if h0[3] == 0.0 {
        Point3::ORIGIN
    } else {
        Point3::new(h0[0] / h0[3], h0[1] / h0[3], h0[2] / h0[3])
    }
}

fn rational_surface_first(
    h00: [f64; 4],
    h10: [f64; 4],
    h01: [f64; 4],
) -> (Point3, Vector3, Vector3) {
    if h00[3] == 0.0 {
        return (Point3::ORIGIN, Vector3::ZERO, Vector3::ZERO);
    }
    let inv = 1.0 / h00[3];
    let a00 = Vector3::new(h00[0], h00[1], h00[2]);
    let a10 = Vector3::new(h10[0], h10[1], h10[2]);
    let a01 = Vector3::new(h01[0], h01[1], h01[2]);
    let position = a00 * inv;
    let du = (a10 - position * h10[3]) * inv;
    let dv = (a01 - position * h01[3]) * inv;
    (position.to_point(), du, dv)
}

fn rational_surface_second(
    h00: [f64; 4],
    h10: [f64; 4],
    h01: [f64; 4],
    h20: [f64; 4],
    h11: [f64; 4],
    h02: [f64; 4],
) -> (Vector3, Vector3, Vector3) {
    let (position_point, du, dv) = rational_surface_first(h00, h10, h01);
    if h00[3] == 0.0 {
        return (Vector3::ZERO, Vector3::ZERO, Vector3::ZERO);
    }
    let inv = 1.0 / h00[3];
    let position = position_point.to_vector();
    let a20 = Vector3::new(h20[0], h20[1], h20[2]);
    let a11 = Vector3::new(h11[0], h11[1], h11[2]);
    let a02 = Vector3::new(h02[0], h02[1], h02[2]);
    let duu = (a20 - du * (2.0 * h10[3]) - position * h20[3]) * inv;
    let duv = (a11 - dv * h10[3] - du * h01[3] - position * h11[3]) * inv;
    let dvv = (a02 - dv * (2.0 * h01[3]) - position * h02[3]) * inv;
    (duu, duv, dvv)
}

impl Surface for NurbsSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        let nu = self.control_points.len();
        let nv = self.control_points[0].len();
        (
            (self.knots_u[self.degree_u], self.knots_u[nu]),
            (self.knots_v[self.degree_v], self.knots_v[nv]),
        )
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let h = self.homogeneous_values(u, v, 0, 0);
        rational_surface_point(h[0][0])
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let h = self.homogeneous_values(u, v, 1, 1);
        let (_, du, dv) = rational_surface_first(h[0][0], h[1][0], h[0][1]);
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let h = self.homogeneous_values(u, v, 2, 2);
        rational_surface_second(h[0][0], h[1][0], h[0][1], h[2][0], h[1][1], h[0][2])
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            degree_u: self.degree_u,
            degree_v: self.degree_v,
            knots_u: self.knots_u.clone(),
            knots_v: self.knots_v.clone(),
            control_points: self
                .control_points
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|point| transform.transform_point(*point))
                        .collect()
                })
                .collect(),
            weights: self.weights.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Ruled helical surface
// ---------------------------------------------------------------------------

/// Zero of a function monotonic on `[lo, hi]`, or `None` without a sign change.
fn bisect_monotonic(f: &dyn Fn(f64) -> f64, mut lo: f64, mut hi: f64) -> Option<f64> {
    let (f_lo, f_hi) = (f(lo), f(hi));
    if f_lo == 0.0 {
        return Some(lo);
    }
    if f_hi == 0.0 {
        return Some(hi);
    }
    if (f_lo < 0.0) == (f_hi < 0.0) {
        return None;
    }
    loop {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            return Some(mid);
        }
        if (f(mid) < 0.0) == (f_lo < 0.0) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
}

/// Exact radial-frame sweep of one straight profile edge along a circular helix.
///
/// `u` is axial travel along the helix and `v` interpolates the profile edge.
/// The edge's x coordinates are radial offsets from `radius`; y coordinates
/// are axial offsets from the helix. `x_axis` is the radial direction at `u=0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HelicalSurface {
    pub axis: Axis3,
    pub x_axis: Direction3,
    pub radius: f64,
    pub lead: f64,
    pub handedness: f64,
    pub height: f64,
    pub profile: [[f64; 2]; 2],
}

impl HelicalSurface {
    /// Construct a ruled helical patch over `u in [0, height]`.
    pub fn new(
        axis: Axis3,
        x_axis: Direction3,
        radius: f64,
        lead: f64,
        handedness: f64,
        height: f64,
        profile: [[f64; 2]; 2],
    ) -> Option<Self> {
        let x_axis = perpendicular_x_axis(axis.direction, x_axis)?;
        let delta = [
            profile[1][0] - profile[0][0],
            profile[1][1] - profile[0][1],
        ];
        if !radius.is_finite()
            || !lead.is_finite()
            || !height.is_finite()
            || !handedness.is_finite()
            || handedness.abs() <= crate::tolerance::ANGULAR_TOLERANCE_RAD
            || radius <= 0.0
            || lead <= 0.0
            || height <= 0.0
            || radius + profile[0][0].min(profile[1][0])
                <= crate::tolerance::HELIX_AXIS_CLEARANCE_MM
            || delta.iter().any(|value| !value.is_finite())
            || delta[0].hypot(delta[1]) <= crate::tolerance::HELIX_RESOLUTION_MM
            || profile.iter().flatten().any(|value| !value.is_finite())
        {
            return None;
        }
        Some(Self {
            axis,
            x_axis,
            radius,
            lead,
            handedness: handedness.signum(),
            height,
            profile,
        })
    }

    fn y_axis(&self) -> Vector3 {
        self.axis.direction.cross(self.x_axis)
    }

    fn angular_rate(&self) -> f64 {
        self.handedness * TAU / self.lead
    }

    fn radial(&self, angle: f64) -> Vector3 {
        let (sin, cos) = angle.sin_cos();
        self.x_axis.as_vector() * cos + self.y_axis() * sin
    }

    fn radial_derivative(&self, angle: f64) -> Vector3 {
        let (sin, cos) = angle.sin_cos();
        self.y_axis() * cos - self.x_axis.as_vector() * sin
    }

    /// Invert a point on the surface. Parameters are not clamped to the patch.
    pub fn inverse(&self, point: Point3) -> Option<(f64, f64)> {
        let delta = point - self.axis.origin;
        let axial = delta.dot(self.axis.direction.as_vector());
        let radial = delta - self.axis.direction.as_vector() * axial;
        let rho = radial.length();
        let [x0, y0] = self.profile[0];
        let [x1, y1] = self.profile[1];
        let dx = x1 - x0;
        let dy = y1 - y0;
        let length_squared = dx * dx + dy * dy;
        if length_squared <= crate::tolerance::HELIX_RESOLUTION_MM.powi(2)
            || rho <= crate::tolerance::HELIX_RESOLUTION_MM
        {
            return None;
        }
        // The angle about the axis fixes `u` up to whole turns; the turn is
        // the one nearest the axial estimate. Deriving `u` from the axial
        // height alone is exact only on the surface: for a point near it
        // (a chord midpoint during meshing, a boolean sample) it can land on
        // another turn of the helix, a whole lead away.
        let angle = radial.dot(self.y_axis()).atan2(radial.dot(self.x_axis.as_vector()));
        let rate = self.angular_rate();
        let nominal = angle / rate;
        let estimate = if dx.abs() > crate::tolerance::HELIX_RESOLUTION_MM {
            ((rho - self.radius - x0) / dx).clamp(-1.0, 2.0)
        } else {
            0.5
        };
        let target = axial - y0 - dy * estimate;
        let turn = TAU / rate;
        let u = nominal + ((target - nominal) / turn).round() * turn;
        // Nearest point of the ruling at `u` in the (radial, axial) plane.
        let v = (dx * (rho - self.radius - x0) + dy * (axial - u - y0)) / length_squared;
        Some((u, v))
    }

    /// Parameters in `[t0, t1]` where the line `origin + direction * t` meets
    /// the patch, in increasing order. The patch is widened by `margin` on
    /// every side so a caller can apply its own trim test.
    ///
    /// A line can cross every turn, so sampling it misses crossings once the
    /// samples are sparser than the lead. Here the crossings are isolated
    /// instead: on each side of the line's closest approach to the axis, the
    /// (real-valued) turn number of the ruling through the line's point has at
    /// most three extrema, found by nested bisection. Between them it is
    /// monotonic and passes each whole turn exactly once.
    pub fn line_parameters(
        &self,
        origin: Point3,
        direction: Direction3,
        t0: f64,
        t1: f64,
        margin: f64,
    ) -> Vec<f64> {
        let resolution = crate::tolerance::HELIX_RESOLUTION_MM;
        let axis = self.axis.direction.as_vector();
        let along = direction.as_vector();
        let delta = origin - self.axis.origin;
        let axial_rate = along.dot(axis);
        let radial_origin = delta - axis * delta.dot(axis);
        let radial_along = along - axis * axial_rate;
        let mut speed = radial_along.length();
        // `closest` is the parameter nearest the axis. `forward` is the unit
        // radial direction of travel and `side` completes the frame, so the
        // radial position is `side * distance + forward * (speed * s)`.
        let (closest, forward) = match radial_along.normalize() {
            Some(unit) if speed > crate::tolerance::ANGULAR_TOLERANCE_RAD => (
                -radial_origin.dot(radial_along) / (speed * speed),
                unit.as_vector(),
            ),
            _ => {
                speed = 0.0;
                let Some(unit) = radial_origin.normalize() else {
                    return Vec::new();
                };
                (0.0, unit.as_vector().cross(axis))
            }
        };
        let distance = radial_origin.dot(axis.cross(forward));
        let base_angle = forward
            .dot(self.y_axis())
            .atan2(forward.dot(self.x_axis.as_vector()));
        let axial_closest = delta.dot(axis) + axial_rate * closest;
        let [[x0, y0], [x1, y1]] = self.profile;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let per_radian = 1.0 / self.angular_rate();

        let rho = |s: f64| distance.hypot(speed * s);
        let ruling_start =
            |s: f64| per_radian * (base_angle + distance.atan2(speed * s));
        let axial = |s: f64| axial_closest + axial_rate * s - y0;

        // Where the line is inside the radial band of the patch.
        let r_min = (self.radius + x0.min(x1) - margin).max(0.0);
        let r_max = self.radius + x0.max(x1) + margin;
        if distance.abs() > r_max || (speed == 0.0 && distance.abs() < r_min) {
            return Vec::new();
        }
        let reach = |r: f64| (r * r - distance * distance).max(0.0).sqrt() / speed;
        let (s_lo, s_hi) = (t0 - closest, t1 - closest);
        let bands = if speed == 0.0 {
            vec![(s_lo, s_hi)]
        } else {
            let (near, far) = (reach(r_min), reach(r_max));
            vec![(s_lo.max(-far), s_hi.min(-near)), (s_lo.max(near), s_hi.min(far))]
        };

        let mut found = Vec::new();
        let mut accept = |s: f64, u: f64| {
            if u >= -margin && u <= self.height + margin {
                found.push(closest + s);
            }
        };
        if dx.abs() <= resolution {
            // The edge sweeps a helical band of a cylinder.
            if speed > 0.0 && distance.abs() <= self.radius + x0 {
                for s in [-reach(self.radius + x0), reach(self.radius + x0)] {
                    if s < s_lo || s > s_hi {
                        continue;
                    }
                    let start = ruling_start(s);
                    let target = axial(s) - 0.5 * dy;
                    let u = start + ((target - start) / self.lead).round() * self.lead;
                    if (axial(s) - u - 0.5 * dy).abs() <= 0.5 * dy.abs() + margin {
                        accept(s, u);
                    }
                }
            }
            found.sort_by(f64::total_cmp);
            return found;
        }

        // On the ruled surface: dy * (rho - radius - x0) = dx * (axial - u).
        // With `u = ruling_start + turn * lead` this gives the turn number.
        let slope = dy / dx;
        let turn = |s: f64| {
            (axial(s) - ruling_start(s) - slope * (rho(s) - self.radius - x0)) / self.lead
        };
        // `lead * rho^2 * d(turn)/ds` and its two derivatives.
        let speed2 = speed * speed;
        let rate = |s: f64| {
            let r = rho(s);
            axial_rate * r * r + per_radian * distance * speed - slope * speed2 * s * r
        };
        let rate1 = |s: f64| {
            let r = rho(s);
            2.0 * axial_rate * speed2 * s - slope * speed2 * (r + speed2 * s * s / r)
        };
        let rate2 = |s: f64| {
            let c = speed * s / rho(s);
            2.0 * axial_rate * speed2 - slope * speed2 * speed * c * (3.0 - c * c)
        };
        for (lo, hi) in bands {
            if hi <= lo {
                continue;
            }
            // `rate2` is monotonic on one side of the closest approach, so
            // each level splits the next into monotonic pieces.
            let mut pieces = vec![lo, hi];
            if speed > 0.0 {
                for level in [&rate2 as &dyn Fn(f64) -> f64, &rate1, &rate] {
                    let mut zeros: Vec<f64> = pieces
                        .windows(2)
                        .filter_map(|w| bisect_monotonic(level, w[0], w[1]))
                        .collect();
                    zeros.insert(0, lo);
                    zeros.push(hi);
                    pieces = zeros;
                }
            }
            for w in pieces.windows(2) {
                let (a, b) = (turn(w[0]), turn(w[1]));
                let (first, last) = (a.min(b).ceil(), a.max(b).floor());
                if last - first > crate::tolerance::HELIX_MAX_LINE_TURNS {
                    continue;
                }
                let mut whole = first;
                while whole <= last {
                    if let Some(s) = bisect_monotonic(&|s| turn(s) - whole, w[0], w[1]) {
                        accept(s, ruling_start(s) + whole * self.lead);
                    }
                    whole += 1.0;
                }
            }
        }
        found.sort_by(f64::total_cmp);
        found
    }
}

impl Surface for HelicalSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, self.height), (0.0, 1.0))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let [x0, y0] = self.profile[0];
        let [x1, y1] = self.profile[1];
        let x = x0 + (x1 - x0) * v;
        let y = y0 + (y1 - y0) * v;
        self.axis.origin
            + self.radial(self.angular_rate() * u) * (self.radius + x)
            + self.axis.direction.as_vector() * (u + y)
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let [x0, y0] = self.profile[0];
        let [x1, y1] = self.profile[1];
        let dx = x1 - x0;
        let dy = y1 - y0;
        let angle = self.angular_rate() * u;
        let du = self.radial_derivative(angle) * (self.angular_rate() * (self.radius + x0 + dx * v))
            + self.axis.direction.as_vector();
        let dv = self.radial(angle) * dx + self.axis.direction.as_vector() * dy;
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let dx = self.profile[1][0] - self.profile[0][0];
        let rate = self.angular_rate();
        let angle = rate * u;
        let radius = self.radius + self.profile[0][0] + dx * v;
        let duu = self.radial(angle) * (-rate * rate * radius);
        let duv = self.radial_derivative(angle) * (rate * dx);
        (duu, duv, Vector3::ZERO)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            axis: self.axis.transformed(transform),
            x_axis: transform.transform_direction(self.x_axis),
            ..*self
        }
    }
}

// ---------------------------------------------------------------------------
// Extrusion surface
// ---------------------------------------------------------------------------

/// The surface swept by translating `profile` along `direction` for
/// `v` in `[0, 1]`.
#[derive(Clone, Debug)]
pub struct ExtrusionSurface<C> {
    pub profile: C,
    pub direction: Vector3,
}

impl<C: Curve> ExtrusionSurface<C> {
    /// Sweep `profile` along `direction`.
    pub const fn new(profile: C, direction: Vector3) -> Self {
        Self { profile, direction }
    }
}

impl<C: Curve> Surface for ExtrusionSurface<C> {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        (self.profile.domain(), (0.0, 1.0))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        self.profile.eval(u) + self.direction * v
    }

    fn first_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3) {
        (self.profile.first_derivative(u), self.direction)
    }

    fn second_derivatives(&self, u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        (
            self.profile.second_derivative(u),
            Vector3::ZERO,
            Vector3::ZERO,
        )
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            profile: self.profile.transformed(transform),
            direction: transform.transform_vector(self.direction),
        }
    }
}

// ---------------------------------------------------------------------------
// Revolution surface
// ---------------------------------------------------------------------------

fn rotate_about_axis(vector: Vector3, axis: Vector3, angle: f64) -> Vector3 {
    let (sin, cos) = angle.sin_cos();
    vector * cos
        + axis.cross(vector) * sin
        + axis * (axis.dot(vector) * (1.0 - cos))
}

/// The surface generated by revolving `profile` about `axis`.
///
/// Parameter `u` follows the profile and `v` is the revolution angle in
/// `[0, 2*pi]`.
#[derive(Clone, Debug)]
pub struct RevolutionSurface<C> {
    pub profile: C,
    pub axis: Axis3,
}

impl<C: Curve> RevolutionSurface<C> {
    /// Revolve `profile` about `axis`.
    pub const fn new(profile: C, axis: Axis3) -> Self {
        Self { profile, axis }
    }
}

impl<C: Curve> Surface for RevolutionSurface<C> {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        (self.profile.domain(), (0.0, TAU))
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let axis = self.axis.direction.as_vector();
        let offset = self.profile.eval(u) - self.axis.origin;
        let rotated = rotate_about_axis(offset, axis, v);
        self.axis.origin + rotated
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        let axis = self.axis.direction.as_vector();
        let offset = self.profile.eval(u) - self.axis.origin;
        let rotated = rotate_about_axis(offset, axis, v);
        let du = rotate_about_axis(self.profile.first_derivative(u), axis, v);
        let dv = axis.cross(rotated);
        (du, dv)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        let axis = self.axis.direction.as_vector();
        let offset = self.profile.eval(u) - self.axis.origin;
        let rotated = rotate_about_axis(offset, axis, v);
        let du = rotate_about_axis(self.profile.first_derivative(u), axis, v);
        let duu = rotate_about_axis(self.profile.second_derivative(u), axis, v);
        let dv = axis.cross(rotated);
        let duv = axis.cross(du);
        let dvv = axis.cross(dv);
        (duu, duv, dvv)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            profile: self.profile.transformed(transform),
            axis: self.axis.transformed(transform),
        }
    }
}

// ---------------------------------------------------------------------------
// Offset surface
// ---------------------------------------------------------------------------

/// An offset surface at signed distance `distance` along the base surface
/// normal.
#[derive(Clone, Debug)]
pub struct OffsetSurface<S> {
    pub base: S,
    pub distance: f64,
}

impl<S: Surface> OffsetSurface<S> {
    /// Offset `base` by `distance` along its unit normal.
    pub const fn new(base: S, distance: f64) -> Self {
        Self { base, distance }
    }
}

fn offset_first_derivatives<S: Surface>(
    base: &S,
    distance: f64,
    u: f64,
    v: f64,
) -> (Vector3, Vector3) {
    let (du, dv) = base.first_derivatives(u, v);
    let (duu, duv, dvv) = base.second_derivatives(u, v);
    let cross = du.cross(dv);
    let area = cross.length();
    if area == 0.0 || !area.is_finite() {
        return (du, dv);
    }
    let normal = cross / area;
    let cross_u = duu.cross(dv) + du.cross(duv);
    let cross_v = duv.cross(dv) + du.cross(dvv);
    let normal_u = (cross_u - normal * normal.dot(cross_u)) / area;
    let normal_v = (cross_v - normal * normal.dot(cross_v)) / area;
    (du + normal_u * distance, dv + normal_v * distance)
}

fn central_difference<F: Fn(f64) -> Vector3>(function: &F, x: f64, h: f64) -> Vector3 {
    (function(x + h) - function(x - h)) * (0.5 / h)
}

fn richardson_derivative<F: Fn(f64) -> Vector3>(
    function: &F,
    x: f64,
    h: f64,
) -> Vector3 {
    let coarse = central_difference(function, x, h);
    let fine = central_difference(function, x, 0.5 * h);
    (fine * 4.0 - coarse) / 3.0
}

fn offset_second_derivatives<S: Surface>(
    base: &S,
    distance: f64,
    u: f64,
    v: f64,
) -> (Vector3, Vector3, Vector3) {
    // Differentiating the offset normal derivative requires third derivatives
    // of the base, which the Surface contract does not expose. Differentiate
    // the exact offset first derivatives with a scale-aware Richardson central
    // difference instead.
    let step = f64::EPSILON.powf(0.25);
    let h_u = step * (1.0 + u.abs());
    let h_v = step * (1.0 + v.abs());
    let uu = richardson_derivative(
        &|x| offset_first_derivatives(base, distance, x, v).0,
        u,
        h_u,
    );
    let uv = richardson_derivative(
        &|y| offset_first_derivatives(base, distance, u, y).0,
        v,
        h_v,
    );
    let vv = richardson_derivative(
        &|y| offset_first_derivatives(base, distance, u, y).1,
        v,
        h_v,
    );
    (uu, uv, vv)
}

impl<S: Surface> Surface for OffsetSurface<S> {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        self.base.domain()
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        let point = self.base.eval(u, v);
        match self.base.normal(u, v) {
            Some(normal) => point + normal.as_vector() * self.distance,
            None => point,
        }
    }

    fn first_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3) {
        offset_first_derivatives(&self.base, self.distance, u, v)
    }

    fn second_derivatives(&self, u: f64, v: f64) -> (Vector3, Vector3, Vector3) {
        offset_second_derivatives(&self.base, self.distance, u, v)
    }

    fn normal(&self, u: f64, v: f64) -> Option<Direction3> {
        self.base.normal(u, v)
    }

    fn curvatures(&self, u: f64, v: f64) -> Curvatures {
        let base = self.base.curvatures(u, v);
        let (first, second) = base.principal;
        let offset_first = first / (1.0 - self.distance * first);
        let offset_second = second / (1.0 - self.distance * second);
        Curvatures::from_principal(offset_first, offset_second)
    }

    fn transformed(&self, transform: &Transform3) -> Self {
        Self {
            base: self.base.transformed(transform),
            distance: self.distance,
        }
    }
}

// ---------------------------------------------------------------------------
// Parameter-space curves (G7)
// ---------------------------------------------------------------------------

/// Number of samples used by the default pcurve/3D consistency check
/// (T5 check 2).
pub const PCURVE_CONSISTENCY_SAMPLES: usize = 32;

/// A curve in a surface's two-dimensional parameter space.
#[derive(Clone, Debug, PartialEq)]
pub enum ParameterCurve {
    /// Straight segment from `start` to `end` parameterized on `[0, 1]`.
    Line {
        start: Point2,
        end: Point2,
    },
    /// Polynomial Bezier curve in `(u, v)` on `[0, 1]`.
    Bezier {
        control_points: Vec<Point2>,
    },
    /// B-spline curve in `(u, v)` with knot vector and control points.
    BSpline {
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point2>,
    },
}

fn eval_bezier2(control_points: &[Point2], t: f64) -> Point2 {
    if control_points.is_empty() {
        return Point2::ORIGIN;
    }
    let mut work = control_points.to_vec();
    let count = work.len();
    let one_minus_t = 1.0 - t;
    for level in 1..count {
        for i in 0..(count - level) {
            let a = work[i];
            let b = work[i + 1];
            work[i] = Point2::new(
                a.x * one_minus_t + b.x * t,
                a.y * one_minus_t + b.y * t,
            );
        }
    }
    work[0]
}

impl ParameterCurve {
    /// Straight segment in parameter space, domain `[0, 1]`.
    pub const fn line(start: Point2, end: Point2) -> Self {
        Self::Line { start, end }
    }

    /// Bezier pcurve on `[0, 1]`.
    pub fn bezier(control_points: Vec<Point2>) -> Option<Self> {
        if control_points.is_empty()
            || !control_points.iter().all(|point| point.is_finite())
        {
            return None;
        }
        Some(Self::Bezier { control_points })
    }

    /// B-spline pcurve with a valid knot vector.
    pub fn bspline(
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point2>,
    ) -> Option<Self> {
        if degree == 0
            || control_points.len() < degree + 1
            || knots.len() != control_points.len() + degree + 1
            || !control_points.iter().all(|point| point.is_finite())
            || !knots.iter().all(|knot| knot.is_finite())
            || knots.windows(2).any(|pair| pair[0] > pair[1])
            || knots[degree] >= knots[control_points.len()]
        {
            return None;
        }
        Some(Self::BSpline {
            degree,
            knots,
            control_points,
        })
    }

    /// Parameter domain of the pcurve.
    pub fn domain(&self) -> (f64, f64) {
        match self {
            Self::Line { .. } | Self::Bezier { .. } => (0.0, 1.0),
            Self::BSpline {
                degree,
                knots,
                control_points,
            } => (knots[*degree], knots[control_points.len()]),
        }
    }

    /// Evaluate the pcurve at parameter `t`.
    pub fn eval(&self, t: f64) -> Point2 {
        match self {
            Self::Line { start, end } => {
                let delta = *end - *start;
                *start + delta * t
            }
            Self::Bezier { control_points } => eval_bezier2(control_points, t),
            Self::BSpline {
                degree,
                knots,
                control_points,
            } => {
                let (start, end) = self.domain();
                let t = t.clamp(start, end);
                let p = *degree;
                let n = control_points.len() - 1;
                let span = find_span(n, p, t, knots);
                let basis = basis_derivatives(p, knots, span, t, 0);
                let first = span - p;
                let mut result = Vector2::ZERO;
                for r in 0..=p {
                    result += control_points[first + r].to_vector() * basis[0][r];
                }
                result.to_point()
            }
        }
    }

    /// Map normalized parameter `s` in `[0, 1]` into the pcurve domain.
    pub fn parameter_at_normalized(&self, s: f64) -> f64 {
        let (start, end) = self.domain();
        start + (end - start) * s
    }

    /// Evaluate at normalized parameter `s` in `[0, 1]`.
    pub fn eval_normalized(&self, s: f64) -> Point2 {
        self.eval(self.parameter_at_normalized(s))
    }
}

/// Maximum distance between `surface(pcurve)` and `curve` at `samples`
/// normalized parameters, using [`Curve::domain`] and [`ParameterCurve::domain`].
pub fn pcurve_max_deviation<S: Surface, C: Curve>(
    surface: &S,
    pcurve: &ParameterCurve,
    curve: &C,
    samples: usize,
) -> f64 {
    let count = samples.max(2);
    let pcurve_domain = pcurve.domain();
    let curve_domain = curve.domain();
    let mut maximum = 0.0f64;
    for index in 0..count {
        let s = index as f64 / (count - 1) as f64;
        let uv = pcurve.eval(pcurve_domain.0 + (pcurve_domain.1 - pcurve_domain.0) * s);
        let point_on_surface = surface.eval(uv.x, uv.y);
        let t = curve_domain.0 + (curve_domain.1 - curve_domain.0) * s;
        let point_on_curve = curve.eval(t);
        let distance = point_on_surface.distance(point_on_curve);
        if distance > maximum {
            maximum = distance;
        }
    }
    maximum
}

/// Check that `surface(pcurve)` and `curve` agree within an explicit linear
/// tolerance at the default [`PCURVE_CONSISTENCY_SAMPLES`] samples.
pub fn check_pcurve_consistency_with_tolerance<S: Surface, C: Curve>(
    surface: &S,
    pcurve: &ParameterCurve,
    curve: &C,
    tolerance_mm: f64,
) -> Result<(), f64> {
    let deviation = pcurve_max_deviation(
        surface,
        pcurve,
        curve,
        PCURVE_CONSISTENCY_SAMPLES,
    );
    if deviation <= tolerance_mm {
        Ok(())
    } else {
        Err(deviation)
    }
}

/// Check that `surface(pcurve)` and `curve` agree within
/// [`CONFUSION_TOLERANCE_MM`] at 32 samples (T5 check 2).
pub fn check_pcurve_consistency<S: Surface, C: Curve>(
    surface: &S,
    pcurve: &ParameterCurve,
    curve: &C,
) -> Result<(), f64> {
    check_pcurve_consistency_with_tolerance(
        surface,
        pcurve,
        curve,
        CONFUSION_TOLERANCE_MM,
    )
}

/// Boolean form of [`check_pcurve_consistency`].
pub fn pcurve_consistent<S: Surface, C: Curve>(
    surface: &S,
    pcurve: &ParameterCurve,
    curve: &C,
) -> bool {
    check_pcurve_consistency(surface, pcurve, curve).is_ok()
}

/// Boolean form using an explicit linear tolerance.
pub fn pcurve_consistent_with_tolerance<S: Surface, C: Curve>(
    surface: &S,
    pcurve: &ParameterCurve,
    curve: &C,
    tolerance_mm: f64,
) -> bool {
    check_pcurve_consistency_with_tolerance(surface, pcurve, curve, tolerance_mm).is_ok()
}


crate::snapshot_struct!(Plane { origin, normal, x_axis });
crate::snapshot_struct!(Cylinder { origin, axis, x_axis, radius });
crate::snapshot_struct!(Cone { apex, axis, x_axis, half_angle });
crate::snapshot_struct!(Sphere { center, axis, x_axis, radius });
crate::snapshot_struct!(Torus { center, axis, x_axis, major_radius, minor_radius });
crate::snapshot_struct!(NurbsSurface {
    degree_u,
    degree_v,
    knots_u,
    knots_v,
    control_points,
    weights,
});
crate::snapshot_struct!(HelicalSurface {
    axis,
    x_axis,
    radius,
    lead,
    handedness,
    height,
    profile,
});

impl crate::snapshot::Snapshot for ParameterCurve {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Line { start, end } => {
                out.push(0);
                start.write(out)?;
                end.write(out)
            }
            Self::Bezier { control_points } => {
                out.push(1);
                control_points.write(out)
            }
            Self::BSpline {
                degree,
                knots,
                control_points,
            } => {
                out.push(2);
                degree.write(out)?;
                knots.write(out)?;
                control_points.write(out)
            }
        }
    }
    fn read(input: &mut crate::snapshot::Reader<'_>) -> Option<Self> {
        use crate::snapshot::Snapshot;
        Some(match u8::read(input)? {
            0 => Self::Line {
                start: Snapshot::read(input)?,
                end: Snapshot::read(input)?,
            },
            1 => Self::Bezier {
                control_points: Snapshot::read(input)?,
            },
            2 => Self::BSpline {
                degree: Snapshot::read(input)?,
                knots: Snapshot::read(input)?,
                control_points: Snapshot::read(input)?,
            },
            _ => return None,
        })
    }
}
