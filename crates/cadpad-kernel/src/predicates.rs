//! Robust geometric predicates (F3).
//!
//! Each predicate uses a double-precision filter with a static forward error
//! bound (Shewchuk-style). When the filter cannot certify the sign, the
//! determinant is recomputed exactly with arbitrary-precision dyadic
//! arithmetic in [`crate::bigint`]. The returned sign is exact for every
//! finite input combination; only the machine cost varies.
//!
//! Sign conventions:
//! - [`orient2d`] is positive when `a -> b -> c` turns counter-clockwise.
//! - [`orient3d`] is positive when `d` lies below the plane through `a, b, c`
//!   as seen from the side where `a, b, c` are counter-clockwise.
//! - [`incircle`] is positive when `d` lies inside the circle through
//!   `a, b, c` and `a -> b -> c` is counter-clockwise.

use std::ops::Neg;

use crate::bigint::Dyadic;
use crate::math::{Point2, Point3};
use crate::tolerance::{
    INCIRCLE_FILTER_FACTOR, ORIENT2D_FILTER_FACTOR, ORIENT3D_FILTER_FACTOR,
};

/// Sign of an exact predicate value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sign {
    Negative,
    Zero,
    Positive,
}

impl Sign {
    /// Sign of a floating-point value (`NaN` and `-0.0` map to zero).
    pub fn from_f64(value: f64) -> Self {
        if value > 0.0 {
            Self::Positive
        } else if value < 0.0 {
            Self::Negative
        } else {
            Self::Zero
        }
    }

    pub(crate) fn from_i8(value: i8) -> Self {
        match value {
            v if v > 0 => Self::Positive,
            v if v < 0 => Self::Negative,
            _ => Self::Zero,
        }
    }

    /// True for [`Sign::Positive`].
    pub fn is_positive(self) -> bool {
        self == Self::Positive
    }

    /// True for [`Sign::Negative`].
    pub fn is_negative(self) -> bool {
        self == Self::Negative
    }

    /// True for [`Sign::Zero`].
    pub fn is_zero(self) -> bool {
        self == Self::Zero
    }

    /// Reverse the sign; zero stays zero.
    pub fn reversed(self) -> Self {
        match self {
            Self::Positive => Self::Negative,
            Self::Negative => Self::Positive,
            Self::Zero => Self::Zero,
        }
    }
}

impl Neg for Sign {
    type Output = Self;
    fn neg(self) -> Self {
        self.reversed()
    }
}

/// Which side of an oriented 2D line a point lies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// Counter-clockwise side of the line `a -> b`.
    Left,
    /// Clockwise side of the line `a -> b`.
    Right,
    /// Exactly on the line.
    On,
}

/// Point location relative to a polygon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointLocation {
    Inside,
    Outside,
    OnBoundary,
}

// ---------------------------------------------------------------------------
// 2D orientation
// ---------------------------------------------------------------------------

fn orient2d_dyadic(a: Point2, b: Point2, c: Point2) -> Dyadic {
    debug_assert!(a.is_finite() && b.is_finite() && c.is_finite());
    let ax = Dyadic::from_f64(a.x);
    let ay = Dyadic::from_f64(a.y);
    let bx = Dyadic::from_f64(b.x);
    let by = Dyadic::from_f64(b.y);
    let cx = Dyadic::from_f64(c.x);
    let cy = Dyadic::from_f64(c.y);
    let acx = ax.sub(&cx);
    let acy = ay.sub(&cy);
    let bcx = bx.sub(&cx);
    let bcy = by.sub(&cy);
    acx.mul(&bcy).sub(&acy.mul(&bcx))
}

