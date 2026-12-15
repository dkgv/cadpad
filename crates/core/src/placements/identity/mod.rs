//! Persistent identity of fitted faces across model changes.
//!
//! A requirement (or anything else) that refers to a face of a part keeps a
//! [`FaceIdentity`] of it, captured once from the geometry it was picked on.
//! After the part changes (a parameter edit, a source edit, a re-export, a
//! moved file), [`reidentify`] finds those faces again in the current
//! geometry, all of one part's faces together, or says why it cannot:
//!
//! * `Unique`: exactly one current face is the stored one, by a clear margin
//!   over every other candidate and consistently with the other faces of the
//!   same set and their neighbours. Use it.
//! * `Missing`: no current face fits (the face was removed or changed beyond
//!   tolerance). The caller fails, naming the face.
//! * `Ambiguous`: several current faces fit equally well (a symmetry of the
//!   part, or too little context). The caller fails, naming the candidates.
//!
//! Never a closest match. The method is deterministic seed-and-grow matching
//! on pose-free, relational descriptors (after Jones et al., "B-rep Matching
//! for Collaborating Across CAD Systems", ACM TOG 2023, with rule-based
//! scoring instead of a learned one).
//!
//! Callers treat [`FaceIdentity`] as opaque.
//!
//! # Descriptor
//!
//! Everything is pose-free (no frame, no ids) and stored as integers:
//!
//! * intrinsic: kind, side, radius, minor radius, half angle, thread pitch,
//!   area, axial length;
//! * context: every adjacent fitted face (sharing a mesh edge or vertex),
//!   with its own kind, side and radius, and how it sits against this face:
//!   the angle between their directions, the signed offset when that is
//!   meaningful (parallel planes, an axis parallel to a plane, a centre and
//!   a plane), and whether the edge between them is convex, concave or
//!   smooth. Convexity is what tells a pocket wall from an outer wall;
//! * set: the same angle and offset against every other face captured in the
//!   same call, and the distance between face centres, so a set is matched
//!   jointly;
//! * position: where the face centre sits in the part's bounding box. Only
//!   used to order the candidates listed in an `Ambiguous` result, never to
//!   decide.
//!
//! # Matching
//!
//! Per stored face the candidates are the current faces that agree on the
//! intrinsics within tolerance (kind, side, thread exactly; radius, angle,
//! pitch within a small tolerance; area within a factor of 3 so a resize is
//! allowed) and that have a context: at least one neighbour matches, and the
//! score grows with the share of neighbours that do. A candidate's score is
//! 0.4 intrinsic closeness + 0.6 context agreement, and it must reach 0.55.
//! The set is then solved jointly by branch and bound: distinct current
//! faces, orientation relations among the set preserved, and a bonus for
//! preserved offsets and distances. A face is `Unique` only when every
//! solution within 0.12 of the best one gives it the same current face and
//! no other stored face fits that current face clearly better. Several
//! solutions inside the margin are `Ambiguous`; none at all is `Missing`.
use super::PartGeometry;
use crate::mates::types::{Feature, Side, Surface};
use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Current format of [`FaceIdentity`].
const VERSION: u32 = 1;

/// `kind` of an identity captured from a face index the geometry does not
/// have; it never matches anything.
const INVALID: u8 = 255;

// Tolerances. Lengths in millimetres unless noted.
/// Radii agree within `RADIUS_ABS + RADIUS_REL * larger`: a polygon of 48 or
/// 72 sides fits the same radius to a few thousandths, a parameter edit that
/// changes a bore by more is another bore.
const RADIUS_ABS: f64 = 0.05;
const RADIUS_REL: f64 = 0.03;
/// Cone half angles, radians.
const HALF_ANGLE_ABS: f64 = 0.03;
/// Angles between a face and its neighbours or the other faces of its set.
const ANGLE_ABS: f64 = 0.05;
/// Offsets between neighbours (a step) may move when the user resizes.
const OFFSET_ABS: f64 = 0.75;
const OFFSET_REL: f64 = 0.2;
/// Offsets between faces of one set only score, they never exclude.
const SET_OFFSET_ABS: f64 = 1.5;
const SET_OFFSET_REL: f64 = 0.25;
const SET_GAP_ABS: f64 = 2.0;
const SET_GAP_REL: f64 = 0.3;
/// Area may change by this factor either way (a resize) and axial length by
/// the second one.
const AREA_FACTOR: f64 = 3.0;
const AXIAL_FACTOR: f64 = 4.0;
/// A thread's pitch.
const PITCH_ABS: f64 = 0.05;
const PITCH_REL: f64 = 0.05;
/// Dihedral angle below which an edge counts as smooth (a tangent blend, or
/// the facets of a tessellated cylinder).
const SMOOTH: f64 = 0.15;
/// Parallel within this many radians.
const PARALLEL: f64 = 0.05;

/// Score weights and thresholds.
const W_INTRINSIC: f64 = 0.4;
const W_CONTEXT: f64 = 0.6;
const MIN_SCORE: f64 = 0.55;
/// Weight of one preserved set relation, against 1 for a face's own score.
const LAMBDA: f64 = 0.3;
/// Solutions within this of the best are "equally good".
const MARGIN: f64 = 0.12;
/// Penalty for current neighbours the stored face did not have.
const EXTRA_PENALTY: f64 = 0.2;
const NODE_BUDGET: usize = 400_000;
const SOLUTION_CAP: usize = 2048;
/// Maximum 2-ring neighbours stored per 1-ring neighbour (keeps JSON and
/// scoring O(1) even on plates with hundreds of holes).
const MAX_RING2: usize = 6;
/// Maximum neighbours included in local chirality pairs.
const MAX_CHIRAL_NEIGHBOURS: usize = 12;
/// Maximum set triples stored per face.
const MAX_SET_TRIPLES: usize = 24;

/// A face one step beyond a direct neighbour (excluding the described face
/// itself): enough to tell two otherwise-identical adjacent walls apart.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Ring2Neighbour {
    pub kind: u8,
    pub side: u8,
    pub radius_um: i64,
    pub half_angle_micro: i64,
    /// Angle between the 1-ring neighbour and this 2-ring face.
    pub angle_micro: Option<i64>,
    /// `1` convex edge, `-1` concave, `0` smooth, mixed or only touching.
    pub convexity: i8,
}

/// How a neighbour (or another face of the set) sits against a face. Angles
/// in millionths of a radian, distances in micrometres.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Relation {
    /// Angle between the two directions (plane normals, axes): `0..pi` for
    /// two planes (their normals are signed), `0..pi/2` otherwise. Absent
    /// when one has no direction (a sphere).
    pub angle_micro: Option<i64>,
    /// Signed offset along a plane's normal (parallel planes, an axis parallel
    /// to a plane, a centre against a plane), or the distance between axes,
    /// a point and an axis, or two points. Absent when it has no meaning
    /// (a plane crossing another).
    pub offset_um: Option<i64>,
}

/// A face next to the described one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Neighbour {
    pub kind: u8,
    pub side: u8,
    pub radius_um: i64,
    pub half_angle_micro: i64,
    pub relation: Relation,
    /// `1` convex edge, `-1` concave, `0` smooth, mixed or only touching.
    pub convexity: i8,
    /// Neighbour's surface area in square micrometres (soft tie-breaker only,
    /// never a hard filter, so resizes still match while asymmetric neighbours
    /// can be told apart for chirality).
    #[serde(default)]
    pub area_um2: i64,
    /// Faces adjacent to this neighbour (one ring further out).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ring2: Vec<Ring2Neighbour>,
    /// Stable anchor names of this neighbour (code models only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// How a face sits against another face captured in the same call.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct SetRelation {
    /// Position of the other face in the call's `faces`.
    pub with: u32,
    pub relation: Relation,
    /// Distance between the two face centres.
    pub gap_um: i64,
    /// Signed handedness `sign((n_a × n_b) · (c_b - c_a))` for two
    /// non-parallel planes, `0` when undefined. Reversed by reflection.
    #[serde(default)]
    pub chiral_sign: i8,
}

/// Signed handedness of a triple `(this, b, c)` of faces in one capture call,
/// preserved by proper rigid motions and reversed by mirror reflections.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct SetTriple {
    pub b: u32,
    pub c: u32,
    /// `0` = `(n_a × n_b) · n_c` (three planes),
    /// `1` = `(n_a × (c_b - c_a)) · (c_c - c_a)` (plane + two centroids).
    pub kind: u8,
    pub sign: i8,
}

/// What a face captured together with others knows about them.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct SetContext {
    /// Names the capture call; relations only apply between identities of
    /// the same one.
    pub id: u64,
    /// Position in the call's `faces`.
    pub index: u32,
    pub relations: Vec<SetRelation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triples: Vec<SetTriple>,
}

