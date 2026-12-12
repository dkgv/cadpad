//! The free motion a placement leaves, and how it is sampled.
//!
//! A placement stores mates, not a pose: the mates remove some motions of the
//! part and leave others (`Freedom::Slide`, `Spin`, `Helix`). The pose the
//! placement is at now is one point of that free motion. The *reference
//! pose* is the solver's representative pose (the middle of every bounded
//! slide); free-motion values (a slide in mm, a helix advance in mm, a spin
//! in degrees) are measured from it, in the world frame. Requirement pins
//! and reported worst positions use these values.
//!
//! # Sampling density
//!
//! A claim is judged at every sampled position, so the density decides which
//! gaps can be missed. The rules, all deterministic:
//!
//! * **Helix** (threads): 32 positions per turn, i.e. an advance of
//!   `lead / 32` (1.25 mm lead: 0.039 mm). A thread profile is one lead
//!   long; 32 samples put at least 15 on each flank and crest, so a flank
//!   clearance (the only feature a thread has) is never stepped over, and
//!   the tessellation (a facet is 1/48 turn or finer) varies slower than
//!   that. Meshed threads are helically symmetric, so what changes along
//!   the helix is where the nut meets the ends of the screw, resolved at
//!   the same step.
//! * **Slide**: 0.1 mm, finer than the 0.2 mm tolerance mates are fitted to
//!   and than any printed feature (layer heights are 0.1 mm and up).
//! * **Spin**: the angle at which the farthest vertex of the part moves
//!   0.1 mm (`0.1 / r_max`): the same arc step as a slide.
//!
//! An unbounded range is limited to the two parts' diagonals either way
//! from the reference pose (beyond that they cannot touch). The density is
//! never loosened: the positions of a claim are the product of every free
//! parameter that can change the relative geometry, and when that product is
//! over [`MAX_SAMPLES`] the claim is not judged (`cannot_verify`, asking for
//! a pin) rather than judged on a coarser grid. A spin is dropped only when
//! the part is provably symmetric about its axis (its surface posed at two
//! odd angles coincides with itself), and the description says so.
use crate::mates::measure::{
    HEAVY_MESH_TRIANGLES, OverlapTracker, PreparedMesh, surface_deviation_capped,
};
use crate::mates::types::{Candidate, Feature, Freedom, Mesh, Pose};
use crate::placements::assembly::{Fixed, PlacedPartner, solutions};
use crate::placements::hint::{HintFrame, nearest_to_hint};
use crate::placements::signature::{PartFrame, Resolved, matches, resolve};
use crate::placements::{Anchor, FeatureKey, MateKind, PartGeometry, Placement};
use crate::requirements::ir::Pin;
use crate::requirements::placed::world::PlacementWorld;
use glam::{DQuat, DVec3};
use std::f64::consts::TAU;
use std::sync::Arc;

/// Most positions evaluated for one claim.
pub const MAX_SAMPLES: usize = 6000;
/// Positions per thread turn.
pub const HELIX_SAMPLES_PER_TURN: f64 = 32.0;
/// Step of a slide, and arc step of a spin (mm).
pub const ARC_STEP_MM: f64 = 0.1;

/// What a placement leaves free.
#[derive(Clone, Debug)]
pub struct Motion {
    /// The solver's representative pose; free-motion values are from here.
    pub reference: Pose,
    pub freedoms: Vec<Freedom>,
    /// Play: freedoms stopped by the fixed side both ways (see
    /// [`hold_play`]), with their ranges. Not swept: judged at `reference`.
    pub play: Vec<Freedom>,
}

fn index_of(key: &FeatureKey, g: &PartGeometry) -> Result<usize, String> {
    if let Some(i) = g.index_of(&key.id)
        && matches(&key.signature, &g.signatures[i])
    {
        return Ok(i);
    }
    if let Some(id) = &key.identity {
        match &crate::placements::identity::reidentify(&[id.clone()], g)[0] {
            crate::placements::identity::Reidentified::Unique { index } => return Ok(*index),
            crate::placements::identity::Reidentified::Ambiguous { candidates, .. }
                if !candidates.is_empty() =>
            {
                return Ok(candidates[0]);
            }
            crate::placements::identity::Reidentified::Missing { reason } => {
                return Err(reason.clone());
            }
            _ => {}
        }
    }
    match resolve(&key.signature, &g.signatures) {
        Resolved::Unique(i) => Ok(i),
        Resolved::Ambiguous(hits) => Ok(hits[0]),
        Resolved::Missing => Err("a stored mate feature is not in the part any more".to_string()),
    }
}

