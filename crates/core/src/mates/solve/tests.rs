use super::*;

struct Const(f64, f64);
impl PoseScorer for Const {
    fn score(&self, _: &Mesh, _: &Pose, _: &Mesh) -> (f64, f64) {
        (self.0, self.1)
    }
}

struct By<F: Fn(&Pose) -> (f64, f64)>(F);
impl<F: Fn(&Pose) -> (f64, f64) + Sync> PoseScorer for By<F> {
    fn score(&self, _: &Mesh, pose: &Pose, _: &Mesh) -> (f64, f64) {
        (self.0)(pose)
    }
}

fn feat(id: &str, surface: Surface, area: f64, span: Option<[f64; 2]>) -> Feature {
    Feature {
        id: id.to_string(),
        surface,
        area,
        triangles: Vec::new(),
        axial_span: span,
        rms_error: 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn cyl(
    id: &str,
    p: DVec3,
    axis: DVec3,
    radius: f64,
    side: Side,
    thread: Option<Thread>,
    span: [f64; 2],
    area: f64,
) -> Feature {
    feat(
        id,
        Surface::Cylinder {
            axis_point: p.to_array(),
            axis: axis.normalize().to_array(),
            radius,
            side,
            thread,
        },
        area,
        Some(span),
    )
}

fn plane(id: &str, p: DVec3, n: DVec3, area: f64) -> Feature {
    feat(
        id,
        Surface::Plane {
            point: p.to_array(),
            normal: n.normalize().to_array(),
        },
        area,
        None,
    )
}

fn ball(id: &str, c: DVec3, radius: f64, side: Side) -> Feature {
    feat(
        id,
        Surface::Sphere {
            center: c.to_array(),
            radius,
            side,
        },
        100.0,
        None,
    )
}

/// The feature as seen from a frame whose coordinates map into the
/// assembly by `own_to_assembly.inverse()`.
fn to_own(f: &Feature, pose: &Pose) -> Feature {
    let pt = |a: [f64; 3]| pose.apply(v3(a)).to_array();
    let dir = |a: [f64; 3]| pose.apply_vector(v3(a)).to_array();
    let mut g = f.clone();
    g.surface = match &f.surface {
        Surface::Plane { point, normal } => Surface::Plane {
            point: pt(*point),
            normal: dir(*normal),
        },
        Surface::Cylinder {
            axis_point,
            axis,
            radius,
            side,
            thread,
        } => Surface::Cylinder {
            axis_point: pt(*axis_point),
            axis: dir(*axis),
            radius: *radius,
            side: *side,
            thread: thread.map(|t| Thread {
                phase: t.phase.map(|p| ThreadPhase {
                    reference: dir(p.reference),
                    offset: p.offset,
                }),
                ..t
            }),
        },
        Surface::Sphere {
            center,
            radius,
            side,
        } => Surface::Sphere {
            center: pt(*center),
            radius: *radius,
            side: *side,
        },
        other => other.clone(),
    };
    g
}

fn own_frame() -> Pose {
    Pose::new(
        DQuat::from_rotation_y(0.7) * DQuat::from_rotation_x(-0.4),
        DVec3::new(13.0, -5.0, 8.0),
    )
}

fn thread(major: f64, minor: f64) -> Thread {
    Thread {
        major_radius: major,
        minor_radius: minor,
        pitch: Some(1.25),
        hand: None,
        phase: None,
    }
}

fn concentric(c: &Candidate) -> bool {
    c.mates.iter().any(|m| matches!(m, Mate::Concentric { .. }))
}

fn model<'a>(name: &'a str, mesh: &'a Mesh, features: &'a [Feature]) -> Model<'a> {
    Model {
        name,
        mesh,
        features,
    }
}

fn run(
    mv: &[Feature],
    fx: &[Feature],
    scorer: &dyn PoseScorer,
    o: &SuggestOptions,
) -> Vec<Candidate> {
    let mesh = Mesh::default();
    suggest(
        &model("moving.stl", &mesh, mv),
        &model("fixed.stl", &mesh, fx),
        scorer,
        o,
    )
}

