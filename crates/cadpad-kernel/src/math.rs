//! Analytic geometry primitives (F1).
//!
//! All types are `f64`-based and `Copy` where practical. Rigid transforms are
//! stored as a unit [`Quaternion`] plus translation (`Transform3`) or as
//! cosine/sine plus translation (`Transform2`), so their inverse is exact up
//! to floating-point rounding in the rotation representation.

use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

// ---------------------------------------------------------------------------
// 2D points and vectors
// ---------------------------------------------------------------------------

/// A point in the 2D plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    /// The origin `(0, 0)`.
    pub const ORIGIN: Self = Self { x: 0.0, y: 0.0 };

    /// Construct a 2D point.
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Convert the position vector from the origin to this point.
    #[inline]
    pub const fn to_vector(self) -> Vector2 {
        Vector2 {
            x: self.x,
            y: self.y,
        }
    }

    /// True when both coordinates are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// Euclidean distance between two points.
    #[inline]
    pub fn distance(self, other: Self) -> f64 {
        (self - other).length()
    }

    /// Midpoint of two points.
    #[inline]
    pub fn midpoint(self, other: Self) -> Self {
        Self::new(0.5 * (self.x + other.x), 0.5 * (self.y + other.y))
    }

    /// Translate the point by a vector.
    #[inline]
    pub const fn translated(self, offset: Vector2) -> Self {
        Self::new(self.x + offset.x, self.y + offset.y)
    }

    /// Return the point as `[x, y]`.
    #[inline]
    pub const fn to_array(self) -> [f64; 2] {
        [self.x, self.y]
    }
}

/// A displacement vector in the 2D plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector2 {
    pub x: f64,
    pub y: f64,
}

impl Vector2 {
    /// The zero vector.
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    /// Unit vector along +x.
    pub const X: Self = Self { x: 1.0, y: 0.0 };
    /// Unit vector along +y.
    pub const Y: Self = Self { x: 0.0, y: 1.0 };

    /// Construct a 2D vector.
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Convert the vector into a point at its tip.
    #[inline]
    pub const fn to_point(self) -> Point2 {
        Point2 {
            x: self.x,
            y: self.y,
        }
    }

    /// True when both components are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// Dot product.
    #[inline]
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    /// 2D cross product (z component of the 3D cross product).
    #[inline]
    pub fn cross(self, other: Self) -> f64 {
        self.x * other.y - self.y * other.x
    }

    /// Squared Euclidean length.
    #[inline]
    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }

    /// Euclidean length, using `hypot` to avoid overflow and underflow.
    #[inline]
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    /// Normalize into a unit direction, or `None` for zero/non-finite input.
    #[inline]
    pub fn normalize(self) -> Option<Direction2> {
        Direction2::new(self)
    }

    /// Left-hand perpendicular `(-y, x)` (90 degrees counter-clockwise).
    #[inline]
    pub const fn perp(self) -> Self {
        Self {
            x: -self.y,
            y: self.x,
        }
    }

    /// Rotate the vector by an angle in radians.
    #[inline]
    pub fn rotated(self, angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self::new(self.x * cos - self.y * sin, self.x * sin + self.y * cos)
    }
}

// ---------------------------------------------------------------------------
// 3D points and vectors
// ---------------------------------------------------------------------------

/// A point in 3D space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point3 {
    /// The origin `(0, 0, 0)`.
    pub const ORIGIN: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Construct a 3D point.
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Convert the position vector from the origin to this point.
    #[inline]
    pub const fn to_vector(self) -> Vector3 {
        Vector3 {
            x: self.x,
            y: self.y,
            z: self.z,
        }
    }

    /// True when all coordinates are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Euclidean distance between two points.
    #[inline]
    pub fn distance(self, other: Self) -> f64 {
        (self - other).length()
    }

    /// Midpoint of two points.
    #[inline]
    pub fn midpoint(self, other: Self) -> Self {
        Self::new(
            0.5 * (self.x + other.x),
            0.5 * (self.y + other.y),
            0.5 * (self.z + other.z),
        )
    }

    /// Translate the point by a vector.
    #[inline]
    pub const fn translated(self, offset: Vector3) -> Self {
        Self::new(self.x + offset.x, self.y + offset.y, self.z + offset.z)
    }

    /// Return the point as `[x, y, z]`.
    #[inline]
    pub const fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
}

