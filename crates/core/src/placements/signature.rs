//! Content-based identity of a fitted feature.
//!
//! Feature ids (`cylinder_2`) are numbered by descending area, so they change
//! when a part is re-exported with another triangulation. A
//! [`FeatureSignature`] describes a feature by what it IS, so it can be found
//! again in a re-fitted copy of the part. Nothing here looks at names.
//!
//! A signature is invariant under rigid motion of the part (a re-export in
//! another frame), and consists of:
//!
//! * the surface kind and side, and its intrinsic numbers: radius (cylinder,
//!   sphere, torus major), minor radius, cone half angle, and for threads the
//!   major and minor radius, pitch and hand;
//! * the area and the axial span length;
//! * where the feature is, without a frame: the distance from the feature's
//!   area centroid to the area centroid of the whole part, and the cosine
//!   between the feature's direction (plane normal, cone axis; for
//!   cylinders and tori the axis up to sign) and the line from the part's
//!   centroid to the feature's. The direction is left out when the feature's
//!   centroid is within 1% of the part's diagonal of the part's own, where
//!   the line has no meaning (a bore through the middle).
//!
//! Matching ([`resolve`]) compares these with the numeric tolerances in
//! [`Tolerances`]. They are loose enough for another tessellation of the
//! same surfaces (a polygon of 48 or 72 sides fits the same radius to a few
//! thousandths) and tight enough that a different thread size, pitch, hand,
//! or a plain bore instead of a thread never matches.
//!
//! Features that are interchangeable by a symmetry of the part (the two faces
//! of a washer, two identical holes placed symmetrically) have the SAME
//! signature. That is intended: such a feature cannot be told apart by shape,
//! so the match is ambiguous and the engine asks instead of guessing.
use crate::mates::types::{Feature, Hand, Mesh, Side, Surface, Thread};
use glam::DVec3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadSignature {
    pub major_radius: f64,
    pub minor_radius: f64,
    pub pitch: Option<f64>,
    pub hand: Option<Hand>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureSignature {
    pub kind: SurfaceKind,
    pub side: Option<Side>,
    /// Cylinder or sphere radius; torus major radius.
    pub radius: Option<f64>,
    pub minor_radius: Option<f64>,
    /// Cone half angle, radians.
    pub half_angle: Option<f64>,
    pub thread: Option<ThreadSignature>,
    /// Mm².
    pub area: f64,
    /// Length of the span along the axis, mm.
    pub axial_length: Option<f64>,
    /// Mm from the part's area centroid to the feature's.
    pub centroid_distance: f64,
    /// Cosine of the angle between the feature's direction and the line from
    /// the part's centroid to the feature's; absent for spheres and when the
    /// two centroids coincide.
    pub direction_cosine: Option<f64>,
}

/// Numeric tolerances of [`matches`]. `rel` is a fraction of the larger
/// value, `abs` is in the value's unit; a pair matches within `abs + rel * max`.
#[derive(Clone, Copy, Debug)]
pub struct Tolerances {
    pub radius_rel: f64,
    pub radius_abs: f64,
    pub angle_abs: f64,
    pub area_rel: f64,
    pub area_abs: f64,
    pub length_rel: f64,
    pub length_abs: f64,
    pub distance_rel: f64,
    pub distance_abs: f64,
    pub cosine_abs: f64,
}

pub const TOLERANCES: Tolerances = Tolerances {
    radius_rel: 0.02,
    radius_abs: 0.02,
    angle_abs: 0.02,
    area_rel: 0.15,
    area_abs: 0.5,
    length_rel: 0.05,
    length_abs: 0.1,
    distance_rel: 0.02,
    distance_abs: 0.5,
    cosine_abs: 0.03,
};

/// What a signature is measured against: the part's area centroid and size.
#[derive(Clone, Copy, Debug)]
pub struct PartFrame {
    pub centroid: DVec3,
    /// Diagonal of the bounding box, mm.
    pub diagonal: f64,
}

impl PartFrame {
    /// Area-weighted centroid of all triangles, and the bounding box diagonal.
    pub fn of(mesh: &Mesh) -> Self {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for v in &mesh.vertices {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
        Self {
            centroid: centroid_of(mesh, 0..mesh.triangles.len()),
            diagonal: if mesh.vertices.is_empty() {
                0.0
            } else {
                (hi - lo).length()
            },
        }
    }
}

/// Below this share of the part's diagonal, a feature's centroid is taken to
/// be AT the part's centroid and the direction between them is noise.
const CENTRAL: f64 = 0.01;

/// Stored numbers are rounded to a millionth: far inside every tolerance, and
/// short decimals survive a round trip through JSON exactly.
fn q(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

pub(crate) fn centroid_of(mesh: &Mesh, triangles: impl Iterator<Item = usize>) -> DVec3 {
    let (mut sum, mut weight) = (DVec3::ZERO, 0.0);
    for t in triangles {
        let [a, b, c] = mesh.corners(t);
        let w = mesh.area(t);
        sum += (a + b + c) / 3.0 * w;
        weight += w;
    }
    if weight > 0.0 {
        sum / weight
    } else {
        DVec3::ZERO
    }
}

fn direction(feature: &Feature) -> Option<(DVec3, bool)> {
    // (direction, sign is meaningful)
    let unit = |a: &[f64; 3]| DVec3::from_array(*a).normalize_or_zero();
    match &feature.surface {
        Surface::Plane { normal, .. } => Some((unit(normal), true)),
        Surface::Cone { axis, .. } => Some((unit(axis), true)),
        Surface::Cylinder { axis, .. } | Surface::Torus { axis, .. } => Some((unit(axis), false)),
        Surface::Sphere { .. } => None,
    }
}

/// The signature of `feature` of `mesh`; `frame` is `PartFrame::of(mesh)`.
pub fn signature(mesh: &Mesh, feature: &Feature, frame: &PartFrame) -> FeatureSignature {
    let here = centroid_of(mesh, feature.triangles.iter().map(|t| *t as usize));
    let offset = here - frame.centroid;
    let distance = offset.length();
    let direction_cosine = if distance > CENTRAL * frame.diagonal && distance > 1e-6 {
        direction(feature).map(|(d, signed)| {
            let c = d.dot(offset / distance);
            if signed { c } else { c.abs() }
        })
    } else {
        None
    };
    let (kind, side, radius, minor_radius, half_angle, thread): (_, _, _, _, _, Option<Thread>) =
        match &feature.surface {
            Surface::Plane { .. } => (SurfaceKind::Plane, None, None, None, None, None),
            Surface::Cylinder {
                radius,
                side,
                thread,
                ..
            } => (
                SurfaceKind::Cylinder,
                Some(*side),
                Some(*radius),
                None,
                None,
                *thread,
            ),
            Surface::Cone {
                half_angle, side, ..
            } => (
                SurfaceKind::Cone,
                Some(*side),
                None,
                None,
                Some(*half_angle),
                None,
            ),
            Surface::Sphere { radius, side, .. } => (
                SurfaceKind::Sphere,
                Some(*side),
                Some(*radius),
                None,
                None,
                None,
            ),
            Surface::Torus {
                major_radius,
                minor_radius,
                side,
                ..
            } => (
                SurfaceKind::Torus,
                Some(*side),
                Some(*major_radius),
                Some(*minor_radius),
                None,
                None,
            ),
        };
    FeatureSignature {
        kind,
        side,
        radius: radius.map(q),
        minor_radius: minor_radius.map(q),
        half_angle: half_angle.map(q),
        thread: thread.map(|t| ThreadSignature {
            major_radius: q(t.major_radius),
            minor_radius: q(t.minor_radius),
            pitch: t.pitch.map(q),
            hand: t.hand,
        }),
        area: q(feature.area),
        axial_length: feature.axial_span.map(|[a, b]| q((b - a).abs())),
        centroid_distance: q(distance),
        direction_cosine: direction_cosine.map(q),
    }
}

fn close(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    (a - b).abs() <= abs + rel * a.abs().max(b.abs())
}

fn both<T>(a: &Option<T>, b: &Option<T>, same: impl Fn(&T, &T) -> bool) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same(a, b),
        _ => false,
    }
}

/// Whether `current` is the feature `stored` described, within `t`. Every
/// field must agree, including which optional fields are present.
pub fn matches_within(
    stored: &FeatureSignature,
    current: &FeatureSignature,
    t: &Tolerances,
) -> bool {
    let radius = |a: &f64, b: &f64| close(*a, *b, t.radius_rel, t.radius_abs);
    stored.kind == current.kind
        && stored.side == current.side
        && both(&stored.radius, &current.radius, radius)
        && both(&stored.minor_radius, &current.minor_radius, radius)
        && both(&stored.half_angle, &current.half_angle, |a, b| {
            (a - b).abs() <= t.angle_abs
        })
        && both(&stored.thread, &current.thread, |a, b| {
            radius(&a.major_radius, &b.major_radius)
                && radius(&a.minor_radius, &b.minor_radius)
                && both(&a.pitch, &b.pitch, |p, q| {
                    close(*p, *q, t.radius_rel, t.radius_abs)
                })
                && a.hand == b.hand
        })
        && close(stored.area, current.area, t.area_rel, t.area_abs)
        && both(&stored.axial_length, &current.axial_length, |a, b| {
            close(*a, *b, t.length_rel, t.length_abs)
        })
        && close(
            stored.centroid_distance,
            current.centroid_distance,
            t.distance_rel,
            t.distance_abs,
        )
        && both(
            &stored.direction_cosine,
            &current.direction_cosine,
            |a, b| (a - b).abs() <= t.cosine_abs,
        )
}

pub fn matches(stored: &FeatureSignature, current: &FeatureSignature) -> bool {
    matches_within(stored, current, &TOLERANCES)
}

/// Result of looking a stored signature up among the current features.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// Exactly one feature matches: its index.
    Unique(usize),
    /// No feature matches.
    Missing,
    /// Several match (indices); none is preferred.
    Ambiguous(Vec<usize>),
}

