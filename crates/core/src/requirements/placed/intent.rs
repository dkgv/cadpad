//! Candidate placements for a [`PlacementIntent`] other than `any`: the
//! engine turns the user's words into the mates that mean them and solves
//! every way they can hold; the user still chooses between several.
//!
//! `end_to_end` ("their ends together, in a line"):
//!
//! * The **ends** of a part are its outer flat faces (each lies at the far
//!   extent of the part along its own outward normal) across its long axis.
//!   A part with a clear long axis (the largest principal axis of its
//!   surface, at least [`ELONGATED`] times the part's width) has its two
//!   caps as ends. A part without one (a plate, a block) has its rim as
//!   ends: every outer flat face except the broad faces, or every outer flat
//!   face when they are all alike (a cube).
//! * The **sides** of an end are the outer flat faces square to it.
//! * Each candidate puts one end of the moving part flat against one end of
//!   the fixed part (`coincident`) and two square sides of each flush with
//!   each other (`flush`), so the parts run on in one line with no free
//!   motion. With one side available, one flush is used; with none, only
//!   the ends touch and the candidate's free motion says so.
//! * A face the user asked for (`faces`) is that part's only end, whatever
//!   the rule above says: the user's pointing wins over the heuristic.
use crate::mates::solve::{Model, SuggestOptions, solve_mates};
use crate::mates::types::{Candidate, Feature, Mate, Mesh, PoseScorer, Surface};
use crate::placements::hint::HintFrame;
use crate::requirements::ir::PlacementIntent;
use glam::DVec3;

/// A long axis counts when the part is this many times longer than wide.
pub const ELONGATED: f64 = 1.5;
/// Directions within 5° are parallel.
const PARALLEL: f64 = 0.996;
/// Directions within 5° of square are perpendicular.
const SQUARE: f64 = 0.087;
/// Outer faces smaller than this share of the largest are trim (chamfers).
const TRIM: f64 = 0.05;
/// Outer faces at least this share of the largest are broad faces.
const BROAD: f64 = 0.5;
/// Sides of one end tried as flush partners.
const MAX_SIDES: usize = 4;

pub(crate) fn plane(f: &Feature) -> Option<(DVec3, DVec3)> {
    match &f.surface {
        Surface::Plane { point, normal } => Some((
            DVec3::from_array(*point),
            DVec3::from_array(*normal).normalize_or_zero(),
        )),
        _ => None,
    }
}

fn extent(mesh: &Mesh, d: DVec3) -> (f64, f64) {
    mesh.vertices
        .iter()
        .map(|v| v.dot(d))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
            (l.min(x), h.max(x))
        })
}

fn length(mesh: &Mesh, d: DVec3) -> f64 {
    let (lo, hi) = extent(mesh, d);
    (hi - lo).max(0.0)
}

/// The part's long axis, when it has a clear one.
pub fn long_axis(mesh: &Mesh) -> Option<DVec3> {
    let axis = DVec3::from_array(HintFrame::of(mesh).axes[0]?.direction).normalize_or_zero();
    if axis == DVec3::ZERO {
        return None;
    }
    let (u, v) = axis.any_orthonormal_pair();
    let long = length(mesh, axis);
    // The widest direction square to the axis, sampled every 15°.
    let wide = (0..12)
        .map(|k| {
            let a = (k as f64 * 15.0).to_radians();
            length(mesh, u * a.cos() + v * a.sin())
        })
        .fold(0.0, f64::max);
    (long >= ELONGATED * wide).then_some(axis)
}

/// Outer flat faces: each at the far extent of the part along its normal.
fn outer_faces<'a>(mesh: &Mesh, features: &'a [Feature]) -> Vec<&'a Feature> {
    let diagonal = {
        let (lo, hi) = mesh.vertices.iter().fold(
            (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
            |(l, h), v| (l.min(*v), h.max(*v)),
        );
        (hi - lo).length()
    };
    let tolerance = (diagonal * 0.005).max(0.05);
    let outer: Vec<&Feature> = features
        .iter()
        .filter(|f| {
            plane(f)
                .is_some_and(|(p, n)| n != DVec3::ZERO && extent(mesh, n).1 - p.dot(n) <= tolerance)
        })
        .collect();
    let largest = outer.iter().map(|f| f.area).fold(0.0, f64::max);
    outer
        .into_iter()
        .filter(|f| f.area >= TRIM * largest)
        .collect()
}