/// A displacement vector in 3D space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vector3 {
    /// The zero vector.
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    /// Unit vector along +x.
    pub const X: Self = Self {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };
    /// Unit vector along +y.
    pub const Y: Self = Self {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };
    /// Unit vector along +z.
    pub const Z: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };

    /// Construct a 3D vector.
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Convert the vector into a point at its tip.
    #[inline]
    pub const fn to_point(self) -> Point3 {
        Point3 {
            x: self.x,
            y: self.y,
            z: self.z,
        }
    }

    /// True when all components are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Dot product.
    #[inline]
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    /// Cross product.
    #[inline]
    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    /// Squared Euclidean length.
    #[inline]
    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }

    /// Euclidean length, using `hypot` to avoid overflow and underflow.
    #[inline]
    pub fn length(self) -> f64 {
        self.x.hypot(self.y).hypot(self.z)
    }

    /// Normalize into a unit direction, or `None` for zero/non-finite input.
    #[inline]
    pub fn normalize(self) -> Option<Direction3> {
        Direction3::new(self)
    }
}

// Operator impls: 2D.

impl Neg for Vector2 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y)
    }
}

impl Add for Vector2 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign for Vector2 {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}

impl Sub for Vector2 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl SubAssign for Vector2 {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        *self = *self - rhs;
    }
}

impl Mul<f64> for Vector2 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: f64) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl Mul<Vector2> for f64 {
    type Output = Vector2;
    #[inline]
    fn mul(self, rhs: Vector2) -> Vector2 {
        rhs * self
    }
}

impl std::ops::Div<f64> for Vector2 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: f64) -> Self {
        Self::new(self.x / rhs, self.y / rhs)
    }
}

impl Sub for Point2 {
    type Output = Vector2;
    #[inline]
    fn sub(self, rhs: Self) -> Vector2 {
        Vector2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Add<Vector2> for Point2 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Vector2) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub<Vector2> for Point2 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Vector2) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

// Operator impls: 3D.

impl Neg for Vector3 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

impl Add for Vector3 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl AddAssign for Vector3 {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}

impl Sub for Vector3 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl SubAssign for Vector3 {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        *self = *self - rhs;
    }
}

impl Mul<f64> for Vector3 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: f64) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}

impl Mul<Vector3> for f64 {
    type Output = Vector3;
    #[inline]
    fn mul(self, rhs: Vector3) -> Vector3 {
        rhs * self
    }
}

impl std::ops::Div<f64> for Vector3 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: f64) -> Self {
        Self::new(self.x / rhs, self.y / rhs, self.z / rhs)
    }
}

impl Sub for Point3 {
    type Output = Vector3;
    #[inline]
    fn sub(self, rhs: Self) -> Vector3 {
        Vector3::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl Add<Vector3> for Point3 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Vector3) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl Sub<Vector3> for Point3 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Vector3) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

// ---------------------------------------------------------------------------
// Directions
// ---------------------------------------------------------------------------

/// A unit vector in 2D. Always normalized; construct with [`Direction2::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Direction2 {
    vector: Vector2,
}

impl Direction2 {
    /// Unit direction along +x.
    pub const X: Self = Self {
        vector: Vector2::X,
    };
    /// Unit direction along +y.
    pub const Y: Self = Self {
        vector: Vector2::Y,
    };

    /// Normalize a vector into a direction, rejecting zero and non-finite
    /// input.
    #[inline]
    pub fn new(vector: Vector2) -> Option<Self> {
        let length = vector.length();
        if !length.is_finite() || length == 0.0 {
            return None;
        }
        let unit = vector / length;
        if unit.is_finite() {
            Some(Self { vector: unit })
        } else {
            None
        }
    }

    /// The underlying unit vector.
    #[inline]
    pub const fn as_vector(self) -> Vector2 {
        self.vector
    }

    /// Dot product with another direction.
    #[inline]
    pub fn dot(self, other: Self) -> f64 {
        self.vector.dot(other.vector)
    }