/// The free motion of `placement` (`None` for a ground placement), found by
/// solving its stored mates again and taking the solution family the placed
/// pose lies on.
pub fn motion_of(world: &PlacementWorld, placement: &Placement) -> Result<Option<Motion>, String> {
    let Anchor::Mated { partners } = &placement.anchor else {
        return Ok(None);
    };
    let world_pose = world.pose(&placement.instance)?;
    let moving = world.geometry(placement).ok_or_else(|| {
        format!(
            "the geometry of {} could not be read",
            placement.part.last_path
        )
    })?;
    let mut owners: Vec<(Arc<PartGeometry>, crate::mates::types::Pose, &str)> = Vec::new();
    for partner in partners {
        let owner = world
            .find(&partner.instance)
            .ok_or_else(|| format!("{} is not placed", partner.instance))?;
        let geometry = world
            .geometry(owner)
            .ok_or_else(|| format!("the geometry of {} could not be read", owner.part.last_path))?;
        owners.push((geometry, world.pose(&partner.instance)?, &partner.instance));
    }
    let mut placed = Vec::new();
    for (partner, (geometry, pose, instance)) in partners.iter().zip(&owners) {
        let mut mates = Vec::new();
        for m in &partner.mates {
            mates.push((
                m.kind,
                index_of(&m.moving, &moving)?,
                index_of(&m.fixed, geometry)?,
            ));
        }
        placed.push(PlacedPartner {
            instance,
            pose: *pose,
            geometry,
            mates,
        });
    }
    let fixed = Fixed::new(&moving, &placed);
    let candidates = solutions(&moving, &fixed, &placed)?;
    let local = HintFrame::of(&moving.mesh);
    let target = local.posed(&world_pose);
    let diagonal = PartFrame::of(&moving.mesh).diagonal;
    let mut best: Option<(f64, &Candidate)> = None;
    for c in &candidates {
        let (_, cost) = nearest_to_hint(c, &local, &target, diagonal, &|_| 0.0);
        if best.is_none_or(|(b, _)| cost < b) {
            best = Some((cost, c));
        }
    }
    let Some((cost, c)) = best else {
        return Err("the stored mates have no solution".to_string());
    };
    if cost > (1e-3 * diagonal).max(0.05) {
        return Err(format!(
            "the placed pose of {} is {cost:.2} mm off the free motion of its stored mates",
            placement.instance
        ));
    }
    let mut freedoms = c.free.clone();
    // A slide with no range is no freedom.
    freedoms.retain(|f| match f {
        Freedom::Slide {
            range: Some([lo, hi]),
            ..
        } => (hi - lo).abs() > 1e-6,
        _ => true,
    });
    let mut motion = Motion {
        reference: c.pose,
        freedoms,
        play: Vec::new(),
    };
    // A part held by its partners has play, as when it was placed.
    // Skipped on a heavy assembly: the exact 0.1 mm walk builds an overlap
    // tracker over every triangle, which is what closed the app. Without
    // it the part is simply judged along its whole free motion.
    let heavy = moving.mesh.triangles.len() + fixed.mesh.triangles.len() >= HEAVY_MESH_TRIANGLES;
    if !heavy
        && !motion.freedoms.is_empty()
        && let (Ok(m), Ok(f)) = (
            PreparedMesh::new(&moving.mesh),
            PreparedMesh::new(&fixed.mesh),
        )
        && m.is_closed()
        && f.is_closed()
    {
        hold_play(
            &mut motion,
            &moving.mesh,
            &m,
            &f,
            crate::placements::assembly::MAX_OVERLAP,
        );
    }
    Ok(Some(motion))
}

/// Find the freedoms that are only play: a part held in a pocket (a hex nut
/// in a hex recess) can shift and turn a little before it meets the walls,
/// but that is not a motion of the design. From the reference pose each
/// slide and each free spin is followed both ways at its justified step
/// ([`ARC_STEP_MM`], at the farthest vertex for a spin), up to one step past
/// the end of its range (half a turn for an unbounded spin). A freedom
/// stopped by the fixed side both ways (overlap deeper than `max_overlap`)
/// is play: it moves to `motion.play` with the range it has before it
/// touches, and the claim is judged at the reference pose, the centred seat,
/// for it. Every other freedom stays free and is swept. Nothing is play
/// when the reference pose itself overlaps. Helices (threads) are never
/// play.
pub fn hold_play(
    motion: &mut Motion,
    moving_mesh: &Mesh,
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    max_overlap: f64,
) {
    hold_play_until(motion, moving_mesh, moving, fixed, max_overlap, &|| false);
}