fn screw_and_nut() -> (Vec<Feature>, Vec<Feature>) {
    let screw = vec![cyl(
        "cylinder_0",
        DVec3::ZERO,
        DVec3::Z,
        4.0,
        Side::Outward,
        Some(thread(4.0, 3.3)),
        [0.0, 30.0],
        700.0,
    )];
    let own = own_frame();
    let nut = [
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::X,
            3.4,
            Side::Inward,
            Some(thread(4.2, 3.4)),
            [-4.0, 4.0],
            200.0,
        ),
        plane("plane_0", DVec3::new(4.0, 0.0, 0.0), DVec3::X, 80.0),
        plane("plane_1", DVec3::new(-4.0, 0.0, 0.0), -DVec3::X, 80.0),
    ]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    (nut, screw)
}

#[test]
fn nut_on_screw_slides_and_spins() {
    let (nut, screw) = screw_and_nut();
    let out = run(&nut, &screw, &Const(0.0, 10.0), &SuggestOptions::default());
    assert!(!out.is_empty());
    let rest: Vec<_> = out.iter().filter(|c| concentric(c)).collect();
    let top = &out[0];
    assert!(matches!(top.mates[0], Mate::Concentric { .. }));
    assert_eq!(top.mates.len(), 1);
    // Nut axis lies on the screw axis.
    let (p, d) = axis_of(&nut[0]).unwrap();
    let p = top.pose.apply(p);
    let d = top.pose.apply_vector(d);
    assert!(p.x.hypot(p.y) < 1e-6, "{p:?}");
    assert!(d.cross(DVec3::Z).length() < 1e-6);
    // Centred on the thread.
    assert!((p.z - 15.0).abs() < 1e-6, "{p:?}");
    // Free motion: a bounded slide and a spin.
    assert_eq!(top.free.len(), 2);
    let slides: Vec<_> = top
        .free
        .iter()
        .filter_map(|f| match f {
            Freedom::Slide { direction, range } => Some((direction, range)),
            _ => None,
        })
        .collect();
    assert_eq!(slides.len(), 1);
    assert!(parallel(v3(*slides[0].0), DVec3::Z));
    let r = slides[0].1.unwrap();
    assert!(
        (r[0] + 11.0).abs() < 1e-6 && (r[1] - 11.0).abs() < 1e-6,
        "{r:?}"
    );
    assert!(top.free.iter().any(|f| matches!(
        f,
        Freedom::Spin { axis, range: None, .. } if parallel(v3(*axis), DVec3::Z)
    )));
    assert!(top.evidence[0].contains("shares an axis"));
    assert!(
        top.evidence
            .iter()
            .any(|e| e.contains("slides 0–22 mm along the axis"))
    );
    assert!(top.evidence[0].contains("Ø6.80"), "{:?}", top.evidence);
    // The nut can be turned over: a second, non-equivalent orientation.
    assert_eq!(
        rest.len(),
        2,
        "{:#?}",
        out.iter().map(|c| &c.mates).collect::<Vec<_>>()
    );
    let a = rest[0].pose.apply_vector(axis_of(&nut[0]).unwrap().1);
    let b = rest[1].pose.apply_vector(axis_of(&nut[0]).unwrap().1);
    assert!(a.dot(b) < -0.99);
}

fn peg_and_plate() -> (Vec<Feature>, Vec<Feature>) {
    let own = own_frame();
    let base = vec![
        plane("plane_0", DVec3::ZERO, DVec3::Z, 400.0),
        plane("plane_1", DVec3::new(0.0, 0.0, -5.0), -DVec3::Z, 400.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            3.0,
            Side::Outward,
            None,
            [0.0, 10.0],
            190.0,
        ),
    ];
    let plate = [
        plane("plane_0", DVec3::ZERO, -DVec3::Z, 300.0),
        plane("plane_1", DVec3::new(0.0, 0.0, 3.0), DVec3::Z, 280.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            3.1,
            Side::Inward,
            None,
            [0.0, 3.0],
            60.0,
        ),
    ]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    (plate, base)
}