    /// 2D cross product with another direction.
    #[inline]
    pub fn cross(self, other: Self) -> f64 {
        self.vector.cross(other.vector)
    }

    /// Counter-clockwise perpendicular direction.
    #[inline]
    pub fn perp(self) -> Self {
        Self {
            vector: self.vector.perp(),
        }
    }

    /// Unsigned angle in radians between two directions, in `[0, pi]`.
    #[inline]
    pub fn angle_to(self, other: Self) -> f64 {
        self.cross(other).atan2(self.dot(other)).abs()
    }
}

impl Neg for Direction2 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self {
            vector: -self.vector,
        }
    }
}

/// A unit vector in 3D. Always normalized; construct with [`Direction3::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Direction3 {
    vector: Vector3,
}

impl Direction3 {
    /// Unit direction along +x.
    pub const X: Self = Self {
        vector: Vector3::X,
    };
    /// Unit direction along +y.
    pub const Y: Self = Self {
        vector: Vector3::Y,
    };
    /// Unit direction along +z.
    pub const Z: Self = Self {
        vector: Vector3::Z,
    };

    /// Normalize a vector into a direction, rejecting zero and non-finite
    /// input.
    #[inline]
    pub fn new(vector: Vector3) -> Option<Self> {
        let length = vector.length();
        if !length.is_finite() || length == 0.0 {
            return None;
        }
        let unit = vector / length;
        if unit.is_finite() {
            Some(Self { vector: unit })
        } else {
            None
        }
    }

    /// The underlying unit vector.
    #[inline]
    pub const fn as_vector(self) -> Vector3 {
        self.vector
    }

    /// Dot product with another direction.
    #[inline]
    pub fn dot(self, other: Self) -> f64 {
        self.vector.dot(other.vector)
    }

    /// Cross product with another direction (not necessarily unit).
    #[inline]
    pub fn cross(self, other: Self) -> Vector3 {
        self.vector.cross(other.vector)
    }

    /// Unsigned angle in radians between two directions, in `[0, pi]`.
    #[inline]
    pub fn angle_to(self, other: Self) -> f64 {
        self.cross(other).length().atan2(self.dot(other))
    }
}

impl Neg for Direction3 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self {
            vector: -self.vector,
        }
    }
}

// ---------------------------------------------------------------------------
// Axes
// ---------------------------------------------------------------------------

/// An oriented line in 2D: an origin point and a unit direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis2 {
    pub origin: Point2,
    pub direction: Direction2,
}

impl Axis2 {
    /// Construct an axis from an origin and a unit direction.
    #[inline]
    pub const fn new(origin: Point2, direction: Direction2) -> Self {
        Self { origin, direction }
    }

    /// The point at parameter `t` along the axis.
    #[inline]
    pub fn point_at(self, t: f64) -> Point2 {
        self.origin + self.direction.as_vector() * t
    }

    /// Orthogonal projection of a point onto the axis.
    #[inline]
    pub fn project_point(self, point: Point2) -> Point2 {
        let offset = point - self.origin;
        self.point_at(offset.dot(self.direction.as_vector()))
    }

    /// Distance from a point to the infinite line.
    #[inline]
    pub fn distance_to_point(self, point: Point2) -> f64 {
        (point - self.origin).cross(self.direction.as_vector()).abs()
    }

    /// Transform the axis by a rigid 2D transform.
    #[inline]
    pub fn transformed(self, transform: &Transform2) -> Self {
        Self {
            origin: transform.transform_point(self.origin),
            direction: transform.transform_direction(self.direction),
        }
    }
}

/// An oriented line in 3D: an origin point and a unit direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis3 {
    pub origin: Point3,
    pub direction: Direction3,
}

impl Axis3 {
    /// Construct an axis from an origin and a unit direction.
    #[inline]
    pub const fn new(origin: Point3, direction: Direction3) -> Self {
        Self { origin, direction }
    }

    /// The point at parameter `t` along the axis.
    #[inline]
    pub fn point_at(self, t: f64) -> Point3 {
        self.origin + self.direction.as_vector() * t
    }

