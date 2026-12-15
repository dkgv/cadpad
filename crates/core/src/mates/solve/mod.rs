//! Mate solver: given the fitted features of two meshes, propose ranked
//! placements of the moving model on the fixed one, each with the motion it
//! leaves free.
//!
//! # Mates and the degrees-of-freedom algebra
//!
//! A *link* pairs one feature of each model under a generic mate kind that
//! depends only on the surface kinds, never on the part:
//!
//! * `Coincident`: plane on plane, normals opposed.
//! * `Concentric`: two axial surfaces (cylinder, thread, cone, torus) with
//!   opposite sides and compatible sizes share an axis. Cone-cone and
//!   torus-torus also share their apex or centre (they seat at one position).
//! * `Tangent`: an outward sphere or cylinder rests on a plane.
//! * `Centered`: an outward sphere sits in an inward sphere.
//!
//! Every link is a smooth residual `r(pose)` (zero when the mate holds).
//! The pose is solved by Gauss-Newton on the stacked residuals of all links
//! (twist updates applied in the fixed frame). The *remaining freedom* is the
//! null space of the stacked Jacobian: a set of twists `(v, w)` the moving
//! model can still make without breaking any mate. That is the whole algebra:
//!
//! * a new mate is *consistent* when the Gauss-Newton solve converges to zero
//!   residual from a seed, and *useful* when the null space shrinks;
//! * a mate that is already satisfied without shrinking the null space is
//!   kept as supporting evidence (e.g. a face resting flat on another one
//!   once two holes sit on two pegs);
//! * two poses are equivalent when their relative motion (its screw
//!   logarithm) lies in the null space.
//!
//! The null space is turned into `Slide`s (twists with no rotation) and
//! `Spin`s (the rotational part, with its axis line), canonicalised so the
//! output is stable.
//!
//! # Search
//!
//! Features of each model are ordered by area (ids as tie-break) and capped.
//! All compatible links are listed and ranked by size match and area. The
//! best `max_primaries` links, each with its orientation seeds (an axis
//! mated both ways round), give level-1 states. States are then extended
//! level by level with secondary links (a capped list per kind): the remaining
//! spin is sampled and Gauss-Newton started from the local residual minima,
//! so hole patterns find their spin. Depth is `max_mates`. All ordering is by
//! total orders on indices into the sorted feature lists, so the result does
//! not depend on the input order of the features.
//!
//! # Threads
//!
//! Two threads mesh only when their sizes and pitch agree and their hands
//! are equal (opposite hands, or a different pitch, fall back to a plain
//! radius fit and say so). When hand, pitch and phase are known on both
//! sides the concentric link carries one more residual row: the axial
//! offset between the two helices where they cross the fixed phase
//! half-plane (see `phase_residual`; it handles a part turned over). The
//! solve therefore puts the threads in phase and the null space is a single
//! screw twist, reported as `Freedom::Helix` with a signed lead. A seating
//! face removes it. Without phase data the threads stay an independent
//! slide and spin and the evidence says the phase is unknown.
//!
//! # Settling
//!
//! A candidate that penetrates at its representative pose but has exactly
//! one free `Spin` (and no `Helix`) is turned about it: 24 evenly spaced
//! angles plus 10 ternary-search refinement steps keep the least-penetrating
//! pose (44 scorer calls), for at most `settle_candidates` candidates per
//! `suggest` call. This covers threads without phase data and parts turned
//! into a wall.
//!
//! # Representative pose and ranges
//!
//! Slides are bounded where the mated features have extents along the slide
//! (axial spans, or the triangles of a plane): the interval of offsets that
//! keeps the shorter extent inside the longer one is intersected over all
//! links. The pose is moved to the middle of that interval and the range is
//! reported relative to it. Spins have no range.
//!
//! # Score
//!
//! ```text
//! score = 2.0 * (6 - dof) * credit   constrained freedom; credit 0.4 when
//!                                    every mate is a tangent (line contact)
//!       + 3.0 * mean(fit)            fit = 1 / (1 + |radial gap| / 0.5 mm) for
//!                                    surface mates, 1 for planes, 0.15 for tangents
//!       + 0.75 * matching threads
//!       + 2.0 * min(1, mated area / moving area)   tangents count 5% of their area
//!       + 4.0 * min(1, contact area / moving area) (from the scorer)
//!       - 3.0 * min(1, (miss - fit_tolerance) / 2 mm)   mated axial extents that
//!                                    do not overlap (a nut beyond the thread end)
//!       - 10.0 * penetration (mm)
//!       - 1.0 * min(1, (worst position residual / fit_tolerance
//!                       + worst angle residual / 0.02 rad) / 2)
//! ```
//!
//! The number of mates is not rewarded: the mean fit means adding a weak mate
//! lowers the score, and only constrained freedom and real contact raise it.
//! Tangent mates are only combined with each other, and primary slots are
//! reserved per mate kind so strong surface mates are never starved by the
//! many weak tangent links. A less constrained placement is never dropped
//! because a seated variant of it exists: it stands for the whole free range.
//!
//! The last term makes exact fits rank above loose ones: features fitted
//! from real meshes are noisy, so mates are combined by least squares and
//! accepted while every positional residual is within `fit_tolerance` (mm)
//! and every angular residual within 0.02 rad; the worst residuals are
//! reported in the evidence.
//!
//! Candidates whose penetration exceeds `max_penetration` are rejected. The
//! penetration (and contact) check runs only at the representative pose, not
//! across the free range of the slides; verifying the whole range is the
//! caller's job.
use super::types::*;
use glam::{DMat3, DQuat, DVec3};
use nalgebra::{DMatrix, DVector};
use std::cmp::Ordering;

/// One model: a name for the evidence text, its mesh and its fitted features.
pub struct Model<'a> {
    pub name: &'a str,
    pub mesh: &'a Mesh,
    pub features: &'a [Feature],
}

/// Solve mate constraints without querying either mesh.
pub(crate) struct Unscored<'a>(pub &'a (dyn Fn() -> bool + Sync));

impl PoseScorer for Unscored<'_> {
    fn cancelled(&self) -> bool {
        (self.0)()
    }

    fn score(&self, _moving: &Mesh, _pose: &Pose, _fixed: &Mesh) -> (f64, f64) {
        (0.0, 0.0)
    }
}

#[derive(Clone, Debug)]
pub struct SuggestOptions {
    /// Candidates returned at most.
    pub max_candidates: usize,
    /// Allowed interference of a fit and thread size tolerance base (mm).
    pub fit_tolerance: f64,
    /// Candidates with a deeper penetration are rejected (mm).
    pub max_penetration: f64,
    /// A shaft this much smaller than its bore (radius, mm) is not a fit.
    pub max_radial_gap: f64,
    /// Largest features (by area) considered per model.
    pub max_features: usize,
    /// Most mates combined in one candidate.
    pub max_mates: usize,
    /// Best links used as the first mate of a candidate.
    pub max_primaries: usize,
    /// Best links of each kind tried as further mates.
    pub max_secondaries: usize,
    /// Spin angles sampled when a further mate must find its spin.
    pub spin_samples: usize,
    /// How many candidates that penetrate at their representative pose may
    /// be settled by turning about their free spin (see `suggest`). Each
    /// costs at most `SETTLE_SAMPLES + 2 * SETTLE_REFINE` scorer calls
    /// (44), so the extra cost is bounded by `44 * settle_candidates`.
    pub settle_candidates: usize,
}

impl Default for SuggestOptions {
    fn default() -> Self {
        Self {
            max_candidates: 8,
            fit_tolerance: 0.2,
            max_penetration: 0.25,
            max_radial_gap: 2.0,
            max_features: 24,
            max_mates: 4,
            max_primaries: 24,
            max_secondaries: 12,
            spin_samples: 36,
            settle_candidates: 4,
        }
    }
}

/// Largest angular residual (radians) a mate may leave.
pub const ANGLE_TOLERANCE: f64 = 0.02;
/// Spin angles tried when settling a penetrating candidate, then refined by
/// this many ternary-search steps (two scorer calls each) around the best.
const SETTLE_SAMPLES: usize = 24;
const SETTLE_REFINE: usize = 10;
const GAP_SCALE: f64 = 0.5;
/// Quality of a tangent mate (line or point contact) against 1.0 for a
/// surface mate, and the share of the smaller feature's area it counts.
const TANGENT_FIT: f64 = 0.15;
const TANGENT_AREA: f64 = 0.05;
/// Share of the constrained-freedom score kept by candidates made only of
/// tangent mates.
const TANGENT_CREDIT: f64 = 0.4;
/// Singular values of the constraint Jacobian (twists about the mates'
/// centre, so rows and columns are of unit size) below this are treated as
/// free: a mate that only resists a motion by less than the angle tolerance
/// per radian cannot be told apart from noise in fitted features.
const RANK_TOLERANCE: f64 = ANGLE_TOLERANCE;
const MAX_ITERATIONS: usize = 30;
const JACOBIAN_STEP: f64 = 1e-6;
/// Tolerance on how far two kernel spans may differ (noisy fits give
/// slightly different null spaces for the same placement).
const SPAN_TOLERANCE: f64 = 0.05;

/// Residual tolerances: positional rows in mm, angular rows in radians.
#[derive(Clone, Copy, Debug)]
struct Tol {
    pos: f64,
    ang: f64,
}

impl Tol {
    fn of(o: &SuggestOptions) -> Self {
        Tol {
            pos: o.fit_tolerance,
            ang: ANGLE_TOLERANCE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Coincident,
    Concentric,
    Tangent,
    Centered,
    /// Same plane, same normal. Only from explicit mates (never searched).
    Flush,
}

/// Something worth saying in the evidence about how a link was formed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Note {
    None,
    /// Both sides are threads but the phase (or hand, pitch) is missing.
    PhaseUnknown,
    /// Opposite-hand threads never mesh; fitted as plain surfaces.
    HandMismatch,
    /// Threads of different pitch never mesh; fitted as plain surfaces.
    PitchMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seat {
    /// Only the axes coincide.
    Free,
    /// The reference points coincide too (torus).
    Point,
    /// Reference points coincide and the axes point the same way (cone).
    PointDir,
}

#[derive(Clone, Copy, Debug)]
struct Link {
    /// Threads on both sides mesh: the link also fixes the helix phase.
    helical: bool,
    note: Note,
    kind: Kind,
    m: usize,
    f: usize,
    seat: Seat,
    fit: f64,
    thread: bool,
    gap: Option<f64>,
    area: f64,
}

type Key = (Kind, usize, usize);

impl Link {
    fn key(&self) -> Key {
        (self.kind, self.m, self.f)
    }
}

struct Part<'a> {
    name: &'a str,
    mesh: &'a Mesh,
    feats: Vec<&'a Feature>,
}

fn side<'a>(model: &Model<'a>, cap: usize) -> Part<'a> {
    let mut feats: Vec<&Feature> = model.features.iter().collect();
    feats.sort_by(|a, b| b.area.total_cmp(&a.area).then_with(|| a.id.cmp(&b.id)));
    feats.truncate(cap);
    Part {
        name: model.name,
        mesh: model.mesh,
        feats,
    }
}