/// What a face is, stored so it can be found again. Every number is an
/// integer in fixed units, so the value is `Eq`, hashes deterministically and
/// round-trips through JSON exactly.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FaceIdentity {
    /// Format version of this descriptor.
    pub version: u32,
    /// `0` plane, `1` cylinder, `2` cone, `3` sphere, `4` torus.
    pub kind: u8,
    /// `0` none (plane), `1` outward, `2` inward.
    pub side: u8,
    /// Cylinder, sphere radius; torus major radius. Micrometres.
    pub radius_um: i64,
    pub minor_radius_um: i64,
    /// Cone half angle, millionths of a radian.
    pub half_angle_micro: i64,
    pub threaded: bool,
    pub pitch_um: i64,
    /// `1` right-hand thread, `-1` left-hand thread, `0` none/unknown.
    #[serde(default)]
    pub thread_hand: i8,
    /// Square micrometres.
    pub area_um2: i64,
    /// Length of the span along the axis; `0` for none.
    pub axial_um: i64,
    /// Adjacent faces, in a canonical order.
    pub neighbours: Vec<Neighbour>,
    /// Signed handedness `(p, q, sign)` of pairs of neighbours around this
    /// face's signed normal, so mirror-image twins are told apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub neighbour_chirality: Vec<(u16, u16, i8)>,
    /// Stable anchor names for code-model faces (`explicit:<part>:<name>` or
    /// `history:<part>:<name>`). Matched first when present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub set: SetContext,
    /// Face centre in the part's bounding box, millionths of its extent per
    /// axis. Not pose-free: a tie-break for listing candidates only.
    pub position_ppm: [i64; 3],
}

/// The current face a stored identity stands for, or why there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reidentified {
    /// Index into `PartGeometry::features`.
    Unique { index: usize },
    /// Plain-language reason, e.g. "no plane of about 97 mm² next to a
    /// bore of radius 4 mm is left".
    Missing { reason: String },
    /// Indices into `PartGeometry::features`, and a plain-language reason.
    Ambiguous {
        candidates: Vec<usize>,
        reason: String,
    },
}

/// Persistent identity of a feature edge, defined by the pair of adjacent
/// fitted faces whose intersection forms the edge.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct EdgeIdentity {
    pub version: u32,
    /// The two adjacent faces forming this edge, captured jointly.
    pub face_a: FaceIdentity,
    pub face_b: FaceIdentity,
    /// `1` convex, `-1` concave, `0` smooth or mixed.
    pub convexity: i8,
    /// Total length of mesh edges shared by `(face_a, face_b)` in micrometres.
    pub length_um: i64,
}

/// Result of re-identifying a stored [`EdgeIdentity`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReidentifiedEdge {
    Unique {
        face_a: usize,
        face_b: usize,
    },
    Missing {
        reason: String,
    },
    Ambiguous {
        candidates: Vec<(usize, usize)>,
        reason: String,
    },
}

/// Persistent identity of a geometric axis: derived either from a host face
/// (cylinder/cone/torus axis, or plane normal) or from the intersection line
/// of two planar faces (an edge).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum AxisIdentity {
    /// Axis of a cylinder, cone, or torus face, or normal of a plane face.
    Face { host: FaceIdentity },
    /// Intersection line of two non-parallel planar faces forming an edge.
    Edge { edge: EdgeIdentity },
}

/// Result of re-identifying a stored [`AxisIdentity`].
#[derive(Clone, Debug, PartialEq)]
pub enum ReidentifiedAxis {
    Unique {
        point: [f64; 3],
        direction: [f64; 3],
        /// Host face index when derived from a face.
        feature_index: Option<usize>,
    },
    Missing {
        reason: String,
    },
    Ambiguous {
        reason: String,
    },
}

/// Unified persistent identity for faces, edges, and axes in requirements.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "entity_kind", rename_all = "snake_case")]
pub enum EntityIdentity {
    Face(FaceIdentity),
    Edge(EdgeIdentity),
    Axis(AxisIdentity),
}

// ---------------------------------------------------------------------------
// Measuring a part

#[derive(Clone, Copy)]
enum Geo {
    Plane {
        p: DVec3,
        n: DVec3,
    },
    /// `anchored`: the point is intrinsic (apex, torus centre), not just any
    /// point of the axis.
    Line {
        p: DVec3,
        d: DVec3,
        anchored: bool,
    },
    Point {
        p: DVec3,
    },
}

impl Geo {
    fn dir(&self) -> Option<DVec3> {
        match self {
            Geo::Plane { n, .. } => Some(*n),
            Geo::Line { d, .. } => Some(*d),
            Geo::Point { .. } => None,
        }
    }
}

struct Fe {
    kind: u8,
    side: u8,
    radius: f64,
    minor: f64,
    half_angle: f64,
    threaded: bool,
    pitch: f64,
    thread_hand: i8,
    area: f64,
    axial: f64,
    geo: Geo,
    centroid: DVec3,
}

impl Fe {
    /// Outward/intrinsic signed direction of this face, when one exists
    /// (planes have an outward normal; cones have an axis from apex toward
    /// the face centroid). Used for chirality checks.
    fn signed_dir(&self) -> Option<DVec3> {
        match self.geo {
            Geo::Plane { n, .. } if n.length_squared() > 0.5 => Some(n),
            Geo::Line {
                p,
                d,
                anchored: true,
            } if self.kind == 2 && d.length_squared() > 0.5 => {
                let v = self.centroid - p;
                Some(if v.dot(d) >= 0.0 { d } else { -d })
            }
            _ => None,
        }
    }
}

fn chiral_sign(u: DVec3, v: DVec3, w: DVec3) -> i8 {
    // Reject near-zero vectors (e.g. coaxial cylinder centroids with 1e-15
    // tessellation noise) BEFORE normalizing so float noise never produces a
    // bogus handedness sign.
    if u.length_squared() < 1e-4 || v.length_squared() < 1e-4 || w.length_squared() < 1e-4 {
        return 0;
    }
    let (u, v, w) = (u.normalize(), v.normalize(), w.normalize());
    let d = u.cross(v).dot(w);
    if d > 0.05 {
        1
    } else if d < -0.05 {
        -1
    } else {
        0
    }
}

fn local_chiral_sign(origin: &Fe, n_i: DVec3, a: &Fe, b: &Fe) -> i8 {
    if let (Geo::Plane { n: na, .. }, Geo::Plane { n: nb, .. }) = (a.geo, b.geo) {
        let s = chiral_sign(n_i, na, nb);
        if s != 0 {
            return s;
        }
    }
    let proj = |c: DVec3| {
        let v = c - origin.centroid;
        v - n_i * v.dot(n_i)
    };
    chiral_sign(n_i, proj(a.centroid), proj(b.centroid))
}

fn pair_chiral_sign(a: &Fe, b: &Fe) -> i8 {
    let (Some(na), Some(nb)) = (a.signed_dir(), b.signed_dir()) else {
        return 0;
    };
    let cross = na.cross(nb);
    if cross.length() < 0.1 {
        return 0;
    }
    let disp = b.centroid - a.centroid;
    if disp.length() < 1e-3 {
        return 0;
    }
    chiral_sign(na, nb, disp)
}

fn triple_chiral_sign(a: &Fe, b: &Fe, c: &Fe, kind: u8) -> i8 {
    let Some(na) = a.signed_dir() else {
        return 0;
    };
    match kind {
        0 => {
            let (Some(nb), Some(nc)) = (b.signed_dir(), c.signed_dir()) else {
                return 0;
            };
            chiral_sign(na, nb, nc)
        }
        1 => chiral_sign(na, b.centroid - a.centroid, c.centroid - a.centroid),
        _ => 0,
    }
}

fn unit(a: [f64; 3]) -> DVec3 {
    DVec3::from_array(a).normalize_or_zero()
}

fn side_code(side: Side) -> u8 {
    match side {
        Side::Outward => 1,
        Side::Inward => 2,
    }
}

fn measure(f: &Feature, centroid: DVec3) -> Fe {
    let mut fe = Fe {
        kind: 0,
        side: 0,
        radius: 0.0,
        minor: 0.0,
        half_angle: 0.0,
        threaded: false,
        pitch: 0.0,
        thread_hand: 0,
        area: f.area,
        axial: f.axial_span.map_or(0.0, |[a, b]| (b - a).abs()),
        geo: Geo::Point { p: centroid },
        centroid,
    };
    match &f.surface {
        Surface::Plane { point, normal } => {
            fe.geo = Geo::Plane {
                p: DVec3::from_array(*point),
                n: unit(*normal),
            };
        }
        Surface::Cylinder {
            axis_point,
            axis,
            radius,
            side,
            thread,
        } => {
            fe.kind = 1;
            fe.side = side_code(*side);
            fe.radius = *radius;
            fe.threaded = thread.is_some();
            fe.pitch = thread.and_then(|t| t.pitch).unwrap_or(0.0);
            fe.thread_hand = match thread.and_then(|t| t.hand) {
                Some(crate::mates::types::Hand::Right) => 1,
                Some(crate::mates::types::Hand::Left) => -1,
                None => 0,
            };
            fe.geo = Geo::Line {
                p: DVec3::from_array(*axis_point),
                d: unit(*axis),
                anchored: false,
            };
        }
        Surface::Cone {
            apex,
            axis,
            half_angle,
            side,
        } => {
            fe.kind = 2;
            fe.side = side_code(*side);
            fe.half_angle = *half_angle;
            fe.geo = Geo::Line {
                p: DVec3::from_array(*apex),
                d: unit(*axis),
                anchored: true,
            };
        }
        Surface::Sphere {
            center,
            radius,
            side,
        } => {
            fe.kind = 3;
            fe.side = side_code(*side);
            fe.radius = *radius;
            fe.geo = Geo::Point {
                p: DVec3::from_array(*center),
            };
        }
        Surface::Torus {
            center,
            axis,
            major_radius,
            minor_radius,
            side,
        } => {
            fe.kind = 4;
            fe.side = side_code(*side);
            fe.radius = *major_radius;
            fe.minor = *minor_radius;
            fe.geo = Geo::Line {
                p: DVec3::from_array(*center),
                d: unit(*axis),
                anchored: true,
            };
        }
    }
    fe
}

