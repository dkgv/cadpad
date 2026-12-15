//! L02-L05 advanced-shape research prototypes for `NATIVE-PROCEDURAL-PLAN.md`.
//!
//! Research track only. This module defines no document record, no plan field, no
//! worker operation and no export path; nothing here is reachable from a `.cadpad`
//! file. It exists so the bounded prototypes and their measured numbers have a home
//! inside the crate: the tests in `crates/core/tests/native_research.rs` and the
//! report runner in `scripts/native-research/report.rs` both drive exactly this code.
//!
//! The module is self-contained: `std` only, no `cadpad-core` types, no dependency on
//! OCCT and no script bridge. It is deliberately not declared in
//! `crates/core/src/native/mod.rs` yet; see `docs/native-procedural-advanced-shapes.md`
//! ("Wiring patch") for the one-line change that adds it.
//!
//! # Research surface
//!
//! Every item is `pub` so a test or a report runner can inspect intermediate metrics.
//! Nothing here is a stability contract, and every function is a bounded prototype:
//! it validates its inputs, fails with the offending segment/t/face/bound instead of
//! degrading silently, and never claims exactness for a construction that fits.
//!
//! Sections: L02 bounded parametric curves and surfaces (adaptive sampling, chord
//! error, periodic seams, singularities, approximation labels), L03 NURBS evaluation
//! (De Boor, knot insertion, fits, trim loops, sewing, continuity, volume), L04
//! bounded implicit field (restricted math tree, gyroid, marching tetrahedra,
//! thickness, memory), L05 safe mesh construction from vertices and faces (validation
//! order, bounds, classification, exchange limits).
//!
//! # What the numbers are
//!
//! `report()` renders the deterministic measurement report: every number is measured
//! in this process at runtime, and values computed from a closed-form expression
//! rather than sampled are marked `reference` in the report text. Two runs agree in
//! every line except timings and peak RSS.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
pub use std::f64::consts::PI;
use std::time::Instant;

pub type P3 = [f64; 3];

pub fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn length(a: P3) -> f64 {
    dot(a, a).sqrt()
}

pub fn distance(a: P3, b: P3) -> f64 {
    length(sub(a, b))
}

pub fn unit(a: P3) -> P3 {
    let l = length(a);
    if l == 0.0 { [0.0, 0.0, 0.0] } else { scale(a, 1.0 / l) }
}

pub fn lerp(a: P3, b: P3, t: f64) -> P3 {
    add(scale(a, 1.0 - t), scale(b, t))
}

/// Angle between two directions in degrees, 0..180. A zero-length direction yields 180°.
pub fn angle_deg(a: P3, b: P3) -> f64 {
    let la = length(a);
    let lb = length(b);
    if la == 0.0 || lb == 0.0 {
        return 180.0;
    }
    let c = (dot(a, b) / (la * lb)).clamp(-1.0, 1.0);
    c.acos() * 180.0 / PI
}

pub fn finite(p: P3) -> bool {
    p.iter().all(|v| v.is_finite())
}

pub fn within_coord_bound(p: P3, bound: f64) -> bool {
    finite(p) && p.iter().all(|v| v.abs() <= bound)
}

/// Distance from `p` to the segment `a`–`b`; the chord error of a sampled curve.
pub fn point_segment_distance(p: P3, a: P3, b: P3) -> f64 {
    let ab = sub(b, a);
    let denom = dot(ab, ab);
    if denom == 0.0 {
        return distance(p, a);
    }
    let t = (dot(sub(p, a), ab) / denom).clamp(0.0, 1.0);
    distance(p, add(a, scale(ab, t)))
}

pub fn triangle_area(a: P3, b: P3, c: P3) -> f64 {
    0.5 * length(cross(sub(b, a), sub(c, a)))
}