/// The ends and outer faces of one part (see the module docs).
pub struct Ends<'a> {
    pub ends: Vec<&'a Feature>,
    pub outer: Vec<&'a Feature>,
}

pub fn ends_of<'a>(mesh: &Mesh, features: &'a [Feature]) -> Ends<'a> {
    let outer = outer_faces(mesh, features);
    let ends = match long_axis(mesh) {
        Some(axis) => outer
            .iter()
            .filter(|f| plane(f).is_some_and(|(_, n)| n.dot(axis).abs() >= PARALLEL))
            .copied()
            .collect(),
        None => {
            let largest = outer.iter().map(|f| f.area).fold(0.0, f64::max);
            let rim: Vec<&Feature> = outer
                .iter()
                .filter(|f| f.area < BROAD * largest)
                .copied()
                .collect();
            if rim.is_empty() { outer.clone() } else { rim }
        }
    };
    Ends { ends, outer }
}

/// Outer faces square to `end`, largest first.
fn sides_of<'a>(outer: &[&'a Feature], end: &Feature) -> Vec<&'a Feature> {
    let Some((_, n)) = plane(end) else {
        return Vec::new();
    };
    let mut sides: Vec<&Feature> = outer
        .iter()
        .filter(|f| plane(f).is_some_and(|(_, m)| m.dot(n).abs() <= SQUARE))
        .copied()
        .collect();
    sides.sort_by(|a, b| b.area.total_cmp(&a.area).then_with(|| a.id.cmp(&b.id)));
    sides.truncate(MAX_SIDES);
    sides
}

fn square(a: &Feature, b: &Feature) -> bool {
    match (plane(a), plane(b)) {
        (Some((_, n)), Some((_, m))) => n.dot(m).abs() <= SQUARE,
        _ => false,
    }
}

/// Mate sets for one end of each part: the ends together, and every way of
/// making two square sides flush (one side when only one is available).
fn mate_sets(
    em: &Feature,
    ef: &Feature,
    moving_outer: &[&Feature],
    fixed_outer: &[&Feature],
) -> Vec<Vec<Mate>> {
    let ends = Mate::Coincident {
        moving: em.id.clone(),
        fixed: ef.id.clone(),
    };
    let flush = |m: &Feature, f: &Feature| Mate::Flush {
        moving: m.id.clone(),
        fixed: f.id.clone(),
    };
    let fixed_sides = sides_of(fixed_outer, ef);
    let moving_sides = sides_of(moving_outer, em);
    let Some(&f1) = fixed_sides.first() else {
        return vec![vec![ends]];
    };
    let f2 = fixed_sides.iter().copied().find(|s| square(s, f1));
    let mut sets = Vec::new();
    for &m1 in &moving_sides {
        match f2 {
            Some(f2) => {
                for &m2 in moving_sides.iter().filter(|s| square(s, m1)) {
                    sets.push(vec![ends.clone(), flush(m1, f1), flush(m2, f2)]);
                }
            }
            None => sets.push(vec![ends.clone(), flush(m1, f1)]),
        }
    }
    if sets.is_empty() {
        sets.push(vec![ends]);
    }
    sets
}

/// The candidates of an intent, before equivalent ones are collapsed.
/// `Err` says in plain words why the parts cannot be placed that way.
/// `moving_face` / `fixed_face` are faces the user asked for (feature ids
/// of each model as given).
#[allow(clippy::too_many_arguments)]
pub fn intent_candidates(
    intent: PlacementIntent,
    moving: &Model,
    fixed: &Model,
    moving_face: Option<&str>,
    fixed_face: Option<&str>,
    scorer: &dyn PoseScorer,
    options: &SuggestOptions,
) -> Result<Vec<Candidate>, String> {
    match intent {
        PlacementIntent::Any => Err("no intent".to_string()),
        PlacementIntent::EndToEnd => {
            end_to_end(moving, fixed, moving_face, fixed_face, scorer, options)
        }
    }
}