// ---------------------------------------------------------------------------
// Geometry accessors

fn v3(a: [f64; 3]) -> DVec3 {
    DVec3::from_array(a)
}

fn unit(a: [f64; 3]) -> DVec3 {
    let v = v3(a);
    let l = v.length();
    if l > 1e-12 { v / l } else { DVec3::Z }
}

fn plane_of(f: &Feature) -> Option<(DVec3, DVec3)> {
    match &f.surface {
        Surface::Plane { point, normal } => Some((v3(*point), unit(*normal))),
        _ => None,
    }
}

fn axis_of(f: &Feature) -> Option<(DVec3, DVec3)> {
    match &f.surface {
        Surface::Cylinder {
            axis_point, axis, ..
        } => Some((v3(*axis_point), unit(*axis))),
        Surface::Cone { apex, axis, .. } => Some((v3(*apex), unit(*axis))),
        Surface::Torus { center, axis, .. } => Some((v3(*center), unit(*axis))),
        _ => None,
    }
}

fn side_of(f: &Feature) -> Option<Side> {
    match &f.surface {
        Surface::Cylinder { side, .. }
        | Surface::Cone { side, .. }
        | Surface::Sphere { side, .. }
        | Surface::Torus { side, .. } => Some(*side),
        Surface::Plane { .. } => None,
    }
}

fn thread_of(f: &Feature) -> Option<Thread> {
    match &f.surface {
        Surface::Cylinder { thread, .. } => *thread,
        _ => None,
    }
}

/// The radius that decides whether an axial surface fits another.
fn fit_radius(f: &Feature) -> Option<f64> {
    match &f.surface {
        Surface::Cylinder { radius, .. } => Some(*radius),
        Surface::Torus {
            major_radius,
            minor_radius,
            side,
            ..
        } => Some(match side {
            Side::Outward => major_radius + minor_radius,
            Side::Inward => (major_radius - minor_radius).max(0.0),
        }),
        _ => None,
    }
}

fn reference_point(f: &Feature) -> DVec3 {
    match &f.surface {
        Surface::Plane { point, .. } => v3(*point),
        Surface::Cylinder { axis_point, .. } => v3(*axis_point),
        Surface::Cone { apex, .. } => v3(*apex),
        Surface::Torus { center, .. } => v3(*center),
        Surface::Sphere { center, .. } => v3(*center),
    }
}

// ---------------------------------------------------------------------------
// Links between features

fn links_for(mi: usize, fi: usize, m: &Feature, f: &Feature, o: &SuggestOptions) -> Vec<Link> {
    let area = m.area.min(f.area);
    let mut out = Vec::new();
    let base = Link {
        helical: false,
        note: Note::None,
        kind: Kind::Coincident,
        m: mi,
        f: fi,
        seat: Seat::Free,
        fit: 1.0,
        thread: false,
        gap: None,
        area,
    };
    if plane_of(m).is_some() && plane_of(f).is_some() {
        out.push(base);
    }
    if let (Some(sm), Some(sf)) = (side_of(m), side_of(f))
        && sm != sf
    {
        if axis_of(m).is_some()
            && axis_of(f).is_some()
            && let Some(fit) = concentric_fit(m, f, sm, o)
        {
            out.push(Link {
                kind: Kind::Concentric,
                seat: fit.seat,
                fit: 1.0 / (1.0 + fit.gap.abs() / GAP_SCALE),
                thread: fit.thread,
                helical: fit.helical,
                note: fit.note,
                gap: Some(fit.gap),
                ..base
            });
        }
        if let (Surface::Sphere { radius: rm, .. }, Surface::Sphere { radius: rf, .. }) =
            (&m.surface, &f.surface)
        {
            let (out_r, in_r) = if sm == Side::Outward {
                (*rm, *rf)
            } else {
                (*rf, *rm)
            };
            let gap = in_r - out_r;
            if gap >= -o.fit_tolerance && gap <= o.max_radial_gap {
                out.push(Link {
                    kind: Kind::Centered,
                    fit: 1.0 / (1.0 + gap.abs() / GAP_SCALE),
                    gap: Some(gap),
                    ..base
                });
            }
        }
    }
    let rolls = |a: &Feature| {
        matches!(
            &a.surface,
            Surface::Sphere {
                side: Side::Outward,
                ..
            } | Surface::Cylinder {
                side: Side::Outward,
                ..
            }
        )
    };
    if (rolls(m) && plane_of(f).is_some()) || (plane_of(m).is_some() && rolls(f)) {
        // A line or point contact: a weak mate, with a small area term.
        out.push(Link {
            kind: Kind::Tangent,
            fit: TANGENT_FIT,
            area: TANGENT_AREA * area,
            ..base
        });
    }
    out
}

struct Fit {
    gap: f64,
    thread: bool,
    seat: Seat,
    helical: bool,
    note: Note,
}

impl Fit {
    fn plain(gap: f64, seat: Seat) -> Self {
        Fit {
            gap,
            thread: false,
            seat,
            helical: false,
            note: Note::None,
        }
    }
}

/// How two axial surfaces of opposite sides can share an axis, if they can.
///
/// Threads on both sides mesh when the major and minor radii and the pitch
/// agree and the hands are equal. If hand, pitch and phase are all known on
/// both, the link is `helical` (the phase is solved too); otherwise the
/// phase is unknown and noted. Threads that cannot mesh still fit as plain
/// surfaces when their radii allow it, with a note saying so.
fn concentric_fit(m: &Feature, f: &Feature, m_side: Side, o: &SuggestOptions) -> Option<Fit> {
    let (out, inn) = if m_side == Side::Outward {
        (m, f)
    } else {
        (f, m)
    };
    match (&out.surface, &inn.surface) {
        (Surface::Cone { half_angle: a, .. }, Surface::Cone { half_angle: b, .. }) => {
            ((a - b).abs() <= ANGLE_TOLERANCE).then_some(Fit::plain(0.0, Seat::PointDir))
        }
        (Surface::Cone { .. }, _) | (_, Surface::Cone { .. }) => None,
        (
            Surface::Torus {
                major_radius: big_o,
                minor_radius: small_o,
                ..
            },
            Surface::Torus {
                major_radius: big_i,
                minor_radius: small_i,
                ..
            },
        ) => ((big_o - big_i).abs() <= o.fit_tolerance && *small_o <= small_i + o.fit_tolerance)
            .then_some(Fit::plain(small_i - small_o, Seat::Point)),
        _ => {
            let plain = || {
                let gap = fit_radius(inn)? - fit_radius(out)?;
                (gap >= -o.fit_tolerance && gap <= o.max_radial_gap)
                    .then_some(Fit::plain(gap, Seat::Free))
            };
            let (Some(to), Some(ti)) = (thread_of(out), thread_of(inn)) else {
                return plain();
            };
            let d_major = (to.major_radius - ti.major_radius).abs();
            let d_minor = (to.minor_radius - ti.minor_radius).abs();
            let tol = o.fit_tolerance + 0.1 * to.major_radius;
            let pitch_ok = match (to.pitch, ti.pitch) {
                (Some(a), Some(b)) => (a - b).abs() <= 0.05 * a.max(b) + 1e-9,
                _ => true,
            };
            let hand_ok = match (to.hand, ti.hand) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            if d_major <= tol && d_minor <= tol && pitch_ok && hand_ok {
                let full = to.pitch.is_some()
                    && ti.pitch.is_some()
                    && to.hand.is_some()
                    && ti.hand.is_some()
                    && to.phase.is_some()
                    && ti.phase.is_some();
                return Some(Fit {
                    gap: d_major,
                    thread: true,
                    seat: Seat::Free,
                    helical: full,
                    note: if full { Note::None } else { Note::PhaseUnknown },
                });
            }
            let note = if !hand_ok {
                Note::HandMismatch
            } else if !pitch_ok {
                Note::PitchMismatch
            } else {
                return plain();
            };
            plain().map(|fit| Fit { note, ..fit })
        }
    }
}

// ---------------------------------------------------------------------------
// Residuals

/// Axial offset (mm, wrapped to half a pitch either way) between the moving
/// helix and the fixed one, where both cross the fixed half-plane spanned by
/// the fixed axis and the fixed phase reference.
///
/// With `s = +1` when the moving axis points along the fixed one and `-1`
/// when reversed, `beta` the angle from the fixed reference to the moving
/// one about the fixed axis, `a0` the moving axis point's axial coordinate,
/// and `h = +-1` the moving hand: the moving crossing is at
/// `a0 + s*offset_m - h*beta*pitch/2pi`, the fixed one at `offset_f`. Turning
/// over reverses the axis (`s`) but not the geometric hand, which is why the
/// `beta` term keeps its sign.
fn phase_residual(m: &Feature, f: &Feature, pose: &Pose) -> Option<f64> {
    let ((pm, dm), (q, e)) = (axis_of(m)?, axis_of(f)?);
    let (tm, tf) = (thread_of(m)?, thread_of(f)?);
    let (phm, phf) = (tm.phase?, tf.phase?);
    let pitch = tf.pitch?;
    let hand = |h: Option<Hand>| match h {
        Some(Hand::Left) => -1.0,
        _ => 1.0,
    };
    let (p, d) = (pose.apply(pm), pose.apply_vector(dm));
    let r = pose.apply_vector(v3(phm.reference));
    let s = if d.dot(e) >= 0.0 { 1.0 } else { -1.0 };
    let flat = |x: DVec3| x - e * x.dot(e);
    let (rp, rf) = (flat(r), flat(v3(phf.reference)));
    let beta = e.dot(rf.cross(rp)).atan2(rf.dot(rp));
    let z = (p - q).dot(e) + s * phm.offset - hand(tm.hand) * beta * pitch / std::f64::consts::TAU;
    let x = z - phf.offset;
    Some(x - pitch * (x / pitch).round())
}

