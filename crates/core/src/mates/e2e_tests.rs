//! End to end: fit real-looking STL parts in unrelated frames, infer the
//! placement, and measure the result. This is the case the module exists
//! for: an M8 nut and an M8 screw exported as separate files.
use super::fit::{FitOptions, fit_features};
use super::measure::{PreparedMesh, min_clearance, overlap};
use super::solve::{Model, SuggestOptions, suggest};
use super::test_meshes::{iso_nut, iso_screw, washer};
use super::types::*;
use glam::{DQuat, DVec3};

/// Somewhere unrelated to the screw's frame, as a separate export would be.
fn elsewhere() -> Pose {
    Pose::new(
        DQuat::from_euler(glam::EulerRot::XYZ, 1.1, -0.4, 2.3),
        DVec3::new(57.0, -31.5, 12.25),
    )
}

fn axis_of(pose: &Pose, f: &Feature) -> (DVec3, DVec3) {
    match &f.surface {
        Surface::Cylinder {
            axis_point, axis, ..
        } => (
            pose.apply(DVec3::from_array(*axis_point)),
            pose.apply_vector(DVec3::from_array(*axis)),
        ),
        _ => panic!("not a cylinder"),
    }
}

fn thread(features: &[Feature]) -> &Feature {
    features
        .iter()
        .find(|f| {
            matches!(
                f.surface,
                Surface::Cylinder {
                    thread: Some(_),
                    ..
                }
            )
        })
        .expect("a thread feature")
}

fn helix(c: &Candidate) -> Option<(DVec3, DVec3, f64, Option<[f64; 2]>)> {
    c.free.iter().find_map(|f| match f {
        Freedom::Helix {
            axis_point,
            axis,
            lead,
            range,
        } => Some((
            DVec3::from_array(*axis_point),
            DVec3::from_array(*axis),
            *lead,
            *range,
        )),
        _ => None,
    })
}

/// The candidate pose moved along its helix by `advance` mm.
fn screwed(pose: &Pose, (point, axis, lead): (DVec3, DVec3, f64), advance: f64) -> Pose {
    let angle = std::f64::consts::TAU * advance / lead;
    let q = DQuat::from_axis_angle(axis.normalize(), angle);
    let motion = Pose::new(q, point - q * point + axis.normalize() * advance);
    motion.then_after(pose)
}

#[test]
fn nut_threads_onto_screw_from_an_unrelated_frame() {
    let screw = iso_screw(48, 0.0);
    let nut = iso_nut(48, 0.7).transformed(&elsewhere());
    let options = FitOptions::default();
    let screw_features = fit_features(&screw, &options);
    let nut_features = fit_features(&nut, &options);

    let scorer = super::measure::MeshScorer::default();
    let candidates = suggest(
        &Model {
            name: "nut.stl",
            mesh: &nut,
            features: &nut_features,
        },
        &Model {
            name: "screw.stl",
            mesh: &screw,
            features: &screw_features,
        },
        &scorer,
        &SuggestOptions::default(),
    );
    assert!(!candidates.is_empty(), "no placement found");
    let all: Vec<String> = candidates.iter().map(|c| c.evidence.join("; ")).collect();
    // The general placement (free to screw along the shank) must be offered
    // among the first few, alongside any seated variant of it.
    let top = candidates
        .iter()
        .take(3)
        .find(|c| helix(c).is_some())
        .unwrap_or_else(|| panic!("no helical candidate in the top 3:\n{}", all.join("\n")));
    let evidence = top.evidence.join("\n");

    // The nut's thread mates the screw's thread, in phase, and screws along.
    assert!(
        top.mates
            .iter()
            .any(|m| matches!(m, Mate::Concentric { .. })),
        "{evidence}"
    );
    let (point, axis, lead, range) = helix(top).unwrap_or_else(|| panic!("no helix:\n{evidence}"));
    assert!((lead - 1.25).abs() < 0.02, "lead {lead}\n{evidence}");
    let (sp, sa) = axis_of(&Pose::IDENTITY, thread(&screw_features));
    let (np, na) = axis_of(&top.pose, thread(&nut_features));
    assert!(
        na.cross(sa).length() < 0.01,
        "axes not parallel\n{evidence}"
    );
    let off = (np - sp) - sa * (np - sp).dot(sa);
    assert!(
        off.length() < 0.05,
        "axes {} mm apart\n{evidence}",
        off.length()
    );

    // Nothing overlaps at the suggested pose, nor anywhere along the helix.
    let screw_p = PreparedMesh::new(&screw).expect("screw mesh");
    let nut_p = PreparedMesh::new(&nut).expect("nut mesh");
    assert!(screw_p.is_closed() && nut_p.is_closed());
    let [lo, hi] = range.unwrap_or_else(|| panic!("helix range unknown\n{evidence}"));
    assert!(hi - lo > 5.0, "range {lo}..{hi}\n{evidence}");
    for k in 0..=8 {
        let advance = lo + (hi - lo) * f64::from(k) / 8.0;
        let pose = screwed(&top.pose, (point, axis, lead), advance);
        let o = overlap(&nut_p, &pose, &screw_p, &Pose::IDENTITY).expect("closed meshes");
        assert!(
            !o.overlaps() || o.depth < 0.01,
            "overlap depth {} at advance {advance}\n{evidence}",
            o.depth
        );
        let c = min_clearance(&nut_p, &pose, &screw_p, &Pose::IDENTITY).expect("clearance");
        assert!(
            c.distance < 0.2,
            "nut floats {} mm off the thread",
            c.distance
        );
    }

    // Out of phase (turned a quarter turn without advancing), the threads collide.
    let quarter = DQuat::from_axis_angle(axis.normalize(), std::f64::consts::FRAC_PI_2);
    let wrong = Pose::new(quarter, point - quarter * point).then_after(&top.pose);
    let o = overlap(&nut_p, &wrong, &screw_p, &Pose::IDENTITY).expect("closed meshes");
    assert!(
        o.overlaps() && o.depth > 0.1,
        "out-of-phase nut should collide: {o:?}"
    );
}