fn um(mm: f64) -> i64 {
    (mm * 1e3).round() as i64
}

fn micro(x: f64) -> i64 {
    (x * 1e6).round() as i64
}

/// How `b` sits against `a`. Order matters for signs (a plane-plane offset
/// is along `a`'s normal); callers use the same order when capturing and
/// when matching.
fn relate(a: &Fe, b: &Fe) -> Relation {
    let angle = match (a.geo, b.geo) {
        (Geo::Plane { n: x, .. }, Geo::Plane { n: y, .. }) => {
            Some(x.dot(y).clamp(-1.0, 1.0).acos())
        }
        (x, y) => match (x.dir(), y.dir()) {
            (Some(x), Some(y)) => Some(x.dot(y).abs().clamp(0.0, 1.0).acos()),
            _ => None,
        },
    };
    let sin_parallel = PARALLEL.sin();
    let offset = match (a.geo, b.geo) {
        (Geo::Plane { p, n }, Geo::Plane { p: q, n: m }) => {
            (n.dot(m).abs() > PARALLEL.cos()).then(|| (q - p).dot(n))
        }
        (Geo::Plane { p, n }, other) | (other, Geo::Plane { p, n }) => match other {
            Geo::Point { p: q } => Some((q - p).dot(n)),
            Geo::Line { p: q, d, anchored } => {
                (anchored || d.dot(n).abs() < sin_parallel).then(|| (q - p).dot(n))
            }
            Geo::Plane { .. } => None,
        },
        (Geo::Line { p, d, .. }, Geo::Line { p: q, d: e, .. }) => {
            let cross = d.cross(e);
            let w = q - p;
            Some(if cross.length() < 1e-3 {
                (w - d * w.dot(d)).length()
            } else {
                w.dot(cross).abs() / cross.length()
            })
        }
        (Geo::Line { p, d, .. }, Geo::Point { p: q })
        | (Geo::Point { p: q }, Geo::Line { p, d, .. }) => {
            let w = q - p;
            Some((w - d * w.dot(d)).length())
        }
        (Geo::Point { p }, Geo::Point { p: q }) => Some((q - p).length()),
    };
    Relation {
        angle_micro: angle.map(micro),
        offset_um: offset.map(um),
    }
}

#[derive(Default, Clone, Copy)]
struct Contact {
    length: f64,
    signed: f64,
}

/// A part measured for matching: faces, their adjacency and where they are.
struct Part {
    fe: Vec<Fe>,
    /// Per face: adjacent faces and the convexity of the edge between them.
    adjacent: Vec<Vec<(usize, i8)>>,
    /// Per face: stable anchor names (`explicit:` / `history:`), sorted.
    names: Vec<Vec<String>>,
    /// Count of faces per `(kind, side, name)` so unique name anchors are known.
    name_counts: HashMap<(u8, u8, String), usize>,
    lo: DVec3,
    extent: DVec3,
}

impl Part {
    fn new(g: &PartGeometry) -> Self {
        let mesh = &g.mesh;
        let mut owner = vec![u32::MAX; mesh.triangles.len()];
        let mut fe = Vec::with_capacity(g.features.len());
        for (i, f) in g.features.iter().enumerate() {
            let (mut sum, mut weight) = (DVec3::ZERO, 0.0);
            for &t in &f.triangles {
                let t = t as usize;
                if t >= owner.len() {
                    continue;
                }
                owner[t] = i as u32;
                let [a, b, c] = mesh.corners(t);
                let w = mesh.area(t);
                sum += (a + b + c) / 3.0 * w;
                weight += w;
            }
            fe.push(measure(
                f,
                if weight > 0.0 {
                    sum / weight
                } else {
                    DVec3::ZERO
                },
            ));
        }

        // Faces sharing a vertex are adjacent; faces sharing an edge also
        // vote on whether the edge is convex or concave.
        let mut contacts: BTreeMap<(usize, usize), Contact> = BTreeMap::new();
        let mut at_vertex: Vec<Vec<u32>> = vec![Vec::new(); mesh.vertices.len()];
        for (t, tri) in mesh.triangles.iter().enumerate() {
            let o = owner[t];
            if o == u32::MAX {
                continue;
            }
            for &v in tri {
                let list = &mut at_vertex[v as usize];
                if !list.contains(&o) {
                    list.push(o);
                }
            }
        }
        for list in &at_vertex {
            for (k, &a) in list.iter().enumerate() {
                for &b in &list[k + 1..] {
                    contacts
                        .entry((a.min(b) as usize, a.max(b) as usize))
                        .or_default();
                }
            }
        }
        let mut edges: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        for (t, tri) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                let e = edges.entry(key).or_insert((t as u32, u32::MAX));
                if e.0 != t as u32 && e.1 == u32::MAX {
                    e.1 = t as u32;
                }
            }
        }
        let smooth_cos = SMOOTH.cos();
        for (&(a, b), &(ta, tb)) in &edges {
            if tb == u32::MAX {
                continue;
            }
            let (ta, tb) = (ta as usize, tb as usize);
            let (oa, ob) = (owner[ta], owner[tb]);
            if oa == ob || oa == u32::MAX || ob == u32::MAX {
                continue;
            }
            let (na, nb) = (
                mesh.cross(ta).normalize_or_zero(),
                mesh.cross(tb).normalize_or_zero(),
            );
            let (pa, pb) = (mesh.vertices[a as usize], mesh.vertices[b as usize]);
            let mid = (pa + pb) / 2.0;
            let opposite = |t: usize| {
                mesh.corners(t)
                    .into_iter()
                    .max_by(|x, y| {
                        (*x - mid)
                            .length_squared()
                            .total_cmp(&(*y - mid).length_squared())
                    })
                    .unwrap_or(mid)
            };
            // Each triangle's vertex off the edge: the one farthest from it.
            let (va, vb) = (
                mesh.triangles[ta]
                    .iter()
                    .copied()
                    .find(|v| *v != a && *v != b)
                    .map_or_else(|| opposite(ta), |v| mesh.vertices[v as usize]),
                mesh.triangles[tb]
                    .iter()
                    .copied()
                    .find(|v| *v != a && *v != b)
                    .map_or_else(|| opposite(tb), |v| mesh.vertices[v as usize]),
            );
            let vote = if na.dot(nb) > smooth_cos {
                0.0
            } else if (vb - mid).dot(na) + (va - mid).dot(nb) < 0.0 {
                1.0
            } else {
                -1.0
            };
            let length = (pb - pa).length();
            let c = contacts
                .entry((oa.min(ob) as usize, oa.max(ob) as usize))
                .or_default();
            c.length += length;
            c.signed += vote * length;
        }
        let mut adjacent = vec![Vec::new(); fe.len()];
        for (&(a, b), c) in &contacts {
            let convexity = if c.length <= 0.0 {
                0
            } else if c.signed > 0.5 * c.length {
                1
            } else if c.signed < -0.5 * c.length {
                -1
            } else {
                0
            };
            adjacent[a].push((b, convexity));
            adjacent[b].push((a, convexity));
        }

        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for v in &mesh.vertices {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
        if mesh.vertices.is_empty() {
            lo = DVec3::ZERO;
            hi = DVec3::ZERO;
        }
        let mut names = vec![Vec::new(); fe.len()];
        let mut name_counts: HashMap<(u8, u8, String), usize> = HashMap::new();
        for (i, slot) in names.iter_mut().enumerate() {
            if let Some(list) = g.face_names.get(i) {
                *slot = list.clone();
                slot.sort();
                slot.dedup();
                for name in slot.iter() {
                    *name_counts
                        .entry((fe[i].kind, fe[i].side, name.clone()))
                        .or_insert(0) += 1;
                }
            }
        }
        Self {
            fe,
            adjacent,
            names,
            name_counts,
            lo,
            extent: hi - lo,
        }
    }

    fn ring2_of(&self, origin: usize, j: usize) -> Vec<Ring2Neighbour> {
        let fj = &self.fe[j];
        let mut out: Vec<Ring2Neighbour> = self.adjacent[j]
            .iter()
            .filter(|&&(k, _)| k != origin)
            .map(|&(k, convexity)| {
                let fk = &self.fe[k];
                let rel = relate(fj, fk);
                Ring2Neighbour {
                    kind: fk.kind,
                    side: fk.side,
                    radius_um: um(fk.radius),
                    half_angle_micro: micro(fk.half_angle),
                    angle_micro: rel.angle_micro,
                    convexity,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            let key = |r: &Ring2Neighbour| {
                (
                    r.kind == 0,
                    r.convexity == 0,
                    r.kind,
                    r.side,
                    r.radius_um,
                    r.half_angle_micro,
                    r.angle_micro,
                    r.convexity,
                )
            };
            key(a).cmp(&key(b))
        });
        out.truncate(MAX_RING2);
        out
    }

    fn neighbours_with_chirality(&self, i: usize) -> (Vec<Neighbour>, Vec<(u16, u16, i8)>) {
        let mut entries: Vec<(usize, Neighbour)> = self.adjacent[i]
            .iter()
            .map(|&(j, convexity)| {
                let b = &self.fe[j];
                (
                    j,
                    Neighbour {
                        kind: b.kind,
                        side: b.side,
                        radius_um: um(b.radius),
                        half_angle_micro: micro(b.half_angle),
                        relation: relate(&self.fe[i], b),
                        convexity,
                        area_um2: (b.area * 1e6).round() as i64,
                        ring2: self.ring2_of(i, j),
                        names: self.names[j].clone(),
                    },
                )
            })
            .collect();
        entries.sort_by(|(_, a), (_, b)| {
            let key = |n: &Neighbour| {
                (
                    n.kind,
                    n.side,
                    n.radius_um,
                    n.half_angle_micro,
                    n.relation.angle_micro,
                    n.relation.offset_um,
                    n.convexity,
                    n.area_um2,
                    n.ring2.len(),
                )
            };
            key(a)
                .cmp(&key(b))
                .then_with(|| a.names.cmp(&b.names))
                .then_with(|| {
                    a.ring2
                        .iter()
                        .map(|r| {
                            (
                                r.kind,
                                r.side,
                                r.radius_um,
                                r.half_angle_micro,
                                r.angle_micro,
                                r.convexity,
                            )
                        })
                        .cmp(b.ring2.iter().map(|r| {
                            (
                                r.kind,
                                r.side,
                                r.radius_um,
                                r.half_angle_micro,
                                r.angle_micro,
                                r.convexity,
                            )
                        }))
                })
        });
        let mut chirality = Vec::new();
        if let Some(ni) = self.fe[i].signed_dir() {
            let limit = entries.len().min(MAX_CHIRAL_NEIGHBOURS);
            for p in 0..limit {
                for q in (p + 1)..limit {
                    let sign = local_chiral_sign(
                        &self.fe[i],
                        ni,
                        &self.fe[entries[p].0],
                        &self.fe[entries[q].0],
                    );
                    if sign != 0 {
                        chirality.push((p as u16, q as u16, sign));
                    }
                }
            }
        }
        let neighbours = entries.into_iter().map(|(_, n)| n).collect();
        (neighbours, chirality)
    }

    fn position(&self, i: usize) -> [i64; 3] {
        let c = self.fe[i].centroid - self.lo;
        let axis = |v: f64, e: f64| if e > 1e-9 { micro(v / e) } else { 0 };
        [
            axis(c.x, self.extent.x),
            axis(c.y, self.extent.y),
            axis(c.z, self.extent.z),
        ]
    }
}