#[test]
fn plate_on_peg_leaves_only_a_spin() {
    let (plate, base) = peg_and_plate();
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let top = &out[0];
    assert_eq!(top.mates.len(), 2);
    assert!(
        top.mates
            .iter()
            .any(|m| matches!(m, Mate::Concentric { .. }))
    );
    assert!(
        top.mates
            .iter()
            .any(|m| matches!(m, Mate::Coincident { .. }))
    );
    assert_eq!(top.free.len(), 1);
    assert!(matches!(
        top.free[0],
        Freedom::Spin { range: None, axis, .. } if parallel(v3(axis), DVec3::Z)
    ));
    // Plate bottom lies on z = 0 facing down.
    let (p, n) = plane_of(&plate[0]).unwrap();
    assert!(top.pose.apply(p).z.abs() < 1e-6);
    assert!((top.pose.apply_vector(n) + DVec3::Z).length() < 1e-6);
    // Hole is on the peg.
    let (hp, _) = axis_of(&plate[2]).unwrap();
    let hp = top.pose.apply(hp);
    assert!(hp.x.hypot(hp.y) < 1e-6);
    assert!(
        top.evidence
            .iter()
            .any(|e| e.contains("spins freely about the axis"))
    );
}

#[test]
fn two_holes_on_two_pegs_are_fully_constrained() {
    let own = own_frame();
    let base = vec![
        plane("plane_0", DVec3::ZERO, DVec3::Z, 900.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            2.0,
            Side::Outward,
            None,
            [0.0, 8.0],
            100.0,
        ),
        cyl(
            "cylinder_1",
            DVec3::new(20.0, 0.0, 0.0),
            DVec3::Z,
            3.0,
            Side::Outward,
            None,
            [0.0, 8.0],
            150.0,
        ),
    ];
    let plate = [
        plane("plane_0", DVec3::ZERO, -DVec3::Z, 600.0),
        plane("plane_1", DVec3::new(0.0, 0.0, 3.0), DVec3::Z, 560.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            2.1,
            Side::Inward,
            None,
            [0.0, 3.0],
            40.0,
        ),
        cyl(
            "cylinder_1",
            DVec3::new(20.0, 0.0, 0.0),
            DVec3::Z,
            3.1,
            Side::Inward,
            None,
            [0.0, 3.0],
            60.0,
        ),
    ]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let top = &out[0];
    assert_eq!(top.mates.len(), 3, "{:#?}", top.mates);
    assert!(top.free.is_empty(), "{:?}", top.free);
    assert!(top.evidence.iter().any(|e| e.contains("no free motion")));
    // The pose is the assembly pose: own frame -> assembly.
    let expected = own;
    for p in [
        DVec3::ZERO,
        DVec3::new(3.0, -2.0, 7.0),
        DVec3::new(-4.0, 9.0, 1.0),
    ] {
        assert!((top.pose.apply(p) - expected.apply(p)).length() < 1e-5);
    }
    // No two candidates with no freedom share a pose.
    let fixed: Vec<_> = out.iter().filter(|c| c.free.is_empty()).collect();
    for (i, a) in fixed.iter().enumerate() {
        for b in &fixed[i + 1..] {
            assert!((a.pose.apply(DVec3::X) - b.pose.apply(DVec3::X)).length() > 1e-3);
        }
    }
}