/// Filtered `orient2d` determinant; `None` means the exact path is needed.
pub fn orient2d_filtered(a: Point2, b: Point2, c: Point2) -> Option<f64> {
    let det_left = (a.x - c.x) * (b.y - c.y);
    let det_right = (a.y - c.y) * (b.x - c.x);
    let det_sum = det_left.abs() + det_right.abs();
    if det_sum == 0.0 {
        return None;
    }
    let det = det_left - det_right;
    let err_bound = ORIENT2D_FILTER_FACTOR * det_sum;
    if det.is_finite() && err_bound.is_finite() && err_bound > 0.0 && det.abs() >= err_bound {
        Some(det)
    } else {
        None
    }
}

/// Exact sign of `orient2d(a, b, c)` via arbitrary-precision arithmetic.
pub fn orient2d_exact(a: Point2, b: Point2, c: Point2) -> Sign {
    Sign::from_i8(orient2d_dyadic(a, b, c).sign())
}

/// Robust sign of the 2D orientation `a -> b -> c`.
///
/// Positive means counter-clockwise; negative means clockwise; zero means
/// collinear.
pub fn orient2d(a: Point2, b: Point2, c: Point2) -> Sign {
    match orient2d_filtered(a, b, c) {
        Some(det) => Sign::from_f64(det),
        None => orient2d_exact(a, b, c),
    }
}

/// Adaptive determinant value for `orient2d`.
///
/// The sign of the returned value is exact. If the exact magnitude
/// underflows to zero in `f64`, the smallest subnormal with the correct sign
/// is returned.
pub fn orient2d_value(a: Point2, b: Point2, c: Point2) -> f64 {
    match orient2d_filtered(a, b, c) {
        Some(det) => det,
        None => orient2d_dyadic(a, b, c).to_f64(),
    }
}

// ---------------------------------------------------------------------------
// 3D orientation
// ---------------------------------------------------------------------------

fn orient3d_dyadic(a: Point3, b: Point3, c: Point3, d: Point3) -> Dyadic {
    debug_assert!(a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite());
    let ax = Dyadic::from_f64(a.x);
    let ay = Dyadic::from_f64(a.y);
    let az = Dyadic::from_f64(a.z);
    let bx = Dyadic::from_f64(b.x);
    let by = Dyadic::from_f64(b.y);
    let bz = Dyadic::from_f64(b.z);
    let cx = Dyadic::from_f64(c.x);
    let cy = Dyadic::from_f64(c.y);
    let cz = Dyadic::from_f64(c.z);
    let dx = Dyadic::from_f64(d.x);
    let dy = Dyadic::from_f64(d.y);
    let dz = Dyadic::from_f64(d.z);
    let adx = ax.sub(&dx);
    let ady = ay.sub(&dy);
    let adz = az.sub(&dz);
    let bdx = bx.sub(&dx);
    let bdy = by.sub(&dy);
    let bdz = bz.sub(&dz);
    let cdx = cx.sub(&dx);
    let cdy = cy.sub(&dy);
    let cdz = cz.sub(&dz);
    let term1 = adx.mul(&bdy.mul(&cdz).sub(&bdz.mul(&cdy)));
    let term2 = bdx.mul(&cdy.mul(&adz).sub(&cdz.mul(&ady)));
    let term3 = cdx.mul(&ady.mul(&bdz).sub(&adz.mul(&bdy)));
    term1.add(&term2).add(&term3)
}

/// Filtered `orient3d` determinant; `None` means the exact path is needed.
pub fn orient3d_filtered(a: Point3, b: Point3, c: Point3, d: Point3) -> Option<f64> {
    let adx = a.x - d.x;
    let ady = a.y - d.y;
    let adz = a.z - d.z;
    let bdx = b.x - d.x;
    let bdy = b.y - d.y;
    let bdz = b.z - d.z;
    let cdx = c.x - d.x;
    let cdy = c.y - d.y;
    let cdz = c.z - d.z;

    let term1 = adx * (bdy * cdz - bdz * cdy);
    let term2 = bdx * (cdy * adz - cdz * ady);
    let term3 = cdx * (ady * bdz - adz * bdy);
    let det = term1 + term2 + term3;

    let permanent = adx.abs() * ((bdy * cdz).abs() + (bdz * cdy).abs())
        + bdx.abs() * ((cdy * adz).abs() + (cdz * ady).abs())
        + cdx.abs() * ((ady * bdz).abs() + (adz * bdy).abs());
    if permanent == 0.0 {
        return None;
    }
    let err_bound = ORIENT3D_FILTER_FACTOR * permanent;
    if det.is_finite() && err_bound.is_finite() && err_bound > 0.0 && det.abs() >= err_bound {
        Some(det)
    } else {
        None
    }
}