    /// Orthogonal projection of a point onto the axis.
    #[inline]
    pub fn project_point(self, point: Point3) -> Point3 {
        let offset = point - self.origin;
        self.point_at(offset.dot(self.direction.as_vector()))
    }

    /// Distance from a point to the infinite line.
    #[inline]
    pub fn distance_to_point(self, point: Point3) -> f64 {
        (point - self.origin)
            .cross(self.direction.as_vector())
            .length()
    }

    /// Transform the axis by a rigid 3D transform.
    #[inline]
    pub fn transformed(self, transform: &Transform3) -> Self {
        Self {
            origin: transform.transform_point(self.origin),
            direction: transform.transform_direction(self.direction),
        }
    }
}

// ---------------------------------------------------------------------------
// Quaternion and rigid transforms
// ---------------------------------------------------------------------------

/// A unit quaternion representing a 3D rotation.
///
/// Fields are private so the unit-length invariant is preserved. Multiplication
/// composes rotations: `(a * b).rotate_vector(v)` equals
/// `a.rotate_vector(b.rotate_vector(v))`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quaternion {
    w: f64,
    x: f64,
    y: f64,
    z: f64,
}

impl Quaternion {
    /// The identity rotation.
    pub const IDENTITY: Self = Self {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Construct a unit quaternion from components, rejecting zero or
    /// non-finite input.
    #[inline]
    pub fn new(w: f64, x: f64, y: f64, z: f64) -> Option<Self> {
        let length = w.hypot(x).hypot(y).hypot(z);
        if !length.is_finite() || length == 0.0 {
            return None;
        }
        let q = Self {
            w: w / length,
            x: x / length,
            y: y / length,
            z: z / length,
        };
        if q.w.is_finite() && q.x.is_finite() && q.y.is_finite() && q.z.is_finite() {
            Some(q)
        } else {
            None
        }
    }

    /// Rotation by `angle` radians about a unit axis.
    #[inline]
    pub fn from_axis_angle(axis: Direction3, angle: f64) -> Self {
        let (sin, cos) = (0.5 * angle).sin_cos();
        let v = axis.as_vector() * sin;
        Self::new(cos, v.x, v.y, v.z).unwrap_or(Self::IDENTITY)
    }

    /// Components `(w, x, y, z)`.
    #[inline]
    pub const fn components(self) -> (f64, f64, f64, f64) {
        (self.w, self.x, self.y, self.z)
    }

    /// Scalar part.
    #[inline]
    pub const fn w(self) -> f64 {
        self.w
    }

    /// Vector part `(x, y, z)`.
    #[inline]
    pub const fn xyz(self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }

    /// Squared Euclidean norm.
    #[inline]
    pub fn length_squared(self) -> f64 {
        self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z
    }

    /// Normalize to unit length, or `None` for zero/non-finite input.
    #[inline]
    pub fn normalized(self) -> Option<Self> {
        Self::new(self.w, self.x, self.y, self.z)
    }

    /// Quaternion conjugate; for a unit quaternion this is the inverse
    /// rotation.
    #[inline]
    pub fn conjugate(self) -> Self {
        Self {
            w: self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }

    /// Rotate a vector by this rotation.
    #[inline]
    pub fn rotate_vector(self, v: Vector3) -> Vector3 {
        let q = Vector3::new(self.x, self.y, self.z);
        let t = q.cross(v) * 2.0;
        v + t * self.w + q.cross(t)
    }

    /// Row-major 3x3 rotation matrix corresponding to this quaternion.
    #[inline]
    pub fn to_rotation_matrix(self) -> [[f64; 3]; 3] {
        let (w, x, y, z) = (self.w, self.x, self.y, self.z);
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;
        [
            [1.0 - 2.0 * (yy + zz), 2.0 * (xy - wz), 2.0 * (xz + wy)],
            [2.0 * (xy + wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz - wx)],
            [2.0 * (xz - wy), 2.0 * (yz + wx), 1.0 - 2.0 * (xx + yy)],
        ]
    }
}

impl Mul for Quaternion {
    type Output = Self;
    /// Hamilton product, renormalized to unit length.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        let w = self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z;
        let x = self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y;
        let y = self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x;
        let z = self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w;
        Self::new(w, x, y, z).unwrap_or(Self::IDENTITY)
    }
}

/// Rigid 3D transform: `p' = R * p + t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3 {
    rotation: Quaternion,
    translation: Vector3,
}