// ---------------------------------------------------------------------------
// Capture

fn fnv(values: impl IntoIterator<Item = i64>) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for v in values {
        for b in v.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    // Small enough for a JSON number a script can hold exactly.
    h & ((1 << 48) - 1)
}

/// Capture identities of `faces` (indices into `geometry.features`), in
/// order. Faces captured together are matched together later. An index the
/// geometry does not have gives an identity that never matches.
pub fn capture(geometry: &PartGeometry, faces: &[usize]) -> Vec<FaceIdentity> {
    let part = Part::new(geometry);
    let mut out: Vec<FaceIdentity> = faces
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            let set = SetContext {
                id: 0,
                index: k as u32,
                relations: Vec::new(),
                triples: Vec::new(),
            };
            let Some(f) = part.fe.get(i) else {
                return FaceIdentity {
                    version: VERSION,
                    kind: INVALID,
                    side: 0,
                    radius_um: 0,
                    minor_radius_um: 0,
                    half_angle_micro: 0,
                    threaded: false,
                    pitch_um: 0,
                    thread_hand: 0,
                    area_um2: 0,
                    axial_um: 0,
                    neighbours: Vec::new(),
                    neighbour_chirality: Vec::new(),
                    names: Vec::new(),
                    set,
                    position_ppm: [0; 3],
                };
            };
            let (neighbours, neighbour_chirality) = part.neighbours_with_chirality(i);
            FaceIdentity {
                version: VERSION,
                kind: f.kind,
                side: f.side,
                radius_um: um(f.radius),
                minor_radius_um: um(f.minor),
                half_angle_micro: micro(f.half_angle),
                threaded: f.threaded,
                pitch_um: um(f.pitch),
                thread_hand: f.thread_hand,
                area_um2: (f.area * 1e6).round() as i64,
                axial_um: um(f.axial),
                neighbours,
                neighbour_chirality,
                names: part.names[i].clone(),
                set,
                position_ppm: part.position(i),
            }
        })
        .collect();
    let id = fnv(out
        .iter()
        .flat_map(|s| {
            [
                i64::from(s.kind),
                i64::from(s.side),
                s.radius_um,
                s.area_um2,
                s.position_ppm[0],
                s.position_ppm[1],
                s.position_ppm[2],
            ]
        })
        .chain([faces.len() as i64]));
    for (a, &i) in faces.iter().enumerate() {
        out[a].set.id = id;
        let Some(fa) = part.fe.get(i) else { continue };
        let relations = faces
            .iter()
            .enumerate()
            .filter(|(b, _)| *b != a)
            .filter_map(|(b, &j)| {
                let fb = part.fe.get(j)?;
                Some(SetRelation {
                    with: b as u32,
                    relation: relate(fa, fb),
                    gap_um: um((fa.centroid - fb.centroid).length()),
                    chiral_sign: pair_chiral_sign(fa, fb),
                })
            })
            .collect();
        out[a].set.relations = relations;
        let mut triples = Vec::new();
        'triples: for (b, &j) in faces.iter().enumerate() {
            if b == a {
                continue;
            }
            let Some(fb) = part.fe.get(j) else { continue };
            for (c, &k) in faces.iter().enumerate().skip(b + 1) {
                if c == a {
                    continue;
                }
                let Some(fc) = part.fe.get(k) else { continue };
                let s0 = triple_chiral_sign(fa, fb, fc, 0);
                if s0 != 0 {
                    triples.push(SetTriple {
                        b: b as u32,
                        c: c as u32,
                        kind: 0,
                        sign: s0,
                    });
                } else {
                    let s1 = triple_chiral_sign(fa, fb, fc, 1);
                    if s1 != 0 {
                        triples.push(SetTriple {
                            b: b as u32,
                            c: c as u32,
                            kind: 1,
                            sign: s1,
                        });
                    }
                }
                if triples.len() >= MAX_SET_TRIPLES {
                    break 'triples;
                }
            }
        }
        out[a].set.triples = triples;
    }
    out
}

// ---------------------------------------------------------------------------
// Scoring one face against one candidate

/// 1 at no difference, 0 at the tolerance (and beyond), falling quadratically.
fn near(difference: f64, tolerance: f64) -> f64 {
    if tolerance <= 0.0 {
        return if difference == 0.0 { 1.0 } else { 0.0 };
    }
    let x = (difference.abs() / tolerance).min(1.0);
    1.0 - x * x
}

fn radius_tolerance(a: f64, b: f64) -> f64 {
    RADIUS_ABS + RADIUS_REL * a.abs().max(b.abs())
}

/// How close `current` is to `s` on the face's own numbers; `None` when it
/// is outside tolerance on one of them.
fn intrinsic(s: &FaceIdentity, c: &Fe) -> Option<f64> {
    if s.kind != c.kind || s.side != c.side || s.threaded != c.threaded {
        return None;
    }
    if s.threaded && s.thread_hand != 0 && c.thread_hand != 0 && s.thread_hand != c.thread_hand {
        return None;
    }
    let mut terms: Vec<(f64, f64)> = Vec::new();
    let mut radius = |stored_um: i64, current: f64| -> Option<()> {
        let stored = stored_um as f64 / 1e3;
        let tolerance = radius_tolerance(stored, current);
        let d = (stored - current).abs();
        if d > tolerance {
            return None;
        }
        terms.push((3.0, near(d, tolerance)));
        Some(())
    };
    if matches!(s.kind, 1 | 3 | 4) {
        radius(s.radius_um, c.radius)?;
    }
    if s.kind == 4 {
        radius(s.minor_radius_um, c.minor)?;
    }
    if s.kind == 2 {
        let d = (s.half_angle_micro as f64 / 1e6 - c.half_angle).abs();
        if d > HALF_ANGLE_ABS {
            return None;
        }
        terms.push((3.0, near(d, HALF_ANGLE_ABS)));
    }
    if s.threaded && s.pitch_um > 0 && c.pitch > 0.0 {
        let stored = s.pitch_um as f64 / 1e3;
        let d = (stored - c.pitch).abs();
        let tolerance = PITCH_ABS + PITCH_REL * stored.max(c.pitch);
        if d > tolerance {
            return None;
        }
        terms.push((2.0, near(d, tolerance)));
    }
    let ratio = |stored: f64, current: f64, limit: f64| -> Option<f64> {
        if stored <= 0.0 || current <= 0.0 {
            return Some(1.0);
        }
        let r = (stored / current).max(current / stored);
        (r <= limit).then(|| 1.0 - r.ln() / limit.ln())
    };
    terms.push((1.0, ratio(s.area_um2 as f64 / 1e6, c.area, AREA_FACTOR)?));
    terms.push((0.5, ratio(s.axial_um as f64 / 1e3, c.axial, AXIAL_FACTOR)?));
    let total: f64 = terms.iter().map(|t| t.0).sum();
    Some(terms.iter().map(|t| t.0 * t.1).sum::<f64>() / total)
}