fn residual(l: &Link, m: &Feature, f: &Feature, pose: &Pose, out: &mut Vec<f64>) {
    match l.kind {
        Kind::Concentric => {
            let (Some((p, d)), Some((q, e))) = (axis_of(m), axis_of(f)) else {
                return;
            };
            let (p, d) = (pose.apply(p), pose.apply_vector(d));
            if l.seat == Seat::PointDir {
                out.extend((d - e).to_array());
            } else {
                out.extend(d.cross(e).to_array());
            }
            let w = p - q;
            let w = if l.seat == Seat::Free {
                w - e * w.dot(e)
            } else {
                w
            };
            out.extend(w.to_array());
            if l.helical
                && let Some(phase) = phase_residual(m, f, pose)
            {
                out.push(phase);
            }
        }
        Kind::Coincident => {
            let (Some((p, n)), Some((q, k))) = (plane_of(m), plane_of(f)) else {
                return;
            };
            let (p, n) = (pose.apply(p), pose.apply_vector(n));
            out.extend((n + k).to_array());
            out.push((p - q).dot(k));
        }
        Kind::Flush => {
            let (Some((p, n)), Some((q, k))) = (plane_of(m), plane_of(f)) else {
                return;
            };
            let (p, n) = (pose.apply(p), pose.apply_vector(n));
            out.extend((n - k).to_array());
            out.push((p - q).dot(k));
        }
        Kind::Centered => {
            if let (Surface::Sphere { center: a, .. }, Surface::Sphere { center: b, .. }) =
                (&m.surface, &f.surface)
            {
                out.extend((pose.apply(v3(*a)) - v3(*b)).to_array());
            }
        }
        Kind::Tangent => match (&m.surface, &f.surface) {
            (Surface::Sphere { center, radius, .. }, Surface::Plane { .. }) => {
                let (q, k) = plane_of(f).unwrap_or((DVec3::ZERO, DVec3::Z));
                out.push((pose.apply(v3(*center)) - q).dot(k) - radius);
            }
            (Surface::Cylinder { radius, .. }, Surface::Plane { .. }) => {
                let (Some((p, d)), Some((q, k))) = (axis_of(m), plane_of(f)) else {
                    return;
                };
                out.push(pose.apply_vector(d).dot(k));
                out.push((pose.apply(p) - q).dot(k) - radius);
            }
            (Surface::Plane { .. }, Surface::Sphere { center, radius, .. }) => {
                let Some((p, n)) = plane_of(m) else { return };
                out.push((v3(*center) - pose.apply(p)).dot(pose.apply_vector(n)) - radius);
            }
            (Surface::Plane { .. }, Surface::Cylinder { radius, .. }) => {
                let (Some((p, n)), Some((a, e))) = (plane_of(m), axis_of(f)) else {
                    return;
                };
                let n = pose.apply_vector(n);
                out.push(n.dot(e));
                out.push((a - pose.apply(p)).dot(n) - radius);
            }
            _ => {}
        },
    }
}

fn residuals(links: &[Link], ms: &Part, fs: &Part, pose: &Pose) -> Vec<f64> {
    let mut out = Vec::with_capacity(links.len() * 6);
    for l in links {
        residual(l, ms.feats[l.m], fs.feats[l.f], pose, &mut out);
    }
    out
}

/// Which residual rows of a link are angles (the rest are millimetres).
fn angular_rows(l: &Link, m: &Feature, f: &Feature) -> Vec<bool> {
    match l.kind {
        Kind::Concentric if l.helical => vec![true, true, true, false, false, false, false],
        Kind::Concentric => vec![true, true, true, false, false, false],
        Kind::Coincident | Kind::Flush => vec![true, true, true, false],
        Kind::Centered => vec![false; 3],
        Kind::Tangent => match (&m.surface, &f.surface) {
            (Surface::Cylinder { .. }, Surface::Plane { .. })
            | (Surface::Plane { .. }, Surface::Cylinder { .. }) => vec![true, false],
            (Surface::Sphere { .. }, Surface::Plane { .. })
            | (Surface::Plane { .. }, Surface::Sphere { .. }) => vec![false],
            _ => Vec::new(),
        },
    }
}

/// Worst positional (mm) and angular (rad) residual of all links at `pose`.
fn worst_residual(links: &[Link], ms: &Part, fs: &Part, pose: &Pose) -> (f64, f64) {
    let r = residuals(links, ms, fs, pose);
    let angular: Vec<bool> = links
        .iter()
        .flat_map(|l| angular_rows(l, ms.feats[l.m], fs.feats[l.f]))
        .collect();
    debug_assert_eq!(angular.len(), r.len());
    let (mut pos, mut ang) = (0.0_f64, 0.0_f64);
    for (v, a) in r.iter().zip(angular) {
        if a {
            ang = ang.max(v.abs());
        } else {
            pos = pos.max(v.abs());
        }
    }
    (pos, ang)
}

fn within(worst: (f64, f64), tol: Tol) -> bool {
    worst.0 <= tol.pos && worst.1 <= tol.ang
}

fn max_abs(r: &[f64]) -> f64 {
    r.iter().fold(0.0, |a, x| a.max(x.abs()))
}

/// Twist `[vx, vy, vz, wx, wy, wz]` applied after `pose`, in the fixed frame:
/// rotate by `w` about the point `centre`, then translate by `v`.
fn twisted(pose: &Pose, t: &[f64; 6], centre: DVec3) -> Pose {
    let q = DQuat::from_scaled_axis(DVec3::new(t[3], t[4], t[5]));
    Pose::new(q, DVec3::new(t[0], t[1], t[2]) + centre - q * centre).then_after(pose)
}

/// A point on the middle of the feature, in its own frame.
fn middle_of(f: &Feature) -> DVec3 {
    match (axis_of(f), f.axial_span) {
        (Some((p, d)), Some([a, b])) => p + d * (0.5 * (a + b)),
        _ => reference_point(f),
    }
}

/// Where the mated fixed features are: the origin of the twist coordinates,
/// so the Jacobian is conditioned the same wherever the models sit.
fn centre_of(links: &[Link], fs: &Part) -> DVec3 {
    let n = links.len().max(1) as f64;
    links
        .iter()
        .fold(DVec3::ZERO, |a, l| a + middle_of(fs.feats[l.f]))
        / n
}

fn jacobian(
    links: &[Link],
    ms: &Part,
    fs: &Part,
    pose: &Pose,
    rows: usize,
    centre: DVec3,
) -> DMatrix<f64> {
    let mut jm = DMatrix::zeros(rows, 6);
    for c in 0..6 {
        let mut t = [0.0; 6];
        t[c] = JACOBIAN_STEP;
        let plus = residuals(links, ms, fs, &twisted(pose, &t, centre));
        t[c] = -JACOBIAN_STEP;
        let minus = residuals(links, ms, fs, &twisted(pose, &t, centre));
        for i in 0..rows.min(plus.len()) {
            jm[(i, c)] = (plus[i] - minus[i]) / (2.0 * JACOBIAN_STEP);
        }
    }
    jm
}

/// The length that makes angles and millimetres comparable for the rank
/// test: the longest lever from `centre` to a mated feature (at least 1 mm).
fn lever_of(links: &[Link], ms: &Part, fs: &Part, pose: &Pose, centre: DVec3) -> f64 {
    links
        .iter()
        .flat_map(|l| {
            [
                middle_of(fs.feats[l.f]),
                pose.apply(middle_of(ms.feats[l.m])),
            ]
        })
        .map(|p| (p - centre).length())
        .fold(1.0, f64::max)
}