impl Transform3 {
    /// The identity transform.
    pub const IDENTITY: Self = Self {
        rotation: Quaternion::IDENTITY,
        translation: Vector3::ZERO,
    };

    /// Pure translation.
    #[inline]
    pub const fn from_translation(translation: Vector3) -> Self {
        Self {
            rotation: Quaternion::IDENTITY,
            translation,
        }
    }

    /// Pure rotation about the origin.
    #[inline]
    pub const fn from_rotation(rotation: Quaternion) -> Self {
        Self {
            rotation,
            translation: Vector3::ZERO,
        }
    }

    /// Rotation and translation.
    #[inline]
    pub const fn from_translation_rotation(
        translation: Vector3,
        rotation: Quaternion,
    ) -> Self {
        Self {
            rotation,
            translation,
        }
    }

    /// Rotation by `angle` radians about an axis through the origin.
    #[inline]
    pub fn from_axis_angle(axis: Direction3, angle: f64) -> Self {
        Self::from_rotation(Quaternion::from_axis_angle(axis, angle))
    }

    /// Rotation by `angle` radians about the line `(origin, axis)`.
    #[inline]
    pub fn around_axis(origin: Point3, axis: Direction3, angle: f64) -> Self {
        let rotation = Quaternion::from_axis_angle(axis, angle);
        let rotated_origin = rotation.rotate_vector(origin.to_vector());
        Self {
            rotation,
            translation: origin.to_vector() - rotated_origin,
        }
    }

    /// Rotation component.
    #[inline]
    pub const fn rotation(self) -> Quaternion {
        self.rotation
    }

    /// Translation component.
    #[inline]
    pub const fn translation(self) -> Vector3 {
        self.translation
    }

    /// Image of a point.
    #[inline]
    pub fn transform_point(self, point: Point3) -> Point3 {
        (self.rotation.rotate_vector(point.to_vector()) + self.translation).to_point()
    }

    /// Image of a free vector (translation does not apply).
    #[inline]
    pub fn transform_vector(self, vector: Vector3) -> Vector3 {
        self.rotation.rotate_vector(vector)
    }

    /// Image of a unit direction.
    #[inline]
    pub fn transform_direction(self, direction: Direction3) -> Direction3 {
        Direction3::new(self.rotation.rotate_vector(direction.as_vector()))
            .unwrap_or(direction)
    }

    /// Axis-aligned box containing the transformed corners of `aabb`.
    #[inline]
    pub fn transform_aabb(self, aabb: &Aabb3) -> Aabb3 {
        let Some(corners) = aabb.corners() else {
            return Aabb3::empty();
        };
        let mut result = Aabb3::empty();
        for corner in corners {
            result.include_point(self.transform_point(corner));
        }
        result
    }

    /// Inverse rigid transform.
    #[inline]
    pub fn inverse(self) -> Self {
        let inv_rotation = self.rotation.conjugate();
        let inv_translation = -inv_rotation.rotate_vector(self.translation);
        Self {
            rotation: inv_rotation,
            translation: inv_translation,
        }
    }

    /// Matrix product `self * other`: apply `other` first, then `self`.
    #[inline]
    pub fn compose(self, other: Self) -> Self {
        Self {
            rotation: self.rotation * other.rotation,
            translation: self.rotation.rotate_vector(other.translation) + self.translation,
        }
    }

    /// Apply `self` first, then `next`.
    #[inline]
    pub fn then(self, next: Self) -> Self {
        next.compose(self)
    }

    /// Row-major 4x4 homogeneous matrix.
    #[inline]
    pub fn to_matrix(self) -> [[f64; 4]; 4] {
        let r = self.rotation.to_rotation_matrix();
        let t = self.translation;
        [
            [r[0][0], r[0][1], r[0][2], t.x],
            [r[1][0], r[1][1], r[1][2], t.y],
            [r[2][0], r[2][1], r[2][2], t.z],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }
}

impl Mul for Transform3 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        self.compose(rhs)
    }
}