pub(crate) fn hold_play_until(
    motion: &mut Motion,
    moving_mesh: &Mesh,
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    max_overlap: f64,
    cancelled: &dyn Fn() -> bool,
) {
    if cancelled()
        || !motion.freedoms.iter().any(|free| {
            matches!(
                free,
                Freedom::Slide { range: Some(_), .. } | Freedom::Spin { range: None, .. }
            )
        })
    {
        return;
    }
    use crate::mates::measure::overlap_depth;
    let depth = |pose: &Pose| overlap_depth(moving, pose, fixed, &Pose::IDENTITY).ok();
    if depth(&motion.reference).is_none_or(|d| d > max_overlap) {
        return;
    }
    let reference = motion.reference;
    // How far `at` can go each way before overlapping, if it is stopped
    // within `limit` (+ one step) both ways. Each way is one walk, measured
    // with a tracker: probes along it reuse what earlier ones proved.
    // `mm_per_param` turns the tracker's point-motion budget into this
    // freedom's parameter (1 for a slide in mm, the part's radius for a spin).
    let stopped = |at: &dyn Fn(f64) -> Pose,
                   step: f64,
                   limit: [f64; 2],
                   mm_per_param: f64|
     -> Option<[f64; 2]> {
        let reach = |sign: f64, limit: f64| -> Option<f64> {
            // Open meshes cannot be judged: stopped at once, as when
            // `overlap_depth` errs.
            let Some(mut tracker) = OverlapTracker::new(moving, fixed) else {
                return Some(0.0);
            };
            let mut t = 0.0;
            loop {
                let next = t + step;
                // A little past the end, so a wall right at it still counts.
                if cancelled() || next > limit + step * 1.5 {
                    return None;
                }
                let pose = at(sign * next);
                let depth = tracker.depth_up_to(&pose, &Pose::IDENTITY, max_overlap, cancelled);
                if depth > max_overlap {
                    return Some(t);
                }
                t = next;
                // Clear, and the samples cannot meet for `room` more. The
                // poses in between are clear too, so the grid point where
                // the wall starts is unchanged. In contact, room is 0 and
                // the walk stays on the 0.1 mm step.
                if depth == 0.0 {
                    let room = tracker.slide_room() / mm_per_param.max(1e-9);
                    // One step of margin: the tracker's bound is strict, and
                    // the next probe has to land inside what was proved.
                    let usable = room - step;
                    if t + usable >= limit + step * 1.5 {
                        return None;
                    }
                    let steps = ((usable - step) / step).floor().max(0.0);
                    let max_steps = ((limit + step * 1.5 - (t + step)) / step).floor().max(0.0);
                    let steps = steps.min(max_steps);
                    if steps >= 1.0 {
                        t += step * steps;
                    }
                }
            }
        };
        Some([-reach(-1.0, limit[0])?, reach(1.0, limit[1])?])
    };
    let mut kept = Vec::new();
    for free in std::mem::take(&mut motion.freedoms) {
        let held = match &free {
            Freedom::Slide {
                direction,
                range: Some([lo, hi]),
            } => {
                let w = DVec3::from_array(*direction).normalize();
                let at = |t: f64| Pose::new(DQuat::IDENTITY, w * t).then_after(&reference);
                stopped(&at, ARC_STEP_MM, [(-lo).max(0.0), hi.max(0.0)], 1.0).map(|range| {
                    Freedom::Slide {
                        direction: *direction,
                        range: Some(range),
                    }
                })
            }
            Freedom::Spin {
                axis_point,
                axis,
                range: None,
            } => {
                let (c, u) = (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                );
                let radius = max_radius(moving_mesh, &reference, c, u).max(1e-3);
                let step = ARC_STEP_MM / radius;
                let half = std::f64::consts::PI - step;
                let at = |a: f64| spin(c, u, a).then_after(&reference);
                stopped(&at, step, [half, half], radius).map(|range| Freedom::Spin {
                    axis_point: *axis_point,
                    axis: *axis,
                    range: Some(range),
                })
            }
            _ => None,
        };
        match held {
            Some(play) => motion.play.push(play),
            None => kept.push(free),
        }
    }
    motion.freedoms = kept;
}