/// Find `stored` among `current` signatures. Exactly one match is a
/// success; zero or several are reported, never resolved by closeness.
pub fn resolve(stored: &FeatureSignature, current: &[FeatureSignature]) -> Resolved {
    let hits: Vec<usize> = current
        .iter()
        .enumerate()
        .filter(|(_, c)| matches(stored, c))
        .map(|(i, _)| i)
        .collect();
    match hits.len() {
        0 => Resolved::Missing,
        1 => Resolved::Unique(hits[0]),
        _ => Resolved::Ambiguous(hits),
    }
}

/// A short plain description for messages, from the signature only.
pub fn describe(s: &FeatureSignature) -> String {
    let side = match s.side {
        Some(Side::Outward) => "outward ",
        Some(Side::Inward) => "inward ",
        None => "",
    };
    let kind = match s.kind {
        SurfaceKind::Plane => format!("plane of {:.0} mm²", s.area),
        SurfaceKind::Cylinder => match s.thread {
            Some(t) => format!(
                "threaded cylinder (radius {:.2} mm, pitch {})",
                s.radius.unwrap_or(t.major_radius),
                t.pitch
                    .map_or("unknown".to_string(), |p| format!("{p:.2} mm")),
            ),
            None => format!("cylinder of radius {:.2} mm", s.radius.unwrap_or(0.0)),
        },
        SurfaceKind::Cone => format!(
            "cone of {:.0}° half angle",
            s.half_angle.unwrap_or(0.0).to_degrees()
        ),
        SurfaceKind::Sphere => format!("sphere of radius {:.2} mm", s.radius.unwrap_or(0.0)),
        SurfaceKind::Torus => format!("torus of radius {:.2} mm", s.radius.unwrap_or(0.0)),
    };
    format!("{side}{kind}")
}