/// Rigid 2D transform: rotation by an angle plus translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2 {
    cos: f64,
    sin: f64,
    translation: Vector2,
}

impl Transform2 {
    /// The identity transform.
    pub const IDENTITY: Self = Self {
        cos: 1.0,
        sin: 0.0,
        translation: Vector2::ZERO,
    };

    /// Pure translation.
    #[inline]
    pub const fn from_translation(translation: Vector2) -> Self {
        Self {
            cos: 1.0,
            sin: 0.0,
            translation,
        }
    }

    /// Pure rotation about the origin by `angle` radians.
    #[inline]
    pub fn from_rotation(angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self {
            cos,
            sin,
            translation: Vector2::ZERO,
        }
    }

    /// Rotation by `angle` radians followed by translation.
    #[inline]
    pub fn from_rotation_translation(angle: f64, translation: Vector2) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self {
            cos,
            sin,
            translation,
        }
    }

    /// Rotation by `angle` radians about `center`.
    #[inline]
    pub fn around_point(center: Point2, angle: f64) -> Self {
        let rotation = Self::from_rotation(angle);
        let rotated_center = rotation.transform_point(center);
        Self {
            cos: rotation.cos,
            sin: rotation.sin,
            translation: center.to_vector() - rotated_center.to_vector(),
        }
    }

    /// Translation component.
    #[inline]
    pub const fn translation(self) -> Vector2 {
        self.translation
    }

    /// Image of a point.
    #[inline]
    pub fn transform_point(self, point: Point2) -> Point2 {
        Point2::new(
            self.cos * point.x - self.sin * point.y + self.translation.x,
            self.sin * point.x + self.cos * point.y + self.translation.y,
        )
    }

    /// Image of a free vector (translation does not apply).
    #[inline]
    pub fn transform_vector(self, vector: Vector2) -> Vector2 {
        Vector2::new(
            self.cos * vector.x - self.sin * vector.y,
            self.sin * vector.x + self.cos * vector.y,
        )
    }

    /// Image of a unit direction.
    #[inline]
    pub fn transform_direction(self, direction: Direction2) -> Direction2 {
        let rotated = self.transform_vector(direction.as_vector());
        Direction2::new(rotated).unwrap_or(direction)
    }

    /// Axis-aligned box containing the transformed corners of `aabb`.
    #[inline]
    pub fn transform_aabb(self, aabb: &Aabb2) -> Aabb2 {
        let Some(corners) = aabb.corners() else {
            return Aabb2::empty();
        };
        let mut result = Aabb2::empty();
        for corner in corners {
            result.include_point(self.transform_point(corner));
        }
        result
    }

    /// Inverse rigid transform.
    #[inline]
    pub fn inverse(self) -> Self {
        let inverse_rotation = Self {
            cos: self.cos,
            sin: -self.sin,
            translation: Vector2::ZERO,
        };
        Self {
            cos: self.cos,
            sin: -self.sin,
            translation: -inverse_rotation.transform_vector(self.translation),
        }
    }

    /// Matrix product `self * other`: apply `other` first, then `self`.
    #[inline]
    pub fn compose(self, other: Self) -> Self {
        Self {
            cos: self.cos * other.cos - self.sin * other.sin,
            sin: self.sin * other.cos + self.cos * other.sin,
            translation: self.transform_vector(other.translation) + self.translation,
        }
    }

    /// Apply `self` first, then `next`.
    #[inline]
    pub fn then(self, next: Self) -> Self {
        next.compose(self)
    }

    /// Row-major 3x3 homogeneous matrix.
    #[inline]
    pub fn to_matrix(self) -> [[f64; 3]; 3] {
        [
            [self.cos, -self.sin, self.translation.x],
            [self.sin, self.cos, self.translation.y],
            [0.0, 0.0, 1.0],
        ]
    }
}

impl Mul for Transform2 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        self.compose(rhs)
    }
}

// ---------------------------------------------------------------------------
// Axis-aligned bounding boxes
// ---------------------------------------------------------------------------