/// Exact sign of `orient3d(a, b, c, d)` via arbitrary-precision arithmetic.
pub fn orient3d_exact(a: Point3, b: Point3, c: Point3, d: Point3) -> Sign {
    Sign::from_i8(orient3d_dyadic(a, b, c, d).sign())
}

/// Robust sign of the 3D orientation `a -> b -> c -> d`.
pub fn orient3d(a: Point3, b: Point3, c: Point3, d: Point3) -> Sign {
    match orient3d_filtered(a, b, c, d) {
        Some(det) => Sign::from_f64(det),
        None => orient3d_exact(a, b, c, d),
    }
}

/// Adaptive determinant value for `orient3d`. Its sign is exact.
pub fn orient3d_value(a: Point3, b: Point3, c: Point3, d: Point3) -> f64 {
    match orient3d_filtered(a, b, c, d) {
        Some(det) => det,
        None => orient3d_dyadic(a, b, c, d).to_f64(),
    }
}

// ---------------------------------------------------------------------------
// 2D incircle
// ---------------------------------------------------------------------------

fn incircle_dyadic(a: Point2, b: Point2, c: Point2, d: Point2) -> Dyadic {
    debug_assert!(a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite());
    let ax = Dyadic::from_f64(a.x);
    let ay = Dyadic::from_f64(a.y);
    let bx = Dyadic::from_f64(b.x);
    let by = Dyadic::from_f64(b.y);
    let cx = Dyadic::from_f64(c.x);
    let cy = Dyadic::from_f64(c.y);
    let dx = Dyadic::from_f64(d.x);
    let dy = Dyadic::from_f64(d.y);
    let adx = ax.sub(&dx);
    let ady = ay.sub(&dy);
    let bdx = bx.sub(&dx);
    let bdy = by.sub(&dy);
    let cdx = cx.sub(&dx);
    let cdy = cy.sub(&dy);
    let alift = adx.mul(&adx).add(&ady.mul(&ady));
    let blift = bdx.mul(&bdx).add(&bdy.mul(&bdy));
    let clift = cdx.mul(&cdx).add(&cdy.mul(&cdy));
    let bc = bdx.mul(&cdy).sub(&cdx.mul(&bdy));
    let ca = cdx.mul(&ady).sub(&adx.mul(&cdy));
    let ab = adx.mul(&bdy).sub(&bdx.mul(&ady));
    alift
        .mul(&bc)
        .add(&blift.mul(&ca))
        .add(&clift.mul(&ab))
}

/// Filtered `incircle` determinant; `None` means the exact path is needed.
pub fn incircle_filtered(a: Point2, b: Point2, c: Point2, d: Point2) -> Option<f64> {
    let adx = a.x - d.x;
    let ady = a.y - d.y;
    let bdx = b.x - d.x;
    let bdy = b.y - d.y;
    let cdx = c.x - d.x;
    let cdy = c.y - d.y;

    let bdxcdy = bdx * cdy;
    let cdxbdy = cdx * bdy;
    let cdxady = cdx * ady;
    let adxcdy = adx * cdy;
    let adxbdy = adx * bdy;
    let bdxady = bdx * ady;

    let alift = adx * adx + ady * ady;
    let blift = bdx * bdx + bdy * bdy;
    let clift = cdx * cdx + cdy * cdy;

    let det = alift * (bdxcdy - cdxbdy)
        + blift * (cdxady - adxcdy)
        + clift * (adxbdy - bdxady);

    let permanent = (bdxcdy.abs() + cdxbdy.abs()) * alift
        + (cdxady.abs() + adxcdy.abs()) * blift
        + (adxbdy.abs() + bdxady.abs()) * clift;
    if permanent == 0.0 {
        return None;
    }
    let err_bound = INCIRCLE_FILTER_FACTOR * permanent;
    if det.is_finite() && err_bound.is_finite() && err_bound > 0.0 && det.abs() >= err_bound {
        Some(det)
    } else {
        None
    }
}