fn shares_name(a: &[String], b: &[String]) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|x| b.contains(x))
}

fn ring2_item_quality(s: &Ring2Neighbour, c: &Ring2Neighbour) -> Option<f64> {
    if s.kind != c.kind || s.side != c.side {
        return None;
    }
    let (mut sum, mut count) = (0.0, 0u32);
    if matches!(s.kind, 1 | 3 | 4) {
        let (a, b) = (s.radius_um as f64 / 1e3, c.radius_um as f64 / 1e3);
        let tolerance = radius_tolerance(a, b);
        if (a - b).abs() > tolerance {
            return None;
        }
        sum += near((a - b).abs(), tolerance);
        count += 1;
    }
    if s.kind == 2 {
        let d = (s.half_angle_micro - c.half_angle_micro).abs() as f64 / 1e6;
        if d > HALF_ANGLE_ABS {
            return None;
        }
        sum += near(d, HALF_ANGLE_ABS);
        count += 1;
    }
    match (s.angle_micro, c.angle_micro) {
        (Some(a), Some(b)) => {
            let d = (a - b).abs() as f64 / 1e6;
            if d > ANGLE_ABS {
                return None;
            }
            sum += near(d, ANGLE_ABS);
            count += 1;
        }
        (None, None) => {}
        _ => return None,
    }
    sum += if s.convexity == c.convexity {
        1.0
    } else if s.convexity == 0 || c.convexity == 0 {
        0.8
    } else {
        return None;
    };
    count += 1;
    Some(sum / f64::from(count))
}

fn ring2_agreement(stored: &[Ring2Neighbour], current: &[Ring2Neighbour]) -> f64 {
    if stored.is_empty() || current.is_empty() {
        return 1.0;
    }
    if stored == current {
        return 1.0;
    }
    // Zero-allocation greedy best-match on stack arrays (len <= MAX_RING2 = 6).
    let ns = stored.len().min(MAX_RING2);
    let nc = current.len().min(MAX_RING2);
    let mut used_c = [false; MAX_RING2];
    let mut sum = 0.0;
    for s in &stored[..ns] {
        let (mut best_q, mut best_j) = (-1.0, usize::MAX);
        for (j, c) in current[..nc].iter().enumerate() {
            if used_c[j] {
                continue;
            }
            if let Some(q) = ring2_item_quality(s, c)
                && q > best_q
            {
                best_q = q;
                best_j = j;
                if q >= 0.999 {
                    break;
                }
            }
        }
        if best_j != usize::MAX {
            used_c[best_j] = true;
            sum += best_q;
        }
    }
    sum / stored.len().max(current.len()) as f64
}

/// How well `current` is the neighbour `stored` was; `None` when it is not.
fn neighbour_quality(s: &Neighbour, c: &Neighbour) -> Option<f64> {
    if s.kind != c.kind || s.side != c.side {
        return None;
    }
    let named_match = shares_name(&s.names, &c.names);
    let (mut sum, mut count) = (0.0, 0u32);
    if matches!(s.kind, 1 | 3 | 4) {
        let (a, b) = (s.radius_um as f64 / 1e3, c.radius_um as f64 / 1e3);
        let tolerance = radius_tolerance(a, b);
        if (a - b).abs() > tolerance && !named_match {
            return None;
        }
        sum += near((a - b).abs(), tolerance);
        count += 1;
    }
    if s.kind == 2 {
        let d = (s.half_angle_micro - c.half_angle_micro).abs() as f64 / 1e6;
        if d > HALF_ANGLE_ABS && !named_match {
            return None;
        }
        sum += near(d, HALF_ANGLE_ABS);
        count += 1;
    }
    match (s.relation.angle_micro, c.relation.angle_micro) {
        (Some(a), Some(b)) => {
            let d = (a - b).abs() as f64 / 1e6;
            if d > ANGLE_ABS {
                return None;
            }
            sum += near(d, ANGLE_ABS);
            count += 1;
        }
        (None, None) => {}
        _ => return None,
    }
    match (s.relation.offset_um, c.relation.offset_um) {
        (Some(a), Some(b)) => {
            let (a, b) = (a as f64 / 1e3, b as f64 / 1e3);
            let tolerance = OFFSET_ABS + OFFSET_REL * a.abs().max(b.abs());
            if (a - b).abs() > tolerance {
                if named_match {
                    sum += 0.3;
                } else {
                    return None;
                }
            } else {
                sum += near((a - b).abs(), tolerance);
            }
            count += 1;
        }
        (None, None) => {}
        // Near the limit of "parallel": the offset may or may not exist.
        _ => {
            sum += 0.5;
            count += 1;
        }
    }
    sum += if s.convexity == c.convexity {
        1.0
    } else if s.convexity == 0 || c.convexity == 0 {
        0.8
    } else if named_match {
        0.4
    } else {
        return None;
    };
    count += 1;
    let ring1 = sum / f64::from(count);
    let mut score = if !s.ring2.is_empty() && !c.ring2.is_empty() {
        0.75 * ring1 + 0.25 * ring2_agreement(&s.ring2, &c.ring2)
    } else {
        ring1
    };
    if s.area_um2 > 0 && c.area_um2 > 0 {
        let (a, b) = (s.area_um2 as f64, c.area_um2 as f64);
        let r = (a / b).max(b / a);
        let area_q = (1.0 - r.ln() / AREA_FACTOR.ln()).clamp(0.0, 1.0);
        score = 0.85 * score + 0.15 * area_q;
    }
    if named_match {
        score = (score + 0.25).min(1.0);
    }
    Some(score)
}

fn lookup_chirality(table: &[(u16, u16, i8)], a: usize, b: usize) -> i8 {
    if a == b {
        return 0;
    }
    let (lo, hi, flip) = if a < b {
        (a as u16, b as u16, 1i8)
    } else {
        (b as u16, a as u16, -1i8)
    };
    table
        .binary_search_by_key(&(lo, hi), |&(p, q, _)| (p, q))
        .ok()
        .map_or(0, |idx| table[idx].2 * flip)
}