/// Axis-aligned bounding box in 2D. An empty box has `min > max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb2 {
    pub min: Point2,
    pub max: Point2,
}

impl Default for Aabb2 {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl Aabb2 {
    /// The empty box.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            min: Point2::new(f64::INFINITY, f64::INFINITY),
            max: Point2::new(f64::NEG_INFINITY, f64::NEG_INFINITY),
        }
    }

    /// Box containing one point.
    #[inline]
    pub const fn from_point(point: Point2) -> Self {
        Self {
            min: point,
            max: point,
        }
    }

    /// Construct from min/max corners when `min <= max` component-wise.
    #[inline]
    pub fn from_min_max(min: Point2, max: Point2) -> Option<Self> {
        if min.is_finite() && max.is_finite() && min.x <= max.x && min.y <= max.y {
            Some(Self { min, max })
        } else {
            None
        }
    }

    /// Box containing all given points; empty when the iterator is empty.
    #[inline]
    pub fn from_points<I: IntoIterator<Item = Point2>>(points: I) -> Self {
        let mut result = Self::empty();
        for point in points {
            result.include_point(point);
        }
        result
    }

    /// True when the box contains no points.
    #[inline]
    pub fn is_empty(self) -> bool {
        !(self.min.x <= self.max.x && self.min.y <= self.max.y)
    }

    /// Expand the box to include a point.
    #[inline]
    pub fn include_point(&mut self, point: Point2) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
    }

    /// Expand the box to include another box.
    #[inline]
    pub fn include_aabb(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        self.include_point(other.min);
        self.include_point(other.max);
    }

    /// Smallest box containing both inputs.
    #[inline]
    pub fn union(self, other: Self) -> Self {
        let mut result = self;
        result.include_aabb(other);
        result
    }

    /// Inclusive point containment.
    #[inline]
    pub fn contains_point(self, point: Point2) -> bool {
        !self.is_empty()
            && point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
    }

    /// Inclusive box containment.
    #[inline]
    pub fn contains_aabb(self, other: Self) -> bool {
        if other.is_empty() {
            return true;
        }
        !self.is_empty()
            && other.min.x >= self.min.x
            && other.max.x <= self.max.x
            && other.min.y >= self.min.y
            && other.max.y <= self.max.y
    }

    /// The four corners in `[min, (max.x, min.y), max, (min.x, max.y)]`
    /// order, or `None` when empty.
    #[inline]
    pub fn corners(self) -> Option<[Point2; 4]> {
        if self.is_empty() {
            None
        } else {
            Some([
                self.min,
                Point2::new(self.max.x, self.min.y),
                self.max,
                Point2::new(self.min.x, self.max.y),
            ])
        }
    }

    /// Center point, or `None` when empty.
    #[inline]
    pub fn center(self) -> Option<Point2> {
        if self.is_empty() {
            None
        } else {
            Some(self.min.midpoint(self.max))
        }
    }

    /// Width and height, or `None` when empty.
    #[inline]
    pub fn extents(self) -> Option<Vector2> {
        if self.is_empty() {
            None
        } else {
            Some(self.max - self.min)
        }
    }

    /// Area; zero for the empty box.
    #[inline]
    pub fn area(self) -> f64 {
        match self.extents() {
            Some(extents) => extents.x * extents.y,
            None => 0.0,
        }
    }

    /// Apply a rigid 2D transform to the box.
    #[inline]
    pub fn transformed(self, transform: Transform2) -> Self {
        transform.transform_aabb(&self)
    }
}

/// Axis-aligned bounding box in 3D. An empty box has `min > max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb3 {
    pub min: Point3,
    pub max: Point3,
}