/// FNV-1a over the little-endian bytes of a float slice, for determinism checks.
pub fn fnv1a_f64(values: &[f64]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for value in values {
        for byte in value.to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

pub fn fnv1a_usize(values: &[usize]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for value in values {
        for byte in (*value as u64).to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

// ============================================================================
// L02 — bounded parametric curves and surfaces
// ============================================================================

/// Document coordinate bound (`cadpad.native/1`); every prototype coordinate is finite.
pub const COORD_BOUND_MM: f64 = 1.0e6;
pub const MAX_SEGMENTS: usize = 64;
pub const MAX_CONTROL_POINTS: usize = 8;
pub const MAX_CURVE_SAMPLES: usize = 4096;
pub const MAX_SURFACE_CELLS: usize = 65_536;
pub const MAX_ADAPTIVE_DEPTH: usize = 18;
pub const MIN_TRIANGLE_AREA_MM2: f64 = 1.0e-9;
/// A closed curve's seam must not sit where the tangent is near the profile direction.
pub const SEAM_PROFILE_MIN_ANGLE_DEG: f64 = 15.0;
pub const G1_TOLERANCE_DEG: f64 = 0.5;
pub const SINGULAR_SPEED_MM: f64 = 1.0e-9;

/// Continuity declared at the end of a segment, towards the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuity {
    G0,
    G1,
}

impl Continuity {
    pub fn name(self) -> &'static str {
        match self {
            Continuity::G0 => "g0",
            Continuity::G1 => "g1",
        }
    }
}

/// Explicit approximation label carried by any curve or surface built by approximation.
#[derive(Clone, Debug, PartialEq)]
pub struct Approximation {
    pub method: &'static str,
    pub tolerance_mm: f64,
}

#[derive(Clone, Debug)]
pub enum SegmentKind {
    Line {
        p0: P3,
        p1: P3,
    },
    CircularArc {
        center: P3,
        axis: P3,
        radius: f64,
        start_angle: f64,
        sweep: f64,
    },
    CubicBezier {
        points: [P3; 4],
    },
    RationalQuadratic {
        points: [P3; 3],
        weights: [f64; 3],
    },
}

impl SegmentKind {
    pub fn control_points(&self) -> impl Iterator<Item = P3> + '_ {
        let points: Vec<P3> = match self {
            SegmentKind::Line { p0, p1 } => vec![*p0, *p1],
            SegmentKind::CircularArc { center, .. } => vec![*center],
            SegmentKind::CubicBezier { points } => points.to_vec(),
            SegmentKind::RationalQuadratic { points, .. } => points.to_vec(),
        };
        points.into_iter()
    }
}

pub fn arc_basis(axis: P3) -> (P3, P3) {
    let axis = unit(axis);
    let reference = if axis[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let e1 = unit(cross(axis, reference));
    let e2 = cross(axis, e1);
    (e1, e2)
}

pub fn eval_segment(kind: &SegmentKind, t: f64) -> P3 {
    match kind {
        SegmentKind::Line { p0, p1 } => lerp(*p0, *p1, t),
        SegmentKind::CircularArc { center, axis, radius, start_angle, sweep } => {
            let (e1, e2) = arc_basis(*axis);
            let angle = start_angle + sweep * t;
            add(
                *center,
                add(scale(e1, radius * angle.cos()), scale(e2, radius * angle.sin())),
            )
        }
        SegmentKind::CubicBezier { points } => {
            let u = 1.0 - t;
            let b0 = u * u * u;
            let b1 = 3.0 * u * u * t;
            let b2 = 3.0 * u * t * t;
            let b3 = t * t * t;
            add(
                add(scale(points[0], b0), scale(points[1], b1)),
                add(scale(points[2], b2), scale(points[3], b3)),
            )
        }
        SegmentKind::RationalQuadratic { points, weights } => {
            let u = 1.0 - t;
            let b = [u * u, 2.0 * u * t, t * t];
            let mut numerator = [0.0; 3];
            let mut denominator = 0.0;
            for i in 0..3 {
                let w = weights[i] * b[i];
                numerator = add(numerator, scale(points[i], w));
                denominator += w;
            }
            scale(numerator, 1.0 / denominator)
        }
    }
}

pub fn derivative_segment(kind: &SegmentKind, t: f64) -> P3 {
    match kind {
        SegmentKind::Line { p0, p1 } => sub(*p1, *p0),
        SegmentKind::CircularArc { axis, radius, start_angle, sweep, .. } => {
            let (e1, e2) = arc_basis(*axis);
            let angle = start_angle + sweep * t;
            let scale_factor = radius * sweep;
            add(
                scale(e1, -scale_factor * angle.sin()),
                scale(e2, scale_factor * angle.cos()),
            )
        }
        SegmentKind::CubicBezier { points } => {
            let u = 1.0 - t;
            let d1 = sub(points[1], points[0]);
            let d2 = sub(points[2], points[1]);
            let d3 = sub(points[3], points[2]);
            scale(
                add(add(scale(d1, u * u), scale(d2, 2.0 * u * t)), scale(d3, t * t)),
                3.0,
            )
        }
        SegmentKind::RationalQuadratic { points, weights } => {
            let u = 1.0 - t;
            let b = [u * u, 2.0 * u * t, t * t];
            let db = [-2.0 * u, 2.0 - 4.0 * t, 2.0 * t];
            let mut numerator = [0.0; 3];
            let mut numerator_d = [0.0; 3];
            let mut denominator = 0.0;
            let mut denominator_d = 0.0;
            for i in 0..3 {
                let w = weights[i];
                numerator = add(numerator, scale(points[i], w * b[i]));
                numerator_d = add(numerator_d, scale(points[i], w * db[i]));
                denominator += w * b[i];
                denominator_d += w * db[i];
            }
            scale(
                sub(scale(numerator_d, denominator), scale(numerator, denominator_d)),
                1.0 / (denominator * denominator),
            )
        }
    }
}

/// Validate one bounded segment before any sampling happens.
pub fn validate_segment(kind: &SegmentKind) -> Result<(), String> {
    if kind.control_points().count() > MAX_CONTROL_POINTS {
        return Err(format!(
            "segment has more than {MAX_CONTROL_POINTS} control points"
        ));
    }
    for point in kind.control_points() {
        if !finite(point) {
            return Err("segment has a non-finite control point".to_owned());
        }
        if !within_coord_bound(point, COORD_BOUND_MM) {
            return Err(format!(
                "segment coordinate exceeds the {COORD_BOUND_MM} mm document bound"
            ));
        }
    }
    match kind {
        SegmentKind::CircularArc { axis, radius, .. } => {
            if !(*radius > 0.0) || !finite(*axis) || length(*axis) == 0.0 {
                return Err("arc needs a positive radius and a non-zero axis".to_owned());
            }
        }
        SegmentKind::RationalQuadratic { weights, .. } => {
            if weights.iter().any(|w| !(*w > 0.0) || !w.is_finite()) {
                return Err("rational quadratic weights must be finite and positive".to_owned());
            }
        }
        _ => {}
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct CurveLeaf {
    pub t0: f64,
    pub t1: f64,
    pub p0: P3,
    pub p1: P3,
}

pub fn chord_error_probe(
    kind: &SegmentKind,
    t0: f64,
    t1: f64,
    p0: P3,
    p1: P3,
    fractions: &[f64],
) -> f64 {
    let mut worst = 0.0f64;
    for fraction in fractions {
        let p = eval_segment(kind, t0 + (t1 - t0) * fraction);
        let error = point_segment_distance(p, p0, p1);
        if error.is_finite() && error > worst {
            worst = error;
        }
    }
    worst
}

/// Adaptive chord-error sampling of one segment. Fails instead of coarsening when the
/// requested tolerance cannot be met within the sample and depth caps.
#[allow(clippy::too_many_arguments)]
pub fn subdivide_segment(
    kind: &SegmentKind,
    t0: f64,
    t1: f64,
    p0: P3,
    p1: P3,
    depth: usize,
    tolerance_mm: f64,
    leaves: &mut Vec<CurveLeaf>,
    probes: &mut usize,
    depth_reached: &mut usize,
) -> Result<(), String> {
    const SPLIT_PROBES: [f64; 3] = [0.25, 0.5, 0.75];
    *probes += SPLIT_PROBES.len();
    let error = chord_error_probe(kind, t0, t1, p0, p1, &SPLIT_PROBES);
    if error <= tolerance_mm {
        if leaves.len() >= MAX_CURVE_SAMPLES {
            return Err(format!(
                "tolerance {tolerance_mm} mm needs more than {MAX_CURVE_SAMPLES} samples; refusing to coarsen"
            ));
        }
        leaves.push(CurveLeaf { t0, t1, p0, p1 });
        return Ok(());
    }
    if depth >= MAX_ADAPTIVE_DEPTH {
        return Err(format!(
            "chord error {error:.6} mm exceeds tolerance {tolerance_mm} mm at the {MAX_ADAPTIVE_DEPTH} level depth cap"
        ));
    }
    *depth_reached = (*depth_reached).max(depth + 1);
    let mid = 0.5 * (t0 + t1);
    let pm = eval_segment(kind, mid);
    subdivide_segment(kind, t0, mid, p0, pm, depth + 1, tolerance_mm, leaves, probes, depth_reached)?;
    subdivide_segment(kind, mid, t1, pm, p1, depth + 1, tolerance_mm, leaves, probes, depth_reached)
}

pub struct SampledCurve {
    pub points: Vec<P3>,
    pub segments: usize,
    pub probes: usize,
    pub achieved_error_mm: f64,
    pub depth_reached: usize,
}

pub fn sample_segment(kind: &SegmentKind, tolerance_mm: f64) -> Result<SampledCurve, String> {
    validate_segment(kind)?;
    let p0 = eval_segment(kind, 0.0);
    let p1 = eval_segment(kind, 1.0);
    let mut leaves = Vec::new();
    let mut probes = 0;
    let mut depth_reached = 0;
    subdivide_segment(
        kind,
        0.0,
        1.0,
        p0,
        p1,
        0,
        tolerance_mm,
        &mut leaves,
        &mut probes,
        &mut depth_reached,
    )?;
    // Independent verification probe: seven interior points per leaf that the
    // subdivider did not look at.
    const VERIFY_PROBES: [f64; 7] = [0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875];
    let mut achieved_error_mm = 0.0f64;
    for leaf in &leaves {
        let error = chord_error_probe(kind, leaf.t0, leaf.t1, leaf.p0, leaf.p1, &VERIFY_PROBES);
        probes += VERIFY_PROBES.len();
        achieved_error_mm = achieved_error_mm.max(error);
    }
    let mut points = Vec::with_capacity(leaves.len() + 1);
    for (index, leaf) in leaves.iter().enumerate() {
        if index == 0 {
            points.push(leaf.p0);
        }
        points.push(leaf.p1);
    }
    Ok(SampledCurve {
        points,
        segments: leaves.len(),
        probes,
        achieved_error_mm,
        depth_reached,
    })
}

#[derive(Clone, Debug)]
pub struct CurvePiece {
    pub kind: SegmentKind,
    /// Continuity of the join at the *end* of this piece, towards the next one.
    pub continuity: Continuity,
}

#[derive(Clone, Debug)]
pub struct BoundedCurve {
    pub pieces: Vec<CurvePiece>,
    pub closed: bool,
    /// Singular parameters the author declared, as (piece index, t).
    pub declared_singularities: Vec<(usize, f64)>,
    pub approximation: Option<Approximation>,
}

pub fn validate_curve(curve: &BoundedCurve) -> Result<(), String> {
    if curve.pieces.is_empty() {
        return Err("curve has no segments".to_owned());
    }
    if curve.pieces.len() > MAX_SEGMENTS {
        return Err(format!(
            "curve has {} segments, above the {MAX_SEGMENTS}-segment bound",
            curve.pieces.len()
        ));
    }
    for piece in &curve.pieces {
        validate_segment(&piece.kind)?;
    }
    if let Some(label) = &curve.approximation {
        if !(label.tolerance_mm > 0.0) || !label.tolerance_mm.is_finite() {
            return Err("approximation label needs a positive tolerance".to_owned());
        }
    }
    if curve.closed {
        let first = eval_segment(&curve.pieces[0].kind, 0.0);
        let last = eval_segment(&curve.pieces[curve.pieces.len() - 1].kind, 1.0);
        let gap = distance(first, last);
        if gap > 1.0e-9 {
            return Err(format!("closed curve is open by {gap:.9} mm"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Singularity {
    pub piece: usize,
    pub t: f64,
    pub speed_mm: f64,
}

/// Scan every segment for a vanishing first derivative (a cusp).
pub fn curve_singularities(curve: &BoundedCurve) -> Vec<Singularity> {
    let mut found = Vec::new();
    for (piece_index, piece) in curve.pieces.iter().enumerate() {
        let mut worst_t = 0.0;
        let mut worst_speed = f64::MAX;
        for step in 0..=256 {
            let t = step as f64 / 256.0;
            let speed = length(derivative_segment(&piece.kind, t));
            if speed < worst_speed {
                worst_speed = speed;
                worst_t = t;
            }
        }
        if worst_speed <= SINGULAR_SPEED_MM {
            found.push(Singularity { piece: piece_index, t: worst_t, speed_mm: worst_speed });
        }
    }
    found
}

pub fn singularity_declared(curve: &BoundedCurve, singularity: &Singularity) -> bool {
    curve
        .declared_singularities
        .iter()
        .any(|(piece, t)| *piece == singularity.piece && (t - singularity.t).abs() <= 1.0e-6)
}

#[derive(Clone, Debug)]
pub struct SampledCurveReport {
    pub points: Vec<P3>,
    pub segments: usize,
    pub probes: usize,
    pub achieved_error_mm: f64,
    pub depth_reached: usize,
    pub singularities: Vec<Singularity>,
    pub seam_gap_mm: f64,
}

pub fn sample_curve(curve: &BoundedCurve, tolerance_mm: f64) -> Result<SampledCurveReport, String> {
    validate_curve(curve)?;
    let singularities = curve_singularities(curve);
    for singularity in &singularities {
        if !singularity_declared(curve, singularity) {
            return Err(format!(
                "undeclared cusp on segment {} at t={:.6}: |C'(t)|={:.3e} mm",
                singularity.piece, singularity.t, singularity.speed_mm
            ));
        }
    }
    let mut points: Vec<P3> = Vec::new();
    let mut segments = 0;
    let mut probes = 0;
    let mut achieved_error_mm = 0.0f64;
    let mut depth_reached = 0;
    for piece in &curve.pieces {
        let sampled = sample_segment(&piece.kind, tolerance_mm)?;
        segments += sampled.segments;
        probes += sampled.probes;
        achieved_error_mm = achieved_error_mm.max(sampled.achieved_error_mm);
        depth_reached = depth_reached.max(sampled.depth_reached);
        for (index, point) in sampled.points.into_iter().enumerate() {
            if index == 0 && points.last().is_some_and(|last| distance(*last, point) <= 1.0e-12) {
                continue;
            }
            points.push(point);
        }
    }
    let seam_gap_mm = if curve.closed {
        distance(points[0], points[points.len() - 1])
    } else {
        0.0
    };
    Ok(SampledCurveReport {
        points,
        segments,
        probes,
        achieved_error_mm,
        depth_reached,
        singularities,
        seam_gap_mm,
    })
}

#[derive(Clone, Debug)]
pub struct JoinReport {
    pub join: usize,
    pub gap_mm: f64,
    pub tangent_angle_deg: f64,
    pub declared: Continuity,
    pub ok: bool,
}

pub fn curve_joins(curve: &BoundedCurve) -> Vec<JoinReport> {
    let count = curve.pieces.len();
    let joins = if curve.closed { count } else { count.saturating_sub(1) };
    let mut reports = Vec::with_capacity(joins);
    for index in 0..joins {
        let current = &curve.pieces[index];
        let next = &curve.pieces[(index + 1) % count];
        let end = eval_segment(&current.kind, 1.0);
        let start = eval_segment(&next.kind, 0.0);
        let gap_mm = distance(end, start);
        let tangent_angle_deg = angle_deg(
            derivative_segment(&current.kind, 1.0),
            derivative_segment(&next.kind, 0.0),
        );
        let ok = gap_mm <= 1.0e-9
            && (current.continuity == Continuity::G0 || tangent_angle_deg <= G1_TOLERANCE_DEG);
        reports.push(JoinReport { join: index, gap_mm, tangent_angle_deg, declared: current.continuity, ok });
    }
    reports
}

#[derive(Clone, Debug)]
pub struct SeamReport {
    pub closed: bool,
    pub seam_gap_mm: f64,
    pub seam_tangent_angle_deg: f64,
    /// Angle between the seam tangent and the declared profile direction.
    pub profile_angle_deg: f64,
    pub seam_clear: bool,
    pub crack_free_polyline: bool,
    pub crack_mm_if_last_point_dropped: f64,
}

pub fn seam_report(
    curve: &BoundedCurve,
    profile_direction: P3,
    tolerance_mm: f64,
) -> Result<SeamReport, String> {
    let sampled = sample_curve(curve, tolerance_mm)?;
    if !curve.closed {
        let seam_tangent = derivative_segment(&curve.pieces[0].kind, 0.0);
        let profile_angle_deg = angle_deg(seam_tangent, profile_direction);
        return Ok(SeamReport {
            closed: false,
            seam_gap_mm: 0.0,
            seam_tangent_angle_deg: 0.0,
            profile_angle_deg,
            seam_clear: profile_angle_deg >= SEAM_PROFILE_MIN_ANGLE_DEG,
            crack_free_polyline: true,
            crack_mm_if_last_point_dropped: 0.0,
        });
    }
    let first = &curve.pieces[0];
    let last = &curve.pieces[curve.pieces.len() - 1];
    let seam_start = eval_segment(&first.kind, 0.0);
    let seam_end = eval_segment(&last.kind, 1.0);
    let seam_gap_mm = distance(seam_start, seam_end);
    let seam_tangent_angle_deg = angle_deg(
        derivative_segment(&last.kind, 1.0),
        derivative_segment(&first.kind, 0.0),
    );
    let profile_angle_deg = angle_deg(derivative_segment(&first.kind, 0.0), profile_direction);
    let last_point = sampled.points[sampled.points.len() - 1];
    let crack_free = sampled.points[0] == last_point || distance(sampled.points[0], last_point) <= 1.0e-12;
    // What a tessellator that drops the closing sample would emit.
    let dropped = &sampled.points[sampled.points.len() - 2];
    let crack_mm = distance(*dropped, sampled.points[0]);
    Ok(SeamReport {
        closed: true,
        seam_gap_mm,
        seam_tangent_angle_deg,
        profile_angle_deg,
        seam_clear: profile_angle_deg >= SEAM_PROFILE_MIN_ANGLE_DEG,
        crack_free_polyline: crack_free,
        crack_mm_if_last_point_dropped: crack_mm,
    })
}

#[derive(Clone, Debug)]
pub enum SurfaceKind {
    /// Bilinear (ruled) patch: corners [a(0,0), b(1,0), c(0,1), d(1,1)].
    Ruled { corners: [P3; 4] },
    /// Bicubic Bézier patch, `grid[v][u]` with four rows of four control points.
    BicubicBezier { grid: [[P3; 4]; 4] },
    /// Sphere-like patch: u in [0,1] wraps the full circle (periodic), v in [0,1]
    /// runs from the pole at v = 0 to the equator at v = 1.
    SpherePatch { center: P3, radius: f64 },
}

impl SurfaceKind {
    pub fn name(&self) -> &'static str {
        match self {
            SurfaceKind::Ruled { .. } => "ruled",
            SurfaceKind::BicubicBezier { .. } => "bicubic_bezier",
            SurfaceKind::SpherePatch { .. } => "sphere_patch",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BoundedSurface {
    pub kind: SurfaceKind,
    pub closed_u: bool,
    /// Declared singular parameter locations (poles).
    pub poles: Vec<(f64, f64)>,
    pub approximation: Option<Approximation>,
}

pub fn eval_surface(kind: &SurfaceKind, u: f64, v: f64) -> P3 {
    match kind {
        SurfaceKind::Ruled { corners } => {
            let [a, b, c, d] = *corners;
            let bottom = lerp(a, b, u);
            let top = lerp(c, d, u);
            lerp(bottom, top, v)
        }
        SurfaceKind::BicubicBezier { grid } => {
            let bu = bernstein3(u);
            let bv = bernstein3(v);
            let mut point = [0.0; 3];
            for j in 0..4 {
                for i in 0..4 {
                    point = add(point, scale(grid[j][i], bu[i] * bv[j]));
                }
            }
            point
        }
        SurfaceKind::SpherePatch { center, radius } => {
            let theta = 2.0 * PI * u;
            let phi = 0.5 * PI * v;
            add(
                *center,
                scale(
                    [phi.sin() * theta.cos(), phi.sin() * theta.sin(), phi.cos()],
                    *radius,
                ),
            )
        }
    }
}

pub fn bernstein3(t: f64) -> [f64; 4] {
    let u = 1.0 - t;
    [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t]
}

/// Surface value from a finite-difference parameter step; only used for seam tangents.
pub fn surface_normal(kind: &SurfaceKind, u: f64, v: f64, closed_u: bool) -> P3 {
    let h = 1.0e-5;
    let (u0, u1) = (u - h, u + h);
    let (u0, u1) = if closed_u {
        (u0.rem_euclid(1.0), u1.rem_euclid(1.0))
    } else {
        (u0.clamp(0.0, 1.0), u1.clamp(0.0, 1.0))
    };
    let du = sub(eval_surface(kind, u1, v), eval_surface(kind, u0, v));
    let dv = sub(
        eval_surface(kind, u, (v + h).clamp(0.0, 1.0)),
        eval_surface(kind, u, (v - h).clamp(0.0, 1.0)),
    );
    unit(cross(du, dv))
}

/// Point on the two-triangle split of a cell's corners at parameter fractions (su, sv).
/// `diagonal` picks c0–c3 (false) or c1–c2 (true).
pub fn cell_triangulation_point(corners: [P3; 4], diagonal_c1_c2: bool, su: f64, sv: f64) -> P3 {
    let [c0, c1, c2, c3] = corners;
    if diagonal_c1_c2 {
        if su + sv <= 1.0 {
            add(
                add(scale(c0, 1.0 - su - sv), scale(c1, su)),
                scale(c2, sv),
            )
        } else {
            add(
                add(scale(c3, su + sv - 1.0), scale(c1, 1.0 - sv)),
                scale(c2, 1.0 - su),
            )
        }
    } else if su >= sv {
        add(add(scale(c0, 1.0 - su), scale(c1, su - sv)), scale(c3, sv))
    } else {
        add(add(scale(c0, 1.0 - sv), scale(c2, sv - su)), scale(c3, su))
    }
}

pub const CELL_PROBES: [(f64, f64); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

pub fn cell_triangle_error(kind: &SurfaceKind, corners: [P3; 4], u0: f64, u1: f64, v0: f64, v1: f64, diagonal: bool) -> f64 {
    let mut worst = 0.0f64;
    for (su, sv) in CELL_PROBES {
        let u = u0 + (u1 - u0) * su;
        let v = v0 + (v1 - v0) * sv;
        let exact = eval_surface(kind, u, v);
        let approximated = cell_triangulation_point(corners, diagonal, su, sv);
        worst = worst.max(distance(exact, approximated));
    }
    worst
}

#[derive(Clone, Debug)]
pub struct SurfaceMesh {
    pub vertices: Vec<P3>,
    pub triangles: Vec<[usize; 3]>,
    pub cells: usize,
    pub pole_cells: usize,
    pub naive_fixed_diagonal_degenerate: usize,
    pub skipped_degenerate: usize,
    pub degenerate_triangles: usize,
    pub achieved_error_mm: f64,
    pub seam_gap_mm: f64,
    pub seam_normal_angle_deg: f64,
}

pub struct SurfaceCell {
    pub u0: f64,
    pub u1: f64,
    pub v0: f64,
    pub v1: f64,
    pub corners: [P3; 4],
    /// Chosen split diagonal: true = c1–c2, false = c0–c3.
    pub diagonal_c1_c2: bool,
    pub error_mm: f64,
}

pub fn adaptive_sample_surface(
    surface: &BoundedSurface,
    tolerance_mm: f64,
) -> Result<SurfaceMesh, String> {
    let poles = matches!(surface.kind, SurfaceKind::SpherePatch { .. });
    if poles && surface.poles.is_empty() {
        return Err(format!(
            "{} surface has a pole the operation did not declare",
            surface.kind.name()
        ));
    }
    let root = SurfaceCell {
        u0: 0.0,
        u1: 1.0,
        v0: 0.0,
        v1: 1.0,
        corners: [
            eval_surface(&surface.kind, 0.0, 0.0),
            eval_surface(&surface.kind, 1.0, 0.0),
            eval_surface(&surface.kind, 0.0, 1.0),
            eval_surface(&surface.kind, 1.0, 1.0),
        ],
        diagonal_c1_c2: false,
        error_mm: 0.0,
    };
    let mut cells = vec![root];
    let mut leaves: Vec<SurfaceCell> = Vec::new();
    let mut splits = 0usize;
    while let Some(mut cell) = cells.pop() {
        // The cell is accepted when the *emitted triangles* are within tolerance:
        // the bilinear quad is not a usable baseline at a pole, where two corners
        // coincide and the quad degenerates to one triangle.
        let c1_c2 = cell_triangle_error(
            &surface.kind,
            cell.corners,
            cell.u0,
            cell.u1,
            cell.v0,
            cell.v1,
            true,
        );
        let c0_c3 = cell_triangle_error(
            &surface.kind,
            cell.corners,
            cell.u0,
            cell.u1,
            cell.v0,
            cell.v1,
            false,
        );
        let error = c1_c2.min(c0_c3);
        cell.diagonal_c1_c2 = c1_c2 < c0_c3;
        cell.error_mm = error;
        if error <= tolerance_mm {
            if leaves.len() >= MAX_SURFACE_CELLS {
                return Err(format!(
                    "tolerance {tolerance_mm} mm needs more than {MAX_SURFACE_CELLS} cells; refusing to coarsen"
                ));
            }
            leaves.push(cell);
            continue;
        }
        if leaves.len() + splits >= MAX_SURFACE_CELLS {
            return Err(format!(
                "tolerance {tolerance_mm} mm exceeds the {MAX_SURFACE_CELLS}-cell bound"
            ));
        }
        splits += 1;
        let um = 0.5 * (cell.u0 + cell.u1);
        let vm = 0.5 * (cell.v0 + cell.v1);
        // Child corners are exact surface points: interpolating parent corners would
        // carry the parent's chord error into every level.
        let p = |u: f64, v: f64| eval_surface(&surface.kind, u, v);
        let (p00, p10, p20) = (p(cell.u0, cell.v0), p(um, cell.v0), p(cell.u1, cell.v0));
        let (p01, p11, p21) = (p(cell.u0, vm), p(um, vm), p(cell.u1, vm));
        let (p02, p12, p22) = (p(cell.u0, cell.v1), p(um, cell.v1), p(cell.u1, cell.v1));
        let quads = [
            ([p00, p10, p01, p11], cell.u0, um, cell.v0, vm),
            ([p10, p20, p11, p21], um, cell.u1, cell.v0, vm),
            ([p01, p11, p02, p12], cell.u0, um, vm, cell.v1),
            ([p11, p21, p12, p22], um, cell.u1, vm, cell.v1),
        ];
        for (corners, u0, u1, v0, v1) in quads {
            cells.push(SurfaceCell {
                u0,
                u1,
                v0,
                v1,
                corners,
                diagonal_c1_c2: false,
                error_mm: 0.0,
            });
        }
    }
    let mut mesh = SurfaceMesh {
        vertices: Vec::new(),
        triangles: Vec::new(),
        cells: leaves.len(),
        pole_cells: 0,
        naive_fixed_diagonal_degenerate: 0,
        skipped_degenerate: 0,
        degenerate_triangles: 0,
        achieved_error_mm: 0.0,
        seam_gap_mm: 0.0,
        seam_normal_angle_deg: 0.0,
    };
    for cell in &leaves {
        mesh.achieved_error_mm = mesh.achieved_error_mm.max(cell.error_mm);
        let at_pole = cell.v0 == 0.0 && poles;
        if at_pole {
            mesh.pole_cells += 1;
        }
        // A tessellator that keeps every triangle of a fixed c1–c2 split emits one
        // degenerate triangle per pole cell; the sampler skips them instead.
        if at_pole {
            for triangle in [[0usize, 1, 2], [1, 3, 2]] {
                let area = triangle_area(
                    cell.corners[triangle[0]],
                    cell.corners[triangle[1]],
                    cell.corners[triangle[2]],
                );
                if area <= MIN_TRIANGLE_AREA_MM2 {
                    mesh.naive_fixed_diagonal_degenerate += 1;
                }
            }
        }
        let splits: [[usize; 3]; 2] = if cell.diagonal_c1_c2 {
            [[0, 1, 2], [1, 3, 2]]
        } else {
            [[0, 1, 3], [0, 3, 2]]
        };
        for triangle in splits {
            let a = cell.corners[triangle[0]];
            let b = cell.corners[triangle[1]];
            let c = cell.corners[triangle[2]];
            if triangle_area(a, b, c) <= MIN_TRIANGLE_AREA_MM2 {
                mesh.skipped_degenerate += 1;
                continue;
            }
            let base = mesh.vertices.len();
            mesh.vertices.push(a);
            mesh.vertices.push(b);
            mesh.vertices.push(c);
            mesh.triangles.push([base, base + 1, base + 2]);
        }
    }
    mesh.degenerate_triangles = mesh
        .triangles
        .iter()
        .filter(|triangle| {
            triangle_area(
                mesh.vertices[triangle[0]],
                mesh.vertices[triangle[1]],
                mesh.vertices[triangle[2]],
            ) <= MIN_TRIANGLE_AREA_MM2
        })
        .count();
    if surface.closed_u {
        let mut worst_gap = 0.0f64;
        let mut worst_angle = 0.0f64;
        // Skip v = 0: the pole has no normal, so the seam is compared from the first
        // interior row to the equator.
        for step in 1..=16 {
            let v = step as f64 / 16.0;
            worst_gap = worst_gap.max(distance(
                eval_surface(&surface.kind, 0.0, v),
                eval_surface(&surface.kind, 1.0, v),
            ));
            worst_angle = worst_angle.max(angle_deg(
                surface_normal(&surface.kind, 0.0, v, true),
                surface_normal(&surface.kind, 1.0, v, true),
            ));
        }
        mesh.seam_gap_mm = worst_gap;
        mesh.seam_normal_angle_deg = worst_angle;
    }
    Ok(mesh)
}


// ============================================================================
// L03 — NURBS evaluation (De Boor), trimming, sewing, continuity, solid conversion
// ============================================================================

/// Bounded NURBS feature chain: at most this many surfaces and trim edges.
pub const MAX_NURBS_SURFACES: usize = 16;
pub const MAX_TRIM_EDGES: usize = 128;
pub const SHELL_THICKNESS_MM: f64 = 0.8;
pub const SHELL_AMPLITUDE_MM: f64 = 0.6;
pub const SEW_TOLERANCE_MM: f64 = 1.0e-3;

/// Cox–de Boor basis functions of one degree at `u`, for the `p + 1` indices that
/// can be non-zero at `span`.
pub fn basis_funs(span: usize, u: f64, p: usize, knots: &[f64]) -> Vec<f64> {
    let mut n = vec![0.0f64; p + 1];
    let mut left = vec![0.0f64; p + 1];
    let mut right = vec![0.0f64; p + 1];
    n[0] = 1.0;
    for j in 1..=p {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let denominator = right[r + 1] + left[j - r];
            let temp = if denominator == 0.0 { 0.0 } else { n[r] / denominator };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    n
}

/// Knot span for a knot vector with `knots.len() - degree - 1` basis functions.
pub fn knot_span(knots: &[f64], degree: usize, u: f64) -> usize {
    let control = knots.len() - degree - 1;
    let last = control - 1;
    let u = u.clamp(knots[degree], knots[control]);
    if u >= knots[control] {
        // At the clamped right end the basis is evaluated from the left: use the
        // last non-degenerate knot interval, not the last basis index. With a
        // clamped vector and degree p the trailing knots repeat, so the last
        // interval [knots[i], knots[i+1]) can sit below `control - 1`.
        for i in (degree..control).rev() {
            if knots[i] < knots[i + 1] {
                return i;
            }
        }
        return degree;
    }
    for i in degree..control {
        if knots[i] <= u && u < knots[i + 1] {
            return i;
        }
    }
    last
}

pub fn basis_all(knots: &[f64], degree: usize, u: f64) -> Vec<f64> {
    let control = knots.len() - degree - 1;
    let span = knot_span(knots, degree, u);
    let local = basis_funs(span, u, degree, knots);
    let mut all = vec![0.0f64; control];
    for j in 0..=degree {
        all[span - degree + j] = local[j];
    }
    all
}

/// Basis functions and their first derivatives: N'_{i,p} from the degree p-1 basis.
pub fn basis_and_derivative(knots: &[f64], degree: usize, u: f64) -> (Vec<f64>, Vec<f64>) {
    let control = knots.len() - degree - 1;
    let values = basis_all(knots, degree, u);
    let mut derivatives = vec![0.0f64; control];
    if degree == 0 {
        return (values, derivatives);
    }
    let lower = basis_all(knots, degree - 1, u);
    let p = degree as f64;
    for i in 0..control {
        let mut derivative = 0.0;
        let left_denominator = knots[i + degree] - knots[i];
        if left_denominator != 0.0 && i < lower.len() {
            derivative += p * lower[i] / left_denominator;
        }
        let right_denominator = knots[i + degree + 1] - knots[i + 1];
        if right_denominator != 0.0 && i + 1 < lower.len() {
            derivative -= p * lower[i + 1] / right_denominator;
        }
        derivatives[i] = derivative;
    }
    (values, derivatives)
}

pub fn clamped_knots(control_count: usize, degree: usize) -> Vec<f64> {
    assert!(control_count > degree);
    let interior = control_count - degree - 1;
    let mut knots = Vec::with_capacity(control_count + degree + 1);
    knots.extend(std::iter::repeat_n(0.0, degree + 1));
    for i in 1..=interior {
        knots.push(i as f64 / (interior + 1) as f64);
    }
    knots.extend(std::iter::repeat_n(1.0, degree + 1));
    knots
}

#[derive(Clone, Debug)]
pub struct NurbsCurve {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub control: Vec<P3>,
    pub weights: Vec<f64>,
}

impl NurbsCurve {
    pub fn interpolating_beziers(points: Vec<P3>) -> Self {
        let count = points.len();
        Self {
            degree: count - 1,
            knots: clamped_knots(count, count - 1),
            weights: vec![1.0; count],
            control: points,
        }
    }

    pub fn eval(&self, u: f64) -> P3 {
        let basis = basis_all(&self.knots, self.degree, u);
        let mut numerator = [0.0; 3];
        let mut denominator = 0.0;
        for (i, value) in basis.iter().enumerate() {
            let w = value * self.weights[i];
            numerator = add(numerator, scale(self.control[i], w));
            denominator += w;
        }
        scale(numerator, 1.0 / denominator)
    }

    pub fn derivative(&self, u: f64) -> P3 {
        let (basis, derivative) = basis_and_derivative(&self.knots, self.degree, u);
        let mut point = [0.0; 3];
        let mut weight = 0.0;
        let mut point_d = [0.0; 3];
        let mut weight_d = 0.0;
        for i in 0..basis.len() {
            let w = basis[i] * self.weights[i];
            point = add(point, scale(self.control[i], w));
            weight += w;
            let dw = derivative[i] * self.weights[i];
            point_d = add(point_d, scale(self.control[i], dw));
            weight_d += dw;
        }
        let center = scale(point, 1.0 / weight);
        scale(sub(point_d, scale(center, weight_d)), 1.0 / weight)
    }

    /// Boehm knot insertion: the same curve with one more control point.
    pub fn insert_knot(&self, u: f64) -> NurbsCurve {
        let p = self.degree;
        let n = self.control.len() - 1;
        let k = knot_span(&self.knots, p, u);
        let mut control = Vec::with_capacity(n + 2);
        let mut weights = Vec::with_capacity(n + 2);
        for i in 0..=n + 1 {
            if i <= k - p {
                control.push(self.control[i]);
                weights.push(self.weights[i]);
            } else if i > k {
                control.push(self.control[i - 1]);
                weights.push(self.weights[i - 1]);
            } else {
                let denominator = self.knots[i + p] - self.knots[i];
                let alpha = if denominator == 0.0 { 0.0 } else { (u - self.knots[i]) / denominator };
                control.push(add(
                    scale(self.control[i], alpha),
                    scale(self.control[i - 1], 1.0 - alpha),
                ));
                weights.push(self.weights[i] * alpha + self.weights[i - 1] * (1.0 - alpha));
            }
        }
        let mut knots = self.knots.clone();
        knots.insert(k + 1, u);
        NurbsCurve { degree: p, knots, control, weights }
    }
}

pub fn de_casteljau(points: &[P3], t: f64) -> P3 {
    let mut work = points.to_vec();
    while work.len() > 1 {
        work = work
            .windows(2)
            .map(|pair| lerp(pair[0], pair[1], t))
            .collect();
    }
    work[0]
}

pub fn solve_linear(a: &mut [Vec<f64>], b: &mut [f64]) -> Result<Vec<f64>, String> {
    let n = b.len();
    for column in 0..n {
        let mut pivot = column;
        for row in column + 1..n {
            if a[row][column].abs() > a[pivot][column].abs() {
                pivot = row;
            }
        }
        if a[pivot][column].abs() < 1.0e-14 {
            return Err("interpolation matrix is singular".to_owned());
        }
        a.swap(column, pivot);
        b.swap(column, pivot);
        for row in column + 1..n {
            let factor = a[row][column] / a[column][column];
            for k in column..n {
                a[row][k] -= factor * a[column][k];
            }
            b[row] -= factor * b[column];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let mut sum = b[row];
        for k in row + 1..n {
            sum -= a[row][k] * x[k];
        }
        x[row] = sum / a[row][row];
    }
    Ok(x)
}

pub fn bernstein(degree: usize, t: f64) -> Vec<f64> {
    let mut basis = vec![0.0f64; degree + 1];
    let mut binomial = 1.0f64;
    for i in 0..=degree {
        basis[i] = binomial * (1.0 - t).powi((degree - i) as i32) * t.powi(i as i32);
        if i < degree {
            binomial = binomial * (degree - i) as f64 / (i + 1) as f64;
        }
    }
    basis
}

/// Interpolation matrix for uniform parameters t_k = k / degree.
pub fn sample_matrix(degree: usize) -> Vec<Vec<f64>> {
    (0..=degree)
        .map(|k| bernstein(degree, k as f64 / degree as f64))
        .collect()
}

/// Cubic Bézier control points interpolating four points at v = 0, 1/3, 2/3, 1.
pub fn interpolate_curve(points: [P3; 4]) -> Result<[P3; 4], String> {
    let matrix = sample_matrix(3);
    let mut control = [[0.0; 3]; 4];
    for axis in 0..3 {
        let mut a = matrix.clone();
        let mut b: Vec<f64> = points.iter().map(|p| p[axis]).collect();
        let solution = solve_linear(&mut a, &mut b)?;
        for i in 0..4 {
            control[i][axis] = solution[i];
        }
    }
    Ok(control)
}

#[derive(Clone, Debug)]
pub struct NurbsSurface {
    pub degree_u: usize,
    pub degree_v: usize,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    /// `control[j][i]`, j over v and i over u.
    pub control: Vec<Vec<P3>>,
    pub weights: Vec<Vec<f64>>,
}

impl NurbsSurface {
    pub fn eval(&self, u: f64, v: f64) -> P3 {
        let bu = basis_all(&self.knots_u, self.degree_u, u);
        let bv = basis_all(&self.knots_v, self.degree_v, v);
        let mut numerator = [0.0; 3];
        let mut denominator = 0.0;
        for (j, bv_j) in bv.iter().enumerate() {
            for (i, bu_i) in bu.iter().enumerate() {
                let w = bu_i * bv_j * self.weights[j][i];
                if w == 0.0 {
                    continue;
                }
                numerator = add(numerator, scale(self.control[j][i], w));
                denominator += w;
            }
        }
        scale(numerator, 1.0 / denominator)
    }

    /// Partial derivatives with respect to u and v.
    pub fn derivative(&self, u: f64, v: f64) -> (P3, P3) {
        let (bu, dbu) = basis_and_derivative(&self.knots_u, self.degree_u, u);
        let (bv, dbv) = basis_and_derivative(&self.knots_v, self.degree_v, v);
        let mut point = [0.0; 3];
        let mut weight = 0.0;
        let mut du = [0.0; 3];
        let mut du_weight = 0.0;
        let mut dv = [0.0; 3];
        let mut dv_weight = 0.0;
        for j in 0..bv.len() {
            for i in 0..bu.len() {
                let w = self.weights[j][i];
                let base = bu[i] * bv[j] * w;
                point = add(point, scale(self.control[j][i], base));
                weight += base;
                let wu = dbu[i] * bv[j] * w;
                du = add(du, scale(self.control[j][i], wu));
                du_weight += wu;
                let wv = bu[i] * dbv[j] * w;
                dv = add(dv, scale(self.control[j][i], wv));
                dv_weight += wv;
            }
        }
        let center = scale(point, 1.0 / weight);
        (
            scale(sub(du, scale(center, du_weight)), 1.0 / weight),
            scale(sub(dv, scale(center, dv_weight)), 1.0 / weight),
        )
    }

    pub fn normal(&self, u: f64, v: f64) -> P3 {
        let (du, dv) = self.derivative(u, v);
        unit(cross(du, dv))
    }

    /// Magnitude of dN/ds along u: the normal curvature across a u-direction seam.
    pub fn normal_curvature_u(&self, u: f64, v: f64) -> f64 {
        let h = 1.0e-4;
        let u0 = (u - h).max(0.0);
        let u1 = (u + h).min(1.0);
        let ds = distance(self.eval(u0, v), self.eval(u1, v));
        if ds == 0.0 {
            return 0.0;
        }
        distance(self.normal(u0, v), self.normal(u1, v)) / ds
    }

    pub fn max_deviation(&self, reference: &dyn Fn(f64, f64) -> P3, samples_u: usize, samples_v: usize) -> f64 {
        let mut worst = 0.0f64;
        for i in 0..=samples_u {
            let u = i as f64 / samples_u as f64;
            for j in 0..=samples_v {
                let v = j as f64 / samples_v as f64;
                worst = worst.max(distance(self.eval(u, v), reference(u, v)));
            }
        }
        worst
    }
}

/// Tensor-product interpolation of `reference` at uniform parameters with a clamped
/// B-spline basis of `degree` (weights 1). This is the NURBS construction the research
/// track evaluates; a fit always carries an approximation label.
pub fn fit_surface(reference: &dyn Fn(f64, f64) -> P3, degree: usize) -> Result<NurbsSurface, String> {
    let n = degree + 1;
    let matrix = sample_matrix(degree);
    let params: Vec<f64> = (0..n).map(|k| k as f64 / degree as f64).collect();
    let mut data = vec![vec![[0.0; 3]; n]; n];
    for (j, v) in params.iter().enumerate() {
        for (i, u) in params.iter().enumerate() {
            data[j][i] = reference(*u, *v);
        }
    }
    // Solve along u for every v row, then along v for every u column.
    let mut intermediate = vec![vec![[0.0; 3]; n]; n];
    for j in 0..n {
        for axis in 0..3 {
            let mut a = matrix.clone();
            let mut b: Vec<f64> = (0..n).map(|i| data[j][i][axis]).collect();
            let solution = solve_linear(&mut a, &mut b)?;
            for i in 0..n {
                intermediate[j][i][axis] = solution[i];
            }
        }
    }
    let mut control = vec![vec![[0.0; 3]; n]; n];
    for i in 0..n {
        for axis in 0..3 {
            let mut a = matrix.clone();
            let mut b: Vec<f64> = (0..n).map(|j| intermediate[j][i][axis]).collect();
            let solution = solve_linear(&mut a, &mut b)?;
            for j in 0..n {
                control[j][i][axis] = solution[j];
            }
        }
    }
    Ok(NurbsSurface {
        degree_u: degree,
        degree_v: degree,
        knots_u: clamped_knots(n, degree),
        knots_v: clamped_knots(n, degree),
        weights: vec![vec![1.0; n]; n],
        control,
    })
}

pub fn validate_nurbs_chain(surface_count: usize, trim_edges: usize) -> Result<(), String> {
    if surface_count > MAX_NURBS_SURFACES {
        return Err(format!(
            "surface {} exceeds the {MAX_NURBS_SURFACES}-surface bound of the NURBS feature chain",
            surface_count
        ));
    }
    if trim_edges > MAX_TRIM_EDGES {
        return Err(format!(
            "trim edge {} exceeds the {MAX_TRIM_EDGES}-edge bound of the NURBS feature chain",
            trim_edges
        ));
    }
    Ok(())
}

// ---- twisted blade ----

pub const BLADE_CHORD_MM: f64 = 10.0;
pub const BLADE_CAMBER_MM: f64 = 1.6;
pub const BLADE_SPAN_MM: f64 = 12.0;
pub const BLADE_TWIST_DEG: f64 = 30.0;

pub fn blade_reference(u: f64, v: f64) -> P3 {
    let x = BLADE_CHORD_MM * (v - 0.5);
    let y = BLADE_CAMBER_MM * (PI * v).sin();
    let theta = BLADE_TWIST_DEG.to_radians() * u;
    [
        x * theta.cos() - y * theta.sin(),
        x * theta.sin() + y * theta.cos(),
        BLADE_SPAN_MM * u,
    ]
}

/// Loft through `sections` blade sections, each a cubic Bézier in v; the u direction
/// is a clamped B-spline of `degree_u` interpolating the section stations.
pub fn blade_loft(sections: usize, degree_u: usize) -> Result<NurbsSurface, String> {
    let stations: Vec<f64> = (0..sections)
        .map(|i| i as f64 / (sections - 1) as f64)
        .collect();
    let mut rows: Vec<[P3; 4]> = Vec::with_capacity(sections);
    for station in &stations {
        let points = [
            blade_reference(*station, 0.0),
            blade_reference(*station, 1.0 / 3.0),
            blade_reference(*station, 2.0 / 3.0),
            blade_reference(*station, 1.0),
        ];
        rows.push(interpolate_curve(points)?);
    }
    let mut control = vec![vec![[0.0; 3]; sections]; 4];
    for (i, row) in rows.iter().enumerate() {
        for j in 0..4 {
            control[j][i] = row[j];
        }
    }
    Ok(NurbsSurface {
        degree_u,
        degree_v: 3,
        knots_u: clamped_knots(sections, degree_u),
        knots_v: clamped_knots(4, 3),
        weights: vec![vec![1.0; sections]; 4],
        control,
    })
}

pub fn blade_section_fit_error(station: f64) -> f64 {
    let points = [
        blade_reference(station, 0.0),
        blade_reference(station, 1.0 / 3.0),
        blade_reference(station, 2.0 / 3.0),
        blade_reference(station, 1.0),
    ];
    let control = interpolate_curve(points).expect("section interpolates");
    let curve = NurbsCurve::interpolating_beziers(control.to_vec());
    let mut worst = 0.0f64;
    for step in 0..=200 {
        let v = step as f64 / 200.0;
        worst = worst.max(distance(curve.eval(v), blade_reference(station, v)));
    }
    worst
}

pub fn surface_min_jacobian(surface: &NurbsSurface, samples: usize) -> f64 {
    let mut smallest = f64::MAX;
    for i in 0..=samples {
        let u = i as f64 / samples as f64;
        for j in 0..=samples {
            let v = j as f64 / samples as f64;
            let (du, dv) = surface.derivative(u, v);
            smallest = smallest.min(length(cross(du, dv)));
        }
    }
    smallest
}

// ---- ergonomic shell ----

pub fn shell_reference(u: f64, v: f64) -> P3 {
    [4.0 * u, 3.0 * v, SHELL_AMPLITUDE_MM * (PI * u).sin() * (PI * v).sin()]
}

pub fn shell_reference_normal(u: f64, v: f64) -> P3 {
    let h = 1.0e-6;
    let du = sub(
        shell_reference((u + h).min(1.0), v),
        shell_reference((u - h).max(0.0), v),
    );
    let dv = sub(
        shell_reference(u, (v + h).min(1.0)),
        shell_reference(u, (v - h).max(0.0)),
    );
    unit(cross(du, dv))
}

pub fn shell_inner_reference(u: f64, v: f64) -> P3 {
    sub(
        shell_reference(u, v),
        scale(shell_reference_normal(u, v), SHELL_THICKNESS_MM),
    )
}

/// The area element |∂u × ∂v| of the analytic reference surface.
pub fn shell_reference_area_element(u: f64, v: f64) -> f64 {
    let h = 1.0e-6;
    let (u0, u1) = ((u - h).max(0.0), (u + h).min(1.0));
    let (v0, v1) = ((v - h).max(0.0), (v + h).min(1.0));
    let du = sub(shell_reference(u1, v), shell_reference(u0, v));
    let dv = sub(shell_reference(u, v1), shell_reference(u, v0));
    length(cross(du, dv)) / ((u1 - u0) * (v1 - v0))
}

pub fn trim_circle(center: (f64, f64), radius: f64, segments: usize) -> Vec<(f64, f64)> {
    (0..segments)
        .map(|k| {
            let angle = 2.0 * PI * k as f64 / segments as f64;
            (center.0 + radius * angle.cos(), center.1 + radius * angle.sin())
        })
        .collect()
}

pub fn loop_signed_area(points: &[(f64, f64)]) -> f64 {
    let mut sum = 0.0;
    for i in 0..points.len() {
        let (x0, y0) = points[i];
        let (x1, y1) = points[(i + 1) % points.len()];
        sum += x0 * y1 - x1 * y0;
    }
    0.5 * sum
}

/// Bounded self-intersection check of a trim loop in the parameter domain.
pub fn trim_loop_self_intersection(points: &[(f64, f64)]) -> Result<Option<(usize, usize)>, String> {
    if points.len() > MAX_TRIM_EDGES {
        return Err(format!(
            "trim loop has {} edges, above the {MAX_TRIM_EDGES}-edge bound",
            points.len()
        ));
    }
    let count = points.len();
    for i in 0..count {
        let a0 = points[i];
        let a1 = points[(i + 1) % count];
        for j in (i + 2)..count {
            if i == 0 && j == count - 1 {
                continue;
            }
            let b0 = points[j];
            let b1 = points[(j + 1) % count];
            if segments_intersect(a0, a1, b0, b1) {
                return Ok(Some((i, j)));
            }
        }
    }
    Ok(None)
}

pub fn segments_intersect(a0: (f64, f64), a1: (f64, f64), b0: (f64, f64), b1: (f64, f64)) -> bool {
    let orientation = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let d1 = orientation(a0, a1, b0);
    let d2 = orientation(a0, a1, b1);
    let d3 = orientation(b0, b1, a0);
    let d4 = orientation(b0, b1, a1);
    (d1 * d2 < 0.0) && (d3 * d4 < 0.0)
}

/// Triangulate a trim loop in the parameter domain with `rings` concentric rings and
/// map the triangles through `map`. Ring 0 is the centroid, so `rings = 1` is a plain
/// fan. Returns (area, inverted triangle count, signed loop area).
pub fn trimmed_area(
    loop_points: &[(f64, f64)],
    map: &dyn Fn(f64, f64) -> P3,
    normal_at_center: P3,
    rings: usize,
) -> (f64, usize, f64) {
    let count = loop_points.len();
    let center = (
        loop_points.iter().map(|p| p.0).sum::<f64>() / count as f64,
        loop_points.iter().map(|p| p.1).sum::<f64>() / count as f64,
    );
    let ring_point = |ring: usize, index: usize| -> P3 {
        if ring == 0 {
            return map(center.0, center.1);
        }
        let scale_factor = ring as f64 / rings as f64;
        let (u, v) = loop_points[index];
        let u = center.0 + scale_factor * (u - center.0);
        let v = center.1 + scale_factor * (v - center.1);
        map(u, v)
    };
    let mut area = 0.0;
    let mut inverted = 0;
    for ring in 0..rings {
        for index in 0..count {
            let next = (index + 1) % count;
            let a = ring_point(ring, index);
            let b = ring_point(ring, next);
            let c = ring_point(ring + 1, next);
            let d = ring_point(ring + 1, index);
            // (a, d, c) is counter-clockwise seen from the surface normal: the loop runs
            // counter-clockwise in the parameter domain.
            let triangles: [[P3; 3]; 2] = if ring == 0 {
                [[a, d, c], [a, d, c]]
            } else {
                [[a, d, c], [a, c, b]]
            };
            for (triangle_index, triangle) in triangles.into_iter().enumerate() {
                if ring == 0 && triangle_index == 1 {
                    continue;
                }
                let normal = cross(sub(triangle[1], triangle[0]), sub(triangle[2], triangle[0]));
                let magnitude = length(normal);
                if magnitude <= 1.0e-18 {
                    continue;
                }
                area += 0.5 * magnitude;
                if dot(scale(normal, 1.0 / magnitude), normal_at_center) < 0.0 {
                    inverted += 1;
                }
            }
        }
    }
    (area, inverted, loop_signed_area(loop_points))
}

/// Polar reference integral of the analytic area element over a disk in parameter space.
pub fn reference_disk_area(center: (f64, f64), radius: f64) -> f64 {
    let radial_steps = 1024usize;
    let angular_steps = 2048usize;
    let dr = radius / radial_steps as f64;
    let dtheta = 2.0 * PI / angular_steps as f64;
    let mut area = 0.0;
    for ir in 0..radial_steps {
        let r = radius * (ir as f64 + 0.5) / radial_steps as f64;
        for it in 0..angular_steps {
            let theta = -PI + (it as f64 + 0.5) * dtheta;
            let u = center.0 + r * theta.cos();
            let v = center.1 + r * theta.sin();
            area += shell_reference_area_element(u, v) * r * dr * dtheta;
        }
    }
    area
}

/// Numerical area of a NURBS patch over the full parameter domain.
pub fn patch_area(surface: &NurbsSurface, samples: usize) -> f64 {
    let step = 1.0 / samples as f64;
    let mut area = 0.0;
    for i in 0..samples {
        let u = (i as f64 + 0.5) * step;
        for j in 0..samples {
            let v = (j as f64 + 0.5) * step;
            let (du, dv) = surface.derivative(u, v);
            area += length(cross(du, dv)) * step * step;
        }
    }
    area
}

pub fn reference_patch_area(samples: usize) -> f64 {
    let step = 1.0 / samples as f64;
    let mut area = 0.0;
    for i in 0..samples {
        let u = (i as f64 + 0.5) * step;
        for j in 0..samples {
            let v = (j as f64 + 0.5) * step;
            area += shell_reference_area_element(u, v) * step * step;
        }
    }
    area
}

#[derive(Clone, Debug)]
pub struct ContinuityReport {
    pub max_gap_mm: f64,
    pub max_normal_angle_deg: f64,
    pub max_curvature_jump_per_mm: f64,
    pub max_curvature_relative: f64,
    pub g1_ok: bool,
}

pub fn edge_continuity(
    a: &NurbsSurface,
    a_u: f64,
    b: &NurbsSurface,
    b_u: f64,
    samples: usize,
) -> ContinuityReport {
    let mut max_gap_mm = 0.0f64;
    let mut max_normal_angle_deg = 0.0f64;
    let mut max_curvature_jump_per_mm = 0.0f64;
    let mut max_curvature_relative = 0.0f64;
    for step in 0..=samples {
        let v = step as f64 / samples as f64;
        max_gap_mm = max_gap_mm.max(distance(a.eval(a_u, v), b.eval(b_u, v)));
        max_normal_angle_deg =
            max_normal_angle_deg.max(angle_deg(a.normal(a_u, v), b.normal(b_u, v)));
        let ka = a.normal_curvature_u(a_u, v);
        let kb = b.normal_curvature_u(b_u, v);
        max_curvature_jump_per_mm = max_curvature_jump_per_mm.max((ka - kb).abs());
        let scale = ka.abs().max(kb.abs()).max(1.0e-12);
        max_curvature_relative = max_curvature_relative.max((ka - kb).abs() / scale);
    }
    ContinuityReport {
        max_gap_mm,
        max_normal_angle_deg,
        max_curvature_jump_per_mm,
        max_curvature_relative,
        g1_ok: max_normal_angle_deg <= G1_TOLERANCE_DEG && max_gap_mm <= 1.0e-6,
    }
}

// ---- sewing and solid conversion ----

pub struct SewFace {
    pub id: String,
    pub triangles: Vec<[P3; 3]>,
}

#[derive(Clone, Debug)]
pub struct SewReport {
    pub faces: usize,
    pub paired_edges: usize,
    pub free_edges: Vec<String>,
    pub non_manifold_edges: usize,
    pub inconsistent_edges: usize,
}

pub fn quantize(point: P3, tolerance_mm: f64) -> (i64, i64, i64) {
    let scale = 1.0 / tolerance_mm;
    (
        (point[0] * scale).round() as i64,
        (point[1] * scale).round() as i64,
        (point[2] * scale).round() as i64,
    )
}

pub fn edge_key(a: P3, b: P3, tolerance_mm: f64) -> ((i64, i64, i64), (i64, i64, i64)) {
    let (qa, qb) = (quantize(a, tolerance_mm), quantize(b, tolerance_mm));
    if qa <= qb { (qa, qb) } else { (qb, qa) }
}

/// Sew faces into a shell: pair boundary edges whose endpoints agree within the sewing
/// tolerance and whose directions are opposite. Unpaired edges are named.
pub fn sew(faces: &[SewFace], tolerance_mm: f64) -> SewReport {
    // (key, direction sign, face label, midpoint)
    let mut boundary: HashMap<
        ((i64, i64, i64), (i64, i64, i64)),
        Vec<(i64, String, P3)>,
    > = HashMap::new();
    for face in faces {
        let mut counts: HashMap<((i64, i64, i64), (i64, i64, i64)), i64> = HashMap::new();
        for triangle in &face.triangles {
            for (a, b) in [
                (triangle[0], triangle[1]),
                (triangle[1], triangle[2]),
                (triangle[2], triangle[0]),
            ] {
                let key = edge_key(a, b, tolerance_mm);
                *counts.entry(key).or_insert(0) += 1;
            }
        }
        let mut index = 0usize;
        for triangle in &face.triangles {
            for (a, b) in [
                (triangle[0], triangle[1]),
                (triangle[1], triangle[2]),
                (triangle[2], triangle[0]),
            ] {
                let key = edge_key(a, b, tolerance_mm);
                if counts.get(&key).copied().unwrap_or(0) != 1 {
                    continue;
                }
                let forward = quantize(a, tolerance_mm) <= quantize(b, tolerance_mm);
                let midpoint = scale(add(a, b), 0.5);
                let label = format!("{}:edge{index}@({:.3},{:.3},{:.3})", face.id, midpoint[0], midpoint[1], midpoint[2]);
                boundary
                    .entry(key)
                    .or_default()
                    .push((if forward { 1 } else { -1 }, label, midpoint));
                index += 1;
            }
        }
    }
    let mut paired_edges = 0;
    let mut free_edges = Vec::new();
    let mut non_manifold_edges = 0;
    let mut inconsistent_edges = 0;
    for (_key, entries) in boundary {
        match entries.len() {
            1 => free_edges.push(entries[0].1.clone()),
            2 => {
                if entries[0].0 != entries[1].0 {
                    paired_edges += 1;
                } else {
                    inconsistent_edges += 1;
                }
            }
            _ => non_manifold_edges += 1,
        }
    }
    free_edges.sort();
    SewReport { faces: faces.len(), paired_edges, free_edges, non_manifold_edges, inconsistent_edges }
}

pub fn signed_volume(faces: &[SewFace]) -> f64 {
    let mut total = 0.0;
    for face in faces {
        for triangle in &face.triangles {
            total += dot(triangle[0], cross(triangle[1], triangle[2])) / 6.0;
        }
    }
    total
}

/// Shell solid between `outer` and `inner` at a `grid × grid` parameter grid, plus the
/// four side walls. `walls` names which side walls are built; an empty list leaves the
/// shell open so the sewing failure path is exercised.
pub fn shell_solid_faces(
    outer: &dyn Fn(f64, f64) -> P3,
    inner: &dyn Fn(f64, f64) -> P3,
    grid: usize,
    walls: [bool; 4],
) -> Vec<SewFace> {
    let params: Vec<f64> = (0..=grid).map(|i| i as f64 / grid as f64).collect();
    let outer_points: Vec<Vec<P3>> = params
        .iter()
        .map(|u| params.iter().map(|v| outer(*u, *v)).collect())
        .collect();
    let inner_points: Vec<Vec<P3>> = params
        .iter()
        .map(|u| params.iter().map(|v| inner(*u, *v)).collect())
        .collect();
    let mut faces = Vec::new();
    let mut face_outer = SewFace { id: "outer".into(), triangles: Vec::new() };
    for i in 0..grid {
        for j in 0..grid {
            face_outer.triangles.push([
                outer_points[i][j],
                outer_points[i + 1][j],
                outer_points[i + 1][j + 1],
            ]);
            face_outer.triangles.push([
                outer_points[i][j],
                outer_points[i + 1][j + 1],
                outer_points[i][j + 1],
            ]);
        }
    }
    faces.push(face_outer);
    let mut face_inner = SewFace { id: "inner".into(), triangles: Vec::new() };
    for i in 0..grid {
        for j in 0..grid {
            face_inner.triangles.push([
                inner_points[i][j],
                inner_points[i][j + 1],
                inner_points[i + 1][j + 1],
            ]);
            face_inner.triangles.push([
                inner_points[i][j],
                inner_points[i + 1][j + 1],
                inner_points[i + 1][j],
            ]);
        }
    }
    faces.push(face_inner);
    if walls[0] {
        let mut face = SewFace { id: "wall_u0".into(), triangles: Vec::new() };
        for j in 0..grid {
            face.triangles.push([outer_points[0][j], outer_points[0][j + 1], inner_points[0][j + 1]]);
            face.triangles.push([outer_points[0][j], inner_points[0][j + 1], inner_points[0][j]]);
        }
        faces.push(face);
    }
    if walls[1] {
        let mut face = SewFace { id: "wall_u1".into(), triangles: Vec::new() };
        for j in 0..grid {
            face.triangles.push([outer_points[grid][j], inner_points[grid][j], inner_points[grid][j + 1]]);
            face.triangles.push([outer_points[grid][j], inner_points[grid][j + 1], outer_points[grid][j + 1]]);
        }
        faces.push(face);
    }
    if walls[2] {
        let mut face = SewFace { id: "wall_v0".into(), triangles: Vec::new() };
        for i in 0..grid {
            face.triangles.push([outer_points[i][0], inner_points[i][0], inner_points[i + 1][0]]);
            face.triangles.push([outer_points[i][0], inner_points[i + 1][0], outer_points[i + 1][0]]);
        }
        faces.push(face);
    }
    if walls[3] {
        let mut face = SewFace { id: "wall_v1".into(), triangles: Vec::new() };
        for i in 0..grid {
            face.triangles.push([outer_points[i][grid], outer_points[i + 1][grid], inner_points[i + 1][grid]]);
            face.triangles.push([outer_points[i][grid], inner_points[i + 1][grid], inner_points[i][grid]]);
        }
        faces.push(face);
    }
    faces
}

pub fn count_degenerate_triangles(faces: &[SewFace]) -> usize {
    faces
        .iter()
        .flat_map(|face| face.triangles.iter())
        .filter(|triangle| triangle_area(triangle[0], triangle[1], triangle[2]) <= MIN_TRIANGLE_AREA_MM2)
        .count()
}


// ============================================================================
// L04 — bounded implicit field and gyroid via a restricted math representation
// ============================================================================

pub const MAX_FIELD_NODES: usize = 256;
pub const MAX_FIELD_DEPTH: usize = 16;
pub const MAX_GRID_CELLS: usize = 4_000_000;
pub const MAX_FIELD_EXTENT_MM: f64 = 200.0;
pub const GYROID_WAVELENGTH_MM: f64 = 24.0;
pub const GYROID_THRESHOLD: f64 = 0.45;
pub const GYROID_CUBE_MM: f64 = 60.0;
pub const THICKNESS_RAY_CAP: usize = 64;

/// Restricted math tree: no code, no callback, no ambient capability. The evaluator is
/// a native function of three variables, so a grid sample costs no bridge call.
#[derive(Clone, Debug)]
pub enum Field {
    Constant(f64),
    Var(usize),
    Neg(Box<Field>),
    Add(Box<Field>, Box<Field>),
    Sub(Box<Field>, Box<Field>),
    Mul(Box<Field>, Box<Field>),
    Div(Box<Field>, Box<Field>),
    Sin(Box<Field>),
    Cos(Box<Field>),
    Abs(Box<Field>),
    Min(Box<Field>, Box<Field>),
    Max(Box<Field>, Box<Field>),
}

pub fn field_constant(value: f64) -> Field {
    Field::Constant(value)
}
pub fn field_var(axis: usize) -> Field {
    Field::Var(axis)
}
pub fn field_add(a: Field, b: Field) -> Field {
    Field::Add(Box::new(a), Box::new(b))
}
pub fn field_sub(a: Field, b: Field) -> Field {
    Field::Sub(Box::new(a), Box::new(b))
}
pub fn field_mul(a: Field, b: Field) -> Field {
    Field::Mul(Box::new(a), Box::new(b))
}
pub fn field_sin(a: Field) -> Field {
    Field::Sin(Box::new(a))
}
pub fn field_cos(a: Field) -> Field {
    Field::Cos(Box::new(a))
}
pub fn field_abs(a: Field) -> Field {
    Field::Abs(Box::new(a))
}
pub fn field_max(a: Field, b: Field) -> Field {
    Field::Max(Box::new(a), Box::new(b))
}
pub fn field_min(a: Field, b: Field) -> Field {
    Field::Min(Box::new(a), Box::new(b))
}

impl Field {
    pub fn node_count(&self) -> usize {
        match self {
            Field::Constant(_) | Field::Var(_) => 1,
            Field::Neg(a) | Field::Sin(a) | Field::Cos(a) | Field::Abs(a) => 1 + a.node_count(),
            Field::Add(a, b)
            | Field::Sub(a, b)
            | Field::Mul(a, b)
            | Field::Div(a, b)
            | Field::Min(a, b)
            | Field::Max(a, b) => 1 + a.node_count() + b.node_count(),
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Field::Constant(_) | Field::Var(_) => 1,
            Field::Neg(a) | Field::Sin(a) | Field::Cos(a) | Field::Abs(a) => 1 + a.depth(),
            Field::Add(a, b)
            | Field::Sub(a, b)
            | Field::Mul(a, b)
            | Field::Div(a, b)
            | Field::Min(a, b)
            | Field::Max(a, b) => 1 + a.depth().max(b.depth()),
        }
    }

    pub fn validate(&self) -> Result<(usize, usize), String> {
        let nodes = self.node_count();
        let depth = self.depth();
        if nodes > MAX_FIELD_NODES {
            return Err(format!(
                "field has {nodes} nodes, above the {MAX_FIELD_NODES}-node bound"
            ));
        }
        if depth > MAX_FIELD_DEPTH {
            return Err(format!(
                "field depth {depth} exceeds the {MAX_FIELD_DEPTH} bound"
            ));
        }
        if !self.constants_finite() {
            return Err("field has a non-finite constant".to_owned());
        }
        Ok((nodes, depth))
    }

    /// Every constant in the tree must be finite, not just the root: a NaN buried in a
    /// branch would otherwise pass validation and poison the whole grid.
    pub fn constants_finite(&self) -> bool {
        match self {
            Field::Constant(value) => value.is_finite(),
            Field::Var(_) => true,
            Field::Neg(a) | Field::Sin(a) | Field::Cos(a) | Field::Abs(a) => a.constants_finite(),
            Field::Add(a, b)
            | Field::Sub(a, b)
            | Field::Mul(a, b)
            | Field::Div(a, b)
            | Field::Min(a, b)
            | Field::Max(a, b) => a.constants_finite() && b.constants_finite(),
        }
    }

    pub fn eval(&self, p: P3) -> f64 {
        match self {
            Field::Constant(value) => *value,
            Field::Var(axis) => p[*axis],
            Field::Neg(a) => -a.eval(p),
            Field::Add(a, b) => a.eval(p) + b.eval(p),
            Field::Sub(a, b) => a.eval(p) - b.eval(p),
            Field::Mul(a, b) => a.eval(p) * b.eval(p),
            Field::Div(a, b) => a.eval(p) / b.eval(p),
            Field::Sin(a) => a.eval(p).sin(),
            Field::Cos(a) => a.eval(p).cos(),
            Field::Abs(a) => a.eval(p).abs(),
            Field::Min(a, b) => a.eval(p).min(b.eval(p)),
            Field::Max(a, b) => a.eval(p).max(b.eval(p)),
        }
    }
}

/// The gyroid sheet: sin(kx)cos(ky) + sin(ky)cos(kz) + sin(kz)cos(kx) - t.
pub fn gyroid_sheet(k: f64, threshold: f64) -> Field {
    let axis = |a: usize| field_mul(field_constant(k), field_var(a));
    let term = |a: usize, b: usize| field_mul(field_sin(axis(a)), field_cos(axis(b)));
    field_sub(
        field_add(field_add(term(0, 1), term(1, 2)), term(2, 0)),
        field_constant(threshold),
    )
}

/// Solid candidate: the wall |gyroid| <= threshold clipped to a cube shrunk by `margin`.
/// A max() with a box keeps every grid corner at the domain boundary outside, so the
/// extracted surface is closed.
pub fn gyroid_solid(k: f64, threshold: f64, cube: f64, margin: f64) -> Field {
    let half = 0.5 * cube;
    let center = 0.5 * cube;
    let wall = field_sub(field_abs(gyroid_sheet(k, 0.0)), field_constant(threshold));
    let mut box_field = field_sub(
        field_abs(field_sub(field_var(0), field_constant(center))),
        field_constant(half - margin),
    );
    for axis in 1..3 {
        let term = field_sub(
            field_abs(field_sub(field_var(axis), field_constant(center))),
            field_constant(half - margin),
        );
        box_field = field_max(box_field, term);
    }
    field_max(wall, box_field)
}

pub fn field_gradient(field: &Field, p: P3) -> P3 {
    let h = 1.0e-6;
    let mut gradient = [0.0; 3];
    for axis in 0..3 {
        let mut plus = p;
        let mut minus = p;
        plus[axis] += h;
        minus[axis] -= h;
        gradient[axis] = (field.eval(plus) - field.eval(minus)) / (2.0 * h);
    }
    gradient
}

#[derive(Clone, Debug)]
pub struct ImplicitMesh {
    pub vertices: Vec<P3>,
    pub triangles: Vec<[usize; 3]>,
    pub cells: usize,
    pub tetrahedra: usize,
    pub corner_evaluations: usize,
    pub degenerate_skipped: usize,
    pub grid_bytes: usize,
    pub vertex_map_entries: usize,
}

pub const CORNER_PERMUTATIONS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// Marching tetrahedra on a Kuhn subdivision of each cube: every cube shares one body
/// diagonal, so shared faces produce identical triangles and the mesh is watertight by
/// construction. Vertices are deduplicated by the lattice corner pair of their edge.
pub fn extract_isosurface(field: &Field, origin: P3, cell: f64, n: usize) -> Result<ImplicitMesh, String> {
    let extent = cell * n as f64;
    if !(extent > 0.0) || extent > MAX_FIELD_EXTENT_MM {
        return Err(format!(
            "grid extent {extent} mm exceeds the {MAX_FIELD_EXTENT_MM} mm field bound"
        ));
    }
    let cells = n
        .checked_mul(n)
        .and_then(|v| v.checked_mul(n))
        .ok_or_else(|| "grid cell count overflows".to_owned())?;
    if cells > MAX_GRID_CELLS {
        return Err(format!(
            "grid has {cells} cells, above the {MAX_GRID_CELLS}-cell bound"
        ));
    }
    let side = n + 1;
    let mut values = vec![0.0f64; side * side * side];
    let corner_id = |i: usize, j: usize, k: usize| i + side * j + side * side * k;
    for k in 0..side {
        for j in 0..side {
            for i in 0..side {
                let p = [
                    origin[0] + cell * i as f64,
                    origin[1] + cell * j as f64,
                    origin[2] + cell * k as f64,
                ];
                let value = field.eval(p);
                // A corner exactly on the level set would place several triangle
                // vertices at the same point; snap it just outside instead.
                values[corner_id(i, j, k)] = if value.abs() < 1.0e-12 { 1.0e-12 } else { value };
            }
        }
    }
    let corner_position = |id: usize| -> P3 {
        let i = id % side;
        let j = (id / side) % side;
        let k = id / (side * side);
        [
            origin[0] + cell * i as f64,
            origin[1] + cell * j as f64,
            origin[2] + cell * k as f64,
        ]
    };
    let inside = |value: f64| value < 0.0;
    let mut vertices: Vec<P3> = Vec::new();
    let mut triangles: Vec<[usize; 3]> = Vec::new();
    let mut vertex_cache: HashMap<(u64, u64), usize> = HashMap::new();
    let mut degenerate_skipped = 0usize;
    let intersecting = |a: usize, b: usize, values: &[f64], vertices: &mut Vec<P3>, cache: &mut HashMap<(u64, u64), usize>| -> usize {
        let key = if a < b { (a as u64, b as u64) } else { (b as u64, a as u64) };
        if let Some(index) = cache.get(&key) {
            return *index;
        }
        let (fa, fb) = (values[a], values[b]);
        let denominator = fa - fb;
        let t = if denominator == 0.0 { 0.5 } else { (fa / denominator).clamp(0.0, 1.0) };
        let point = lerp(corner_position(a), corner_position(b), t);
        let index = vertices.len();
        vertices.push(point);
        cache.insert(key, index);
        index
    };
    for k in 0..n {
        for j in 0..n {
            for i in 0..n {
                let base = i + side * j + side * side * k;
                for permutation in CORNER_PERMUTATIONS {
                    let offset = [1usize, side, side * side];
                    let second = base + offset[permutation[0]];
                    let third = second + offset[permutation[1]];
                    let fourth = base + offset[0] + offset[1] + offset[2];
                    let corners = [base, second, third, fourth];
                    let mask = corners.iter().enumerate().fold(0u8, |acc, (bit, corner)| {
                        if inside(values[*corner]) { acc | (1 << bit) } else { acc }
                    });
                    if mask == 0 || mask == 15 {
                        continue;
                    }
                    let mut inside_indices = Vec::with_capacity(3);
                    let mut outside_indices = Vec::with_capacity(3);
                    for (bit, corner) in corners.iter().enumerate() {
                        if mask & (1 << bit) != 0 {
                            inside_indices.push(*corner);
                        } else {
                            outside_indices.push(*corner);
                        }
                    }
                    let mut p_in = [0.0; 3];
                    let mut p_out = [0.0; 3];
                    for corner in &inside_indices {
                        p_in = add(p_in, corner_position(*corner));
                    }
                    for corner in &outside_indices {
                        p_out = add(p_out, corner_position(*corner));
                    }
                    let outward = sub(
                        scale(p_out, 1.0 / outside_indices.len() as f64),
                        scale(p_in, 1.0 / inside_indices.len() as f64),
                    );
                    let mut crossing_edge = |a: usize, b: usize| -> usize {
                        intersecting(a, b, &values, &mut vertices, &mut vertex_cache)
                    };
                    let triples: Vec<[usize; 3]> = match inside_indices.len() {
                        1 => {
                            let inside = inside_indices[0];
                            vec![[
                                crossing_edge(inside, outside_indices[0]),
                                crossing_edge(inside, outside_indices[1]),
                                crossing_edge(inside, outside_indices[2]),
                            ]]
                        }
                        3 => {
                            let outside = outside_indices[0];
                            vec![[
                                crossing_edge(inside_indices[0], outside),
                                crossing_edge(inside_indices[1], outside),
                                crossing_edge(inside_indices[2], outside),
                            ]]
                        }
                        _ => {
                            // Quad cycle: (i0,o0) - (i0,o1) - (i1,o1) - (i1,o0).
                            let c00 = crossing_edge(inside_indices[0], outside_indices[0]);
                            let c01 = crossing_edge(inside_indices[0], outside_indices[1]);
                            let c11 = crossing_edge(inside_indices[1], outside_indices[1]);
                            let c10 = crossing_edge(inside_indices[1], outside_indices[0]);
                            vec![[c00, c01, c11], [c00, c11, c10]]
                        }
                    };
                    for mut triangle in triples {
                        let a = vertices[triangle[0]];
                        let b = vertices[triangle[1]];
                        let c = vertices[triangle[2]];
                        let normal = cross(sub(b, a), sub(c, a));
                        if 0.5 * length(normal) <= 1.0e-12 {
                            degenerate_skipped += 1;
                            continue;
                        }
                        if dot(normal, outward) < 0.0 {
                            triangle.swap(1, 2);
                        }
                        triangles.push(triangle);
                    }
                }
            }
        }
    }
    let vertex_map_entries = vertex_cache.len();
    Ok(ImplicitMesh {
        vertices,
        triangles,
        cells,
        tetrahedra: cells * 6,
        corner_evaluations: side * side * side,
        degenerate_skipped,
        grid_bytes: values.len() * std::mem::size_of::<f64>(),
        vertex_map_entries,
    })
}

#[derive(Clone, Debug)]
pub struct MeshTopology {
    pub vertices: usize,
    pub triangles: usize,
    pub edges: usize,
    pub boundary_edges: usize,
    pub non_manifold_edges: usize,
    pub inconsistent_edges: usize,
    pub degenerate_triangles: usize,
}

/// Topology of an indexed triangle mesh: boundary, non-manifold and orientation counts.
pub fn mesh_topology(vertices: &[P3], triangles: &[[usize; 3]]) -> MeshTopology {
    let mut edges: HashMap<(usize, usize), (u32, i64)> = HashMap::new();
    let mut degenerate = 0usize;
    for triangle in triangles {
        if triangle_area(vertices[triangle[0]], vertices[triangle[1]], vertices[triangle[2]])
            <= 1.0e-12
        {
            degenerate += 1;
        }
        for (a, b) in [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ] {
            let key = if a < b { (a, b) } else { (b, a) };
            let entry = edges.entry(key).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += if a < b { 1 } else { -1 };
        }
    }
    let mut boundary = 0;
    let mut non_manifold = 0;
    let mut inconsistent = 0;
    for (_, (total, direction)) in edges.iter() {
        match *total {
            1 => boundary += 1,
            // Two faces are consistent when they traverse the edge in opposite
            // directions: the signed sum of the two directions is zero.
            2 => {
                if *direction != 0 {
                    inconsistent += 1;
                }
            }
            _ => non_manifold += 1,
        }
    }
    MeshTopology {
        vertices: vertices.len(),
        triangles: triangles.len(),
        edges: edges.len(),
        boundary_edges: boundary,
        non_manifold_edges: non_manifold,
        inconsistent_edges: inconsistent,
        degenerate_triangles: degenerate,
    }
}

/// Distance along `-normal` from a surface point to the opposing level set, walked in
/// the field itself. This is the thickness the field defines, before any meshing.
pub fn field_thickness(field: &Field, start: P3, normal: P3, max_distance: f64) -> Option<f64> {
    let step = 0.05;
    let direction = scale(normal, -1.0);
    let mut previous_distance = 0.0;
    let mut previous_value = field.eval(start);
    let mut distance = step;
    while distance <= max_distance {
        let value = field.eval(add(start, scale(direction, distance)));
        if previous_value < 0.0 && value >= 0.0 {
            let (mut low, mut high) = (previous_distance, distance);
            for _ in 0..40 {
                let mid = 0.5 * (low + high);
                let mid_value = field.eval(add(start, scale(direction, mid)));
                if mid_value < 0.0 {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            return Some(0.5 * (low + high));
        }
        previous_distance = distance;
        previous_value = value;
        distance += step;
    }
    None
}

pub fn ray_triangle_distance(origin: P3, direction: P3, a: P3, b: P3, c: P3) -> Option<f64> {
    let epsilon = 1.0e-12;
    let edge1 = sub(b, a);
    let edge2 = sub(c, a);
    let pvec = cross(direction, edge2);
    let determinant = dot(edge1, pvec);
    if determinant.abs() < epsilon {
        return None;
    }
    let inverse = 1.0 / determinant;
    let tvec = sub(origin, a);
    let u = dot(tvec, pvec) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qvec = cross(tvec, edge1);
    let v = dot(direction, qvec) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot(edge2, qvec) * inverse;
    if t > 1.0e-9 { Some(t) } else { None }
}

pub fn mesh_thickness(vertices: &[P3], triangles: &[[usize; 3]], origin: P3, normal: P3, max_distance: f64) -> Option<f64> {
    let direction = scale(normal, -1.0);
    let mut best: Option<f64> = None;
    for triangle in triangles {
        if let Some(t) = ray_triangle_distance(
            origin,
            direction,
            vertices[triangle[0]],
            vertices[triangle[1]],
            vertices[triangle[2]],
        ) && t <= max_distance
        {
            best = Some(best.map_or(t, |current: f64| current.min(t)));
        }
    }
    best
}

pub fn process_peak_rss_mib() -> f64 {
    let pid = std::process::id().to_string();
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output();
    match output {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            let kib: f64 = text.trim().parse().unwrap_or(0.0);
            kib / 1024.0
        }
        Err(_) => 0.0,
    }
}

#[derive(Clone, Debug)]
pub struct ThicknessProbe {
    pub point: P3,
    pub normal: P3,
    pub field_mm: f64,
    pub declared_mm: f64,
}

/// Probe locations on the gyroid sheet of one mesh: positions, outward normals, the
/// thickness walked in the field, and the declared 2t/|grad F|. Using the same probes
/// at every resolution keeps sampling noise out of the resolution comparison.
pub fn collect_thickness_probes(
    mesh: &ImplicitMesh,
    solid: &Field,
    raw_sheet: &Field,
    margin: f64,
    target: usize,
) -> Vec<ThicknessProbe> {
    let half = 0.5 * GYROID_CUBE_MM;
    let center = 0.5 * GYROID_CUBE_MM;
    let step = (mesh.vertices.len() / target).max(1);
    let mut probes = Vec::new();
    for vertex in mesh.vertices.iter().step_by(step) {
        let point = *vertex;
        let wall_value = raw_sheet.eval(point).abs() - GYROID_THRESHOLD;
        let box_value = (0..3)
            .map(|axis| (point[axis] - center).abs() - (half - margin))
            .fold(f64::MIN, f64::max);
        if box_value >= wall_value - 1.0e-9 {
            continue; // box wall, not the gyroid sheet
        }
        let gradient = field_gradient(raw_sheet, point);
        let magnitude = length(gradient);
        if magnitude <= 1.0e-9 {
            continue;
        }
        // Outward normal of the wall |F| = t: +grad F on the F = +t side, -grad F on
        // the F = -t side, so walking along -normal crosses the wall.
        let side = if raw_sheet.eval(point) >= 0.0 { 1.0 } else { -1.0 };
        let normal = scale(gradient, side / magnitude);
        let Some(field_mm) = field_thickness(solid, point, normal, 4.0) else {
            continue;
        };
        probes.push(ThicknessProbe {
            point,
            normal,
            field_mm,
            declared_mm: 2.0 * GYROID_THRESHOLD / magnitude,
        });
    }
    probes
}


// ============================================================================
// L05 — safe mesh construction from authored vertices and faces
// ============================================================================

pub const MAX_MESH_VERTICES: usize = 250_000;
pub const MAX_MESH_FACES: usize = 500_000;
pub const MESH_MIN_TRIANGLE_AREA_MM2: f64 = 1.0e-9;
pub const MESH_WELD_TOLERANCE_MM: f64 = 1.0e-6;
pub const MESH_SELF_INTERSECTION_FACE_CAP: usize = 512;
pub const MESH_SELF_INTERSECTION_PAIR_CAP: usize = 20_000;

#[derive(Clone, Debug)]
pub struct IndexedMesh {
    pub vertices: Vec<P3>,
    pub faces: Vec<[usize; 3]>,
}

pub struct MeshValidation {
    pub errors: Vec<String>,
    pub classification: &'static str,
    pub vertices: usize,
    pub unique_vertices: usize,
    pub faces: usize,
    pub edges: usize,
    pub boundary_edges: usize,
    pub non_manifold_edges: usize,
    pub inconsistent_edges: usize,
    pub degenerate_faces: Vec<usize>,
    pub duplicate_vertex_groups: usize,
    pub merge_hint: String,
    pub self_intersection_pairs_tested: usize,
    pub self_intersections: usize,
    pub volume_mm3: f64,
    pub elapsed_ms: f64,
}

pub fn welded_indices(vertices: &[P3], tolerance_mm: f64) -> (Vec<usize>, Vec<usize>, usize) {
    let mut map: HashMap<(i64, i64, i64), usize> = HashMap::new();
    let mut welded = Vec::with_capacity(vertices.len());
    let mut duplicates = Vec::new();
    let mut unique = 0usize;
    for (index, vertex) in vertices.iter().enumerate() {
        let key = quantize(*vertex, tolerance_mm);
        match map.get(&key) {
            Some(existing) => {
                welded.push(*existing);
                duplicates.push((index, *existing));
            }
            None => {
                map.insert(key, unique);
                welded.push(unique);
                unique += 1;
            }
        }
    }
    (welded, duplicates.iter().map(|(a, _)| *a).collect(), unique)
}

pub fn segment_triangle_intersection(a: P3, b: P3, t0: P3, t1: P3, t2: P3) -> bool {
    let direction = sub(b, a);
    let length_sq = dot(direction, direction);
    if length_sq == 0.0 {
        return false;
    }
    let edge1 = sub(t1, t0);
    let edge2 = sub(t2, t0);
    let pvec = cross(direction, edge2);
    let determinant = dot(edge1, pvec);
    if determinant.abs() < 1.0e-14 {
        return false;
    }
    let inverse = 1.0 / determinant;
    let tvec = sub(a, t0);
    let u = dot(tvec, pvec) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let qvec = cross(tvec, edge1);
    let v = dot(direction, qvec) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    let t = dot(edge2, qvec) * inverse;
    t > 1.0e-9 && t < 1.0 - 1.0e-9
}

pub fn triangles_intersect(first: [P3; 3], second: [P3; 3]) -> bool {
    for (a, b) in [(first[0], first[1]), (first[1], first[2]), (first[2], first[0])] {
        if segment_triangle_intersection(a, b, second[0], second[1], second[2]) {
            return true;
        }
    }
    for (a, b) in [(second[0], second[1]), (second[1], second[2]), (second[2], second[0])] {
        if segment_triangle_intersection(a, b, first[0], first[1], first[2]) {
            return true;
        }
    }
    false
}

pub fn triangle_aabb(triangle: [P3; 3]) -> (P3, P3) {
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for point in triangle {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    (min, max)
}

pub fn aabb_overlap(a: (P3, P3), b: (P3, P3)) -> bool {
    (0..3).all(|axis| a.0[axis] <= b.1[axis] + 1.0e-9 && b.0[axis] <= a.1[axis] + 1.0e-9)
}

/// Validate an authored mesh before any geometry is published. The checks run in a fixed
/// order and every failure names the offending faces or edges.
pub fn validate_mesh(mesh: &IndexedMesh) -> MeshValidation {
    let started = Instant::now();
    let mut errors = Vec::new();
    let mut degenerate_faces = Vec::new();
    let duplicate_vertex_groups;
    let mut merge_hint = String::new();
    let mut boundary_edges = 0usize;
    let mut non_manifold_edges = 0usize;
    let mut inconsistent_edges = 0usize;
    let unique_vertices;
    let edges;
    let mut self_intersection_pairs_tested = 0usize;
    let mut self_intersections = 0usize;

    // 1. Resource bounds: checked before any per-vertex or per-face work.
    if mesh.vertices.len() > MAX_MESH_VERTICES {
        errors.push(format!(
            "mesh has {} vertices, above the {MAX_MESH_VERTICES}-vertex bound",
            mesh.vertices.len()
        ));
    }
    if mesh.faces.len() > MAX_MESH_FACES {
        errors.push(format!(
            "mesh has {} faces, above the {MAX_MESH_FACES}-face bound",
            mesh.faces.len()
        ));
    }
    if !errors.is_empty() {
        return MeshValidation {
            errors,
            classification: "rejected",
            vertices: mesh.vertices.len(),
            unique_vertices: 0,
            faces: mesh.faces.len(),
            edges: 0,
            boundary_edges: 0,
            non_manifold_edges: 0,
            inconsistent_edges: 0,
            degenerate_faces,
            duplicate_vertex_groups: 0,
            merge_hint,
            self_intersection_pairs_tested: 0,
            self_intersections: 0,
            volume_mm3: 0.0,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        };
    }

    // 2. Coordinates: finite and inside the document coordinate bound.
    for (index, vertex) in mesh.vertices.iter().enumerate() {
        if !finite(*vertex) {
            errors.push(format!("vertex {index} is not finite: {vertex:?}"));
        } else if !within_coord_bound(*vertex, COORD_BOUND_MM) {
            errors.push(format!(
                "vertex {index} exceeds the {COORD_BOUND_MM} mm document bound"
            ));
        }
        if errors.len() >= 8 {
            break;
        }
    }

    // 3. Index bounds: every face references an existing vertex.
    for (index, face) in mesh.faces.iter().enumerate() {
        if let Some(bad) = face.iter().find(|v| **v >= mesh.vertices.len()) {
            errors.push(format!(
                "face {index} references vertex {bad}, above {} vertices",
                mesh.vertices.len()
            ));
            if errors.len() >= 12 {
                break;
            }
        }
    }
    if errors.iter().any(|error| error.contains("face ")) {
        return MeshValidation {
            errors,
            classification: "rejected",
            vertices: mesh.vertices.len(),
            unique_vertices: 0,
            faces: mesh.faces.len(),
            edges: 0,
            boundary_edges: 0,
            non_manifold_edges: 0,
            inconsistent_edges: 0,
            degenerate_faces,
            duplicate_vertex_groups: 0,
            merge_hint,
            self_intersection_pairs_tested: 0,
            self_intersections: 0,
            volume_mm3: 0.0,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        };
    }

    // 4. Degenerate triangles: zero area above the epsilon.
    for (index, face) in mesh.faces.iter().enumerate() {
        let area = triangle_area(mesh.vertices[face[0]], mesh.vertices[face[1]], mesh.vertices[face[2]]);
        if area <= MESH_MIN_TRIANGLE_AREA_MM2 {
            degenerate_faces.push(index);
        }
    }

    // 5. Duplicate vertices: reported with a merge hint, never merged silently.
    let (welded, duplicate_indices, unique) = welded_indices(&mesh.vertices, MESH_WELD_TOLERANCE_MM);
    unique_vertices = unique;
    duplicate_vertex_groups = duplicate_indices.len();
    if duplicate_vertex_groups > 0 {
        let examples: Vec<String> = duplicate_indices
            .iter()
            .take(4)
            .map(|index| index.to_string())
            .collect();
        merge_hint = format!(
            "{duplicate_vertex_groups} vertices repeat a position within {MESH_WELD_TOLERANCE_MM} mm (first: {}); welding is a hint and is not applied",
            examples.join(", ")
        );
    }

    // 6. Topology on welded indices: boundary, non-manifold, orientation.
    // A BTreeMap keeps the reported error order deterministic across runs.
    let mut edge_faces: BTreeMap<(usize, usize), Vec<(usize, i64)>> = BTreeMap::new();
    for (face_index, face) in mesh.faces.iter().enumerate() {
        let welded_face = [
            welded[face[0]],
            welded[face[1]],
            welded[face[2]],
        ];
        // Degenerate faces still contribute their edges: a repeated vertex yields a
        // self-loop and a doubled edge, which is what makes the damaged fixture's
        // non-manifold edge visible.
        for (a, b) in [
            (welded_face[0], welded_face[1]),
            (welded_face[1], welded_face[2]),
            (welded_face[2], welded_face[0]),
        ] {
            let key = if a < b { (a, b) } else { (b, a) };
            edge_faces
                .entry(key)
                .or_default()
                .push((face_index, if a < b { 1 } else { -1 }));
        }
    }
    edges = edge_faces.len();
    for (_, incident) in &edge_faces {
        match incident.len() {
            1 => boundary_edges += 1,
            2 => {
                if incident[0].1 == incident[1].1 {
                    inconsistent_edges += 1;
                    if errors.len() < 16 {
                        errors.push(format!(
                            "faces {} and {} traverse their shared edge in the same direction",
                            incident[0].0, incident[1].0
                        ));
                    }
                }
            }
            count => {
                non_manifold_edges += 1;
                if errors.len() < 16 {
                    errors.push(format!(
                        "edge is shared by {count} faces ({}): non-manifold",
                        incident
                            .iter()
                            .map(|(face, _)| face.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
        }
    }
    if !degenerate_faces.is_empty() {
        errors.push(format!(
            "{} degenerate faces (area <= {MESH_MIN_TRIANGLE_AREA_MM2} mm^2), first: {:?}",
            degenerate_faces.len(),
            degenerate_faces.iter().take(4).collect::<Vec<_>>()
        ));
    }
    if boundary_edges > 0 {
        errors.push(format!("{boundary_edges} boundary edges: the mesh is open"));
    }

    // 7. Bounded self-intersection report on non-adjacent face pairs.
    if mesh.faces.len() <= MESH_SELF_INTERSECTION_FACE_CAP {
        let boxes: Vec<(P3, P3)> = mesh
            .faces
            .iter()
            .map(|face| triangle_aabb([mesh.vertices[face[0]], mesh.vertices[face[1]], mesh.vertices[face[2]]]))
            .collect();
        for i in 0..mesh.faces.len() {
            if self_intersection_pairs_tested >= MESH_SELF_INTERSECTION_PAIR_CAP {
                break;
            }
            for j in i + 1..mesh.faces.len() {
                if self_intersection_pairs_tested >= MESH_SELF_INTERSECTION_PAIR_CAP {
                    break;
                }
                let (first, second) = (&mesh.faces[i], &mesh.faces[j]);
                let shares_vertex = first.iter().any(|v| second.contains(v))
                    || first.iter().any(|v| second.iter().any(|w| welded[*v] == welded[*w]));
                if shares_vertex || !aabb_overlap(boxes[i], boxes[j]) {
                    continue;
                }
                self_intersection_pairs_tested += 1;
                let a = [mesh.vertices[first[0]], mesh.vertices[first[1]], mesh.vertices[first[2]]];
                let b = [mesh.vertices[second[0]], mesh.vertices[second[1]], mesh.vertices[second[2]]];
                if triangles_intersect(a, b) {
                    self_intersections += 1;
                    if errors.len() < 20 {
                        errors.push(format!("faces {i} and {j} intersect"));
                    }
                }
            }
        }
    }
    if self_intersections > 0 {
        // already recorded
    }

    let closed = boundary_edges == 0
        && non_manifold_edges == 0
        && inconsistent_edges == 0
        && degenerate_faces.is_empty();
    let classification = if closed { "closed" } else { "open" };
    let mut volume = 0.0;
    if closed {
        for face in &mesh.faces {
            volume += dot(
                mesh.vertices[face[0]],
                cross(mesh.vertices[face[1]], mesh.vertices[face[2]]),
            ) / 6.0;
        }
        volume = volume.abs();
    }
    MeshValidation {
        errors,
        classification,
        vertices: mesh.vertices.len(),
        unique_vertices,
        faces: mesh.faces.len(),
        edges,
        boundary_edges,
        non_manifold_edges,
        inconsistent_edges,
        degenerate_faces,
        duplicate_vertex_groups,
        merge_hint,
        self_intersection_pairs_tested,
        self_intersections,
        volume_mm3: volume,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    }
}


pub fn parse_ascii_stl(text: &str) -> Result<IndexedMesh, String> {
    let mut vertices: Vec<P3> = Vec::new();
    let mut tokens = text.split_whitespace();
    while let Some(token) = tokens.next() {
        if token != "vertex" {
            continue;
        }
        let mut point = [0.0f64; 3];
        for axis in 0..3 {
            let value = tokens
                .next()
                .ok_or_else(|| "truncated vertex in ASCII STL".to_owned())?;
            point[axis] = value
                .parse::<f64>()
                .map_err(|_| format!("invalid coordinate `{value}` in ASCII STL"))?;
        }
        vertices.push(point);
    }
    if vertices.len() % 3 != 0 {
        return Err(format!(
            "ASCII STL vertex count {} is not a multiple of three",
            vertices.len()
        ));
    }
    let faces = (0..vertices.len() / 3)
        .map(|index| [index * 3, index * 3 + 1, index * 3 + 2])
        .collect();
    Ok(IndexedMesh { vertices, faces })
}

/// `fixtures/procedural/` — the frozen A02 fixtures this module reads
/// (`closed_cube.stl`, `damaged_open.stl`). The research fixtures the tests read live in
/// `fixtures/procedural/research/`.
pub const FIXTURE_DIRECTORY: &str = "fixtures/procedural";
/// `fixtures/procedural/research/` — the L02-L05 research fixtures. Data only: they
/// are not a `cadpad.native/1` record and no document reader accepts them.
#[allow(dead_code)] // read by crates/core/tests/native_research.rs; the report runner needs only the STL pair
pub const RESEARCH_FIXTURE_DIRECTORY: &str = "fixtures/procedural/research";

/// Resolve a repository-relative fixture directory.
///
/// The repository root is taken from `CARGO_MANIFEST_DIR` when the module is compiled
/// inside `cadpad-core`, and from the working directory otherwise, so the same code
/// serves the crate tests and the standalone `scripts/native-research` runner. `None`
/// means the directory is absent, and callers fall back to the inline meshes.
pub fn repository_root() -> Option<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        roots.push(std::path::PathBuf::from(manifest).join("../.."));
    }
    roots.extend(std::iter::once(std::path::PathBuf::from(".")));
    roots.push(std::path::PathBuf::from(".."));
    roots.push(std::path::PathBuf::from("../.."));
    roots
        .into_iter()
        .find(|root| root.join(FIXTURE_DIRECTORY).is_dir())
}

/// Read one frozen ASCII STL fixture, or `None` when the fixture directory is absent.
pub fn load_fixture_stl(name: &str) -> Option<IndexedMesh> {
    let path = repository_root()?.join(FIXTURE_DIRECTORY).join(name);
    let text = std::fs::read_to_string(path).ok()?;
    parse_ascii_stl(&text).ok()
}

/// The reference pair as inline meshes: a closed 20 mm cube and the damaged variant
/// (one facet removed, one repeated-vertex facet, one non-manifold edge).
pub fn inline_cube() -> IndexedMesh {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let corners: [P3; 8] = [
        [0.0, 0.0, 0.0],
        [20.0, 0.0, 0.0],
        [20.0, 20.0, 0.0],
        [0.0, 20.0, 0.0],
        [0.0, 0.0, 20.0],
        [20.0, 0.0, 20.0],
        [20.0, 20.0, 20.0],
        [0.0, 20.0, 20.0],
    ];
    let quads: [[usize; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    for quad in quads {
        for triangle in [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]] {
            let base = vertices.len();
            vertices.push(corners[triangle[0]]);
            vertices.push(corners[triangle[1]]);
            vertices.push(corners[triangle[2]]);
            faces.push([base, base + 1, base + 2]);
        }
    }
    IndexedMesh { vertices, faces }
}

pub fn damaged_cube() -> IndexedMesh {
    let mut mesh = inline_cube();
    // Remove the last facet (leaves a hole: four boundary edges on a triangle pair).
    mesh.faces.pop();
    // Replace the first facet with a repeated-vertex triangle (zero area).
    let first = mesh.faces[0];
    mesh.vertices[first[1]] = mesh.vertices[first[0]];
    mesh
}

pub fn grid_mesh(side: usize) -> IndexedMesh {
    let mut vertices = Vec::with_capacity(side * side);
    for j in 0..side {
        for i in 0..side {
            vertices.push([i as f64, j as f64, 0.0]);
        }
    }
    let mut faces = Vec::with_capacity((side - 1) * (side - 1) * 2);
    for j in 0..side - 1 {
        for i in 0..side - 1 {
            let a = j * side + i;
            let b = a + 1;
            let c = a + side;
            let d = c + 1;
            faces.push([a, b, d]);
            faces.push([a, d, c]);
        }
    }
    IndexedMesh { vertices, faces }
}




// ==============================================================================
// Report renderers
// ==============================================================================

pub fn l02_report(out: &mut String) {
    let _ = writeln!(out, "== L02 bounded parametric curves and surfaces ==");
    // A closed composite loop: line, half circle, cubic Bézier, G1 at every join.
    let loop_curve = BoundedCurve {
        pieces: vec![
            CurvePiece {
                kind: SegmentKind::Line { p0: [0.0, 0.0, 0.0], p1: [10.0, 0.0, 0.0] },
                continuity: Continuity::G1,
            },
            CurvePiece {
                kind: SegmentKind::CircularArc {
                    center: [10.0, 3.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    radius: 3.0,
                    start_angle: PI,
                    sweep: PI,
                },
                continuity: Continuity::G1,
            },
            CurvePiece {
                kind: SegmentKind::CubicBezier {
                    points: [
                        [10.0, 6.0, 0.0],
                        [7.0, 6.0, 0.0],
                        [-2.0, 0.0, 0.0],
                        [0.0, 0.0, 0.0],
                    ],
                },
                continuity: Continuity::G1,
            },
        ],
        closed: true,
        declared_singularities: Vec::new(),
        approximation: None,
    };
    let _ = writeln!(out, "loop segments={} closed={} approximation_label={}", loop_curve.pieces.len(), loop_curve.closed, loop_curve.approximation.is_some());
    for join in curve_joins(&loop_curve) {
        let _ = writeln!(out,
            "loop join={} declared={} gap_mm={:.3e} tangent_angle_deg={:.6} ok={}",
            join.join,
            join.declared.name(),
            join.gap_mm,
            join.tangent_angle_deg,
            join.ok
        );
    }
    for tolerance in [0.05f64, 0.01, 0.001] {
        let sampled = sample_curve(&loop_curve, tolerance).expect("bounded loop samples");
        let _ = writeln!(out,
            "loop tolerance_mm={tolerance} polylines_segments={} probes={} achieved_error_mm={:.6} depth={} seam_gap_mm={:.3e}",
            sampled.segments, sampled.probes, sampled.achieved_error_mm, sampled.depth_reached, sampled.seam_gap_mm
        );
        assert!(sampled.achieved_error_mm <= tolerance + 1.0e-12);
    }
    // A tolerance that would exceed the sample cap fails instead of coarsening.
    match sample_curve(&loop_curve, 1.0e-12) {
        Ok(report) => { let _ = writeln!(out, "loop tolerance_mm=1e-12 unexpectedly_sampled segments={}", report.segments); },
        Err(error) => { let _ = writeln!(out, "loop tolerance_mm=1e-12 rejected: {error}"); },
    }

    // Periodic seam: the loop starts where its tangent is the profile direction (x).
    let seam = seam_report(&loop_curve, [1.0, 0.0, 0.0], 0.01).expect("seam report");
    let _ = writeln!(out,
        "seam start=(0,0) closed={} gap_mm={:.3e} tangent_angle_deg={:.6} profile_angle_deg={:.6} seam_clear={} crack_free={} crack_mm_if_dropped={:.6}",
        seam.closed,
        seam.seam_gap_mm,
        seam.seam_tangent_angle_deg,
        seam.profile_angle_deg,
        seam.seam_clear,
        seam.crack_free_polyline,
        seam.crack_mm_if_last_point_dropped
    );
    let arc_mid_tangent = derivative_segment(&loop_curve.pieces[1].kind, 0.5);
    let _ = writeln!(out,
        "seam candidate arc_midpoint=(13,3) profile_angle_deg={:.6} seam_clear={}",
        angle_deg(arc_mid_tangent, [1.0, 0.0, 0.0]),
        angle_deg(arc_mid_tangent, [1.0, 0.0, 0.0]) >= SEAM_PROFILE_MIN_ANGLE_DEG
    );

    // Rational quadratic vs cubic Bézier for an exact conic: radius 50 mm quarter arc.
    let radius = 50.0;
    let w = (PI / 4.0).cos();
    let rational = SegmentKind::RationalQuadratic {
        points: [[radius, 0.0, 0.0], [radius, radius, 0.0], [0.0, radius, 0.0]],
        weights: [1.0, w, 1.0],
    };
    let mut rational_error = 0.0f64;
    for step in 0..=400 {
        let t = step as f64 / 400.0;
        rational_error = rational_error.max((length(eval_segment(&rational, t)) - radius).abs());
    }
    let cubic = SegmentKind::CubicBezier {
        points: [
            [radius, 0.0, 0.0],
            [radius, radius * 4.0 / 3.0 * (PI / 8.0).tan(), 0.0],
            [radius * 4.0 / 3.0 * (PI / 8.0).tan(), radius, 0.0],
            [0.0, radius, 0.0],
        ],
    };
    let mut cubic_error = 0.0f64;
    for step in 0..=400 {
        let t = step as f64 / 400.0;
        cubic_error = cubic_error.max((length(eval_segment(&cubic, t)) - radius).abs());
    }
    let _ = writeln!(out,
        "conic radius_mm={radius} rational_quadratic_radius_error_mm={rational_error:.3e} cubic_bezier_radius_error_mm={cubic_error:.3e}"
    );

    // Singularity: a cubic Bézier whose first two control points coincide has |C'(0)| = 0.
    let cusp_curve = BoundedCurve {
        pieces: vec![CurvePiece {
            kind: SegmentKind::CubicBezier {
                points: [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0]],
            },
            continuity: Continuity::G1,
        }],
        closed: false,
        declared_singularities: Vec::new(),
        approximation: None,
    };
    let singularities = curve_singularities(&cusp_curve);
    let _ = writeln!(out,
        "cusp detected={} piece={} t={:.3} speed_mm={:.3e} declared={}",
        !singularities.is_empty(),
        singularities.first().map(|s| s.piece).unwrap_or(0),
        singularities.first().map(|s| s.t).unwrap_or(0.0),
        singularities.first().map(|s| s.speed_mm).unwrap_or(0.0),
        singularities.iter().all(|s| singularity_declared(&cusp_curve, s))
    );
    match sample_curve(&cusp_curve, 0.01) {
        Ok(_) => { let _ = writeln!(out, "cusp undeclared unexpectedly_sampled"); },
        Err(error) => { let _ = writeln!(out, "cusp undeclared rejected: {error}"); },
    }
    let declared_cusp = BoundedCurve {
        declared_singularities: singularities.iter().map(|s| (s.piece, s.t)).collect(),
        ..cusp_curve.clone()
    };
    match sample_curve(&declared_cusp, 0.01) {
        Ok(report) => { let _ = writeln!(out,
            "cusp declared sampled segments={} achieved_error_mm={:.6} depth={} declared_singularities={}",
            report.segments,
            report.achieved_error_mm,
            report.depth_reached,
            report.singularities.len()
        ); },
        Err(error) => { let _ = writeln!(out, "cusp declared rejected: {error}"); },
    }

    // Bounds: too many segments, too many control points.
    let long_curve = BoundedCurve {
        pieces: (0..(MAX_SEGMENTS + 1))
            .map(|_| CurvePiece {
                kind: SegmentKind::Line { p0: [0.0, 0.0, 0.0], p1: [1.0, 0.0, 0.0] },
                continuity: Continuity::G0,
            })
            .collect(),
        closed: false,
        declared_singularities: Vec::new(),
        approximation: None,
    };
    let _ = writeln!(out, "bound segments={} rejected={}", long_curve.pieces.len(), sample_curve(&long_curve, 0.1).is_err());
    let wide = SegmentKind::RationalQuadratic {
        points: [[0.0; 3]; 3],
        weights: [1.0, -1.0, 1.0],
    };
    let _ = writeln!(out, "bound negative_weight_rejected={}", validate_segment(&wide).is_err());

    // Surfaces: bicubic Bézier (exact, no label) adaptively sampled.
    let grid: [[P3; 4]; 4] = [
        [[0.0, 0.0, 0.0], [10.0, 0.0, 1.0], [20.0, 0.0, -1.0], [30.0, 0.0, 0.0]],
        [[0.0, 10.0, 2.0], [10.0, 10.0, 4.0], [20.0, 10.0, 1.0], [30.0, 10.0, 0.5]],
        [[0.0, 20.0, 0.0], [10.0, 20.0, 3.0], [20.0, 20.0, 2.0], [30.0, 20.0, -1.0]],
        [[0.0, 30.0, -1.0], [10.0, 30.0, 1.0], [20.0, 30.0, 3.0], [30.0, 30.0, 0.0]],
    ];
    let exact_patch = BoundedSurface {
        kind: SurfaceKind::BicubicBezier { grid },
        closed_u: false,
        poles: Vec::new(),
        approximation: None,
    };
    for tolerance in [0.05f64, 0.01] {
        let mesh = adaptive_sample_surface(&exact_patch, tolerance).expect("patch samples");
        let _ = writeln!(out,
            "surface {} tolerance_mm={tolerance} cells={} triangles={} achieved_error_mm={:.6} degenerate_triangles={} approximation_label={}",
            exact_patch.kind.name(),
            mesh.cells,
            mesh.triangles.len(),
            mesh.achieved_error_mm,
            mesh.degenerate_triangles,
            exact_patch.approximation.is_some()
        );
        assert!(mesh.achieved_error_mm <= tolerance + 1.0e-12);
        assert_eq!(mesh.degenerate_triangles, 0);
    }
    // A bilinear (ruled) patch is an exact surface, but a warped quad still has a real
    // triangulation sagitta: the sampler refines it like any other curved patch.
    let ruled = BoundedSurface {
        kind: SurfaceKind::Ruled {
            corners: [[0.0, 0.0, 0.0], [10.0, 0.0, 2.0], [0.0, 10.0, -1.0], [10.0, 10.0, 3.0]],
        },
        closed_u: false,
        poles: Vec::new(),
        approximation: None,
    };
    let ruled_mesh = adaptive_sample_surface(&ruled, 0.01).expect("ruled patch samples");
    let _ = writeln!(out,
        "surface {} tolerance_mm=0.01 cells={} triangles={} achieved_error_mm={:.3e}",
        ruled.kind.name(),
        ruled_mesh.cells,
        ruled_mesh.triangles.len(),
        ruled_mesh.achieved_error_mm
    );
    let fitted_patch = BoundedSurface {
        approximation: Some(Approximation { method: "bezier_fit_through_sections", tolerance_mm: 0.05 }),
        ..exact_patch.clone()
    };
    let _ = writeln!(out,
        "surface fitted approximation_label={} method={} tolerance_mm={}",
        fitted_patch.approximation.is_some(),
        fitted_patch.approximation.as_ref().map(|a| a.method).unwrap_or("none"),
        fitted_patch.approximation.as_ref().map(|a| a.tolerance_mm).unwrap_or(0.0)
    );

    // Pole: a sphere patch must declare its pole; a naive fixed diagonal emits
    // degenerate triangles, the pole-safe diagonal emits none.
    let undeclared_pole = BoundedSurface {
        kind: SurfaceKind::SpherePatch { center: [0.0, 0.0, 0.0], radius: 20.0 },
        closed_u: true,
        poles: Vec::new(),
        approximation: None,
    };
    match adaptive_sample_surface(&undeclared_pole, 0.05) {
        Ok(_) => { let _ = writeln!(out, "pole undeclared unexpectedly_sampled"); },
        Err(error) => { let _ = writeln!(out, "pole undeclared rejected: {error}"); },
    }
    let sphere_patch = BoundedSurface {
        poles: vec![(0.0, 0.0)],
        ..undeclared_pole.clone()
    };
    let mesh = adaptive_sample_surface(&sphere_patch, 0.05).expect("sphere patch samples");
    let _ = writeln!(out,
        "surface {} tolerance_mm=0.05 cells={} triangles={} pole_cells={} naive_fixed_diagonal_degenerate={} skipped_degenerate={} degenerate_triangles={} achieved_error_mm={:.6} u_seam_gap_mm={:.3e} u_seam_normal_angle_deg={:.6}",
        sphere_patch.kind.name(),
        mesh.cells,
        mesh.triangles.len(),
        mesh.pole_cells,
        mesh.naive_fixed_diagonal_degenerate,
        mesh.skipped_degenerate,
        mesh.degenerate_triangles,
        mesh.achieved_error_mm,
        mesh.seam_gap_mm,
        mesh.seam_normal_angle_deg
    );
    assert_eq!(mesh.degenerate_triangles, 0);
    assert!(mesh.naive_fixed_diagonal_degenerate > 0, "the naive split must show the pole hazard");
    assert!(mesh.seam_gap_mm <= 1.0e-9);
}

pub fn l03_report(out: &mut String) {
    out.push('\n');
    let _ = writeln!(out, "== L03 NURBS evaluation, trimming, sewing, continuity, solid conversion ==");
    let instant = Instant::now();

    // De Boor evaluation against De Casteljau for the same cubic, and the derivative
    // against central differences.
    let bezier_points = [
        [0.0, 0.0, 0.0],
        [3.0, 5.0, 1.0],
        [7.0, -2.0, 2.0],
        [10.0, 1.0, 0.0],
    ];
    let curve = NurbsCurve::interpolating_beziers(bezier_points.to_vec());
    let mut deboor_casteljau_delta = 0.0f64;
    let mut derivative_delta = 0.0f64;
    for step in 0..=64 {
        let u = step as f64 / 64.0;
        deboor_casteljau_delta =
            deboor_casteljau_delta.max(distance(curve.eval(u), de_casteljau(&bezier_points, u)));
        // Central difference in the interior; the clamped ends have no two-sided stencil.
        if step == 0 || step == 64 {
            continue;
        }
        let h = 1.0e-6;
        let finite = scale(sub(curve.eval(u + h), curve.eval(u - h)), 0.5 / h);
        derivative_delta = derivative_delta.max(distance(curve.derivative(u), finite));
    }
    let _ = writeln!(out,
        "nurbs de_boor_vs_de_casteljau_max_delta_mm={deboor_casteljau_delta:.3e} derivative_vs_finite_difference_max_delta_mm={derivative_delta:.3e}"
    );

    // Knot insertion must not change the curve.
    let refined = curve.insert_knot(0.375);
    let mut insertion_delta = 0.0f64;
    for step in 0..=100 {
        let u = step as f64 / 100.0;
        insertion_delta = insertion_delta.max(distance(curve.eval(u), refined.eval(u)));
    }
    let _ = writeln!(out,
        "nurbs knot_insertion control_points={}->{} max_curve_delta_mm={insertion_delta:.3e}",
        curve.control.len(),
        refined.control.len()
    );

    // Twisted blade: loft through 2, 3 and 5 sections, plus a quadratic u fit of 3.
    let _ = writeln!(out,
        "blade reference chord_mm={BLADE_CHORD_MM} camber_mm={BLADE_CAMBER_MM} span_mm={BLADE_SPAN_MM} twist_deg={BLADE_TWIST_DEG}"
    );
    let _ = writeln!(out, "blade section cubics_bezier_fit_error_mm={:.6}", blade_section_fit_error(0.0));
    for (sections, degree_u) in [(2usize, 1usize), (3, 1), (5, 1), (3, 2)] {
        let loft = blade_loft(sections, degree_u).expect("blade loft builds");
        let deviation = loft.max_deviation(&|u, v| blade_reference(u, v), 120, 120);
        let min_jacobian = surface_min_jacobian(&loft, 40);
        let _ = writeln!(out,
            "blade loft sections={sections} degree_u={degree_u} control_points={} measured_max_deviation_mm={deviation:.6} min_jacobian_mm2={min_jacobian:.6} fold_free={}",
            loft.control.iter().map(Vec::len).sum::<usize>(),
            min_jacobian > 0.0
        );
    }

    // Ergonomic shell: fitted bicubic and biquadratic patches against the analytic shell.
    let _ = writeln!(out,
        "shell reference extent_mm=[4,3,{SHELL_AMPLITUDE_MM}] thickness_mm={SHELL_THICKNESS_MM} approximation_label=fit_through_4x4_grid_points"
    );
    let biquadratic = fit_surface(&shell_reference, 2).expect("quadratic fit");
    let bicubic = fit_surface(&shell_reference, 3).expect("cubic fit");
    let _ = writeln!(out,
        "shell patch degree=2 control_points={} max_deviation_mm={:.6}",
        biquadratic.control.iter().map(Vec::len).sum::<usize>(),
        biquadratic.max_deviation(&shell_reference, 60, 60)
    );
    let _ = writeln!(out,
        "shell patch degree=3 control_points={} max_deviation_mm={:.6}",
        bicubic.control.iter().map(Vec::len).sum::<usize>(),
        bicubic.max_deviation(&shell_reference, 60, 60)
    );

    // Trim: a 128-edge circle in the parameter domain, area by mapped triangles.
    let trim_loop = trim_circle((0.5, 0.5), 0.3, 128);
    let center_normal = bicubic.normal(0.5, 0.5);
    let reference_area = reference_disk_area((0.5, 0.5), 0.3);
    let mut last_fan = (0.0, 0usize);
    for rings in [1usize, 8, 32, 128] {
        let (area, inverted, _) =
            trimmed_area(&trim_loop, &|u, v| bicubic.eval(u, v), center_normal, rings);
        let _ = writeln!(out,
            "trim edges={} rings={rings} inverted_triangles={inverted} area_mm2={area:.6} reference_area_mm2={reference_area:.6} relative_error={:.3e}",
            trim_loop.len(),
            (area - reference_area).abs() / reference_area
        );
        last_fan = (area, inverted);
    }
    let fitted_patch_area = patch_area(&bicubic, 512);
    let reference_patch = reference_patch_area(512);
    let _ = writeln!(out,
        "patch area_fitted_mm2={fitted_patch_area:.6} reference_mm2={reference_patch:.6} relative_error={:.3e}",
        (fitted_patch_area - reference_patch).abs() / reference_patch
    );
    let (area_on_reference, _, _) = trimmed_area(
        &trim_loop,
        &shell_reference,
        shell_reference_normal(0.5, 0.5),
        128,
    );
    let _ = writeln!(out,
        "trim loop_signed_area={:.6} orientation_positive={} area_on_reference_mapping_mm2={area_on_reference:.6} reference_mapping_relative_error={:.3e} highest_ring_inverted_triangles={}",
        loop_signed_area(&trim_loop),
        loop_signed_area(&trim_loop) > 0.0,
        (area_on_reference - reference_area).abs() / reference_area,
        last_fan.1
    );
    let figure_eight: Vec<(f64, f64)> = (0..64)
        .map(|k| {
            let theta = 2.0 * PI * k as f64 / 64.0;
            (0.5 + 0.3 * theta.cos(), 0.5 + 0.3 * (2.0 * theta).sin())
        })
        .collect();
    match trim_loop_self_intersection(&figure_eight) {
        Ok(Some((i, j))) => { let _ = writeln!(out, "trim self_intersecting_loop rejected: edges {i} and {j} cross"); },
        Ok(None) => { let _ = writeln!(out, "trim self_intersecting_loop unexpectedly accepted"); },
        Err(error) => { let _ = writeln!(out, "trim self_intersecting_loop rejected: {error}"); },
    }
    let _ = writeln!(out,
        "trim circle_loop_self_intersection={}",
        matches!(trim_loop_self_intersection(&trim_loop), Ok(None))
    );

    // Continuity between two patches sharing the u = 1 / u = 0 edge.
    let left = fit_surface(&|u, v| shell_reference(0.5 * u, v), 3).expect("left patch");
    let right = fit_surface(&|u, v| shell_reference(0.5 + 0.5 * u, v), 3).expect("right patch");
    let natural = edge_continuity(&left, 1.0, &right, 0.0, 16);
    let _ = writeln!(out,
        "continuity fitted_pair max_gap_mm={:.6} max_normal_angle_deg={:.6} max_curvature_jump_per_mm={:.6} max_curvature_relative={:.4} g1_ok={}",
        natural.max_gap_mm,
        natural.max_normal_angle_deg,
        natural.max_curvature_jump_per_mm,
        natural.max_curvature_relative,
        natural.g1_ok
    );
    // G1 forced: the second patch's first two control columns continue the first patch's
    // inward tangent direction at half scale, so the normals align but curvature does not.
    let mut forced = right.clone();
    for j in 0..4 {
        let edge = left.control[j][3];
        let inward = sub(left.control[j][3], left.control[j][2]);
        forced.control[j][0] = edge;
        forced.control[j][1] = add(edge, scale(inward, 0.5));
    }
    let g1 = edge_continuity(&left, 1.0, &forced, 0.0, 16);
    let _ = writeln!(out,
        "continuity g1_forced max_gap_mm={:.6} max_normal_angle_deg={:.6} max_curvature_jump_per_mm={:.6} max_curvature_relative={:.4} g1_ok={}",
        g1.max_gap_mm,
        g1.max_normal_angle_deg,
        g1.max_curvature_jump_per_mm,
        g1.max_curvature_relative,
        g1.g1_ok
    );
    // G0 only: the inward tangent is rotated by 6 degrees about the edge direction.
    let mut g0_only = right.clone();
    for j in 0..4 {
        let edge = left.control[j][3];
        let inward = sub(left.control[j][3], left.control[j][2]);
        let axis = unit(sub(left.control[3][3], left.control[0][3]));
        let angle = 6.0f64.to_radians();
        let rotated = add(
            add(scale(inward, angle.cos()), scale(cross(axis, inward), angle.sin())),
            scale(axis, dot(axis, inward) * (1.0 - angle.cos())),
        );
        g0_only.control[j][0] = edge;
        g0_only.control[j][1] = add(edge, scale(rotated, 0.5));
    }
    let g0 = edge_continuity(&left, 1.0, &g0_only, 0.0, 16);
    let _ = writeln!(out,
        "continuity g0_only max_gap_mm={:.6} max_normal_angle_deg={:.6} g1_ok={}",
        g0.max_gap_mm, g0.max_normal_angle_deg, g0.g1_ok
    );

    // Shell solid: sew six faces into a closed shell and compute the volume.
    let shell_outer = fit_surface(&shell_reference, 3).expect("outer fit");
    let shell_inner = fit_surface(&shell_inner_reference, 3).expect("inner fit");
    let faces = shell_solid_faces(
        &|u, v| shell_outer.eval(u, v),
        &|u, v| shell_inner.eval(u, v),
        24,
        [true, true, true, true],
    );
    let sewn = sew(&faces, SEW_TOLERANCE_MM);
    let volume = signed_volume(&faces).abs();
    let reference_faces = shell_solid_faces(&shell_reference, &shell_inner_reference, 64, [true, true, true, true]);
    let reference_volume = signed_volume(&reference_faces).abs();
    let degenerate = count_degenerate_triangles(&faces);
    let _ = writeln!(out,
        "sew closed_shell faces={} paired_edges={} free_edges={} non_manifold_edges={} inconsistent_edges={} degenerate_triangles={} volume_mm3={volume:.6} reference_volume_mm3={reference_volume:.6} volume_relative_error={:.3e} valid_solid={}",
        sewn.faces,
        sewn.paired_edges,
        sewn.free_edges.len(),
        sewn.non_manifold_edges,
        sewn.inconsistent_edges,
        degenerate,
        (volume - reference_volume).abs() / reference_volume,
        sewn.free_edges.is_empty() && sewn.inconsistent_edges == 0 && degenerate == 0 && volume > 0.0
    );
    let open_faces = shell_solid_faces(
        &|u, v| shell_outer.eval(u, v),
        &|u, v| shell_inner.eval(u, v),
        24,
        [true, false, true, true],
    );
    let open_sewn = sew(&open_faces, SEW_TOLERANCE_MM);
    let _ = writeln!(out,
        "sew missing_wall faces={} paired_edges={} free_edges={} first_free={}",
        open_sewn.faces,
        open_sewn.paired_edges,
        open_sewn.free_edges.len(),
        open_sewn.free_edges.first().cloned().unwrap_or_else(|| "none".to_owned())
    );
    match validate_nurbs_chain(16, 128) {
        Ok(()) => { let _ = writeln!(out, "chain surfaces=16 trimmed_edges=128 accepted"); },
        Err(error) => { let _ = writeln!(out, "chain surfaces=16 trimmed_edges=128 rejected: {error}"); },
    }
    match validate_nurbs_chain(17, 128) {
        Ok(()) => { let _ = writeln!(out, "chain surfaces=17 unexpectedly_accepted"); },
        Err(error) => { let _ = writeln!(out, "chain surfaces=17 rejected: {error}"); },
    }
    let _ = writeln!(out, "l03_measured_in_ms={}", instant.elapsed().as_millis());
}

pub fn l04_report(out: &mut String) {
    out.push('\n');
    let _ = writeln!(out, "== L04 bounded implicit field and gyroid ==");
    let instant = Instant::now();
    let k = 2.0 * PI / GYROID_WAVELENGTH_MM;
    let sheet = gyroid_sheet(k, GYROID_THRESHOLD);
    let raw_sheet = gyroid_sheet(k, 0.0);
    let (nodes, depth) = sheet.validate().expect("gyroid sheet is within the field bounds");
    let _ = writeln!(out,
        "field gyroid_sheet wave_length_mm={GYROID_WAVELENGTH_MM} threshold={GYROID_THRESHOLD} ast_nodes={nodes} ast_depth={depth} js_bridge_calls=0 evaluator=native_tree_walk"
    );
    // Every node of the restricted tree evaluates natively.
    let coverage = field_max(
        field_min(
            Field::Div(Box::new(field_constant(1.0)), Box::new(field_add(field_var(0), field_constant(1.0)))),
            field_constant(0.5),
        ),
        Field::Neg(Box::new(field_var(2))),
    );
    let _ = writeln!(out,
        "field node_coverage div_min_max_neg_at_point_1_2_3={:.6} nodes={}",
        coverage.eval([1.0, 2.0, 3.0]),
        coverage.node_count()
    );
    // A tree beyond the node bound is rejected before evaluation.
    let mut deep = field_constant(0.0);
    for _ in 0..MAX_FIELD_NODES {
        deep = field_add(deep, field_constant(1.0));
    }
    let _ = writeln!(out, "field oversized_tree_rejected={}", deep.validate().is_err());
    let reference_solid = gyroid_solid(k, GYROID_THRESHOLD, GYROID_CUBE_MM, 2.0);
    let (solid_nodes, solid_depth) = reference_solid.validate().expect("gyroid solid is bounded");
    let _ = writeln!(out,
        "field gyroid_solid ast_nodes={solid_nodes} ast_depth={solid_depth} cube_mm={GYROID_CUBE_MM} wall_rule=abs(F)<=threshold"
    );

    let origin = [-3.0, -3.0, -3.0];
    // Box faces sit off the grid planes: a margin aligned with the cell size would put
    // grid corners exactly on the level set and collapse triangles.
    let margin_for = |cell: f64| 2.0 + 0.25 * cell;

    let mean = |values: &[f64]| -> f64 {
        if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
    };
    let probe_n = ((GYROID_CUBE_MM + 6.0) / 1.0f64).round() as usize;

    for cell in [2.0f64, 1.0, 0.5] {
        let n = ((GYROID_CUBE_MM + 6.0) / cell).round() as usize;
        let margin = margin_for(cell);
        let solid = gyroid_solid(k, GYROID_THRESHOLD, GYROID_CUBE_MM, margin);
        let started = Instant::now();
        let mesh = extract_isosurface(&solid, origin, cell, n).expect("grid is within bounds");
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let topology = mesh_topology(&mesh.vertices, &mesh.triangles);
        let mesh_bytes = mesh.vertices.len() * std::mem::size_of::<P3>()
            + mesh.triangles.len() * std::mem::size_of::<[usize; 3]>();
        let map_bytes = mesh.vertex_map_entries * 40;
        let total_mib = (mesh.grid_bytes + mesh_bytes + map_bytes) as f64 / (1024.0 * 1024.0);
        let _ = writeln!(out,
            "field cell_mm={cell} grid_corners={} cells={} tetrahedra={} corner_evaluations={} extracted_in_ms={elapsed_ms:.1} vertices={} triangles={} edges={} degenerate_skipped={} boundary_edges={} non_manifold_edges={} inconsistent_edges={} degenerate_triangles={} watertight={} grid_mib={:.2} mesh_mib={:.2} total_mib={:.2}",
            mesh.corner_evaluations,
            mesh.cells,
            mesh.tetrahedra,
            mesh.corner_evaluations,
            topology.vertices,
            topology.triangles,
            topology.edges,
            mesh.degenerate_skipped,
            topology.boundary_edges,
            topology.non_manifold_edges,
            topology.inconsistent_edges,
            topology.degenerate_triangles,
            topology.boundary_edges == 0
                && topology.non_manifold_edges == 0
                && topology.inconsistent_edges == 0
                && topology.degenerate_triangles == 0,
            mesh.grid_bytes as f64 / (1024.0 * 1024.0),
            mesh_bytes as f64 / (1024.0 * 1024.0),
            total_mib
        );
        assert_eq!(topology.boundary_edges, 0);
        assert_eq!(topology.non_manifold_edges, 0);
        assert_eq!(topology.inconsistent_edges, 0);
        assert_eq!(topology.degenerate_triangles, 0);

        let probes = collect_thickness_probes(&mesh, &solid, &raw_sheet, margin, THICKNESS_RAY_CAP);
        let declared_mean = mean(&probes.iter().map(|p| p.declared_mm).collect::<Vec<_>>());
        let field_mean = mean(&probes.iter().map(|p| p.field_mm).collect::<Vec<_>>());
        let mut mesh_values = Vec::new();
        let mut relative_errors = Vec::new();
        for probe in &probes {
            if let Some(thickness) =
                mesh_thickness(&mesh.vertices, &mesh.triangles, probe.point, probe.normal, 4.0)
            {
                mesh_values.push(thickness);
                relative_errors.push((thickness - probe.field_mm).abs() / probe.field_mm.max(1.0e-9));
            }
        }
        let mesh_mean = mean(&mesh_values);
        let _ = writeln!(out,
            "field cell_mm={cell} thickness_declared_mm={declared_mean:.4} field_measured_mm={field_mean:.4} mesh_measured_mm={mesh_mean:.4} probes={} mesh_hits={} declared_vs_field_relative_error={:.3} mean_relative_error_vs_field={:.4} max_relative_error_vs_field={:.4} mesh_vs_declared_relative_error={:.3} wall_within_10_percent={}",
            probes.len(),
            mesh_values.len(),
            (field_mean - declared_mean).abs() / declared_mean.max(1.0e-9),
            mean(&relative_errors),
            relative_errors.iter().copied().fold(0.0f64, f64::max),
            (mesh_mean - declared_mean).abs() / declared_mean.max(1.0e-9),
            (mesh_mean - declared_mean).abs() / declared_mean.max(1.0e-9) <= 0.10
        );
    }

    // Determinism: the same grid and the same tree must produce the same bytes.
    let determinism_solid = gyroid_solid(k, GYROID_THRESHOLD, GYROID_CUBE_MM, margin_for(1.0));
    let first = extract_isosurface(&determinism_solid, origin, 1.0, probe_n).expect("determinism grid");
    let second = extract_isosurface(&determinism_solid, origin, 1.0, probe_n).expect("determinism grid");
    let vertex_bytes = |mesh: &ImplicitMesh| -> Vec<f64> {
        mesh.vertices.iter().flat_map(|p| p.iter().copied()).collect()
    };
    let index_bytes = |mesh: &ImplicitMesh| -> Vec<usize> {
        mesh.triangles.iter().flat_map(|t| t.iter().copied()).collect()
    };
    let _ = writeln!(out,
        "field determinism repeated_runs_equal={} vertex_hash={:016x} triangle_hash={:016x}",
        fnv1a_f64(&vertex_bytes(&first)) == fnv1a_f64(&vertex_bytes(&second))
            && fnv1a_usize(&index_bytes(&first)) == fnv1a_usize(&index_bytes(&second)),
        fnv1a_f64(&vertex_bytes(&first)),
        fnv1a_usize(&index_bytes(&first))
    );

    // Memory projection from the measured 1 mm run: the grid is linear in cells, the
    // mesh in triangles.
    let measured_grid = first.grid_bytes as f64 / (1024.0 * 1024.0);
    let measured_mesh =
        (first.vertices.len() * 24 + first.triangles.len() * 24) as f64 / (1024.0 * 1024.0);
    for projected_cell in [0.5f64, 0.25] {
        let cells = (GYROID_CUBE_MM / projected_cell).powi(3);
        let grid = measured_grid * (1.0 / projected_cell).powi(3);
        let mesh = measured_mesh * (1.0 / projected_cell).powi(2);
        let _ = writeln!(out,
            "field projection cell_mm={projected_cell} cells={cells:.0} projected_grid_mib={grid:.1} projected_mesh_mib={mesh:.1} projected_total_mib={:.1} within_512_mib={}",
            grid + mesh,
            grid + mesh <= 512.0
        );
    }
    let bound_cell = GYROID_CUBE_MM / (MAX_GRID_CELLS as f64).cbrt();
    let _ = writeln!(out,
        "field bound cells={MAX_GRID_CELLS} extent_bound_mm={MAX_FIELD_EXTENT_MM} cell_at_cell_cap_mm={bound_cell:.3} process_peak_rss_mib={:.1} measured_in_ms={}",
        process_peak_rss_mib(),
        instant.elapsed().as_millis()
    );
}

pub fn l05_report(out: &mut String) {
    out.push('\n');
    let _ = writeln!(out, "== L05 safe mesh construction from vertices and faces ==");
    // Reference pair: the two frozen fixtures when available, inline otherwise.
    let (closed, closed_source) = match load_fixture_stl("closed_cube.stl") {
        Some(mesh) => (mesh, "fixtures/procedural/closed_cube.stl"),
        None => (inline_cube(), "inline_cube"),
    };
    let closed_validation = validate_mesh(&closed);
    let _ = writeln!(out, "mesh closed_cube source={closed_source}");
    print_mesh_validation(out, "closed_cube", &closed_validation);
    assert_eq!(closed_validation.faces, 12);
    assert_eq!(closed_validation.edges, 18);
    assert_eq!(closed_validation.boundary_edges, 0);
    assert_eq!(closed_validation.classification, "closed");
    assert!((closed_validation.volume_mm3 - 8000.0).abs() < 1.0e-6);

    let (damaged, damaged_source) = match load_fixture_stl("damaged_open.stl") {
        Some(mesh) => (mesh, "fixtures/procedural/damaged_open.stl"),
        None => (damaged_cube(), "inline_damaged_cube"),
    };
    let damaged_validation = validate_mesh(&damaged);
    let _ = writeln!(out, "mesh damaged_open source={damaged_source}");
    print_mesh_validation(out, "damaged_open", &damaged_validation);
    assert_eq!(damaged_validation.classification, "open");
    assert_eq!(damaged_validation.faces, 12);
    assert_eq!(damaged_validation.edges, 19);
    assert_eq!(damaged_validation.boundary_edges, 4);
    assert_eq!(damaged_validation.non_manifold_edges, 1);
    assert_eq!(damaged_validation.degenerate_faces.len(), 1);
    assert!(damaged_validation.errors.iter().any(|error| error.contains("degenerate")));

    // Rejections that must name the offending face, index or bound.
    let mut out_of_range = inline_cube();
    out_of_range.faces[3] = [0, 1, 99];
    let out_of_range_validation = validate_mesh(&out_of_range);
    print_mesh_validation(out, "out_of_range_index", &out_of_range_validation);
    assert_eq!(out_of_range_validation.classification, "rejected");

    let mut non_finite = inline_cube();
    non_finite.vertices[4] = [f64::NAN, 0.0, 0.0];
    let non_finite_validation = validate_mesh(&non_finite);
    print_mesh_validation(out, "non_finite_vertex", &non_finite_validation);

    let mut flipped = inline_cube();
    flipped.faces[2] = [flipped.faces[2][0], flipped.faces[2][2], flipped.faces[2][1]];
    let flipped_validation = validate_mesh(&flipped);
    print_mesh_validation(out, "flipped_face", &flipped_validation);
    assert!(flipped_validation.inconsistent_edges > 0);

    let mut crossing = inline_cube();
    // Push one facet through the opposite side of the cube.
    let base = crossing.vertices.len();
    crossing.vertices.push([5.0, 5.0, -5.0]);
    crossing.vertices.push([15.0, 5.0, 25.0]);
    crossing.vertices.push([5.0, 15.0, 25.0]);
    crossing.faces.push([base, base + 1, base + 2]);
    let crossing_validation = validate_mesh(&crossing);
    print_mesh_validation(out, "self_intersecting_face", &crossing_validation);
    assert!(crossing_validation.self_intersections > 0);

    // Resource bounds: one vertex and one face over the limit are rejected before work.
    let over = IndexedMesh {
        vertices: vec![[0.0, 0.0, 0.0]; MAX_MESH_VERTICES + 1],
        faces: Vec::new(),
    };
    let over_validation = validate_mesh(&over);
    let _ = writeln!(out,
        "mesh resource_bound vertices={} rejected={} first_error={}",
        over.vertices.len(),
        over_validation.classification == "rejected",
        over_validation.errors.first().cloned().unwrap_or_default()
    );
    let over_faces = IndexedMesh {
        vertices: vec![[0.0, 0.0, 0.0]; 3],
        faces: vec![[0, 1, 2]; MAX_MESH_FACES + 1],
    };
    let over_faces_validation = validate_mesh(&over_faces);
    let _ = writeln!(out,
        "mesh resource_bound faces={} rejected={} first_error={}",
        over_faces.faces.len(),
        over_faces_validation.classification == "rejected",
        over_faces_validation.errors.first().cloned().unwrap_or_default()
    );

    // Validation cost at the practical bound: 250 000 vertices, 498 002 triangles.
    let big = grid_mesh(500);
    let big_validation = validate_mesh(&big);
    let _ = writeln!(out,
        "mesh large vertices={} faces={} edges={} boundary_edges={} non_manifold_edges={} inconsistent_edges={} duplicate_vertices={} classification={} validated_in_ms={:.1} under_2s={} self_intersection_report={}",
        big_validation.vertices,
        big_validation.faces,
        big_validation.edges,
        big_validation.boundary_edges,
        big_validation.non_manifold_edges,
        big_validation.inconsistent_edges,
        big_validation.duplicate_vertex_groups,
        big_validation.classification,
        big_validation.elapsed_ms,
        big_validation.elapsed_ms < 2000.0,
        if big.faces.len() <= MESH_SELF_INTERSECTION_FACE_CAP { "run" } else { "skipped above the face cap" }
    );
    assert_eq!(big_validation.classification, "open");

    // Exchange limits: printed as the policy the prototype would enforce.
    let _ = writeln!(out, "mesh_exchange stl triangles_only=true name=false units=assumed_mm topology=false float32_significant_digits=7 deflection_mm=0.025 angular_rad=0.1");
    let _ = writeln!(out, "mesh_exchange step from_mesh=refused reason=triangles_are_not_exact_surfaces");
    let _ = writeln!(out, "mesh_exchange threemf objects=separate plate_transform=true geometry=triangles_only");
    let _ = writeln!(out, "mesh_exchange mesh_to_brep=silent_conversion_forbidden open_mesh_never_reported_as_solid=true");
}

pub fn print_mesh_validation(out: &mut String, label: &str, validation: &MeshValidation) {
    let _ = writeln!(out,
        "mesh {label} vertices={} unique_vertices={} faces={} edges={} boundary_edges={} non_manifold_edges={} inconsistent_edges={} degenerate_faces={} duplicate_vertices={} self_intersection_pairs_tested={} self_intersections={} classification={} volume_mm3={:.3} validated_in_ms={:.3} errors={}",
        validation.vertices,
        validation.unique_vertices,
        validation.faces,
        validation.edges,
        validation.boundary_edges,
        validation.non_manifold_edges,
        validation.inconsistent_edges,
        validation.degenerate_faces.len(),
        validation.duplicate_vertex_groups,
        validation.self_intersection_pairs_tested,
        validation.self_intersections,
        validation.classification,
        validation.volume_mm3,
        validation.elapsed_ms,
        validation.errors.len()
    );
    if !validation.merge_hint.is_empty() {
        let _ = writeln!(out, "mesh {label} merge_hint: {}", validation.merge_hint);
    }
    for error in validation.errors.iter().take(4) {
        let _ = writeln!(out, "mesh {label} error: {error}");
    }
}

/// Run every prototype and render the measurement report.
///
/// Two runs agree in every line except timings and peak RSS.
pub fn report() -> String {
    let mut out = String::new();
    l02_report(&mut out);
    l03_report(&mut out);
    l04_report(&mut out);
    l05_report(&mut out);
    out
}