#[test]
fn washer_seats_under_the_screw_head() {
    let screw = iso_screw(48, 0.0);
    let ring = washer(48).transformed(&elsewhere());
    let options = FitOptions::default();
    let screw_features = fit_features(&screw, &options);
    let ring_features = fit_features(&ring, &options);
    let scorer = super::measure::MeshScorer::default();
    let candidates = suggest(
        &Model {
            name: "washer.stl",
            mesh: &ring,
            features: &ring_features,
        },
        &Model {
            name: "screw.stl",
            mesh: &screw,
            features: &screw_features,
        },
        &scorer,
        &SuggestOptions::default(),
    );
    // Some candidate puts the washer round the shank, flat against the head.
    let seated = candidates.iter().find(|c| {
        let mates = |want: fn(&Mate) -> bool| c.mates.iter().any(want);
        mates(|m| matches!(m, Mate::Concentric { .. }))
            && mates(|m| matches!(m, Mate::Coincident { .. }))
    });
    let all: Vec<String> = candidates.iter().map(|c| c.evidence.join("; ")).collect();
    let seated = seated.unwrap_or_else(|| panic!("no seated washer among:\n{}", all.join("\n")));
    // Only the spin about the shank is left.
    assert!(
        seated
            .free
            .iter()
            .all(|f| matches!(f, Freedom::Spin { .. })),
        "{:?}",
        seated.free
    );
    let screw_p = PreparedMesh::new(&screw).unwrap();
    let ring_p = PreparedMesh::new(&ring).unwrap();
    let o = overlap(&ring_p, &seated.pose, &screw_p, &Pose::IDENTITY).unwrap();
    assert!(!o.overlaps() || o.depth < 0.01, "{o:?}");
    // The washer sits on the head underside at z = 20.0123, on the shank side.
    let z: Vec<f64> = ring
        .vertices
        .iter()
        .map(|v| seated.pose.apply(*v).z)
        .collect();
    let top = z.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    assert!((top - 20.0123).abs() < 0.05, "washer top at z = {top}");
}

#[test]
fn seated_washer_reports_its_contact() {
    // Washer flat against the head underside (z = 20.0123), round the shank.
    let screw = iso_screw(48, 0.0);
    let ring = washer(48);
    let screw_p = PreparedMesh::new(&screw).unwrap();
    let ring_p = PreparedMesh::new(&ring).unwrap();
    let zmax = ring
        .vertices
        .iter()
        .map(|v| v.z)
        .fold(f64::NEG_INFINITY, f64::max);
    let pose = Pose::new(DQuat::IDENTITY, DVec3::new(0.0, 0.0, 20.0123 - zmax));
    let area = super::measure::contact_area(&ring_p, &pose, &screw_p, &Pose::IDENTITY, 0.05);
    // Washer face inside the hex head (apothem 6.5) minus the bore (r 4.2):
    // at least the inscribed circle's annulus, pi * (6.5^2 - 4.2^2) = 77 mm^2.
    assert!(area > 70.0, "contact area {area}");
}