impl Default for Aabb3 {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl Aabb3 {
    /// The empty box.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            min: Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY),
            max: Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
        }
    }

    /// Box containing one point.
    #[inline]
    pub const fn from_point(point: Point3) -> Self {
        Self {
            min: point,
            max: point,
        }
    }

    /// Construct from min/max corners when `min <= max` component-wise.
    #[inline]
    pub fn from_min_max(min: Point3, max: Point3) -> Option<Self> {
        if min.is_finite()
            && max.is_finite()
            && min.x <= max.x
            && min.y <= max.y
            && min.z <= max.z
        {
            Some(Self { min, max })
        } else {
            None
        }
    }

    /// Box containing all given points; empty when the iterator is empty.
    #[inline]
    pub fn from_points<I: IntoIterator<Item = Point3>>(points: I) -> Self {
        let mut result = Self::empty();
        for point in points {
            result.include_point(point);
        }
        result
    }

    /// True when the box contains no points.
    #[inline]
    pub fn is_empty(self) -> bool {
        !(self.min.x <= self.max.x && self.min.y <= self.max.y && self.min.z <= self.max.z)
    }

    /// Expand the box to include a point.
    #[inline]
    pub fn include_point(&mut self, point: Point3) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.min.z = self.min.z.min(point.z);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
        self.max.z = self.max.z.max(point.z);
    }

    /// Expand the box to include another box.
    #[inline]
    pub fn include_aabb(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        self.include_point(other.min);
        self.include_point(other.max);
    }

    /// Smallest box containing both inputs.
    #[inline]
    pub fn union(self, other: Self) -> Self {
        let mut result = self;
        result.include_aabb(other);
        result
    }

    /// Inclusive point containment.
    #[inline]
    pub fn contains_point(self, point: Point3) -> bool {
        !self.is_empty()
            && point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
            && point.z >= self.min.z
            && point.z <= self.max.z
    }

    /// Inclusive box containment.
    #[inline]
    pub fn contains_aabb(self, other: Self) -> bool {
        if other.is_empty() {
            return true;
        }
        !self.is_empty()
            && other.min.x >= self.min.x
            && other.max.x <= self.max.x
            && other.min.y >= self.min.y
            && other.max.y <= self.max.y
            && other.min.z >= self.min.z
            && other.max.z <= self.max.z
    }

    /// The eight corners, or `None` when empty.
    #[inline]
    pub fn corners(self) -> Option<[Point3; 8]> {
        if self.is_empty() {
            return None;
        }
        let xs = [self.min.x, self.max.x];
        let ys = [self.min.y, self.max.y];
        let zs = [self.min.z, self.max.z];
        let mut corners = [self.min; 8];
        let mut index = 0;
        for z in zs {
            for y in ys {
                for x in xs {
                    corners[index] = Point3::new(x, y, z);
                    index += 1;
                }
            }
        }
        Some(corners)
    }

    /// Center point, or `None` when empty.
    #[inline]
    pub fn center(self) -> Option<Point3> {
        if self.is_empty() {
            None
        } else {
            Some(self.min.midpoint(self.max))
        }
    }

    /// Width, height and depth, or `None` when empty.
    #[inline]
    pub fn extents(self) -> Option<Vector3> {
        if self.is_empty() {
            None
        } else {
            Some(self.max - self.min)
        }
    }

    /// Volume; zero for the empty box.
    #[inline]
    pub fn volume(self) -> f64 {
        match self.extents() {
            Some(extents) => extents.x * extents.y * extents.z,
            None => 0.0,
        }
    }

    /// Apply a rigid 3D transform to the box.
    #[inline]
    pub fn transformed(self, transform: Transform3) -> Self {
        transform.transform_aabb(&self)
    }
}

crate::snapshot_struct!(Point2 { x, y });
crate::snapshot_struct!(Point3 { x, y, z });
crate::snapshot_struct!(Vector3 { x, y, z });
crate::snapshot_struct!(Direction3 { vector });
crate::snapshot_struct!(Axis3 { origin, direction });
crate::snapshot_struct!(Quaternion { w, x, y, z });

impl crate::snapshot::Snapshot for Transform3 {
    #[inline]
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        // Nearly every placement is the identity.
        let identity = *self == Self::IDENTITY;
        identity.write(out)?;
        if !identity {
            self.rotation.write(out)?;
            self.translation.write(out)?;
        }
        Some(())
    }
    #[inline]
    fn read(input: &mut crate::snapshot::Reader<'_>) -> Option<Self> {
        if bool::read(input)? {
            return Some(Self::IDENTITY);
        }
        Some(Self {
            rotation: Quaternion::read(input)?,
            translation: Vector3::read(input)?,
        })
    }
}
