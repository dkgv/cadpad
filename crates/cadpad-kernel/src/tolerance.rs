//! Single source of every tolerance in the Cadpad kernel crate (F2).
//!
//! # Policy
//!
//! Geometric tolerances are part of the kernel's public contract. No other
//! module in `cadpad-kernel` may contain a tolerance literal; the scan test in
//! `tests/tolerance_policy.rs` enforces this. The developer-facing policy is
//! documented in `docs/kernel-decisions/F2-tolerance.md`.
//!
//! - [`LINEAR_TOLERANCE_MM`] is the default linear tolerance for derived
//!   geometry. [`CONFUSION_TOLERANCE_MM`] is the point/vertex coincidence
//!   threshold; both share the same 1e-7 mm seed so that coincidence and
//!   linear acceptance cannot disagree.
//! - [`ANGULAR_TOLERANCE_RAD`] is the angular tolerance for parallelism and
//!   orthogonality checks.
//! - [`EntityTolerance`] carries the tolerance each entity owns. New exact
//!   entities start at [`EntityTolerance::exact`]; merging inputs keeps the
//!   component-wise maximum; each non-rigid reconstruction step adds
//!   [`OPERATION_TOLERANCE_GROWTH_MM`]; rigid transforms preserve tolerances;
//!   growth saturates at [`MAX_ENTITY_TOLERANCE_MM`].
//!
//! Predicate filter factors are static error bounds, not geometric tolerances.
//! They are kept here anyway so every numeric threshold in the crate has one
//! documented home.

// ---------------------------------------------------------------------------
// Geometric tolerance policy
// ---------------------------------------------------------------------------

/// Default linear tolerance in millimetres for derived geometry.
pub const LINEAR_TOLERANCE_MM: f64 = 1e-7;

/// Point, vertex and edge coincidence tolerance in millimetres.
pub const CONFUSION_TOLERANCE_MM: f64 = 1e-7;

/// Angular tolerance in radians for parallelism and orthogonality tests.
pub const ANGULAR_TOLERANCE_RAD: f64 = 1e-12;

/// Absolute direction-dot threshold below which a ray and surface normal are
/// treated as grazing during curved-solid ray classification.
pub const RAY_GRAZING_COSINE_TOLERANCE: f64 = 1.0e-4;

/// Linear tolerance added per non-rigid reconstruction step of an entity.
pub const OPERATION_TOLERANCE_GROWTH_MM: f64 = 1e-9;

/// Upper bound on accumulated per-entity linear tolerance in millimetres.
pub const MAX_ENTITY_TOLERANCE_MM: f64 = 1e-4;

/// Tolerance owned by one topological or geometric entity.
///
/// See the module documentation and `docs/kernel-decisions/F2-tolerance.md`
/// for the growth rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTolerance {
    /// Linear tolerance in millimetres.
    pub linear_mm: f64,
    /// Angular tolerance in radians.
    pub angular_rad: f64,
}

impl EntityTolerance {
    /// Seed tolerance for an exact analytic entity.
    pub const fn exact() -> Self {
        Self {
            linear_mm: LINEAR_TOLERANCE_MM,
            angular_rad: ANGULAR_TOLERANCE_RAD,
        }
    }

    /// Tolerance with a caller-supplied linear bound and the default angular
    /// bound.
    pub fn from_linear_mm(linear_mm: f64) -> Self {
        Self {
            linear_mm: linear_mm.max(CONFUSION_TOLERANCE_MM),
            angular_rad: ANGULAR_TOLERANCE_RAD,
        }
    }

    /// Component-wise maximum used when an operation consumes several inputs.
    pub fn merge(self, other: Self) -> Self {
        Self {
            linear_mm: self.linear_mm.max(other.linear_mm),
            angular_rad: self.angular_rad.max(other.angular_rad),
        }
    }

    /// Grow tolerance by `steps` non-rigid reconstruction operations.
    ///
    /// Growth is additive and saturates at [`MAX_ENTITY_TOLERANCE_MM`].
    pub fn grown_by(self, steps: u32) -> Self {
        let added = steps as f64 * OPERATION_TOLERANCE_GROWTH_MM;
        Self {
            linear_mm: (self.linear_mm + added).min(
                MAX_ENTITY_TOLERANCE_MM.max(self.linear_mm),
            ),
            angular_rad: self.angular_rad,
        }
    }

    /// Rigid motions preserve lengths and angles, so tolerance is unchanged.
    pub fn after_rigid_transform(self) -> Self {
        self
    }

    /// True when this tolerance is at least as permissive as `other`.
    pub fn covers(self, other: Self) -> bool {
        self.linear_mm >= other.linear_mm && self.angular_rad >= other.angular_rad
    }
}

// ---------------------------------------------------------------------------
// Predicate filter error bounds (F3)
// ---------------------------------------------------------------------------
//
// Shewchuk-style forward error bounds for the floating-point filters. These
// are machine-epsilon derived constants, not geometric tolerances, and are
// used only to decide when the exact escalation path is required.

/// Static filter factor for `orient2d`: `(3 + 16*eps) * eps`.
pub(crate) const ORIENT2D_FILTER_FACTOR: f64 =
    (3.0 + 16.0 * f64::EPSILON) * f64::EPSILON;

/// Static filter factor for `orient3d`: `(7 + 56*eps) * eps`.
pub(crate) const ORIENT3D_FILTER_FACTOR: f64 =
    (7.0 + 56.0 * f64::EPSILON) * f64::EPSILON;

/// Static filter factor for `incircle`: `(10 + 96*eps) * eps`.
pub(crate) const INCIRCLE_FILTER_FACTOR: f64 =
    (10.0 + 96.0 * f64::EPSILON) * f64::EPSILON;

/// Minimum resolvable length for constructing a helical ruling and inverting it.
pub(crate) const HELIX_RESOLUTION_MM: f64 = 1e-12;
/// Minimum radial clearance of a helical profile from its axis.
pub(crate) const HELIX_AXIS_CLEARANCE_MM: f64 = 1e-9;
/// Relative tolerance for recognizing straight sides of a sampled UV strip.
pub(crate) const STRIP_RELATIVE_TOLERANCE: f64 = 1e-9;
/// Absolute and span-relative limits when joining sampled parameter curves.
pub(crate) const PCURVE_JOIN_ABSOLUTE: f64 = 1e-9;
pub(crate) const PCURVE_JOIN_RELATIVE: f64 = 1e-7;