/// Make the asked face the part's only end.
fn pin_end<'a>(ends: &mut Ends<'a>, model: &Model<'a>, face: Option<&str>) -> Result<(), String> {
    let Some(id) = face else { return Ok(()) };
    let feature = model
        .features
        .iter()
        .find(|f| f.id == id)
        .ok_or_else(|| format!("{} has no face {id}", model.name))?;
    if plane(feature).is_none() {
        return Err(format!(
            "{} {id} is not flat, so it cannot be an end placed end to end",
            model.name
        ));
    }
    ends.ends = vec![feature];
    Ok(())
}

fn end_to_end(
    moving: &Model,
    fixed: &Model,
    moving_face: Option<&str>,
    fixed_face: Option<&str>,
    scorer: &dyn PoseScorer,
    options: &SuggestOptions,
) -> Result<Vec<Candidate>, String> {
    let mut m = ends_of(moving.mesh, moving.features);
    let mut f = ends_of(fixed.mesh, fixed.features);
    pin_end(&mut m, moving, moving_face)?;
    pin_end(&mut f, fixed, fixed_face)?;
    for (name, ends) in [(moving.name, &m), (fixed.name, &f)] {
        if ends.ends.is_empty() {
            return Err(format!(
                "{name} has no flat end face, so it cannot be placed end to end"
            ));
        }
    }
    let mut out = Vec::new();
    for em in &m.ends {
        for ef in &f.ends {
            let mut found = false;
            for mates in mate_sets(em, ef, &m.outer, &f.outer) {
                if let Ok(mut c) = solve_mates(moving, fixed, &mates, scorer, options) {
                    c.evidence.insert(
                        0,
                        format!(
                            "end to end: {} {} against {} {}",
                            moving.name, em.id, fixed.name, ef.id
                        ),
                    );
                    out.push(c);
                    found = true;
                }
            }
            // Ends that meet but have no sides to line up: offer the bare
            // contact, whose free motion shows it is not in line.
            if !found {
                let ends = vec![Mate::Coincident {
                    moving: em.id.clone(),
                    fixed: ef.id.clone(),
                }];
                if let Ok(mut c) = solve_mates(moving, fixed, &ends, scorer, options) {
                    c.evidence.insert(
                        0,
                        format!(
                            "end to end: {} {} against {} {}; no square sides to line up, so the ends touch but are not held in line",
                            moving.name, em.id, fixed.name, ef.id
                        ),
                    );
                    out.push(c);
                }
            }
        }
    }
    if out.is_empty() {
        return Err(format!(
            "no end of {} can be placed against an end of {}",
            moving.name, fixed.name
        ));
    }
    // Fully constrained first, then by score: deterministic.
    out.sort_by(|a, b| {
        a.free
            .len()
            .cmp(&b.free.len())
            .then_with(|| b.score.total_cmp(&a.score))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mates::fit::{FitOptions, fit_features};
    use crate::mates::measure::MeshScorer;
    use crate::mates::test_meshes::cuboid;
    use crate::mates::types::Pose;
    use glam::DQuat;

    fn bounds(mesh: &Mesh, pose: &Pose) -> (DVec3, DVec3) {
        mesh.vertices.iter().map(|v| pose.apply(*v)).fold(
            (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
            |(l, h), v| (l.min(v), h.max(v)),
        )
    }

    fn run(moving: &Mesh, fixed: &Mesh) -> Result<Vec<Candidate>, String> {
        let options = FitOptions::default();
        let (mf, ff) = (
            fit_features(moving, &options),
            fit_features(fixed, &options),
        );
        intent_candidates(
            PlacementIntent::EndToEnd,
            &Model {
                name: "beam.stl",
                mesh: moving,
                features: &mf,
            },
            &Model {
                name: "slab.stl",
                mesh: fixed,
                features: &ff,
            },
            None,
            None,
            &MeshScorer::default(),
            &SuggestOptions::default(),
        )
    }

    #[test]
    fn a_beam_has_its_caps_as_ends_and_a_plate_its_rim() {
        let options = FitOptions::default();
        let beam = cuboid(200.0, 20.0, 20.0);
        let features = fit_features(&beam, &options);
        let ends = ends_of(&beam, &features);
        assert_eq!(long_axis(&beam).map(|a| a.x.abs().round()), Some(1.0));
        assert_eq!(ends.ends.len(), 2);
        assert!(ends.ends.iter().all(|f| plane(f).unwrap().1.x.abs() > 0.99));

        let plate = cuboid(200.0, 200.0, 20.0);
        let features = fit_features(&plate, &options);
        let ends = ends_of(&plate, &features);
        assert_eq!(long_axis(&plate), None);
        assert_eq!(ends.ends.len(), 4, "the rim, not the broad faces");
        assert!(ends.ends.iter().all(|f| plane(f).unwrap().1.z.abs() < 0.01));
    }

    #[test]
    fn two_beams_end_to_end_are_in_line_and_fully_constrained() {
        // The moving beam starts turned and far away: the frame is irrelevant.
        let start = Pose::new(
            DQuat::from_rotation_y(0.7) * DQuat::from_rotation_z(1.1),
            DVec3::new(40.0, -300.0, 75.0),
        );
        let moving = cuboid(100.0, 20.0, 20.0).transformed(&start);
        let fixed = cuboid(200.0, 20.0, 20.0);
        let candidates = run(&moving, &fixed).unwrap();
        let constrained: Vec<&Candidate> =
            candidates.iter().filter(|c| c.free.is_empty()).collect();
        assert!(!constrained.is_empty(), "{candidates:#?}");
        for c in constrained {
            let (lo, hi) = bounds(&moving, &c.pose);
            // Same cross-section, continuing the fixed beam along x.
            for v in [lo.y, lo.z] {
                assert!((v + 10.0).abs() < 1e-3, "{lo} {hi}");
            }
            for v in [hi.y, hi.z] {
                assert!((v - 10.0).abs() < 1e-3, "{lo} {hi}");
            }
            let left = (hi.x + 100.0).abs() < 1e-3 && (lo.x + 200.0).abs() < 1e-3;
            let right = (lo.x - 100.0).abs() < 1e-3 && (hi.x - 200.0).abs() < 1e-3;
            assert!(left || right, "{lo} {hi}");
            assert!(c.penetration < 1e-3);
            assert!(c.evidence[0].starts_with("end to end:"));
        }
    }

    #[test]
    fn a_beam_meets_a_plate_on_its_rim() {
        let moving = cuboid(100.0, 20.0, 20.0);
        let fixed = cuboid(200.0, 150.0, 20.0);
        let candidates = run(&moving, &fixed).unwrap();
        let c = candidates.iter().find(|c| c.free.is_empty()).unwrap();
        let (lo, hi) = bounds(&moving, &c.pose);
        // Out from one rim face, within the plate's thickness.
        assert!(lo.z >= -10.0 - 1e-3 && hi.z <= 10.0 + 1e-3, "{lo} {hi}");
        let outside_x = lo.x >= 100.0 - 1e-3 || hi.x <= -100.0 + 1e-3;
        let outside_y = lo.y >= 75.0 - 1e-3 || hi.y <= -75.0 + 1e-3;
        assert!(outside_x || outside_y, "{lo} {hi}");
    }

    #[test]
    fn a_ball_has_no_ends() {
        let moving = crate::mates::test_meshes::sphere(24, 10.0);
        let fixed = cuboid(200.0, 20.0, 20.0);
        let err = run(&moving, &fixed).unwrap_err();
        assert!(err.contains("no flat end face"), "{err}");
    }
}