/// Agreement of the neighbours: `None` when the stored face had neighbours
/// and none of them is found, or when the matched neighbourhood is a mirror
/// reflection of the stored one.
fn context(
    stored: &[Neighbour],
    current: &[Neighbour],
    s_chiral: &[(u16, u16, i8)],
    c_chiral: &[(u16, u16, i8)],
) -> Option<f64> {
    if stored.is_empty() {
        return Some(if current.is_empty() { 1.0 } else { 0.5 });
    }
    let check_chiral = !s_chiral.is_empty() && !c_chiral.is_empty();
    let ns = stored.len();
    let nc = current.len();
    let mut q_mat = if check_chiral {
        vec![f64::NEG_INFINITY; ns * nc]
    } else {
        Vec::new()
    };
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (i, s) in stored.iter().enumerate() {
        for (j, c) in current.iter().enumerate() {
            if let Some(q) = neighbour_quality(s, c) {
                if check_chiral {
                    q_mat[i * nc + j] = q;
                }
                pairs.push((q, i, j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let (mut used_s, mut used_c) = (vec![false; ns], vec![false; nc]);
    let mut matched_c: Vec<Option<(usize, f64)>> = vec![None; ns];
    let (mut sum, mut matched) = (0.0, 0usize);
    for (q, i, j) in pairs {
        if !used_s[i] && !used_c[j] {
            used_s[i] = true;
            used_c[j] = true;
            matched_c[i] = Some((j, q));
            sum += q;
            matched += 1;
        }
    }
    if matched == 0 {
        return None;
    }
    if check_chiral {
        // A stored neighbour `i` is unambiguously pinned to `ci` when no other
        // current neighbour fits `i` nearly as well. Checking chirality only
        // on pairs of unambiguously pinned neighbours avoids false votes from
        // tied/interchangeable neighbours.
        let pinned: Vec<bool> = (0..ns)
            .map(|i| {
                let Some((ci, qi)) = matched_c[i] else {
                    return false;
                };
                (0..nc).all(|j| j == ci || q_mat[i * nc + j] < qi - 0.01)
            })
            .collect();
        let (mut agree, mut flip) = (0usize, 0usize);
        for &(p, q, s_sign) in s_chiral {
            let (p, q) = (p as usize, q as usize);
            if !pinned[p] || !pinned[q] {
                continue;
            }
            let (Some((cp, _)), Some((cq, _))) = (matched_c[p], matched_c[q]) else {
                continue;
            };
            let c_sign = lookup_chirality(c_chiral, cp, cq);
            if c_sign == 0 {
                continue;
            }
            if c_sign == s_sign {
                agree += 1;
            } else {
                flip += 1;
            }
        }
        if flip > 0 && flip > agree {
            return None;
        }
    }
    let extra = (current.len() - matched) as f64 / current.len() as f64;
    Some((sum / stored.len() as f64 - EXTRA_PENALTY * extra).max(0.0))
}

/// Current faces that can be `s`, best first, with their score.
fn candidates(
    s: &FaceIdentity,
    part: &Part,
    neighbours: &[Vec<Neighbour>],
    chiralities: &[Vec<(u16, u16, i8)>],
) -> Vec<(usize, f64)> {
    let mut out = Vec::new();
    for (i, c) in part.fe.iter().enumerate() {
        // Code-model name anchors: matched first so named/history faces
        // survive bigger edits and seed the rest of the set.
        let mut unique_anchor = false;
        let mut group_anchor = false;
        if c.kind == s.kind && c.side == s.side && !s.names.is_empty() && !part.names[i].is_empty()
        {
            for name in &s.names {
                if part.names[i].contains(name) {
                    let count = part
                        .name_counts
                        .get(&(c.kind, c.side, name.clone()))
                        .copied()
                        .unwrap_or(0);
                    if count == 1 {
                        unique_anchor = true;
                        break;
                    } else if count > 1 {
                        group_anchor = true;
                    }
                }
            }
        }
        if unique_anchor {
            let own = intrinsic(s, c).unwrap_or(0.5);
            let ctx = context(
                &s.neighbours,
                &neighbours[i],
                &s.neighbour_chirality,
                &chiralities[i],
            )
            .unwrap_or(0.5);
            let score = 0.92 + 0.08 * (W_INTRINSIC * own + W_CONTEXT * ctx);
            out.push((i, score));
            continue;
        }
        let Some(own) = intrinsic(s, c) else { continue };
        let Some(ctx) = context(
            &s.neighbours,
            &neighbours[i],
            &s.neighbour_chirality,
            &chiralities[i],
        ) else {
            continue;
        };
        let mut score = W_INTRINSIC * own + W_CONTEXT * ctx;
        if group_anchor {
            score = (score + 0.10).min(1.0);
        }
        if score >= MIN_SCORE {
            out.push((i, score));
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// How well two faces of the current part sit like two stored ones; `None`
/// when their orientation or handedness differs, which is never a resize.
fn pair_score(
    stored: &SetRelation,
    current: &Relation,
    gap_um: i64,
    current_chiral: i8,
) -> Option<f64> {
    if stored.chiral_sign != 0 && current_chiral != 0 && stored.chiral_sign != current_chiral {
        return None;
    }
    match (stored.relation.angle_micro, current.angle_micro) {
        (Some(a), Some(b)) => {
            if (a - b).abs() as f64 / 1e6 > ANGLE_ABS {
                return None;
            }
        }
        (None, None) => {}
        _ => return None,
    }
    let mut terms: Vec<f64> = Vec::new();
    match (stored.relation.offset_um, current.offset_um) {
        (Some(a), Some(b)) => {
            let (a, b) = (a as f64 / 1e3, b as f64 / 1e3);
            terms.push(near(
                (a - b).abs(),
                SET_OFFSET_ABS + SET_OFFSET_REL * a.abs().max(b.abs()),
            ));
        }
        (None, None) => {}
        _ => terms.push(0.0),
    }
    let (a, b) = (stored.gap_um as f64 / 1e3, gap_um as f64 / 1e3);
    terms.push(near(
        (a - b).abs(),
        SET_GAP_ABS + SET_GAP_REL * a.abs().max(b.abs()),
    ));
    Some(terms.iter().sum::<f64>() / terms.len() as f64)
}

// ---------------------------------------------------------------------------
// Joint assignment

struct Search<'a> {
    part: &'a Part,
    cands: &'a [Vec<(usize, f64)>],
    pairs: &'a HashMap<(usize, usize), &'a SetRelation>,
    /// Per stored face `a`, triples `(origin, other1, other2, kind, sign)`
    /// that involve `a` so chirality can be checked as soon as all three are
    /// assigned.
    triples_by_face: &'a [Vec<(usize, usize, usize, u8, i8)>],
    /// Stored faces still in play, most constrained first.
    order: Vec<usize>,
    suffix_best: Vec<f64>,
    assign: Vec<Option<usize>>,
    used: Vec<bool>,
    best_count: usize,
    best_score: f64,
    solutions: Vec<(usize, f64, Vec<Option<usize>>)>,
    nodes: usize,
    overflow: bool,
}

impl Search<'_> {
    fn pair(&self, a: usize, ca: usize, b: usize, cb: usize) -> Option<f64> {
        let (lo, hi, clo, chi) = if a < b {
            (a, b, ca, cb)
        } else {
            (b, a, cb, ca)
        };
        let Some(stored) = self.pairs.get(&(lo, hi)) else {
            return Some(0.0);
        };
        let (x, y) = (&self.part.fe[clo], &self.part.fe[chi]);
        pair_score(
            stored,
            &relate(x, y),
            um((x.centroid - y.centroid).length()),
            pair_chiral_sign(x, y),
        )
    }

    fn triples_ok(&self, a: usize, ca: usize) -> bool {
        let get =
            |idx: usize| -> Option<usize> { if idx == a { Some(ca) } else { self.assign[idx] } };
        for &(i, j, k, kind, want) in &self.triples_by_face[a] {
            let (Some(ci), Some(cj), Some(ck)) = (get(i), get(j), get(k)) else {
                continue;
            };
            let got = triple_chiral_sign(
                &self.part.fe[ci],
                &self.part.fe[cj],
                &self.part.fe[ck],
                kind,
            );
            if got != 0 && got != want {
                return false;
            }
        }
        true
    }

    fn finish(&mut self, count: usize, score: f64) {
        if count > self.best_count || self.best_score == f64::NEG_INFINITY {
            self.solutions.clear();
            self.best_count = count;
            self.best_score = score;
        } else if count < self.best_count {
            return;
        } else if score > self.best_score {
            self.best_score = score;
            let floor = score - MARGIN;
            self.solutions.retain(|s| s.1 >= floor);
        }
        if score >= self.best_score - MARGIN {
            if self.solutions.len() >= SOLUTION_CAP {
                self.overflow = true;
            } else {
                self.solutions.push((count, score, self.assign.clone()));
            }
        }
    }

    fn run(&mut self, pos: usize, count: usize, score: f64) {
        if self.overflow {
            return;
        }
        self.nodes += 1;
        if self.nodes > NODE_BUDGET {
            self.overflow = true;
            return;
        }
        let remaining = self.order.len() - pos;
        if count + remaining < self.best_count {
            return;
        }
        if count + remaining == self.best_count {
            let r = remaining as f64;
            let bound = self.suffix_best[pos] + LAMBDA * (r * count as f64 + r * (r - 1.0) / 2.0);
            if score + bound < self.best_score - MARGIN - 1e-9 {
                return;
            }
        }
        if pos == self.order.len() {
            self.finish(count, score);
            return;
        }
        let a = self.order[pos];
        let cands = self.cands;
        for &(c, own) in &cands[a] {
            if self.used[c] {
                continue;
            }
            let mut gain = own;
            let mut fits = true;
            for k in 0..pos {
                let b = self.order[k];
                if let Some(cb) = self.assign[b] {
                    match self.pair(a, c, b, cb) {
                        Some(p) => gain += LAMBDA * p,
                        None => {
                            fits = false;
                            break;
                        }
                    }
                }
            }
            if !fits || !self.triples_ok(a, c) {
                continue;
            }
            self.assign[a] = Some(c);
            self.used[c] = true;
            self.run(pos + 1, count + 1, score + gain);
            self.used[c] = false;
            self.assign[a] = None;
        }
        self.run(pos + 1, count, score);
    }
}

// ---------------------------------------------------------------------------
// Messages

fn radius_text(um: i64) -> String {
    format!("{:.1} mm", um as f64 / 1e3)
}

fn phrase(
    kind: u8,
    side: u8,
    radius_um: i64,
    half_angle: i64,
    area_um2: i64,
    threaded: bool,
) -> String {
    let thread = if threaded { "threaded " } else { "" };
    match (kind, side) {
        (0, _) => format!("flat face of about {:.0} mm²", area_um2 as f64 / 1e6),
        (1, 2) => format!("{thread}bore of radius {}", radius_text(radius_um)),
        (1, _) => format!("{thread}shaft of radius {}", radius_text(radius_um)),
        (2, _) => format!(
            "cone of {:.0}° half angle",
            (half_angle as f64 / 1e6).to_degrees()
        ),
        (3, 2) => format!("spherical socket of radius {}", radius_text(radius_um)),
        (3, _) => format!("ball of radius {}", radius_text(radius_um)),
        _ => format!("ring surface of radius {}", radius_text(radius_um)),
    }
}

fn describe(s: &FaceIdentity) -> String {
    let own = phrase(
        s.kind,
        s.side,
        s.radius_um,
        s.half_angle_micro,
        s.area_um2,
        s.threaded,
    );
    let mut round: Vec<String> = s
        .neighbours
        .iter()
        .filter(|n| n.kind != 0)
        .map(|n| {
            format!(
                "a {}",
                phrase(n.kind, n.side, n.radius_um, n.half_angle_micro, 0, false)
            )
        })
        .collect();
    round.dedup();
    round.truncate(2);
    let flat = s.neighbours.iter().filter(|n| n.kind == 0).count();
    if !round.is_empty() {
        format!("{own} meeting {}", round.join(" and "))
    } else if flat == 1 {
        format!("{own} meeting another flat face")
    } else if flat > 1 {
        format!("{own} meeting {flat} flat faces")
    } else {
        own
    }
}

fn names(part: &PartGeometry, indices: &[usize]) -> String {
    let ids: Vec<&str> = indices
        .iter()
        .map(|i| part.features[*i].id.as_str())
        .collect();
    match ids.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

// ---------------------------------------------------------------------------
// Re-identification

/// Find `stored` (captured together, from one part) in `current`. One result
/// per stored identity, in order. Two stored identities never resolve to the
/// same current face.
pub fn reidentify(stored: &[FaceIdentity], current: &PartGeometry) -> Vec<Reidentified> {
    reidentify_with_pins(stored, current, &[], false)
}

/// Known indices come from unchanged source geometry. For an unordered
/// set, permutations are immaterial when all complete solutions use the same faces.
pub(crate) fn reidentify_with_pins(
    stored: &[FaceIdentity],
    current: &PartGeometry,
    pins: &[Option<usize>],
    unordered: bool,
) -> Vec<Reidentified> {
    let part = Part::new(current);
    let mut neighbours: Vec<Vec<Neighbour>> = Vec::with_capacity(part.fe.len());
    let mut chiralities: Vec<Vec<(u16, u16, i8)>> = Vec::with_capacity(part.fe.len());
    for i in 0..part.fe.len() {
        let (n, ch) = part.neighbours_with_chirality(i);
        neighbours.push(n);
        chiralities.push(ch);
    }
    let n = stored.len();
    let mut out: Vec<Option<Reidentified>> = vec![None; n];
    let mut cands: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut active: Vec<usize> = Vec::new();
    for (a, s) in stored.iter().enumerate() {
        if s.version != VERSION || s.kind > 4 {
            out[a] = Some(Reidentified::Missing {
                reason: "this face was captured in a format that can no longer be matched".into(),
            });
            continue;
        }
        cands[a] = match pins.get(a).copied().flatten() {
            Some(index) => vec![(index, 1.0)],
            None => candidates(s, &part, &neighbours, &chiralities),
        };
        if cands[a].is_empty() {
            out[a] = Some(Reidentified::Missing {
                reason: format!("no {} is left", describe(s)),
            });
        } else {
            active.push(a);
        }
    }

    // Relations and chirality triples between stored faces of one capture call.
    let mut pairs: HashMap<(usize, usize), &SetRelation> = HashMap::new();
    let mut triples_by_face: Vec<Vec<(usize, usize, usize, u8, i8)>> = vec![Vec::new(); n];
    let mut index_by_set: HashMap<(u64, u32), usize> = HashMap::new();
    for &a in &active {
        index_by_set.insert((stored[a].set.id, stored[a].set.index), a);
    }
    for &a in &active {
        for &b in &active {
            if a >= b || stored[a].set.id != stored[b].set.id {
                continue;
            }
            if let Some(r) = stored[a]
                .set
                .relations
                .iter()
                .find(|r| r.with == stored[b].set.index)
            {
                pairs.insert((a, b), r);
            }
        }
        for t in &stored[a].set.triples {
            let Some(&b) = index_by_set.get(&(stored[a].set.id, t.b)) else {
                continue;
            };
            let Some(&c) = index_by_set.get(&(stored[a].set.id, t.c)) else {
                continue;
            };
            let entry = (a, b, c, t.kind, t.sign);
            triples_by_face[a].push(entry);
            triples_by_face[b].push(entry);
            triples_by_face[c].push(entry);
        }
    }

    active.sort_by_key(|&a| (cands[a].len(), a));
    let mut suffix_best = vec![0.0; active.len() + 1];
    for k in (0..active.len()).rev() {
        suffix_best[k] = suffix_best[k + 1] + cands[active[k]][0].1;
    }
    let mut search = Search {
        part: &part,
        cands: &cands,
        pairs: &pairs,
        triples_by_face: &triples_by_face,
        order: active.clone(),
        suffix_best,
        assign: vec![None; n],
        used: vec![false; part.fe.len()],
        best_count: 0,
        best_score: f64::NEG_INFINITY,
        solutions: Vec::new(),
        nodes: 0,
        overflow: false,
    };
    search.run(0, 0, 0.0);

    let near_best: Vec<&Vec<Option<usize>>> = search
        .solutions
        .iter()
        .filter(|s| s.0 == search.best_count && s.1 >= search.best_score - MARGIN)
        .map(|s| &s.2)
        .collect();
    if unordered && !search.overflow && search.best_count == n && near_best.len() > 1 {
        let first = near_best[0];
        let members: BTreeSet<_> = first.iter().flatten().copied().collect();
        if members.len() == n
            && near_best
                .iter()
                .all(|solution| solution.iter().flatten().all(|face| members.contains(face)))
            && near_best.iter().any(|solution| *solution != first)
        {
            return first
                .iter()
                .flatten()
                .map(|&index| Reidentified::Unique { index })
                .collect();
        }
    }

    let by_position = |s: &FaceIdentity, list: &mut Vec<usize>| {
        let distance = |i: usize| -> i64 {
            let p = part.position(i);
            (0..3).map(|k| (p[k] - s.position_ppm[k]).abs()).sum()
        };
        list.sort_by_key(|&i| (distance(i), i));
    };

    for &a in &active {
        let s = &stored[a];
        let own = &cands[a];
        if search.overflow {
            let mut list: Vec<usize> = own.iter().map(|c| c.0).take(8).collect();
            by_position(s, &mut list);
            out[a] = Some(Reidentified::Ambiguous {
                candidates: list,
                reason: format!("too many equally good ways to place {}", describe(s)),
            });
            continue;
        }
        let values: BTreeSet<Option<usize>> = near_best.iter().map(|sol| sol[a]).collect();
        let mut list: Vec<usize> = values.iter().flatten().copied().collect();
        if list.is_empty() {
            out[a] = Some(Reidentified::Missing {
                reason: format!(
                    "no {} is left that sits the same way against the other captured faces",
                    describe(s)
                ),
            });
            continue;
        }
        if values.len() == 1 {
            let c = list[0];
            let mine = own.iter().find(|x| x.0 == c).map_or(0.0, |x| x.1);
            let rival = active
                .iter()
                .copied()
                .find(|&b| b != a && cands[b].iter().any(|x| x.0 == c && x.1 > mine + MARGIN));
            if rival.is_some() {
                out[a] = Some(Reidentified::Ambiguous {
                    candidates: list,
                    reason: format!(
                        "{} also fits another captured face clearly better than {}",
                        current.features[c].id,
                        describe(s)
                    ),
                });
            } else {
                out[a] = Some(Reidentified::Unique { index: c });
            }
            continue;
        }
        let scores: Vec<f64> = own
            .iter()
            .filter(|x| list.contains(&x.0))
            .map(|x| x.1)
            .collect();
        let alike = scores.windows(2).all(|w| (w[0] - w[1]).abs() < 1e-6);
        let why = if list.len() == 1 {
            "it also fits another captured face equally well".to_string()
        } else if alike {
            "the part is symmetric".to_string()
        } else {
            "too little around them tells them apart".to_string()
        };
        by_position(s, &mut list);
        out[a] = Some(Reidentified::Ambiguous {
            reason: format!(
                "{} faces fit {} equally: {} ({why})",
                list.len().max(2),
                describe(s),
                names(current, &list)
            ),
            candidates: list,
        });
    }
    out.into_iter()
        .map(|r| {
            r.unwrap_or_else(|| Reidentified::Missing {
                reason: "no face matched".into(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Edges and axes

/// Shared edge length and convexity between two fitted faces in `geometry`.
fn shared_edge_info(geometry: &PartGeometry, a: usize, b: usize) -> Option<(i8, i64)> {
    let part = Part::new(geometry);
    let convexity = part
        .adjacent
        .get(a)?
        .iter()
        .find(|&&(j, _)| j == b)
        .map(|&(_, conv)| conv)?;
    let mesh = &geometry.mesh;
    let mut owner = vec![u32::MAX; mesh.triangles.len()];
    for (idx, f) in geometry.features.iter().enumerate() {
        for &t in &f.triangles {
            if let Some(slot) = owner.get_mut(t as usize) {
                *slot = idx as u32;
            }
        }
    }
    let mut edges: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
    for (t, tri) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            let (u, v) = (tri[k], tri[(k + 1) % 3]);
            let key = (u.min(v), u.max(v));
            let e = edges.entry(key).or_insert((t as u32, u32::MAX));
            if e.0 != t as u32 && e.1 == u32::MAX {
                e.1 = t as u32;
            }
        }
    }
    let (ua, ub) = (a as u32, b as u32);
    let mut length = 0.0;
    for (&(u, v), &(ta, tb)) in &edges {
        if tb == u32::MAX {
            continue;
        }
        let (oa, ob) = (owner[ta as usize], owner[tb as usize]);
        if (oa == ua && ob == ub) || (oa == ub && ob == ua) {
            length += (mesh.vertices[v as usize] - mesh.vertices[u as usize]).length();
        }
    }
    Some((convexity, um(length)))
}

/// Capture the persistent identity of the edge formed by two adjacent faces
/// `(face_a, face_b)` of `geometry`. Returns `None` if either face index is
/// invalid or the two faces are not adjacent.
pub fn capture_edge(geometry: &PartGeometry, face_a: usize, face_b: usize) -> Option<EdgeIdentity> {
    if face_a == face_b {
        return None;
    }
    let (convexity, length_um) = shared_edge_info(geometry, face_a, face_b)?;
    let mut faces = capture(geometry, &[face_a, face_b]);
    let b = faces.pop()?;
    let a = faces.pop()?;
    Some(EdgeIdentity {
        version: VERSION,
        face_a: a,
        face_b: b,
        convexity,
        length_um,
    })
}

/// Re-identify a stored [`EdgeIdentity`] in `current`.
pub fn reidentify_edge(stored: &EdgeIdentity, current: &PartGeometry) -> ReidentifiedEdge {
    if stored.version != VERSION {
        return ReidentifiedEdge::Missing {
            reason: "this edge was captured in a format that can no longer be matched".into(),
        };
    }
    let found = reidentify(&[stored.face_a.clone(), stored.face_b.clone()], current);
    match (&found[0], &found[1]) {
        (Reidentified::Unique { index: a }, Reidentified::Unique { index: b }) => {
            match shared_edge_info(current, *a, *b) {
                Some((conv, _))
                    if stored.convexity == 0 || conv == 0 || conv == stored.convexity =>
                {
                    ReidentifiedEdge::Unique {
                        face_a: *a,
                        face_b: *b,
                    }
                }
                Some(_) => ReidentifiedEdge::Missing {
                    reason:
                        "the two faces still exist, but the edge between them changed convexity"
                            .into(),
                },
                None => ReidentifiedEdge::Missing {
                    reason: "the two faces no longer meet at an edge".into(),
                },
            }
        }
        (Reidentified::Missing { reason }, _) | (_, Reidentified::Missing { reason }) => {
            ReidentifiedEdge::Missing {
                reason: format!("an adjacent face of the edge is missing: {reason}"),
            }
        }
        (
            Reidentified::Ambiguous {
                candidates: ca,
                reason: ra,
            },
            Reidentified::Ambiguous { candidates: cb, .. },
        ) => {
            let part = Part::new(current);
            let mut pairs = Vec::new();
            for &a in ca {
                for &b in cb {
                    if a != b && part.adjacent[a].iter().any(|&(j, _)| j == b) {
                        pairs.push((a, b));
                    }
                }
            }
            if pairs.len() == 1 {
                ReidentifiedEdge::Unique {
                    face_a: pairs[0].0,
                    face_b: pairs[0].1,
                }
            } else if pairs.is_empty() {
                ReidentifiedEdge::Missing {
                    reason: "no adjacent pair of faces matches the stored edge".into(),
                }
            } else {
                ReidentifiedEdge::Ambiguous {
                    candidates: pairs,
                    reason: format!("several edges match equally well ({ra})"),
                }
            }
        }
        (
            Reidentified::Unique { index: a },
            Reidentified::Ambiguous {
                candidates: cb,
                reason,
            },
        )
        | (
            Reidentified::Ambiguous {
                candidates: cb,
                reason,
            },
            Reidentified::Unique { index: a },
        ) => {
            let part = Part::new(current);
            let pairs: Vec<(usize, usize)> = cb
                .iter()
                .copied()
                .filter(|&b| b != *a && part.adjacent[*a].iter().any(|&(j, _)| j == b))
                .map(|b| (*a, b))
                .collect();
            if pairs.len() == 1 {
                ReidentifiedEdge::Unique {
                    face_a: pairs[0].0,
                    face_b: pairs[0].1,
                }
            } else if pairs.is_empty() {
                ReidentifiedEdge::Missing {
                    reason: "no adjacent face meets the matched side of the edge".into(),
                }
            } else {
                ReidentifiedEdge::Ambiguous {
                    candidates: pairs,
                    reason: format!("several edges match equally well ({reason})"),
                }
            }
        }
    }
}

/// Capture the persistent identity of an axis derived from a single face
/// (cylinder, cone, torus axis, or plane normal).
pub fn capture_face_axis(geometry: &PartGeometry, feature_index: usize) -> Option<AxisIdentity> {
    let f = geometry.features.get(feature_index)?;
    if matches!(f.surface, Surface::Sphere { .. }) {
        return None;
    }
    let mut ids = capture(geometry, &[feature_index]);
    Some(AxisIdentity::Face { host: ids.pop()? })
}

/// Capture the persistent identity of an axis derived from the intersection
/// line of two non-parallel planar faces forming an edge.
pub fn capture_edge_axis(
    geometry: &PartGeometry,
    face_a: usize,
    face_b: usize,
) -> Option<AxisIdentity> {
    let (Some(fa), Some(fb)) = (geometry.features.get(face_a), geometry.features.get(face_b))
    else {
        return None;
    };
    let (Surface::Plane { normal: na, .. }, Surface::Plane { normal: nb, .. }) =
        (&fa.surface, &fb.surface)
    else {
        return None;
    };
    if unit(*na).cross(unit(*nb)).length() < 1e-3 {
        return None;
    }
    Some(AxisIdentity::Edge {
        edge: capture_edge(geometry, face_a, face_b)?,
    })
}

/// Re-identify a stored [`AxisIdentity`] in `current`, returning its current
/// axis point and unit direction.
pub fn reidentify_axis(stored: &AxisIdentity, current: &PartGeometry) -> ReidentifiedAxis {
    match stored {
        AxisIdentity::Face { host } => match &reidentify(&[host.clone()], current)[0] {
            Reidentified::Unique { index } => match &current.features[*index].surface {
                Surface::Plane { point, normal } => ReidentifiedAxis::Unique {
                    point: *point,
                    direction: unit(*normal).to_array(),
                    feature_index: Some(*index),
                },
                Surface::Cylinder {
                    axis_point, axis, ..
                } => ReidentifiedAxis::Unique {
                    point: *axis_point,
                    direction: unit(*axis).to_array(),
                    feature_index: Some(*index),
                },
                Surface::Cone { apex, axis, .. } => ReidentifiedAxis::Unique {
                    point: *apex,
                    direction: unit(*axis).to_array(),
                    feature_index: Some(*index),
                },
                Surface::Torus { center, axis, .. } => ReidentifiedAxis::Unique {
                    point: *center,
                    direction: unit(*axis).to_array(),
                    feature_index: Some(*index),
                },
                Surface::Sphere { .. } => ReidentifiedAxis::Missing {
                    reason: "matched surface has no axis".into(),
                },
            },
            Reidentified::Missing { reason } => ReidentifiedAxis::Missing {
                reason: reason.clone(),
            },
            Reidentified::Ambiguous { reason, .. } => ReidentifiedAxis::Ambiguous {
                reason: reason.clone(),
            },
        },
        AxisIdentity::Edge { edge } => match reidentify_edge(edge, current) {
            ReidentifiedEdge::Unique { face_a, face_b } => {
                match (
                    &current.features[face_a].surface,
                    &current.features[face_b].surface,
                ) {
                    (
                        Surface::Plane {
                            point: pa,
                            normal: na,
                        },
                        Surface::Plane {
                            point: pb,
                            normal: nb,
                        },
                    ) => {
                        let (na, nb) = (unit(*na), unit(*nb));
                        let dir = na.cross(nb);
                        let len2 = dir.length_squared();
                        if len2 < 1e-8 {
                            return ReidentifiedAxis::Missing {
                                reason: "the two edge faces are now parallel".into(),
                            };
                        }
                        let da = na.dot(DVec3::from_array(*pa));
                        let db = nb.dot(DVec3::from_array(*pb));
                        let pt = (nb * da - na * db).cross(dir) / len2;
                        ReidentifiedAxis::Unique {
                            point: pt.to_array(),
                            direction: (dir / len2.sqrt()).to_array(),
                            feature_index: None,
                        }
                    }
                    _ => ReidentifiedAxis::Missing {
                        reason: "matched edge faces are no longer planar".into(),
                    },
                }
            }
            ReidentifiedEdge::Missing { reason } => ReidentifiedAxis::Missing { reason },
            ReidentifiedEdge::Ambiguous { reason, .. } => ReidentifiedAxis::Ambiguous { reason },
        },
    }
}

#[cfg(test)]
mod tests;