#[test]
fn ball_in_socket_is_centered_with_three_spins() {
    let own = own_frame();
    let socket = vec![ball(
        "sphere_0",
        DVec3::new(1.0, 2.0, 3.0),
        5.2,
        Side::Inward,
    )];
    let ballf = [ball(
        "sphere_0",
        DVec3::new(1.0, 2.0, 3.0),
        5.0,
        Side::Outward,
    )]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    let out = run(
        &ballf,
        &socket,
        &Const(0.0, 10.0),
        &SuggestOptions::default(),
    );
    let top = &out[0];
    assert!(matches!(top.mates[0], Mate::Centered { .. }));
    assert_eq!(top.free.len(), 3);
    assert!(
        top.free
            .iter()
            .all(|f| matches!(f, Freedom::Spin { range: None, .. }))
    );
    let c = top.pose.apply(v3(match &ballf[0].surface {
        Surface::Sphere { center, .. } => *center,
        _ => unreachable!(),
    }));
    assert!((c - DVec3::new(1.0, 2.0, 3.0)).length() < 1e-6);
}

#[test]
fn ball_rests_on_plane() {
    let floor = vec![plane("plane_0", DVec3::ZERO, DVec3::Z, 100.0)];
    let ballf = vec![ball(
        "sphere_0",
        DVec3::new(0.0, 0.0, 0.0),
        5.0,
        Side::Outward,
    )];
    let out = run(&ballf, &floor, &Const(0.0, 1.0), &SuggestOptions::default());
    let top = &out[0];
    assert!(matches!(top.mates[0], Mate::Tangent { .. }));
    assert_eq!(top.free.len(), 5);
    assert!((top.pose.apply(DVec3::ZERO).z - 5.0).abs() < 1e-6);
}

#[test]
fn incompatible_sizes_give_no_concentric() {
    let shaft = vec![cyl(
        "cylinder_0",
        DVec3::ZERO,
        DVec3::Z,
        5.0,
        Side::Outward,
        None,
        [0.0, 10.0],
        300.0,
    )];
    let bore = vec![cyl(
        "cylinder_0",
        DVec3::ZERO,
        DVec3::Z,
        4.0,
        Side::Inward,
        None,
        [0.0, 10.0],
        300.0,
    )];
    assert!(run(&shaft, &bore, &Const(0.0, 0.0), &SuggestOptions::default()).is_empty());
    // Too loose is not a fit either.
    let tiny = vec![cyl(
        "cylinder_0",
        DVec3::ZERO,
        DVec3::Z,
        1.0,
        Side::Outward,
        None,
        [0.0, 10.0],
        60.0,
    )];
    assert!(run(&tiny, &bore, &Const(0.0, 0.0), &SuggestOptions::default()).is_empty());
    // The reverse way round fits.
    let ok = run(&bore, &shaft, &Const(0.0, 0.0), &SuggestOptions::default());
    assert!(ok.is_empty());
    let loose_bore = vec![cyl(
        "cylinder_0",
        DVec3::ZERO,
        DVec3::Z,
        5.3,
        Side::Inward,
        None,
        [0.0, 10.0],
        300.0,
    )];
    let ok = run(
        &shaft,
        &loose_bore,
        &Const(0.0, 0.0),
        &SuggestOptions::default(),
    );
    assert!(matches!(ok[0].mates[0], Mate::Concentric { .. }));
    assert!(
        ok[0].evidence[0].contains("radial gap 0.3 mm"),
        "{:?}",
        ok[0].evidence
    );
}

#[test]
fn thread_must_match_thread() {
    let (nut, mut screw) = screw_and_nut();
    // A much finer pitch no longer matches the nut.
    if let Surface::Cylinder {
        thread: Some(t), ..
    } = &mut screw[0].surface
    {
        t.pitch = Some(0.5);
    }
    let out = run(&nut, &screw, &Const(0.0, 0.0), &SuggestOptions::default());
    assert!(out.iter().all(|c| !concentric(c)));
}

#[test]
fn penetration_rejects_and_ranks() {
    let (nut, screw) = screw_and_nut();
    assert!(run(&nut, &screw, &Const(1.0, 0.0), &SuggestOptions::default()).is_empty());
    // Penalise one of the two orientations only.
    let ax = axis_of(&nut[0]).unwrap().1;
    let by = By(|p: &Pose| {
        if p.apply_vector(ax).dot(DVec3::Z) > 0.0 {
            (0.0, 5.0)
        } else {
            (5.0, 0.0)
        }
    });
    // `to_own` rotated the nut: derive which direction the nut's axis takes.
    let out = run(&nut, &screw, &by, &SuggestOptions::default());
    assert_eq!(out.iter().filter(|c| concentric(c)).count(), 1);
}