/// Exact sign of `incircle(a, b, c, d)` via arbitrary-precision arithmetic.
pub fn incircle_exact(a: Point2, b: Point2, c: Point2, d: Point2) -> Sign {
    Sign::from_i8(incircle_dyadic(a, b, c, d).sign())
}

/// Robust in-circle sign.
///
/// Positive means `d` is inside the circle through `a, b, c` when `a -> b -> c`
/// is counter-clockwise; negative means outside; zero means cocircular.
pub fn incircle(a: Point2, b: Point2, c: Point2, d: Point2) -> Sign {
    match incircle_filtered(a, b, c, d) {
        Some(det) => Sign::from_f64(det),
        None => incircle_exact(a, b, c, d),
    }
}

/// Adaptive determinant value for `incircle`. Its sign is exact.
pub fn incircle_value(a: Point2, b: Point2, c: Point2, d: Point2) -> f64 {
    match incircle_filtered(a, b, c, d) {
        Some(det) => det,
        None => incircle_dyadic(a, b, c, d).to_f64(),
    }
}

// ---------------------------------------------------------------------------
// Side-of and point-in-polygon
// ---------------------------------------------------------------------------

/// Which side of the oriented 2D line through `a` and `b` contains `p`.
pub fn side_of_line(a: Point2, b: Point2, p: Point2) -> Side {
    match orient2d(a, b, p) {
        Sign::Positive => Side::Left,
        Sign::Negative => Side::Right,
        Sign::Zero => Side::On,
    }
}

/// Side of the oriented plane through `a, b, c` containing `p`.
///
/// Returns the exact sign of [`orient3d`].
pub fn side_of_plane(a: Point3, b: Point3, c: Point3, p: Point3) -> Sign {
    orient3d(a, b, c, p)
}

fn point_on_segment(a: Point2, b: Point2, p: Point2) -> bool {
    if orient2d(a, b, p) != Sign::Zero {
        return false;
    }
    p.x >= a.x.min(b.x)
        && p.x <= a.x.max(b.x)
        && p.y >= a.y.min(b.y)
        && p.y <= a.y.max(b.y)
}

/// Exact point-in-polygon classification.
///
/// Uses an exact winding-number test. Boundary points (including polygon
/// vertices and degenerate zero-length edges) are reported as
/// [`PointLocation::OnBoundary`]. Inputs of fewer than three vertices are
/// always [`PointLocation::Outside`].
pub fn point_in_polygon(polygon: &[Point2], point: Point2) -> PointLocation {
    if polygon.len() < 3 {
        return PointLocation::Outside;
    }
    let mut winding = 0i32;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        // An edge wholly above or below the point neither holds nor winds it.
        if (a.y > point.y && b.y > point.y) || (a.y < point.y && b.y < point.y) {
            continue;
        }
        if point_on_segment(a, b, point) {
            return PointLocation::OnBoundary;
        }
        if a.y <= point.y {
            if b.y > point.y && orient2d(a, b, point) == Sign::Positive {
                winding += 1;
            }
        } else if b.y <= point.y && orient2d(a, b, point) == Sign::Negative {
            winding -= 1;
        }
    }
    if winding != 0 {
        PointLocation::Inside
    } else {
        PointLocation::Outside
    }
}