/// Directions in twist space no link constrains: the remaining freedom.
/// Returned as twists about the origin, orthonormalised.
///
/// The rank test is made unit-consistent first: angular rows (`angular`)
/// are read as millimetres at `lever` and rotations as the millimetres they
/// move a point `lever` away. Otherwise a plane constrained far from the
/// centre (a flush side at the end of a long beam) couples rotation and
/// translation so strongly that a real constraint looks free.
fn null_space(jm: &DMatrix<f64>, centre: DVec3, angular: &[bool], lever: f64) -> Vec<[f64; 6]> {
    let rows = jm.nrows().max(6);
    let padded = DMatrix::from_fn(rows, 6, |i, c| {
        if i >= jm.nrows() {
            return 0.0;
        }
        let row = if angular.get(i).copied().unwrap_or(false) {
            lever
        } else {
            1.0
        };
        let col = if c >= 3 { 1.0 / lever } else { 1.0 };
        jm[(i, c)] * row * col
    });
    let svd = padded.svd(false, true);
    let Some(vt) = svd.v_t.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<[f64; 6]> = Vec::new();
    for i in 0..6 {
        if svd.singular_values[i] < RANK_TOLERANCE {
            // Back from scaled twist coordinates, then about `centre` ->
            // about the origin.
            let v = DVec3::new(vt[(i, 0)], vt[(i, 1)], vt[(i, 2)]);
            let w = DVec3::new(vt[(i, 3)], vt[(i, 4)], vt[(i, 5)]) / lever;
            let v = v + centre.cross(w);
            let mut row = [v.x, v.y, v.z, w.x, w.y, w.z];
            for k in &out {
                let dot: f64 = (0..6).map(|c| row[c] * k[c]).sum();
                for (slot, kc) in row.iter_mut().zip(k) {
                    *slot -= dot * kc;
                }
            }
            let norm = row.iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm > 1e-12 {
                out.push(row.map(|x| x / norm));
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
struct Solved {
    pose: Pose,
    kernel: Vec<[f64; 6]>,
    worst: (f64, f64),
}

/// Gauss-Newton (least squares) on all links from `start`, whether or not
/// the result satisfies them: the pose, its residual rows and the worst
/// positional and angular residuals. `None` when the linear solve fails.
fn least_squares(
    links: &[Link],
    ms: &Part,
    fs: &Part,
    start: Pose,
    centre: DVec3,
) -> Option<(Pose, Vec<f64>, (f64, f64))> {
    let mut pose = start;
    let mut r = residuals(links, ms, fs, &pose);
    for _ in 0..MAX_ITERATIONS {
        if max_abs(&r) < 1e-10 {
            break;
        }
        let jm = jacobian(links, ms, fs, &pose, r.len(), centre);
        let b = DVector::from_iterator(r.len(), r.iter().map(|x| -x));
        let delta = jm.svd(true, true).solve(&b, 1e-8).ok()?;
        let mut t = [0.0; 6];
        for (c, slot) in t.iter_mut().enumerate() {
            *slot = delta[c];
        }
        let rot = DVec3::new(t[3], t[4], t[5]).length();
        if rot > 0.8 {
            for slot in &mut t {
                *slot *= 0.8 / rot;
            }
        }
        if t.iter().all(|x| x.abs() < 1e-10) {
            break;
        }
        pose = twisted(&pose, &t, centre);
        r = residuals(links, ms, fs, &pose);
    }
    let worst = worst_residual(links, ms, fs, &pose);
    Some((pose, r, worst))
}

/// `None` when the least-squares pose leaves any residual beyond `tol`:
/// positional rows above `tol.pos` mm or angular rows above `tol.ang` rad.
/// Noisy fitted features therefore combine as long as they agree within
/// tolerance. The null space comes from the Jacobian there and does not
/// depend on the residual size.
fn solve_pose(links: &[Link], ms: &Part, fs: &Part, start: Pose, tol: Tol) -> Option<Solved> {
    let centre = centre_of(links, fs);
    let (pose, r, worst) = least_squares(links, ms, fs, start, centre)?;
    if !within(worst, tol) {
        return None;
    }
    let jm = jacobian(links, ms, fs, &pose, r.len(), centre);
    let angular: Vec<bool> = links
        .iter()
        .flat_map(|l| angular_rows(l, ms.feats[l.m], fs.feats[l.f]))
        .collect();
    let lever = lever_of(links, ms, fs, &pose, centre);
    Some(Solved {
        pose,
        kernel: null_space(&jm, centre, &angular, lever),
        worst,
    })
}

// ---------------------------------------------------------------------------
// Freedom: canonical slides and spins, equivalence of poses

fn skew(a: DVec3) -> DMat3 {
    DMat3::from_cols(
        DVec3::new(0.0, a.z, -a.y),
        DVec3::new(-a.z, 0.0, a.x),
        DVec3::new(a.y, -a.x, 0.0),
    )
}

/// Screw logarithm of a rigid motion as `[v, w]`.
fn log_pose(rel: &Pose) -> [f64; 6] {
    let q = rel.quat();
    let q = if q.w < 0.0 { -q } else { q };
    let (axis, angle) = q.to_axis_angle();
    let t = rel.offset();
    if angle < 1e-12 {
        return [t.x, t.y, t.z, 0.0, 0.0, 0.0];
    }
    let w = axis * angle;
    let k = skew(w);
    let a = (1.0 - angle.cos()) / (angle * angle);
    let b = (angle - angle.sin()) / (angle * angle * angle);
    let v_mat = DMat3::IDENTITY + k * a + k * k * b;
    let v = v_mat.inverse() * t;
    [v.x, v.y, v.z, w.x, w.y, w.z]
}

/// Whether `b` is reached from `a` by a motion the freedom `kernel` allows.
fn in_orbit(a: &Pose, b: &Pose, kernel: &[[f64; 6]], tol: Tol) -> bool {
    let rel = b.then_after(&a.inverse());
    let mut res = log_pose(&rel);
    for k in kernel {
        let dot: f64 = (0..6).map(|i| res[i] * k[i]).sum();
        for (slot, ki) in res.iter_mut().zip(k) {
            *slot -= dot * ki;
        }
    }
    DVec3::new(res[0], res[1], res[2]).length() < tol.pos
        && DVec3::new(res[3], res[4], res[5]).length() < tol.ang
}

/// Every vector of `inner` lies in the span of `outer`.
fn spans_within(inner: &[[f64; 6]], outer: &[[f64; 6]]) -> bool {
    inner.iter().all(|v| {
        let mut res = *v;
        for k in outer {
            let dot: f64 = (0..6).map(|i| res[i] * k[i]).sum();
            for (slot, ki) in res.iter_mut().zip(k) {
                *slot -= dot * ki;
            }
        }
        res.iter().all(|x| x.abs() < SPAN_TOLERANCE)
    })
}

fn canonical_sign(v: DVec3) -> DVec3 {
    for c in v.to_array() {
        if c.abs() > 1e-9 {
            return if c < 0.0 { -v } else { v };
        }
    }
    v
}

/// An orthonormal basis of the span of orthonormal `vs`, made of the
/// projections of the coordinate axes (greedily, largest first).
fn canonical_basis(vs: &[DVec3]) -> Vec<DVec3> {
    let project = |e: DVec3| vs.iter().fold(DVec3::ZERO, |a, v| a + *v * v.dot(e));
    let mut chosen: Vec<DVec3> = Vec::new();
    for _ in 0..vs.len() {
        let mut best: Option<DVec3> = None;
        for e in [DVec3::X, DVec3::Y, DVec3::Z] {
            let mut w = project(e);
            for c in &chosen {
                w -= *c * c.dot(w);
            }
            if best.is_none_or(|b| w.length() > b.length() + 1e-9) {
                best = Some(w);
            }
        }
        if let Some(w) = best
            && w.length() > 1e-9
        {
            chosen.push(canonical_sign(w.normalize()));
        }
    }
    chosen
}

/// Point nearest `anchor` (in the least-squares sense) on a common axis for
/// pure rotations `(u, v)` that equal rotations about a line through it
/// modulo the slides `trans`.
fn axis_point(elems: &[(DVec3, DVec3)], trans: &[DVec3], anchor: DVec3) -> DVec3 {
    let n = elems.len();
    let m = trans.len();
    let rows = 3 * n;
    let cols = 3 + n * m;
    let mut a = DMatrix::zeros(rows, cols);
    let mut b = DVector::zeros(rows);
    for (i, (u, v)) in elems.iter().enumerate() {
        // (anchor + delta) x u - sum tau_j t_j = v
        let s = skew(*u);
        // delta x u = -[u]x delta
        for r in 0..3 {
            for c in 0..3 {
                a[(3 * i + r, c)] = -s.col(c)[r];
            }
        }
        for (j, t) in trans.iter().enumerate() {
            for r in 0..3 {
                a[(3 * i + r, 3 + i * m + j)] = -t[r];
            }
        }
        let rhs = *v - anchor.cross(*u);
        for r in 0..3 {
            b[3 * i + r] = rhs[r];
        }
    }
    match a.svd(true, true).solve(&b, 1e-9) {
        Ok(x) => anchor + DVec3::new(x[0], x[1], x[2]),
        Err(_) => anchor,
    }
}

struct Motion {
    slides: Vec<DVec3>,
    /// `(point on the axis, axis)`.
    spins: Vec<(DVec3, DVec3)>,
    /// Per spin: the advance along its axis per turn (mm, signed, right-hand
    /// rule about the axis) when the rotation is coupled to a translation (a
    /// screw twist, as meshed threads leave), else 0.
    leads: Vec<f64>,
}

fn motion(kernel: &[[f64; 6]], anchor: DVec3) -> Motion {
    let k = kernel.len();
    if k == 0 {
        return Motion {
            slides: Vec::new(),
            spins: Vec::new(),
            leads: Vec::new(),
        };
    }
    let rows = k.max(3);
    let w = DMatrix::from_fn(rows, k, |i, j| if i < 3 { kernel[j][3 + i] } else { 0.0 });
    let svd = w.svd(true, true);
    let (Some(u), Some(vt)) = (svd.u.as_ref(), svd.v_t.as_ref()) else {
        return Motion {
            slides: Vec::new(),
            spins: Vec::new(),
            leads: Vec::new(),
        };
    };
    let mut trans = Vec::new();
    let mut rots: Vec<(DVec3, DVec3)> = Vec::new();
    for i in 0..k {
        let s = svd.singular_values[i];
        let mut v = DVec3::ZERO;
        for (j, kj) in kernel.iter().enumerate() {
            v += DVec3::new(kj[0], kj[1], kj[2]) * vt[(i, j)];
        }
        if s < 1e-6 {
            trans.push(v);
        } else {
            rots.push((DVec3::new(u[(0, i)], u[(1, i)], u[(2, i)]), v / s));
        }
    }
    let slides = canonical_basis(&trans);
    let rots: Vec<(DVec3, DVec3)> = rots
        .into_iter()
        .map(|(u, v)| {
            let v = slides.iter().fold(v, |a, t| a - *t * t.dot(a));
            let flip = canonical_sign(u).dot(u) < 0.0;
            if flip { (-u, -v) } else { (u, v) }
        })
        .collect();
    let spins = if rots.len() == 3 {
        let c = axis_point(&rots, &slides, anchor);
        vec![(c, DVec3::X), (c, DVec3::Y), (c, DVec3::Z)]
    } else {
        rots.iter()
            .map(|r| (axis_point(std::slice::from_ref(r), &slides, anchor), r.0))
            .collect()
    };
    // A rotation with a translation along its own axis that no slide
    // already explains is a screw twist (advance `h` mm per radian).
    let leads = if rots.len() == 3 {
        vec![0.0; 3]
    } else {
        rots.iter()
            .map(|(u, v)| {
                let h = v.dot(*u);
                if h.abs() > 0.01 {
                    std::f64::consts::TAU * h
                } else {
                    0.0
                }
            })
            .collect()
    };
    Motion {
        slides,
        spins,
        leads,
    }
}

/// Screw motion about the line through `c` along `u`: turn by `angle` and
/// advance `lead/2pi * angle` along the axis.
fn screw(c: DVec3, u: DVec3, lead: f64, angle: f64) -> Pose {
    let q = DQuat::from_axis_angle(u, angle);
    Pose::new(q, c - q * c + u * (lead / std::f64::consts::TAU * angle))
}

// ---------------------------------------------------------------------------
// Extents along a slide

fn extent(mesh: &Mesh, f: &Feature, pose: Option<&Pose>, w: DVec3) -> Option<[f64; 2]> {
    let place = |p: DVec3| pose.map_or(p, |q| q.apply(p));
    match &f.surface {
        Surface::Plane { .. } => {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for &t in &f.triangles {
                for &i in mesh.triangles.get(t as usize)? {
                    let s = place(*mesh.vertices.get(i as usize)?).dot(w);
                    lo = lo.min(s);
                    hi = hi.max(s);
                }
            }
            (lo <= hi).then_some([lo, hi])
        }
        Surface::Sphere { center, .. } => {
            let s = place(v3(*center)).dot(w);
            Some([s, s])
        }
        _ => {
            let (p, d) = axis_of(f)?;
            let span = f.axial_span?;
            let d = pose.map_or(d, |q| q.apply_vector(d));
            let dw = d.dot(w);
            if dw.abs() < 1.0 - 1e-6 {
                return None;
            }
            let s0 = place(p).dot(w);
            let (a, b) = (s0 + span[0] * dw, s0 + span[1] * dw);
            Some([a.min(b), a.max(b)])
        }
    }
}

/// Offsets along `w` (from `pose`) that keep every mated pair of extents
/// nested; `None` when no pair has extents along `w`.
fn slide_interval(
    links: &[Link],
    ms: &Part,
    fs: &Part,
    pose: &Pose,
    w: DVec3,
) -> Option<(f64, f64)> {
    let mut acc: Option<(f64, f64)> = None;
    for l in links {
        let em = extent(ms.mesh, ms.feats[l.m], Some(pose), w);
        let ef = extent(fs.mesh, fs.feats[l.f], None, w);
        if let (Some(em), Some(ef)) = (em, ef) {
            let (d1, d2) = (ef[0] - em[0], ef[1] - em[1]);
            let (lo, hi) = (d1.min(d2), d1.max(d2));
            acc = Some(match acc {
                None => (lo, hi),
                Some((a, b)) => (a.max(lo), b.min(hi)),
            });
        }
    }
    acc
}

// ---------------------------------------------------------------------------
// States and search

#[derive(Clone, Debug)]
struct State {
    links: Vec<Link>,
    pose: Pose,
    kernel: Vec<[f64; 6]>,
    /// Worst positional (mm) and angular (rad) residual of the mates.
    worst: (f64, f64),
}

fn sorted_keys(links: &[Link]) -> Vec<Key> {
    let mut k: Vec<Key> = links.iter().map(Link::key).collect();
    k.sort();
    k
}

fn arc(a: DVec3, b: DVec3) -> DQuat {
    DQuat::from_rotation_arc(a.normalize(), b.normalize())
}

fn flat(v: DVec3, n: DVec3) -> DVec3 {
    let t = v - n * v.dot(n);
    if t.length() < 1e-9 {
        n.any_orthonormal_vector()
    } else {
        t.normalize()
    }
}

fn primary_seeds(l: &Link, m: &Feature, f: &Feature) -> Vec<Pose> {
    let rot = |q: DQuat| Pose::new(q, DVec3::ZERO);
    match l.kind {
        Kind::Concentric => {
            let (Some((_, d)), Some((_, e))) = (axis_of(m), axis_of(f)) else {
                return Vec::new();
            };
            if l.seat == Seat::PointDir {
                vec![rot(arc(d, e))]
            } else {
                vec![rot(arc(d, e)), rot(arc(d, -e))]
            }
        }
        Kind::Coincident => match (plane_of(m), plane_of(f)) {
            (Some((_, n)), Some((_, k))) => vec![rot(arc(n, -k))],
            _ => Vec::new(),
        },
        Kind::Flush => match (plane_of(m), plane_of(f)) {
            (Some((_, n)), Some((_, k))) => vec![rot(arc(n, k))],
            _ => Vec::new(),
        },
        Kind::Tangent => match (&m.surface, &f.surface) {
            (Surface::Cylinder { .. }, Surface::Plane { .. }) => match (axis_of(m), plane_of(f)) {
                (Some((_, d)), Some((_, k))) => vec![rot(arc(d, flat(d, k)))],
                _ => Vec::new(),
            },
            (Surface::Plane { .. }, Surface::Cylinder { .. }) => match (plane_of(m), axis_of(f)) {
                (Some((_, n)), Some((_, e))) => vec![rot(arc(n, flat(n, e)))],
                _ => Vec::new(),
            },
            _ => vec![Pose::IDENTITY],
        },
        Kind::Centered => vec![Pose::IDENTITY],
    }
}

/// Seeds for adding the last link of `links` to `state`: the pose itself, or
/// the pose spun about its single remaining spin axis, kept at local residual
/// minima. Every sample is also slid (within the remaining slides) so the new
/// moving feature's reference point lines up with the fixed one's, so a mate
/// that needs a slide and a spin together is found. Limits: only one spin is
/// sampled (none when the freedom has two or more spins, as after a tangent
/// or centered primary), and the slide is a projection, not a search.
fn spin_seeds(state: &State, links: &[Link], ms: &Part, fs: &Part, samples: usize) -> Vec<Pose> {
    let anchor = state.links.first().map_or(DVec3::ZERO, |l| {
        state.pose.apply(reference_point(ms.feats[l.m]))
    });
    let mo = motion(&state.kernel, anchor);
    if mo.spins.len() != 1 || samples < 3 {
        return vec![state.pose];
    }
    let (mref, fref) = links.last().map_or((DVec3::ZERO, DVec3::ZERO), |l| {
        (
            reference_point(ms.feats[l.m]),
            reference_point(fs.feats[l.f]),
        )
    });
    let slide_to = |p: Pose| {
        let at = p.apply(mref);
        let shift = mo
            .slides
            .iter()
            .fold(DVec3::ZERO, |a, w| a + *w * w.dot(fref - at));
        Pose::new(DQuat::IDENTITY, shift).then_after(&p)
    };
    let (c, u) = mo.spins[0];
    let lead = mo.leads[0];
    let mut poses = Vec::with_capacity(samples);
    let mut norms = Vec::with_capacity(samples);
    for i in 0..samples {
        let angle = std::f64::consts::TAU * i as f64 / samples as f64;
        let p = slide_to(screw(c, u, lead, angle).then_after(&state.pose));
        let r = residuals(links, ms, fs, &p);
        norms.push(r.iter().map(|x| x * x).sum::<f64>());
        poses.push(p);
    }
    let lo = norms.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = norms.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if hi - lo < 1e-12 {
        return vec![poses[0]];
    }
    (0..samples)
        .filter(|&i| {
            let prev = norms[(i + samples - 1) % samples];
            let next = norms[(i + 1) % samples];
            norms[i] <= prev && norms[i] <= next
        })
        .map(|i| poses[i])
        .collect()
}

fn quality(l: &Link, total_area: f64) -> f64 {
    l.fit + l.area / total_area.max(1e-9)
}

fn search(ms: &Part, fs: &Part, o: &SuggestOptions) -> Vec<State> {
    let total_area: f64 = ms.feats.iter().map(|f| f.area).sum();
    let mut links: Vec<Link> = Vec::new();
    for (mi, m) in ms.feats.iter().enumerate() {
        for (fi, f) in fs.feats.iter().enumerate() {
            links.extend(links_for(mi, fi, m, f, o));
        }
    }
    links.sort_by(|a, b| {
        quality(b, total_area)
            .total_cmp(&quality(a, total_area))
            .then_with(|| a.key().cmp(&b.key()))
    });
    // Primary slots are reserved per kind so strong surface mates are never
    // starved by the many weak tangent links.
    let mut primaries: Vec<Link> = Vec::new();
    for (kind, cap) in [
        (Kind::Concentric, o.max_primaries),
        (Kind::Centered, o.max_primaries),
        (Kind::Coincident, o.max_primaries / 2),
        (Kind::Tangent, o.max_primaries / 4),
    ] {
        primaries.extend(links.iter().filter(|l| l.kind == kind).take(cap).copied());
    }
    let mut secondaries: Vec<Link> = Vec::new();
    for kind in [
        Kind::Coincident,
        Kind::Concentric,
        Kind::Tangent,
        Kind::Centered,
    ] {
        secondaries.extend(
            links
                .iter()
                .filter(|l| l.kind == kind)
                .take(if kind == Kind::Tangent {
                    o.max_secondaries / 3
                } else {
                    o.max_secondaries
                })
                .copied(),
        );
    }

    let tol = Tol::of(o);
    let mut states: Vec<State> = Vec::new();
    let duplicate = |states: &[State], links: &[Link], pose: &Pose| {
        let key = sorted_keys(links);
        states.iter().any(|s| {
            s.links.len() == links.len()
                && sorted_keys(&s.links) == key
                && in_orbit(&s.pose, pose, &s.kernel, tol)
        })
    };
    for l in &primaries {
        for seed in primary_seeds(l, ms.feats[l.m], fs.feats[l.f]) {
            if let Some(s) = solve_pose(&[*l], ms, fs, seed, tol)
                && !duplicate(&states, &[*l], &s.pose)
            {
                states.push(State {
                    links: vec![*l],
                    pose: s.pose,
                    kernel: s.kernel,
                    worst: s.worst,
                });
            }
        }
    }

    let mut frontier: Vec<usize> = (0..states.len()).collect();
    for _ in 1..o.max_mates {
        let mut next = Vec::new();
        frontier.truncate(o.max_primaries * 2);
        for &si in &frontier {
            let parent = states[si].clone();
            for l in &secondaries {
                if parent.links.iter().any(|p| p.key() == l.key()) {
                    continue;
                }
                // Tangents (line contacts) are only combined with each other.
                if (l.kind == Kind::Tangent) != parent.links.iter().all(|p| p.kind == Kind::Tangent)
                {
                    continue;
                }
                let mut set = parent.links.clone();
                set.push(*l);
                // Already satisfied within tolerance at the parent's pose:
                // re-solve from there (a supporting mate keeps the freedom,
                // one that happens to hold here may still remove some).
                if within(worst_residual(&set, ms, fs, &parent.pose), tol) {
                    if let Some(s) = solve_pose(&set, ms, fs, parent.pose, tol)
                        && !duplicate(&states, &set, &s.pose)
                    {
                        states.push(State {
                            links: set,
                            pose: s.pose,
                            kernel: s.kernel,
                            worst: s.worst,
                        });
                        next.push(states.len() - 1);
                    }
                    continue;
                }
                for seed in spin_seeds(&parent, &set, ms, fs, o.spin_samples) {
                    let Some(s) = solve_pose(&set, ms, fs, seed, tol) else {
                        continue;
                    };
                    if s.kernel.len() >= parent.kernel.len() || duplicate(&states, &set, &s.pose) {
                        continue;
                    }
                    states.push(State {
                        links: set.clone(),
                        pose: s.pose,
                        kernel: s.kernel,
                        worst: s.worst,
                    });
                    next.push(states.len() - 1);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        next.sort_by(|a, b| {
            let (sa, sb) = (&states[*a], &states[*b]);
            sa.kernel
                .len()
                .cmp(&sb.kernel.len())
                .then_with(|| mean_quality(sb, total_area).total_cmp(&mean_quality(sa, total_area)))
                .then(a.cmp(b))
        });
        frontier = next;
    }
    states
}

fn mean_quality(s: &State, total_area: f64) -> f64 {
    s.links.iter().map(|l| quality(l, total_area)).sum::<f64>() / s.links.len().max(1) as f64
}

// ---------------------------------------------------------------------------
// Candidates

struct Cand {
    candidate: Candidate,
    keys: Vec<Key>,
    kernel: Vec<[f64; 6]>,
    mated_area: f64,
    fit_terms: f64,
    worst: (f64, f64),
    /// How far (mm) the mated axial extents are from overlapping.
    miss: f64,
}

fn trim(x: f64) -> String {
    let s = format!("{x:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn vec_text(v: DVec3) -> String {
    format!("({:.2}, {:.2}, {:.2})", v.x, v.y, v.z)
}

fn describe(model: &str, f: &Feature) -> String {
    let what = match &f.surface {
        Surface::Plane { .. } => format!("face, {:.1} mm²", f.area),
        Surface::Cylinder {
            radius,
            side,
            thread,
            ..
        } => {
            let kind = match (side, thread) {
                (Side::Outward, Some(_)) => "thread",
                (Side::Inward, Some(_)) => "threaded bore",
                (Side::Outward, None) => "shaft",
                (Side::Inward, None) => "bore",
            };
            let mut s = format!("{kind}, Ø{:.2}", 2.0 * radius);
            if let Some(p) = thread.and_then(|t| t.pitch) {
                s += &format!(", pitch {}", trim(p));
            }
            s
        }
        Surface::Cone {
            half_angle, side, ..
        } => format!(
            "{}, half angle {:.1}°",
            if *side == Side::Outward {
                "tapered shaft"
            } else {
                "tapered bore"
            },
            half_angle.to_degrees()
        ),
        Surface::Sphere { radius, side, .. } => format!(
            "{}, Ø{:.2}",
            if *side == Side::Outward {
                "ball"
            } else {
                "socket"
            },
            2.0 * radius
        ),
        Surface::Torus {
            major_radius,
            minor_radius,
            side,
            ..
        } => format!(
            "{}, Ø{:.2} ring, Ø{:.2} section",
            if *side == Side::Outward {
                "bead"
            } else {
                "groove"
            },
            2.0 * major_radius,
            2.0 * minor_radius
        ),
    };
    format!("{model} {} ({what})", f.id)
}

fn mate_of(l: &Link, ms: &Part, fs: &Part) -> Mate {
    let moving = ms.feats[l.m].id.clone();
    let fixed = fs.feats[l.f].id.clone();
    match l.kind {
        Kind::Coincident => Mate::Coincident { moving, fixed },
        Kind::Concentric => Mate::Concentric { moving, fixed },
        Kind::Tangent => Mate::Tangent { moving, fixed },
        Kind::Centered => Mate::Centered { moving, fixed },
        Kind::Flush => Mate::Flush { moving, fixed },
    }
}

fn mate_sentence(l: &Link, ms: &Part, fs: &Part) -> String {
    let a = describe(ms.name, ms.feats[l.m]);
    let b = describe(fs.name, fs.feats[l.f]);
    match l.kind {
        Kind::Concentric => {
            let mut s = format!("{a} shares an axis with {b}");
            if l.helical {
                s += " (matching thread, in phase)";
            } else if l.thread {
                s += " (matching thread, phase unknown)";
            } else if l.note == Note::HandMismatch {
                s += " (threads of opposite hand never mesh; fitted as plain surfaces)";
            } else if l.note == Note::PitchMismatch {
                s += " (threads of different pitch never mesh; fitted as plain surfaces)";
            } else if l.seat == Seat::Free {
                if let Some(g) = l.gap {
                    s += &format!(" (radial gap {} mm)", trim(g));
                }
            } else {
                s += " (seated at the same position)";
            }
            s
        }
        Kind::Coincident => format!("{a} lies flat against {b}"),
        Kind::Flush => format!("{a} is flush with {b}"),
        Kind::Tangent => format!("{a} rests tangent on {b}"),
        Kind::Centered => {
            let g = l
                .gap
                .map_or(String::new(), |g| format!(" (radial gap {} mm)", trim(g)));
            format!("{a} is centred in {b}{g}")
        }
    }
}

/// `M8, 1.25 mm per turn, right-hand` for the meshed thread.
fn thread_label(state: &State, fs: &Part, lead: f64) -> String {
    let hand = if lead > 0.0 { "right" } else { "left" };
    let size = state
        .links
        .iter()
        .find(|l| l.helical)
        .and_then(|l| thread_of(fs.feats[l.f]))
        .map(|t| format!("M{}, ", trim(2.0 * t.major_radius)))
        .unwrap_or_default();
    format!("{size}{} mm per turn, {hand}-hand", trim(lead.abs()))
}

fn parallel(a: DVec3, b: DVec3) -> bool {
    a.cross(b).length() < 1e-6
}

/// Builds the final candidate for a solved state: representative pose,
/// freedoms with ranges and evidence. Penetration and contact are filled by
/// the caller.
fn build(state: &State, ms: &Part, fs: &Part) -> Cand {
    let anchor_of = |pose: &Pose| {
        state
            .links
            .first()
            .map_or(DVec3::ZERO, |l| pose.apply(reference_point(ms.feats[l.m])))
    };
    let mo = motion(&state.kernel, anchor_of(&state.pose));
    // Representative pose: middle of every bounded slide.
    let mut shift = DVec3::ZERO;
    let mut ranges: Vec<Option<[f64; 2]>> = Vec::new();
    for w in &mo.slides {
        match slide_interval(&state.links, ms, fs, &state.pose, *w) {
            Some((lo, hi)) => {
                let (mid, half) = if lo <= hi {
                    ((lo + hi) / 2.0, (hi - lo) / 2.0)
                } else {
                    ((lo + hi) / 2.0, 0.0)
                };
                shift += *w * mid;
                ranges.push(Some([-half, half]));
            }
            None => ranges.push(None),
        }
    }
    let mut pose = Pose::new(DQuat::IDENTITY, shift).then_after(&state.pose);
    let mut mo = motion(&state.kernel, anchor_of(&pose));
    // Screw twists (meshed threads): centre the advance in its interval by a
    // screw motion, which keeps the threads in phase.
    let mut helix_ranges: Vec<Option<[f64; 2]>> = vec![None; mo.spins.len()];
    for (i, ((c, u), lead)) in mo.spins.iter().zip(&mo.leads).enumerate() {
        if *lead == 0.0 {
            continue;
        }
        if let Some((lo, hi)) = slide_interval(&state.links, ms, fs, &pose, *u) {
            let (mid, half) = ((lo + hi) / 2.0, ((hi - lo) / 2.0).max(0.0));
            let turn = mid / (lead / std::f64::consts::TAU);
            pose = screw(*c, *u, *lead, turn).then_after(&pose);
            helix_ranges[i] = Some([-half, half]);
            break;
        }
    }
    if helix_ranges.iter().any(Option::is_some) {
        mo = motion(&state.kernel, anchor_of(&pose));
    }

    // Named directions for the evidence.
    let mut names: Vec<(DVec3, &str)> = Vec::new();
    let mut ordered: Vec<&Link> = state.links.iter().collect();
    ordered.sort_by_key(|l| l.kind != Kind::Concentric);
    for l in ordered {
        match l.kind {
            Kind::Concentric => {
                if let Some((_, e)) = axis_of(fs.feats[l.f]) {
                    names.push((e, "the axis"));
                }
            }
            Kind::Coincident | Kind::Tangent | Kind::Flush => {
                if let Some((_, n)) = plane_of(fs.feats[l.f]) {
                    names.push((n, "the plane normal"));
                } else if let Some((_, n)) = plane_of(ms.feats[l.m]) {
                    names.push((pose.apply_vector(n), "the plane normal"));
                }
            }
            Kind::Centered => {}
        }
    }
    let name_of = |d: DVec3| {
        names
            .iter()
            .find(|(n, _)| parallel(*n, d))
            .map_or_else(|| vec_text(d), |(_, s)| (*s).to_string())
    };

    let mut free = Vec::new();
    let mut slide_text = Vec::new();
    for (w, range) in mo.slides.iter().zip(&ranges) {
        free.push(Freedom::Slide {
            direction: w.to_array(),
            range: *range,
        });
        slide_text.push(match range {
            Some([a, b]) => format!("slides 0–{} mm along {}", trim(b - a), name_of(*w)),
            None => format!("slides freely along {}", name_of(*w)),
        });
    }
    let mut spin_text = Vec::new();
    if mo.spins.len() == 3 {
        spin_text.push("spins freely about three axes".to_string());
    }
    for (i, (c, u)) in mo.spins.iter().enumerate() {
        let lead = mo.leads[i];
        if lead != 0.0 {
            let range = helix_ranges.get(i).copied().flatten();
            free.push(Freedom::Helix {
                axis_point: c.to_array(),
                axis: u.to_array(),
                lead,
                range,
            });
            let label = thread_label(state, fs, lead);
            spin_text.push(match range {
                Some([a, b]) => format!(
                    "screws along {} ({label}), 0–{} mm",
                    name_of(*u),
                    trim(b - a)
                ),
                None => format!("screws freely along {} ({label})", name_of(*u)),
            });
            continue;
        }
        free.push(Freedom::Spin {
            axis_point: c.to_array(),
            axis: u.to_array(),
            range: None,
        });
        if mo.spins.len() != 3 {
            spin_text.push(format!("spins freely about {}", name_of(*u)));
        }
    }
    let mut evidence: Vec<String> = state
        .links
        .iter()
        .map(|l| mate_sentence(l, ms, fs))
        .collect();
    let motion_text: Vec<String> = slide_text.into_iter().chain(spin_text).collect();
    evidence.push(if motion_text.is_empty() {
        "no free motion is left".to_string()
    } else {
        join_and(&motion_text)
    });

    if state.links.len() > 1 {
        evidence.push(format!(
            "mates hold to within {} mm and {:.1}°",
            trim(state.worst.0),
            state.worst.1.to_degrees()
        ));
    }
    let mated_area: f64 = state.links.iter().map(|l| l.area).sum();
    Cand {
        candidate: Candidate {
            pose,
            mates: state.links.iter().map(|l| mate_of(l, ms, fs)).collect(),
            free,
            score: 0.0,
            evidence,
            penetration: 0.0,
            contact_area: 0.0,
        },
        keys: sorted_keys(&state.links),
        kernel: state.kernel.clone(),
        mated_area,
        fit_terms: state.links.iter().map(|l| l.fit).sum::<f64>(),
        worst: state.worst,
        miss: engagement_miss(&state.links, ms, fs, &pose),
    }
}

/// How far, along each shared axis, the mated features' extents are from
/// being nested (a nut beyond the end of the thread): the worst miss in mm.
fn engagement_miss(links: &[Link], ms: &Part, fs: &Part, pose: &Pose) -> f64 {
    let mut worst = 0.0_f64;
    for l in links.iter().filter(|l| l.kind == Kind::Concentric) {
        if l.seat != Seat::Free {
            continue;
        }
        let Some((_, e)) = axis_of(fs.feats[l.f]) else {
            continue;
        };
        let em = extent(ms.mesh, ms.feats[l.m], Some(pose), e);
        let ef = extent(fs.mesh, fs.feats[l.f], None, e);
        if let (Some(em), Some(ef)) = (em, ef) {
            let (d1, d2) = (ef[0] - em[0], ef[1] - em[1]);
            let (lo, hi) = (d1.min(d2), d1.max(d2));
            let miss = if lo > 0.0 {
                lo
            } else if hi < 0.0 {
                -hi
            } else {
                0.0
            };
            worst = worst.max(miss);
        }
    }
    worst
}

fn join_and(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {}", init.join(", "), last),
    }
}

fn threads_of(state: &State) -> usize {
    state.links.iter().filter(|l| l.thread).count()
}

fn static_score(c: &Cand, threads: usize, total_area: f64, tol: Tol) -> f64 {
    // Quantised so numerical noise does not break ties between exact fits.
    let quant = |x: f64| (x * 1e5).round() / 1e5;
    let loose =
        (0.5 * (quant(c.worst.0) / tol.pos.max(1e-9) + quant(c.worst.1) / tol.ang)).min(1.0);
    let dof = c.kernel.len() as f64;
    let n = c.candidate.mates.len() as f64;
    let off = ((c.miss - tol.pos).max(0.0) / 2.0).min(1.0);
    // Freedom removed by line contacts alone counts for less.
    let credit = if c.keys.iter().all(|k| k.0 == Kind::Tangent) {
        TANGENT_CREDIT
    } else {
        1.0
    };
    2.0 * (6.0 - dof) * credit
        + 3.0 * c.fit_terms / n.max(1.0)
        + 0.75 * threads as f64
        + 2.0 * (c.mated_area / total_area.max(1e-9)).min(1.0)
        - loose
        - 3.0 * off
}

fn compare_pose(a: &Pose, b: &Pose) -> Ordering {
    for (x, y) in a
        .translation
        .iter()
        .chain(&a.rotation)
        .zip(b.translation.iter().chain(&b.rotation))
    {
        let o = x.total_cmp(y);
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

fn rank(a: &Cand, b: &Cand) -> Ordering {
    b.candidate
        .score
        .total_cmp(&a.candidate.score)
        .then(a.kernel.len().cmp(&b.kernel.len()))
        .then(b.keys.len().cmp(&a.keys.len()))
        .then_with(|| a.keys.cmp(&b.keys))
        .then_with(|| compare_pose(&a.candidate.pose, &b.candidate.pose))
}

fn same_motion(a: &Cand, b: &Cand, tol: Tol) -> bool {
    a.kernel.len() == b.kernel.len()
        && spans_within(&a.kernel, &b.kernel)
        && in_orbit(&b.candidate.pose, &a.candidate.pose, &b.kernel, tol)
}

/// The free spin to settle about: exactly one `Spin`, no `Helix` (meshed
/// threads are phased analytically and must not be turned alone).
fn settle_axis(c: &Candidate) -> Option<(DVec3, DVec3)> {
    if c.free.iter().any(|f| matches!(f, Freedom::Helix { .. })) {
        return None;
    }
    let mut spins = c.free.iter().filter_map(|f| match f {
        Freedom::Spin {
            axis_point, axis, ..
        } => Some((v3(*axis_point), unit(*axis))),
        _ => None,
    });
    let first = spins.next()?;
    spins.next().is_none().then_some(first)
}

/// `f(0..n)` collected in index order, run on a bounded set of scoped
/// threads that pull indices from a shared counter: each candidate's
/// work is independent, and the order of results never depends on timing.
pub(crate) fn par_map<T: Send>(
    n: usize,
    max_workers: usize,
    f: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |w| w.get())
        .min(max_workers)
        .min(n)
        .max(1);
    if workers == 1 {
        return (0..n).map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<T>>> =
        (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let out = f(i);
                    *slots[i].lock().unwrap() = Some(out);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|m| m.into_inner().unwrap().expect("every index is filled"))
        .collect()
}

/// Least-penetrating pose over turns about the spin axis `(c, u)`:
/// `SETTLE_SAMPLES` evenly spaced angles, then ternary refinement around the
/// best. Returns the pose, its penetration and contact, and the angle turned,
/// when it penetrates no deeper than `max_penetration`. Deterministic.
fn settle(
    scorer: &dyn PoseScorer,
    moving: &Mesh,
    fixed: &Mesh,
    pose: &Pose,
    (c, u): (DVec3, DVec3),
    max_penetration: f64,
) -> Option<(Pose, f64, f64, f64)> {
    // A large mesh buried more than this will not become a seat inside one
    // sample step. The query stops at the cap instead of measuring the
    // whole depth of a screw driven through a solid.
    let heavy = moving.triangles.len() + fixed.triangles.len() >= 25_000;
    let bury = if heavy {
        max_penetration.max(5.0)
    } else {
        f64::INFINITY
    };
    let at = |angle: f64, limit: f64| {
        let q = DQuat::from_axis_angle(u, angle);
        let p = Pose::new(q, c - q * c).then_after(pose);
        let penetration = if heavy {
            scorer.penetration_up_to(moving, &p, fixed, limit)
        } else {
            scorer.penetration(moving, &p, fixed)
        };
        (p, penetration, angle)
    };
    let step = std::f64::consts::TAU / SETTLE_SAMPLES as f64;
    // Large meshes are the ones that make a search monopolise the machine.
    // Two workers still overlap the samples; the rest of the process,
    // including the window, keeps a core.
    let workers = if heavy { 2 } else { 1 };
    let mut samples = par_map(SETTLE_SAMPLES, workers, |i| {
        (!scorer.cancelled()).then(|| at(step * i as f64, bury))
    })
    .into_iter()
    .flatten();
    let mut best = samples.next()?;
    let mut best_contact = None;
    // Copied out so the refine loop can read it while `consider` still
    // holds `best`.
    let best_pen = std::cell::Cell::new(best.1);
    let mut consider = |candidate: (Pose, f64, f64)| {
        if candidate.1 < best.1 {
            best_pen.set(candidate.1);
            best = candidate;
            best_contact = None;
        } else if candidate.1 == best.1 {
            let contact = scorer.contact(moving, &candidate.0, fixed);
            let current =
                *best_contact.get_or_insert_with(|| scorer.contact(moving, &best.0, fixed));
            if contact > current {
                best_pen.set(candidate.1);
                best = candidate;
                best_contact = Some(contact);
            }
        }
        best.2
    };
    let mut angle = 0.0;
    for sample in samples {
        angle = consider(sample);
    }
    let (mut lo, mut hi) = (angle - step, angle + step);
    for _ in 0..SETTLE_REFINE {
        if scorer.cancelled() {
            return None;
        }
        // Every coarse sample is deeper than `bury`: this turn is not a seat.
        let pen = best_pen.get();
        if pen > bury {
            return None;
        }
        // Under the acceptance limit the exact depth is only needed when it
        // beats the best so far. Above it, the full depth is the gradient
        // that walks out of a few millimetres of interference.
        let limit = if pen <= max_penetration {
            pen
        } else {
            f64::INFINITY
        };
        let (a, b) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
        let (ta, tb) = if workers > 1 {
            std::thread::scope(|scope| {
                let left = scope.spawn(|| at(a, limit));
                let right = at(b, limit);
                (left.join().unwrap(), right)
            })
        } else {
            (at(a, limit), at(b, limit))
        };
        let a_wins = ta.1 < tb.1;
        consider(ta);
        consider(tb);
        if a_wins {
            hi = b;
        } else {
            lo = a;
        }
    }
    (best.1 <= max_penetration && !scorer.cancelled()).then(|| {
        let contact = best_contact.unwrap_or_else(|| scorer.contact(moving, &best.0, fixed));
        (best.0, best.1, contact, best.2)
    })
}

/// Propose placements of `moving` on `fixed`, best first.
///
/// Each candidate lists the mates it is built from, the motion left free
/// (with ranges where extents bound it), a score (see the module docs; only
/// comparable within one call) and plain-sentence evidence. Candidates the
/// scorer finds penetrating deeper than `options.max_penetration` are dropped.
pub fn suggest(
    moving: &Model,
    fixed: &Model,
    scorer: &dyn PoseScorer,
    options: &SuggestOptions,
) -> Vec<Candidate> {
    let ms = side(moving, options.max_features);
    let fs = side(fixed, options.max_features);
    if ms.feats.is_empty() || fs.feats.is_empty() || options.max_candidates == 0 {
        return Vec::new();
    }
    let total_area: f64 = ms.feats.iter().map(|f| f.area).sum();
    let tol = Tol::of(options);
    let states = search(&ms, &fs, options);

    let mut cands: Vec<Cand> = states
        .iter()
        .map(|s| {
            let mut c = build(s, &ms, &fs);
            c.candidate.score = static_score(&c, threads_of(s), total_area, tol);
            c
        })
        .collect();
    cands.sort_by(rank);
    // Drop candidates that are the same placement under the same freedom.
    let mut kept: Vec<Cand> = Vec::new();
    for c in cands {
        if !kept.iter().any(|k| same_motion(&c, k, tol)) {
            kept.push(c);
        }
    }
    kept.truncate(
        options
            .max_candidates
            .saturating_mul(3)
            .max(options.max_candidates),
    );

    let mut scored: Vec<Cand> = Vec::new();
    let mut settle_budget = options.settle_candidates;
    for mut c in kept {
        if scorer.cancelled() {
            return Vec::new();
        }
        let mut pen = scorer.penetration_up_to(
            moving.mesh,
            &c.candidate.pose,
            fixed.mesh,
            options.max_penetration,
        );
        let mut contact = None;
        if pen > options.max_penetration
            && settle_budget > 0
            && let Some(spin) = settle_axis(&c.candidate)
        {
            settle_budget -= 1;
            if let Some((pose, p, k, turned)) = settle(
                scorer,
                moving.mesh,
                fixed.mesh,
                &c.candidate.pose,
                spin,
                options.max_penetration,
            ) {
                c.candidate.pose = pose;
                pen = p;
                contact = Some(k);
                c.candidate.evidence.push(format!(
                    "turned {:.0}° about the free axis to clear the penetration",
                    turned.to_degrees().rem_euclid(360.0)
                ));
            }
        }
        if pen > options.max_penetration {
            continue;
        }
        let contact =
            contact.unwrap_or_else(|| scorer.contact(moving.mesh, &c.candidate.pose, fixed.mesh));
        let contact_term = (contact / total_area.max(1e-9)).clamp(0.0, 1.0);
        c.candidate.penetration = pen.max(0.0);
        c.candidate.contact_area = contact.max(0.0);
        c.candidate.score += 4.0 * contact_term - 10.0 * pen.max(0.0);
        c.candidate
            .evidence
            .push(format!("penetration {} mm", trim(pen.max(0.0))));
        scored.push(c);
    }
    scored.sort_by(rank);
    // A less constrained placement is a different answer from a seated
    // variant of it (it stands for the whole free range), so both are kept;
    // only identical placements under the same freedom were merged above.
    let mut out: Vec<Candidate> = scored.into_iter().map(|c| c.candidate).collect();
    out.truncate(options.max_candidates);
    out
}

/// Why a given list of mates could not be placed.
#[derive(Clone, Debug, PartialEq)]
pub enum MateMiss {
    /// A mate names a feature that is not in its model.
    UnknownFeature { mate: usize, id: String },
    /// The two features cannot be joined by that kind of mate (wrong
    /// surface kinds, facing the same way, or a radial gap beyond
    /// `max_radial_gap`).
    NotMateable { mate: usize },
    /// No pose satisfies all mates within tolerance. `residuals` are those
    /// of the least-squares compromise, one entry per mate in input order.
    Unsatisfied { residuals: Vec<MateResidual> },
}

/// How far one mate is from holding at a pose: millimetres and radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MateResidual {
    pub mate: usize,
    pub position: f64,
    pub angle: f64,
}

/// Re-solve a pose from a GIVEN list of mates, without searching for mates.
///
/// Mates are solved in a fixed order (concentric, centered, coincident,
/// tangent, then input order), each added to the previous solution with the
/// same seeding `suggest` uses, so the same mates reproduce the same pose.
/// `candidate.mates` is `mates` unchanged; `free` and `evidence` are built as
/// for `suggest`. The pose is the representative one (middle of every
/// bounded slide). Penetration and contact are measured with `scorer`, and
/// a free spin is turned to clear a penetration over `max_penetration`, but
/// a penetrating result is still returned: the caller judges it.
///
/// Every feature of both models is available (`max_features` does not apply).
pub fn solve_mates(
    moving: &Model,
    fixed: &Model,
    mates: &[Mate],
    scorer: &dyn PoseScorer,
    options: &SuggestOptions,
) -> Result<Candidate, MateMiss> {
    let ms = side(moving, usize::MAX);
    let fs = side(fixed, usize::MAX);
    let tol = Tol::of(options);
    let links = links_of(&ms, &fs, mates, options)?;
    if links.is_empty() {
        return Err(MateMiss::Unsatisfied {
            residuals: Vec::new(),
        });
    }
    let (order, ordered) = solving_order(&links);

    let mut deepest: Option<Pose> = None;
    let Some(state) = grow(&ordered, 0, None, &ms, &fs, options, tol, &mut deepest) else {
        let centre = centre_of(&ordered, &fs);
        let start = deepest.unwrap_or(Pose::IDENTITY);
        let pose = least_squares(&ordered, &ms, &fs, start, centre).map_or(start, |r| r.0);
        return Err(MateMiss::Unsatisfied {
            residuals: residuals_at(&ordered, &order, &ms, &fs, &pose),
        });
    };

    let total_area: f64 = ms.feats.iter().map(|f| f.area).sum();
    let mut cand = build(&state, &ms, &fs);
    cand.candidate.mates = mates.to_vec();
    cand.candidate.score = static_score(&cand, threads_of(&state), total_area, tol);
    let (mut pen, mut contact) = scorer.score(moving.mesh, &cand.candidate.pose, fixed.mesh);
    if pen > options.max_penetration
        && let Some(spin) = settle_axis(&cand.candidate)
        && let Some((pose, p, k, turned)) = settle(
            scorer,
            moving.mesh,
            fixed.mesh,
            &cand.candidate.pose,
            spin,
            options.max_penetration,
        )
    {
        cand.candidate.pose = pose;
        pen = p;
        contact = k;
        cand.candidate.evidence.push(format!(
            "turned {:.0}° about the free axis to clear the penetration",
            turned.to_degrees().rem_euclid(360.0)
        ));
    }
    cand.candidate.penetration = pen.max(0.0);
    cand.candidate.contact_area = contact.max(0.0);
    cand.candidate
        .evidence
        .push(format!("penetration {} mm", trim(pen.max(0.0))));
    Ok(cand.candidate)
}

/// One link per mate, in input order.
fn links_of(
    ms: &Part,
    fs: &Part,
    mates: &[Mate],
    options: &SuggestOptions,
) -> Result<Vec<Link>, MateMiss> {
    let mut links: Vec<Link> = Vec::with_capacity(mates.len());
    for (i, mate) in mates.iter().enumerate() {
        let (kind, mid, fid) = match mate {
            Mate::Coincident { moving, fixed } => (Kind::Coincident, moving, fixed),
            Mate::Concentric { moving, fixed } => (Kind::Concentric, moving, fixed),
            Mate::Tangent { moving, fixed } => (Kind::Tangent, moving, fixed),
            Mate::Centered { moving, fixed } => (Kind::Centered, moving, fixed),
            Mate::Flush { moving, fixed } => (Kind::Flush, moving, fixed),
        };
        let find = |part: &Part, id: &String| part.feats.iter().position(|f| &f.id == id);
        let (Some(mi), Some(fi)) = (find(ms, mid), find(fs, fid)) else {
            let id = if find(ms, mid).is_none() { mid } else { fid };
            return Err(MateMiss::UnknownFeature {
                mate: i,
                id: id.clone(),
            });
        };
        let link = if kind == Kind::Flush {
            // Not one of the searched links: any two planes can be flush.
            (plane_of(ms.feats[mi]).is_some() && plane_of(fs.feats[fi]).is_some()).then(|| Link {
                kind: Kind::Flush,
                ..links_for(mi, fi, ms.feats[mi], fs.feats[fi], options)
                    .into_iter()
                    .find(|l| l.kind == Kind::Coincident)
                    .expect("two planes always make a coincident link")
            })
        } else {
            links_for(mi, fi, ms.feats[mi], fs.feats[fi], options)
                .into_iter()
                .find(|l| l.kind == kind)
        }
        .ok_or(MateMiss::NotMateable { mate: i })?;
        links.push(link);
    }
    Ok(links)
}

/// Solving order; `order[k]` is the input index of the k-th solved link.
fn solving_order(links: &[Link]) -> (Vec<usize>, Vec<Link>) {
    let mut order: Vec<usize> = (0..links.len()).collect();
    order.sort_by_key(|&i| (links[i].kind, i));
    let ordered = order.iter().map(|&i| links[i]).collect();
    (order, ordered)
}

fn residuals_at(
    ordered: &[Link],
    order: &[usize],
    ms: &Part,
    fs: &Part,
    pose: &Pose,
) -> Vec<MateResidual> {
    let mut out: Vec<MateResidual> = ordered
        .iter()
        .zip(order)
        .map(|(l, &mate)| {
            let (position, angle) = worst_residual(std::slice::from_ref(l), ms, fs, pose);
            MateResidual {
                mate,
                position,
                angle,
            }
        })
        .collect();
    out.sort_by_key(|r| r.mate);
    out
}

/// Whether every mate holds at `pose` (within the solver's tolerances), else
/// the residuals of each mate there.
pub fn mates_hold_at(
    moving: &Model,
    fixed: &Model,
    mates: &[Mate],
    pose: &Pose,
    options: &SuggestOptions,
) -> Result<(), MateMiss> {
    let ms = side(moving, usize::MAX);
    let fs = side(fixed, usize::MAX);
    let links = links_of(&ms, &fs, mates, options)?;
    let (order, ordered) = solving_order(&links);
    if within(worst_residual(&ordered, &ms, &fs, pose), Tol::of(options)) {
        Ok(())
    } else {
        Err(MateMiss::Unsatisfied {
            residuals: residuals_at(&ordered, &order, &ms, &fs, pose),
        })
    }
}

/// Every pose family that satisfies `mates`, not just the first: discrete
/// alternatives (an axis flip, a seated or an unseated position against
/// another feature) each with its own free motion. Candidates are in the
/// deterministic order of the search, deduplicated by the free-motion
/// equivalence `suggest` uses, at most `limit` of them. Each candidate's
/// pose is its representative one (see `solve_mates`) and its penetration is
/// measured, but no spin is settled and nothing is rejected for penetrating.
pub fn solve_mates_all(
    moving: &Model,
    fixed: &Model,
    mates: &[Mate],
    scorer: &dyn PoseScorer,
    options: &SuggestOptions,
    limit: usize,
) -> Result<Vec<Candidate>, MateMiss> {
    MateSolver::new(moving, fixed).solve_all(mates, scorer, options, limit)
}

/// Reuse the same sorted features across a series of prescribed mate solves.
pub(crate) struct MateSolver<'a> {
    moving: Part<'a>,
    fixed: Part<'a>,
    total_area: f64,
}

impl<'a> MateSolver<'a> {
    pub(crate) fn new(moving: &Model<'a>, fixed: &Model<'a>) -> Self {
        let moving = side(moving, usize::MAX);
        let fixed = side(fixed, usize::MAX);
        let total_area = moving.feats.iter().map(|f| f.area).sum();
        Self {
            moving,
            fixed,
            total_area,
        }
    }

    pub(crate) fn solve_all(
        &self,
        mates: &[Mate],
        scorer: &dyn PoseScorer,
        options: &SuggestOptions,
        limit: usize,
    ) -> Result<Vec<Candidate>, MateMiss> {
        let ms = &self.moving;
        let fs = &self.fixed;
        let tol = Tol::of(options);
        let links = links_of(ms, fs, mates, options)?;
        if links.is_empty() {
            return Err(MateMiss::Unsatisfied {
                residuals: Vec::new(),
            });
        }
        let (order, ordered) = solving_order(&links);
        let mut found: Vec<State> = Vec::new();
        let mut deepest: Option<Pose> = None;
        let mut budget = ENUMERATION_BUDGET;
        grow_all(
            &ordered,
            0,
            None,
            ms,
            fs,
            options,
            tol,
            &mut deepest,
            &mut found,
            limit.max(1),
            &mut budget,
        );
        if found.is_empty() {
            let centre = centre_of(&ordered, fs);
            let start = deepest.unwrap_or(Pose::IDENTITY);
            let pose = least_squares(&ordered, ms, fs, start, centre).map_or(start, |r| r.0);
            return Err(MateMiss::Unsatisfied {
                residuals: residuals_at(&ordered, &order, ms, fs, &pose),
            });
        }
        Ok(found
            .iter()
            .map(|state| {
                let mut cand = build(state, ms, fs);
                cand.candidate.mates = mates.to_vec();
                cand.candidate.score = static_score(&cand, threads_of(state), self.total_area, tol);
                let (pen, contact) = scorer.score(ms.mesh, &cand.candidate.pose, fs.mesh);
                cand.candidate.penetration = pen.max(0.0);
                cand.candidate.contact_area = contact.max(0.0);
                cand.candidate
            })
            .collect())
    }
}

/// Most `solve_pose` calls one enumeration may make.
const ENUMERATION_BUDGET: usize = 600;

/// Like `grow`, but collects every complete solution (distinct up to the
/// free motion) until `limit` or the budget of solves is spent.
#[allow(clippy::too_many_arguments)]
fn grow_all(
    links: &[Link],
    depth: usize,
    parent: Option<&State>,
    ms: &Part,
    fs: &Part,
    o: &SuggestOptions,
    tol: Tol,
    deepest: &mut Option<Pose>,
    found: &mut Vec<State>,
    limit: usize,
    budget: &mut usize,
) {
    let set = &links[..=depth];
    let l = &links[depth];
    let seeds = match parent {
        None => primary_seeds(l, ms.feats[l.m], fs.feats[l.f]),
        Some(p) if within(worst_residual(set, ms, fs, &p.pose), tol) => vec![p.pose],
        Some(p) => spin_seeds(p, set, ms, fs, o.spin_samples),
    };
    let mut here: Vec<State> = Vec::new();
    for seed in seeds {
        if found.len() >= limit || *budget == 0 {
            return;
        }
        *budget -= 1;
        let Some(s) = solve_pose(set, ms, fs, seed, tol) else {
            continue;
        };
        // Seeds that converge to the same family at this depth are one branch.
        if here
            .iter()
            .any(|h| h.kernel.len() == s.kernel.len() && in_orbit(&h.pose, &s.pose, &h.kernel, tol))
        {
            continue;
        }
        let state = State {
            links: set.to_vec(),
            pose: s.pose,
            kernel: s.kernel,
            worst: s.worst,
        };
        here.push(state.clone());
        if depth + 1 == links.len() {
            found.push(state);
            continue;
        }
        *deepest = Some(state.pose);
        grow_all(
            links,
            depth + 1,
            Some(&state),
            ms,
            fs,
            o,
            tol,
            deepest,
            found,
            limit,
            budget,
        );
    }
}

/// Depth-first: solve link `depth` on top of `parent` (every seed in turn),
/// then the rest. `deepest` keeps the pose of the deepest partial solution.
#[allow(clippy::too_many_arguments)]
fn grow(
    links: &[Link],
    depth: usize,
    parent: Option<&State>,
    ms: &Part,
    fs: &Part,
    o: &SuggestOptions,
    tol: Tol,
    deepest: &mut Option<Pose>,
) -> Option<State> {
    let set = &links[..=depth];
    let l = &links[depth];
    let seeds = match parent {
        None => primary_seeds(l, ms.feats[l.m], fs.feats[l.f]),
        Some(p) if within(worst_residual(set, ms, fs, &p.pose), tol) => vec![p.pose],
        Some(p) => spin_seeds(p, set, ms, fs, o.spin_samples),
    };
    for seed in seeds {
        let Some(s) = solve_pose(set, ms, fs, seed, tol) else {
            continue;
        };
        let state = State {
            links: set.to_vec(),
            pose: s.pose,
            kernel: s.kernel,
            worst: s.worst,
        };
        if depth + 1 == links.len() {
            return Some(state);
        }
        *deepest = Some(state.pose);
        if let Some(done) = grow(links, depth + 1, Some(&state), ms, fs, o, tol, deepest) {
            return Some(done);
        }
    }
    None
}

#[cfg(test)]
mod tests;