#[test]
fn scorer_contact_orders_orientations() {
    let (nut, screw) = screw_and_nut();
    let ax = axis_of(&nut[0]).unwrap().1;
    let want = |p: &Pose| p.apply_vector(ax).z > 0.0;
    let by = By(|p: &Pose| (0.0, if want(p) { 80.0 } else { 0.0 }));
    let out = run(&nut, &screw, &by, &SuggestOptions::default());
    let out: Vec<_> = out.iter().filter(|c| concentric(c)).collect();
    assert_eq!(out.len(), 2);
    assert!(out[0].contact_area > out[1].contact_area);
}

#[test]
fn deterministic_and_order_stable() {
    let (plate, base) = peg_and_plate();
    let o = SuggestOptions::default();
    let a = run(&plate, &base, &Const(0.0, 50.0), &o);
    let b = run(&plate, &base, &Const(0.0, 50.0), &o);
    assert_eq!(a, b);
    let mut plate_r = plate.clone();
    plate_r.reverse();
    let mut base_r = base.clone();
    base_r.reverse();
    let c = run(&plate_r, &base_r, &Const(0.0, 50.0), &o);
    assert_eq!(a, c);
    // Scores never increase down the list.
    assert!(a.windows(2).all(|w| w[0].score >= w[1].score));
}

/// Deterministic noise: points move by up to 0.02 mm per axis and
/// directions tilt by about 0.3 degrees.
fn noisy(features: &[Feature], seed: usize) -> Vec<Feature> {
    let sign = |i: usize, j: usize| {
        if (seed * 7 + i * 3 + j * 5).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        }
    };
    features
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let nudge = |p: [f64; 3]| {
                [
                    p[0] + 0.02 * sign(i, 0),
                    p[1] + 0.02 * sign(i, 1),
                    p[2] + 0.02 * sign(i, 2),
                ]
            };
            let tilt = |d: [f64; 3]| {
                let d = unit(d);
                let q = DQuat::from_axis_angle(
                    d.any_orthonormal_vector(),
                    0.3_f64.to_radians() * sign(i, 3),
                );
                (q * d).to_array()
            };
            let mut g = f.clone();
            match &mut g.surface {
                Surface::Plane { point, normal } => {
                    *point = nudge(*point);
                    *normal = tilt(*normal);
                }
                Surface::Cylinder {
                    axis_point, axis, ..
                } => {
                    *axis_point = nudge(*axis_point);
                    *axis = tilt(*axis);
                }
                Surface::Sphere { center, .. } => *center = nudge(*center),
                _ => {}
            }
            g
        })
        .collect()
}

fn two_hole_plate(spacing: f64, noise: bool) -> (Vec<Feature>, Vec<Feature>) {
    let own = own_frame();
    let base = vec![
        plane("plane_0", DVec3::ZERO, DVec3::Z, 900.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            2.0,
            Side::Outward,
            None,
            [0.0, 8.0],
            100.0,
        ),
        cyl(
            "cylinder_1",
            DVec3::new(30.0, 0.0, 0.0),
            DVec3::Z,
            3.0,
            Side::Outward,
            None,
            [0.0, 8.0],
            150.0,
        ),
    ];
    let plate = [
        plane("plane_0", DVec3::ZERO, -DVec3::Z, 600.0),
        plane("plane_1", DVec3::new(0.0, 0.0, 3.0), DVec3::Z, 560.0),
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            2.1,
            Side::Inward,
            None,
            [0.0, 3.0],
            40.0,
        ),
        cyl(
            "cylinder_1",
            DVec3::new(spacing, 0.0, 0.0),
            DVec3::Z,
            3.1,
            Side::Inward,
            None,
            [0.0, 3.0],
            60.0,
        ),
    ]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    if noise {
        (noisy(&plate, 1), noisy(&base, 2))
    } else {
        (plate, base)
    }
}