/// Plain words for the play of a held part.
fn play_text(play: &[Freedom]) -> String {
    play.iter()
        .map(|f| match f {
            Freedom::Slide {
                range: Some([lo, hi]),
                ..
            } => format!("slides {lo:+.2}..{hi:+.2} mm"),
            Freedom::Spin {
                range: Some([lo, hi]),
                ..
            } => format!("turns {:+.1}..{:+.1} deg", lo.to_degrees(), hi.to_degrees()),
            _ => "moves".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The pose change of advancing `advance` mm along a helix.
pub fn screw(c: DVec3, u: DVec3, lead: f64, advance: f64) -> Pose {
    let q = DQuat::from_axis_angle(u, TAU * advance / lead);
    Pose::new(q, c - q * c + u * advance)
}

/// The pose change of turning `theta` radians about a line.
pub fn spin(c: DVec3, u: DVec3, theta: f64) -> Pose {
    let q = DQuat::from_axis_angle(u, theta);
    Pose::new(q, c - q * c)
}

/// A named coordinate of the free motion.
#[derive(Clone, Debug, PartialEq)]
pub struct Coordinate {
    /// The placed instance this parameter belongs to; empty for a lone
    /// candidate that is not placed yet.
    pub instance: String,
    /// `slide`, `helix` or `spin`.
    pub kind: &'static str,
    pub value: f64,
    pub unit: &'static str,
}

impl std::fmt::Display for Coordinate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.kind {
            "helix" => "helix advance",
            "slide" => "slide",
            _ => "spin",
        };
        write!(f, "{what} {:+.3} {}", self.value, self.unit)?;
        if !self.instance.is_empty() {
            write!(f, " of {}", self.instance)?;
        }
        Ok(())
    }
}

/// One evaluated position: the poses of both sides of a claim.
#[derive(Clone, Debug)]
pub struct Sample {
    /// Pose of the first side (the moving one of a candidate).
    pub pose: Pose,
    /// Pose of the second side (identity for a candidate against its fixed
    /// assembly).
    pub other: Pose,
    pub coordinates: Vec<Coordinate>,
}

impl Sample {
    pub fn label(&self) -> String {
        if self.coordinates.is_empty() {
            return "the placed pose (no free motion)".to_string();
        }
        self.coordinates
            .iter()
            .map(Coordinate::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub struct Sweep {
    pub samples: Vec<Sample>,
    /// One sentence on what was sampled and how densely.
    pub description: String,
}

/// A placed instance that can move, with what its sweep needs to know.
pub struct MoverInput<'a> {
    pub instance: String,
    pub motion: Motion,
    pub mesh: &'a Mesh,
    /// The part's surface, to prove a spin changes nothing; `None` keeps
    /// every spin.
    pub symmetry: Option<&'a PreparedMesh>,
}

struct Dim {
    mover: usize,
    instance: String,
    kind: &'static str,
    unit: &'static str,
    /// Positions of this parameter; may hold only the ends when `count` is
    /// over the limit (the grid is then refused).
    values: Vec<f64>,
    count: usize,
    describe: String,
    delta: Box<dyn Fn(f64) -> Pose>,
    /// The spin axis, for the symmetry proof.
    spin_axis: Option<(DVec3, DVec3)>,
}

/// The free parameters of the movers of one claim, each at its sampling
/// density, with pins applied and provably useless spins dropped.
pub struct Grid {
    dims: Vec<Dim>,
    movers: usize,
    pub description: String,
}

fn values(lo: f64, hi: f64, step: f64) -> (Vec<f64>, usize) {
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    if hi - lo < 1e-12 {
        return (vec![lo], 1);
    }
    let n = ((hi - lo) / step).ceil().max(1.0);
    let count = n as usize + 1;
    if count > 2 * MAX_SAMPLES {
        return (vec![lo, hi], count);
    }
    let step = (hi - lo) / n;
    ((0..count).map(|i| lo + step * i as f64).collect(), count)
}

fn max_radius(mesh: &Mesh, pose: &Pose, point: DVec3, axis: DVec3) -> f64 {
    mesh.vertices
        .iter()
        .map(|v| {
            let p = pose.apply(*v) - point;
            (p - axis * p.dot(axis)).length()
        })
        .fold(0.0, f64::max)
}

/// Angles (degrees) the symmetry of a spin is tested at: neither a multiple
/// of 60 or 45 degrees nor of one another, so a part symmetric only under
/// some discrete turns (a hex nut) fails.
pub const SYMMETRY_TEST_DEGREES: [f64; 2] = [37.0, 143.0];

/// Whether turning the part about `axis` changes nothing: its surface,
/// posed at two odd angles, coincides with itself within
/// [`EQUIVALENT_WITHIN_MM`]-class tolerance.
fn spin_is_symmetric(prepared: &PreparedMesh, reference: &Pose, c: DVec3, u: DVec3) -> bool {
    SYMMETRY_TEST_DEGREES.iter().all(|deg| {
        let turned = spin(c, u, deg.to_radians()).then_after(reference);
        surface_deviation_capped(prepared, reference, prepared, &turned, SYMMETRY_WITHIN_MM)
            <= SYMMETRY_WITHIN_MM
    })
}

/// Surface coincidence tolerance of the symmetry proof (mm); the same as
/// the placements' equivalence of candidates.
pub const SYMMETRY_WITHIN_MM: f64 = 0.05;

/// The parameters of `movers`, at the justified densities. `span` is how far
/// an unbounded motion can matter (mm). `Err` explains a pin that fits
/// nothing, or a grid too large to check densely (prefixed
/// `cannot_verify`; it asks for a pin).
pub fn grid(movers: &[MoverInput], span: f64, pins: &[Pin]) -> Result<Grid, String> {
    let mut dims: Vec<Dim> = Vec::new();
    for (m, mover) in movers.iter().enumerate() {
        let motion = &mover.motion;
        let instance = mover.instance.clone();
        for free in &motion.freedoms {
            match free {
                Freedom::Helix {
                    axis_point,
                    axis,
                    lead,
                    range,
                } => {
                    let (c, u) = (
                        DVec3::from_array(*axis_point),
                        DVec3::from_array(*axis).normalize(),
                    );
                    let lead = *lead;
                    let [lo, hi] = range.unwrap_or([-span, span]);
                    let (vals, count) = values(lo, hi, lead.abs() / HELIX_SAMPLES_PER_TURN);
                    dims.push(Dim {
                        mover: m,
                        instance: instance.clone(),
                        kind: "helix",
                        unit: "mm",
                        describe: format!(
                            "helix advance {:.2}..{:.2} mm every {:.3} mm (1/{HELIX_SAMPLES_PER_TURN:.0} of the {:.2} mm lead)",
                            lo.min(hi),
                            lo.max(hi),
                            (hi - lo).abs() / (count.saturating_sub(1)).max(1) as f64,
                            lead.abs()
                        ),
                        values: vals,
                        count,
                        delta: Box::new(move |d| screw(c, u, lead, d)),
                        spin_axis: None,
                    });
                }
                Freedom::Slide { direction, range } => {
                    let w = DVec3::from_array(*direction).normalize();
                    let [lo, hi] = range.unwrap_or([-span, span]);
                    let (vals, count) = values(lo, hi, ARC_STEP_MM);
                    dims.push(Dim {
                        mover: m,
                        instance: instance.clone(),
                        kind: "slide",
                        unit: "mm",
                        describe: format!(
                            "slide {:.2}..{:.2} mm every {:.3} mm",
                            lo.min(hi),
                            lo.max(hi),
                            (hi - lo).abs() / (count.saturating_sub(1)).max(1) as f64
                        ),
                        values: vals,
                        count,
                        delta: Box::new(move |t| Pose::new(DQuat::IDENTITY, w * t)),
                        spin_axis: None,
                    });
                }
                Freedom::Spin {
                    axis_point,
                    axis,
                    range,
                } => {
                    let (c, u) = (
                        DVec3::from_array(*axis_point),
                        DVec3::from_array(*axis).normalize(),
                    );
                    let r = max_radius(mover.mesh, &motion.reference, c, u).max(1e-3);
                    let [lo, hi] = range.unwrap_or([0.0, TAU]);
                    let (rad, count) = values(lo, hi, ARC_STEP_MM / r);
                    // A full turn repeats its start.
                    let mut vals: Vec<f64> = rad.iter().map(|v| v.to_degrees()).collect();
                    let mut count = count;
                    if range.is_none() && vals.len() > 1 && count == vals.len() {
                        vals.pop();
                        count -= 1;
                    }
                    dims.push(Dim {
                        mover: m,
                        instance: instance.clone(),
                        kind: "spin",
                        unit: "deg",
                        describe: format!(
                            "spin {:.1}..{:.1} deg every {:.3} deg (0.1 mm of arc at the {:.1} mm radius)",
                            lo.min(hi).to_degrees(),
                            lo.max(hi).to_degrees(),
                            (ARC_STEP_MM / r).to_degrees(),
                            r
                        ),
                        values: vals,
                        count,
                        delta: Box::new(move |deg| spin(c, u, deg.to_radians())),
                        spin_axis: Some((c, u)),
                    });
                }
            }
        }
    }
    // Pins fix parameters; the rest stays swept.
    let mut pinned = vec![false; dims.len()];
    for pin in pins {
        let kind = pin.kind();
        let hits: Vec<usize> = dims
            .iter()
            .enumerate()
            .filter(|(_, d)| d.kind == kind && pin.instance().is_none_or(|i| d.instance == i))
            .map(|(i, _)| i)
            .collect();
        let value = pin.value();
        let what = |d: &Dim| {
            if d.instance.is_empty() {
                kind.to_string()
            } else {
                format!("{kind} of {}", d.instance)
            }
        };
        let k = match hits.as_slice() {
            [k] => *k,
            [] => {
                let have: Vec<String> = dims.iter().map(what).collect();
                return Err(format!(
                    "the requirement pins a {kind} position{}, but the placements leave {}",
                    pin.instance()
                        .map(|i| format!(" of {i}"))
                        .unwrap_or_default(),
                    if have.is_empty() {
                        "no free motion".to_string()
                    } else {
                        format!("only: {}", have.join(", "))
                    }
                ));
            }
            many => {
                let who: Vec<String> = many.iter().map(|i| what(&dims[*i])).collect();
                return Err(format!(
                    "a {kind} pin fits several parameters ({}); name the instance and keep one pin per parameter",
                    who.join(", ")
                ));
            }
        };
        if pinned[k] {
            return Err(format!("{} is pinned twice", what(&dims[k])));
        }
        pinned[k] = true;
        let d = &mut dims[k];
        if kind != "spin" {
            let (lo, hi) = (
                d.values.iter().copied().fold(f64::INFINITY, f64::min),
                d.values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            );
            let slack = (hi - lo) / d.count.max(1) as f64 + 1e-9;
            if value < lo - slack || value > hi + slack {
                return Err(format!(
                    "the pinned {} position {value} {} is outside the free range {lo:.2}..{hi:.2}",
                    what(d),
                    d.unit
                ));
            }
        }
        d.values = vec![value];
        d.count = 1;
        d.describe = format!("pinned at {} {value:+.3} {}", what(d), d.unit);
    }
    // A spin that cannot change the geometry is not swept.
    let mut skipped: Vec<String> = Vec::new();
    let mut keep = Vec::new();
    for d in dims {
        let proven = d.count > 1
            && d.spin_axis.is_some_and(|(c, u)| {
                movers[d.mover]
                    .symmetry
                    .is_some_and(|p| spin_is_symmetric(p, &movers[d.mover].motion.reference, c, u))
            });
        if proven {
            skipped.push(format!(
                "spin{} not swept: the part is rotationally symmetric about that axis (its surface coincides within {SYMMETRY_WITHIN_MM} mm when turned {} and {} degrees)",
                if d.instance.is_empty() { String::new() } else { format!(" of {}", d.instance) },
                SYMMETRY_TEST_DEGREES[0], SYMMETRY_TEST_DEGREES[1]
            ));
        } else {
            keep.push(d);
        }
    }
    let dims = keep;
    let total = dims
        .iter()
        .try_fold(1usize, |acc, d| acc.checked_mul(d.count.max(1)))
        .unwrap_or(usize::MAX);
    if total > MAX_SAMPLES {
        let parts: Vec<String> = dims
            .iter()
            .filter(|d| d.count > 1)
            .map(|d| {
                if d.instance.is_empty() {
                    format!("{} ({} positions)", d.kind, d.count)
                } else {
                    format!("{} of {} ({} positions)", d.kind, d.instance, d.count)
                }
            })
            .collect();
        return Err(format!(
            "{}: the free motion is too large to check at the justified density: {} multiply to {} positions, over the limit of {MAX_SAMPLES}. Pin one or more of these parameters (pins: [{{\"kind\":..., \"instance\":...}}]) so the rest can be swept densely; nothing is claimed.",
            super::eval::CANNOT_VERIFY,
            parts.join(" x "),
            if total == usize::MAX {
                "too many".to_string()
            } else {
                total.to_string()
            }
        ));
    }
    let mut description = if dims.is_empty() {
        "no free motion: the placed pose".to_string()
    } else {
        dims.iter()
            .map(|d| d.describe.clone())
            .collect::<Vec<_>>()
            .join("; ")
    };
    for s in &skipped {
        description.push_str("; ");
        description.push_str(s);
    }
    for mover in movers.iter().filter(|m| !m.motion.play.is_empty()) {
        description.push_str(&format!(
            "; held with play{} (stopped by the other part both ways: {}), judged at its centred seat",
            if mover.instance.is_empty() {
                String::new()
            } else {
                format!(" of {}", mover.instance)
            },
            play_text(&mover.motion.play)
        ));
    }
    description.push_str(&format!(": {total} positions"));
    Ok(Grid {
        dims,
        movers: movers.len(),
        description,
    })
}

impl Grid {
    pub fn positions(&self) -> usize {
        self.dims
            .iter()
            .map(|d| d.count.max(1))
            .product::<usize>()
            .max(1)
    }

    /// Every combination of the parameters: per mover, the pose change to
    /// apply after its reference pose, and the coordinates in order.
    pub fn combinations(&self) -> Vec<(Vec<Pose>, Vec<Coordinate>)> {
        let mut out = Vec::with_capacity(self.positions());
        let mut index = vec![0usize; self.dims.len()];
        loop {
            let mut deltas = vec![Pose::IDENTITY; self.movers];
            let mut coordinates = Vec::new();
            for (d, &i) in self.dims.iter().zip(&index) {
                let v = d.values[i];
                deltas[d.mover] = (d.delta)(v).then_after(&deltas[d.mover]);
                coordinates.push(Coordinate {
                    instance: d.instance.clone(),
                    kind: d.kind,
                    value: v,
                    unit: d.unit,
                });
            }
            out.push((deltas, coordinates));
            let mut k = self.dims.len();
            loop {
                if k == 0 {
                    return out;
                }
                k -= 1;
                index[k] += 1;
                if index[k] < self.dims[k].values.len() {
                    break;
                }
                index[k] = 0;
            }
        }
    }
}

/// The positions of one candidate against its fixed assembly (the other
/// side stays at the identity): the whole free range, or where `pins` put
/// it.
pub fn sweep(
    motion: &Motion,
    moving: &Mesh,
    symmetry: Option<&PreparedMesh>,
    span: f64,
    pins: &[Pin],
) -> Result<Sweep, String> {
    let mover = MoverInput {
        instance: String::new(),
        motion: motion.clone(),
        mesh: moving,
        symmetry,
    };
    let g = grid(&[mover], span, pins)?;
    let samples = g
        .combinations()
        .into_iter()
        .map(|(deltas, coordinates)| Sample {
            pose: deltas[0].then_after(&motion.reference),
            other: Pose::IDENTITY,
            coordinates,
        })
        .collect();
    Ok(Sweep {
        samples,
        description: g.description,
    })
}

/// How far an unbounded free motion can matter: the diagonals of both parts.
pub fn span_of(a: &Mesh, b: &Mesh) -> f64 {
    PartFrame::of(a).diagonal + PartFrame::of(b).diagonal
}

/// Whether a feature is a thread (for descriptions).
pub fn is_thread(f: &Feature) -> bool {
    matches!(
        f.surface,
        crate::mates::types::Surface::Cylinder {
            thread: Some(_),
            ..
        }
    )
}

/// Kind name of a stored mate.
pub fn mate_kind_name(kind: MateKind) -> &'static str {
    match kind {
        MateKind::Coincident => "coincident",
        MateKind::Concentric => "concentric",
        MateKind::Tangent => "tangent",
        MateKind::Centered => "centered",
        MateKind::Flush => "flush",
    }
}