#[test]
fn noisy_pattern_with_small_spacing_mismatch_is_fully_constrained() {
    let (plate, base) = two_hole_plate(30.02, true);
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let top = &out[0];
    assert_eq!(top.mates.len(), 3, "{:#?}", out);
    assert!(top.free.is_empty(), "{:?}", top.free);
    assert!(
        top.evidence
            .iter()
            .any(|e| e.contains("mates hold to within"))
    );
    let expected = own_frame();
    for p in [DVec3::ZERO, DVec3::new(3.0, -2.0, 7.0)] {
        assert!((top.pose.apply(p) - expected.apply(p)).length() < 0.3);
    }
}

#[test]
fn spacing_mismatch_beyond_tolerance_does_not_combine() {
    let (plate, base) = two_hole_plate(31.0, true);
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let twin = |c: &Candidate| {
        c.mates
            .iter()
            .filter(|m| matches!(m, Mate::Concentric { .. }))
            .count()
            == 2
    };
    assert!(!out.iter().any(twin), "{:#?}", out);
    assert!(out.iter().all(|c| !c.free.is_empty()));
}

#[test]
fn exact_fit_outranks_noisy_fit() {
    let o = SuggestOptions::default();
    let (plate, base) = two_hole_plate(30.0, false);
    let exact = run(&plate, &base, &Const(0.0, 100.0), &o);
    let (plate, base) = two_hole_plate(30.0, true);
    let loose = run(&plate, &base, &Const(0.0, 100.0), &o);
    assert!(exact[0].score > loose[0].score);
}

#[test]
fn noisy_nut_on_washer_gives_concentric_and_coincident() {
    let (nut, mut screw) = screw_and_nut();
    screw.push(plane("plane_0", DVec3::new(0.0, 0.0, 2.0), DVec3::Z, 120.0));
    let nut = noisy(&nut, 3);
    let screw = noisy(&screw, 4);
    let out = run(&nut, &screw, &Const(0.0, 50.0), &SuggestOptions::default());
    let top = &out[0];
    assert_eq!(top.mates.len(), 2, "{:#?}", out);
    assert!(concentric(top));
    assert!(
        top.mates
            .iter()
            .any(|m| matches!(m, Mate::Coincident { .. }))
    );
    assert_eq!(top.free.len(), 1);
    assert!(matches!(top.free[0], Freedom::Spin { range: None, .. }));
}

fn phased(major: f64, minor: f64, hand: Hand, reference: DVec3, offset: f64) -> Thread {
    Thread {
        hand: Some(hand),
        phase: Some(ThreadPhase {
            reference: reference.to_array(),
            offset,
        }),
        ..thread(major, minor)
    }
}

fn wrap(x: f64, pitch: f64) -> f64 {
    x - pitch * (x / pitch).round()
}

/// Independent check: points on the moving helix (posed) lie on the
/// fixed helix, following the `ThreadPhase` convention.
fn helices_agree(pose: &Pose, moving: &Feature, fixed: &Feature) -> bool {
    let (pm, dm) = axis_of(moving).unwrap();
    let (q, e) = axis_of(fixed).unwrap();
    let (tm, tf) = (thread_of(moving).unwrap(), thread_of(fixed).unwrap());
    let (phm, phf) = (tm.phase.unwrap(), tf.phase.unwrap());
    let sign = |h: Option<Hand>| if h == Some(Hand::Left) { -1.0 } else { 1.0 };
    let pitch = tf.pitch.unwrap();
    let rm = v3(phm.reference);
    let rf = v3(phf.reference);
    (0..8).all(|k| {
        let phi = 0.7 * k as f64;
        let axial = phm.offset + sign(tm.hand) * phi * pitch / std::f64::consts::TAU;
        let x = pm + dm * axial + 4.0 * (rm * phi.cos() + dm.cross(rm) * phi.sin());
        let xi = pose.apply(x) - q;
        let z = xi.dot(e);
        let perp = xi - e * z;
        let psi = e.dot(rf.cross(perp)).atan2(rf.dot(perp));
        let miss = wrap(
            z - phf.offset - sign(tf.hand) * psi * pitch / std::f64::consts::TAU,
            pitch,
        );
        miss.abs() < 1e-4
    })
}

fn threaded_pair(nut_hand: Hand) -> (Vec<Feature>, Vec<Feature>) {
    let own = own_frame();
    let screw = vec![
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::Z,
            4.0,
            Side::Outward,
            Some(phased(4.0, 3.3, Hand::Right, DVec3::X, 0.3)),
            [0.0, 30.0],
            700.0,
        ),
        plane("plane_0", DVec3::new(0.0, 0.0, 2.0), DVec3::Z, 120.0),
    ];
    let nut = [
        cyl(
            "cylinder_0",
            DVec3::ZERO,
            DVec3::X,
            3.4,
            Side::Inward,
            Some(phased(4.2, 3.4, nut_hand, DVec3::new(0.0, 0.6, 0.8), 0.5)),
            [-4.0, 4.0],
            200.0,
        ),
        plane("plane_0", DVec3::new(4.0, 0.0, 0.0), DVec3::X, 80.0),
        plane("plane_1", DVec3::new(-4.0, 0.0, 0.0), -DVec3::X, 80.0),
    ]
    .map(|f| to_own(&f, &own.inverse()))
    .to_vec();
    (nut, screw)
}

#[test]
fn meshed_threads_screw_in_phase_both_ways_round() {
    let (nut, mut screw) = threaded_pair(Hand::Right);
    screw.truncate(1);
    let out = run(&nut, &screw, &Const(0.0, 10.0), &SuggestOptions::default());
    let both: Vec<_> = out.iter().filter(|c| concentric(c)).collect();
    assert_eq!(both.len(), 2, "{out:#?}");
    for c in both {
        assert_eq!(c.free.len(), 1, "{:?}", c.free);
        let Freedom::Helix {
            axis, lead, range, ..
        } = &c.free[0]
        else {
            panic!("{:?}", c.free);
        };
        assert!(parallel(v3(*axis), DVec3::Z));
        assert!((lead - 1.25).abs() < 1e-6, "{lead}");
        let r = range.unwrap();
        assert!(
            (r[0] + 11.0).abs() < 1e-6 && (r[1] - 11.0).abs() < 1e-6,
            "{r:?}"
        );
        assert!(helices_agree(&c.pose, &nut[0], &screw[0]));
        assert!(
            c.evidence.iter().any(|e| e
                .contains("screws along the axis (M8, 1.25 mm per turn, right-hand), 0–22 mm")),
            "{:?}",
            c.evidence
        );
        assert!(c.evidence[0].contains("in phase"));
    }
}

#[test]
fn opposite_hands_do_not_mesh() {
    let (nut, mut screw) = threaded_pair(Hand::Left);
    screw.truncate(1);
    let out = run(&nut, &screw, &Const(0.0, 10.0), &SuggestOptions::default());
    assert!(out.iter().all(|c| !concentric(c)), "{out:#?}");
    // With radii that allow a plain fit it is noted, not meshed.
    let mut loose = screw.clone();
    if let Surface::Cylinder { radius, .. } = &mut loose[0].surface {
        *radius = 3.3;
    }
    let out = run(&nut, &loose, &Const(0.0, 10.0), &SuggestOptions::default());
    let top = out.iter().find(|c| concentric(c)).unwrap();
    assert!(top.evidence[0].contains("never mesh"), "{:?}", top.evidence);
    assert!(top.free.iter().all(|f| !matches!(f, Freedom::Helix { .. })));
}

#[test]
fn threads_without_phase_are_noted() {
    let (nut, screw) = screw_and_nut();
    let out = run(&nut, &screw, &Const(0.0, 10.0), &SuggestOptions::default());
    let top = out.iter().find(|c| concentric(c)).unwrap();
    assert!(
        top.evidence[0].contains("phase unknown"),
        "{:?}",
        top.evidence
    );
    assert!(top.free.iter().any(|f| matches!(f, Freedom::Slide { .. })));
}

#[test]
fn nut_seated_on_washer_is_fully_constrained_and_in_phase() {
    let (nut, screw) = threaded_pair(Hand::Right);
    let out = run(&nut, &screw, &Const(0.0, 50.0), &SuggestOptions::default());
    let top = &out[0];
    assert_eq!(top.mates.len(), 2, "{out:#?}");
    assert!(concentric(top));
    assert!(
        top.mates
            .iter()
            .any(|m| matches!(m, Mate::Coincident { .. }))
    );
    assert!(top.free.is_empty(), "{:?}", top.free);
    assert!(helices_agree(&top.pose, &nut[0], &screw[0]));
    // The nut's end face is on the washer (z = 2) facing down.
    let planes: Vec<_> = nut.iter().filter_map(plane_of).collect();
    assert!(
        planes
            .iter()
            .any(|(p, _)| (top.pose.apply(*p).z - 2.0).abs() < 1e-5)
    );
}

#[test]
fn penetrating_candidate_settles_about_its_free_spin() {
    let (plate, base) = peg_and_plate();
    let vown = own_frame().inverse().apply_vector(DVec3::X);
    let target = 2.0_f64;
    let angle = |p: &Pose| {
        let d = p.apply_vector(vown);
        d.y.atan2(d.x)
    };
    let scorer = By(move |p: &Pose| {
        let d = wrap(angle(p) - target, std::f64::consts::TAU);
        (2.0 * d.abs(), 5.0)
    });
    let o = SuggestOptions {
        settle_candidates: 0,
        ..SuggestOptions::default()
    };
    let before = run(&plate, &base, &scorer, &o);
    assert!(
        before.iter().all(|c| c.mates.len() < 2),
        "unsettled candidates should penetrate: {before:#?}"
    );
    let o = SuggestOptions {
        settle_candidates: 8,
        ..SuggestOptions::default()
    };
    let out = run(&plate, &base, &scorer, &o);
    let top = out.iter().find(|c| c.mates.len() == 2).expect("settled");
    assert!(top.penetration <= o.max_penetration);
    let d = wrap(angle(&top.pose) - target, std::f64::consts::TAU);
    assert!(d.abs() < 0.13, "{d}");
    assert!(top.evidence.iter().any(|e| e.contains("turned")));
}

#[test]
fn general_placement_is_kept_beside_its_seated_variant() {
    let (plate, base) = peg_and_plate();
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let seated = out
        .iter()
        .position(|c| c.mates.len() == 2 && c.free.len() == 1);
    let general = out.iter().position(|c| {
        c.mates.len() == 1
            && concentric(c)
            && c.free.iter().any(|f| matches!(f, Freedom::Slide { .. }))
    });
    let (seated, general) = (seated.expect("seated"), general.expect("general"));
    assert!(seated < general, "the seated variant ranks first");
}

#[test]
fn surface_mates_outrank_a_tangent_stack() {
    let (plate, base) = peg_and_plate();
    let out = run(
        &plate,
        &base,
        &Const(0.0, 100.0),
        &SuggestOptions::default(),
    );
    let weak = |c: &Candidate| c.mates.iter().all(|m| matches!(m, Mate::Tangent { .. }));
    let first_weak = out.iter().position(weak).unwrap_or(out.len());
    let last_strong = out.iter().rposition(|c| !weak(c)).unwrap();
    assert!(
        last_strong < first_weak,
        "tangents rank below surface mates"
    );
    // Tangents are never mixed with surface mates.
    assert!(
        out.iter()
            .all(|c| weak(c) || c.mates.iter().all(|m| !matches!(m, Mate::Tangent { .. })))
    );
}
