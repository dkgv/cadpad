use super::*;
use std::f64::consts::TAU;

fn near(actual: impl Into<[f64; 3]>, expected: [f64; 3]) {
    let actual = actual.into();
    for (a, b) in actual.iter().zip(expected) {
        assert!((a - b).abs() < 1e-3, "{actual:?} != {expected:?}");
    }
}
/// Triangles of a cone or cylinder side about `axis` through `base`, rounded to
/// `f32` like the display buffers, over `share` of a full turn.
fn side(base: DVec3, axis: DVec3, radii: [f64; 2], height: f64, share: f64) -> Vec<DVec3> {
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let at = |step: usize, end: usize| {
        let angle = TAU * share * step as f64 / 32.;
        let p =
            base + axis * (height * end as f64) + (u * angle.cos() + v * angle.sin()) * radii[end];
        p.as_vec3().as_dvec3()
    };
    (0..32)
        .flat_map(|i| {
            let [a, b, c, d] = [at(i, 0), at(i + 1, 0), at(i, 1), at(i + 1, 1)];
            [a, b, c, b, d, c]
        })
        .collect()
}
#[test]
fn round_faces_give_their_center_line_at_any_tilt() {
    let base = DVec3::new(40., -25., 7.);
    let direction = DVec3::new(0.2, 0.3, 0.9).normalize();
    for (radii, share) in [
        ([4., 4.], 1.),
        ([4., 4.], 0.25),
        ([6., 3.], 1.),
        ([0.8, 0.8], 0.5),
    ] {
        let axis = face_axis(&side(base, direction, radii, 12., share)).unwrap();
        assert!(
            axis.direction.dot(direction) > 0.999_999,
            "{radii:?} {share}"
        );
        let offset = axis.point - base;
        let miss = (offset - direction * offset.dot(direction)).length();
        assert!(miss < 1e-3, "{radii:?} {share}: {miss}");
    }
}
#[test]
fn flat_faces_and_edges_give_their_direction_and_spheres_give_none() {
    let square = [
        DVec3::ZERO,
        DVec3::new(2., 0., 0.),
        DVec3::new(2., 2., 0.),
        DVec3::ZERO,
        DVec3::new(2., 2., 0.),
        DVec3::new(0., 2., 0.),
    ];
    let axis = face_axis(&square).unwrap();
    near(axis.point, [1., 1., 0.]);
    near(axis.direction, [0., 0., 1.]);

    let line = edge_axis(&[DVec3::new(5., 0., 1.), DVec3::new(1., 0., 1.)]).unwrap();
    near(line.direction, [1., 0., 0.]);
    let arc: Vec<_> = (0..20)
        .map(|i| {
            let angle = i as f64 * 0.1;
            DVec3::new(3. + 2. * angle.cos(), 4., 2. * angle.sin())
        })
        .collect();
    let circle = edge_axis(&arc).unwrap();
    near(
        circle.point - DVec3::Y * (circle.point.y - 4.),
        [3., 4., 0.],
    );
    near(circle.direction, [0., 1., 0.]);

    let ball = |i: usize, j: usize| {
        let (a, b) = (TAU * i as f64 / 16., 0.3 + 2.5 * j as f64 / 8.);
        DVec3::new(b.sin() * a.cos(), b.sin() * a.sin(), b.cos())
    };
    let mut sphere = Vec::new();
    for i in 0..16 {
        for j in 0..8 {
            let [a, b, c, d] = [
                ball(i, j),
                ball(i, j + 1),
                ball(i + 1, j),
                ball(i + 1, j + 1),
            ];
            sphere.extend([a, b, c, b, d, c]);
        }
    }
    assert!(face_axis(&sphere).is_none());
}

fn scene(mechanism: Value) -> Scene {
    let parts = json!([{"instance_id":"base","position":[0,0,0]},{"instance_id":"lid","position":[0,0,10]},{"instance_id":"knob","position":[0,0,0]}]);
    Scene {
        mechanism: Mechanism::new(crate::kinematics::decode(&mechanism).unwrap(), &parts).unwrap(),
        centers: BTreeMap::from([("lid".into(), DVec3::new(10., 0., 0.))]),
        axes: BTreeMap::from([
            (
                ("base".into(), "face:1".into()),
                Axis {
                    point: DVec3::new(0., 0., 10.),
                    direction: DVec3::Y,
                },
            ),
            (
                ("lid".into(), "face:2".into()),
                Axis {
                    point: DVec3::new(20., 0., 0.),
                    direction: DVec3::X,
                },
            ),
        ]),
        surfaces: BTreeMap::new(),
    }
}
fn request(steps: Value) -> ShowMotion {
    serde_json::from_value(
        json!({"workspace_id":"w","revision":"r","title":"Lid opening","steps":steps}),
    )
    .unwrap()
}
#[test]
fn steps_continue_from_each_other_and_axes_follow_moved_parts() {
    let args = request(json!([
        {"label":"Open","moves":[{"type":"axis","parts":["lid"],"axis":{"instance_id":"base","entity_id":"face:1"},"turn_deg":-90}]},
        {"label":"Pull","seconds":1,"moves":[{"type":"axis","parts":["knob"],"axis":{"instance_id":"lid","entity_id":"face:2"},"slide_mm":5}]}
    ]));
    check(&args).unwrap();
    let planned = plan(&args, scene(json!({}))).unwrap();
    assert!(planned.assumed);
    let moved = &planned.replies[0].moved;
    assert_eq!(moved.len(), 1);
    // The center of the lid was 10 mm out along +X and is now 10 mm up.
    near(moved[0].center_mm, [-10., 0., 10.]);
    assert!((moved[0].turned_deg - 90.).abs() < 1e-3);
    // The knob's axis was +X on the closed lid and points up on the open one.
    near(planned.steps[1].axes[0].direction, [0., 0., 1.]);
    let last = planned.frames.last().unwrap();
    near(last.poses["knob"].position, [0., 0., 5.]);
    assert_eq!(last.poses.len(), 2, "still parts are left out");
    assert!((last.time_s - planned.steps[1].end_s).abs() < 1e-9);
    assert!(
        planned
            .frames
            .windows(2)
            .all(|pair| pair[0].time_s < pair[1].time_s)
    );
}
#[test]
fn turning_and_sliding_together_is_a_screw() {
    let args = request(
        json!([{"label":"Unscrew","moves":[{"type":"axis","parts":["lid"],"axis":{"instance_id":"base","entity_id":"face:1"},"turn_deg":720,"slide_mm":4}]}]),
    );
    let planned = plan(&args, scene(json!({}))).unwrap();
    let half = &planned.frames[planned.frames.len() / 2];
    near(half.poses["lid"].position, [0., 2., 10.]);
    near(
        planned.frames.last().unwrap().poses["lid"].position,
        [0., 4., 10.],
    );
    assert!(planned.frames.len() > 140);
}
#[test]
fn model_joints_are_not_assumptions_and_report_their_limits() {
    let mechanism = json!({"joints":[{"id":"hinge","parent":"base","child":"lid","kind":{"type":"revolute","axis":[0,1,0]},"limits":[0,1]},{"id":"weld","parent":"lid","child":"knob","kind":{"type":"fixed"}}]});
    let args =
        request(json!([{"label":"Open","moves":[{"type":"joint","joint_id":"hinge","to":2}]}]));
    let planned = plan(&args, scene(mechanism.clone())).unwrap();
    assert!(!planned.assumed);
    assert_eq!(planned.replies[0].moved.len(), 2, "carried parts move too");
    assert!((planned.replies[0].stopped_early[0].reached - 1.).abs() < 1e-9);
    let unknown =
        request(json!([{"label":"Open","moves":[{"type":"joint","joint_id":"nope","to":1}]}]));
    assert!(plan(&unknown, scene(mechanism.clone())).is_err());
    let still =
        request(json!([{"label":"Open","moves":[{"type":"joint","joint_id":"hinge","to":0}]}]));
    assert!(plan(&still, scene(mechanism)).is_err());
}
#[test]
fn requests_without_movement_or_with_unknown_parts_are_refused() {
    let axis = json!({"instance_id":"base","entity_id":"face:1"});
    let none =
        request(json!([{"label":"Open","moves":[{"type":"axis","parts":["lid"],"axis":axis}]}]));
    assert!(check(&none).is_err());
    let unknown = request(
        json!([{"label":"Open","moves":[{"type":"axis","parts":["door"],"axis":axis,"turn_deg":5}]}]),
    );
    assert!(plan(&unknown, scene(json!({}))).is_err());
    assert!(!valid_id("../../etc/passwd") && valid_id("0123456789abcdef"));
}

/// A bore, or a share of one, along Z through `(x, 0, z)`.
fn bore(id: &str, label: &str, x: f64, z: f64, share: f64) -> Candidate {
    let corners = side(DVec3::new(x, 0., z), DVec3::Z, [4., 4.], 10., share);
    Candidate {
        id: id.into(),
        labels: vec![label.into()],
        geometry: geometry(id, &corners).unwrap(),
    }
}
const AXIS: Uses = Uses {
    axis: true,
    surface: false,
};
fn anchored(candidates: &[Candidate]) -> Anchor {
    let reference = AxisFrom {
        instance_id: "lid".into(),
        entity_id: "face:1".into(),
    };
    anchor(&reference, AXIS, candidates).unwrap()
}
#[test]
fn a_renumbered_face_is_found_again_and_the_request_follows_it() {
    let saved = anchored(&[
        bore("face:1", "feat:a/side", 0., 0., 1.),
        bore("face:2", "feat:b/side", 30., 0., 1.),
    ]);
    let now = [
        bore("face:1", "feat:b/side", 30., 0., 1.),
        bore("face:7", "feat:a/side", 1., 0., 1.),
    ];
    let found = find_again(&saved, AXIS, &now, 50.).unwrap();
    assert_eq!(found.id, "face:7");
    let mut args = request(
        json!([{"label":"Open","moves":[{"type":"axis","parts":["lid"],"axis":{"instance_id":"lid","entity_id":"face:1"},"turn_deg":90}]}]),
    );
    retarget(
        &mut args,
        &Found::from([(("lid".into(), "face:1".into()), ("face:7".into(), true))]),
    );
    let Move::Axis { axis, turn_deg, .. } = &args.steps[0].moves[0] else {
        panic!("an axis move");
    };
    assert_eq!(axis.entity_id, "face:7");
    assert_eq!(*turn_deg, -90., "a reversed axis turns the other way");
}
#[test]
fn a_missing_or_ambiguous_face_is_refused() {
    let saved = anchored(&[
        bore("face:1", "feat:holes/side", 0., 0., 1.),
        bore("face:2", "feat:holes/side", 20., 0., 1.),
    ]);
    // Its neighbour is not it, and no id is taken on trust.
    let gone = [bore("face:1", "feat:holes/side", 20., 0., 1.)];
    assert!(find_again(&saved, AXIS, &gone, 100.).is_none());
    let either = [
        bore("face:3", "feat:holes/side", -5., 0., 1.),
        bore("face:4", "feat:holes/side", 5., 0., 1.),
    ];
    assert!(find_again(&saved, AXIS, &either, 100.).is_none());
    assert!(find_again(&saved, AXIS, &[], 100.).is_none());
}
#[test]
fn a_lengthened_bore_keeps_its_axis_instead_of_switching_to_a_neighbor() {
    let saved = anchored(&[
        bore("face:1", "holes", 0., 0., 1.),
        bore("face:2", "holes", 20., 0., 1.),
    ]);
    let mut extended = bore("face:7", "holes", 0., 35., 1.);
    extended.geometry.radius = Some(6.);
    let now = [bore("face:1", "holes", 20., 0., 1.), extended];
    assert_eq!(find_again(&saved, AXIS, &now, 100.).unwrap().id, "face:7");
}

#[test]
fn trimming_a_contact_face_preserves_the_plane_but_tilting_it_does_not() {
    let face = |x: f64| Candidate {
        id: "face:1".into(),
        labels: vec![],
        geometry: Geometry {
            kind: Kind::Flat,
            position: [x, 0., 0.],
            direction: DVec3::Z.to_array(),
            radius: None,
            hollow: None,
        },
    };
    let contact = Uses {
        surface: true,
        axis: false,
    };
    let reference = AxisFrom {
        instance_id: "lid".into(),
        entity_id: "face:1".into(),
    };
    let saved = anchor(&reference, contact, &[face(0.)]).unwrap();
    let mut now = [face(40.)];
    assert!(find_again(&saved, contact, &now, 50.).is_some());
    now[0].geometry.direction = DVec3::new(0.01, 0., 1.).normalize().to_array();
    assert!(find_again(&saved, contact, &now, 50.).is_none());
}

#[test]
fn pieces_of_one_bore_are_the_same_axis() {
    let saved = anchored(&[bore("face:1", "feat:bore/side", 0., 0., 1.)]);
    let pieces = [
        bore("face:4", "feat:bore/side", 0., 0., 0.5),
        bore("face:5", "feat:bore/side", 0., 14., 0.5),
    ];
    assert!(find_again(&saved, AXIS, &pieces, 50.).is_some());
}
#[test]
fn an_old_file_loads_and_the_list_keeps_the_newest_of_each_title() {
    let args =
        request(json!([{"label":"Open","moves":[{"type":"joint","joint_id":"hinge","to":1}]}]));
    let old = read_saved(&serde_json::to_vec(&args).unwrap(), 7).unwrap();
    assert_eq!((old.saved_at, old.anchors.len()), (7, 0));
    assert_eq!(old.request.title, "Lid opening");
    assert!(read_saved(b"{}", 7).is_none());
    let entry = |at, id: &str, title: &str| (at, id.to_owned(), title.to_owned());
    let listed = newest(vec![
        entry(1, "a", "Lid opening"),
        entry(3, "b", " lid Opening "),
        entry(2, "c", "Latch"),
    ]);
    let ids: Vec<_> = listed.iter().map(|motion| motion.id.as_str()).collect();
    assert_eq!(ids, ["b", "c"]);
}
fn hinge(limits: [f64; 2]) -> (Value, JointState) {
    let mechanism = json!({"joints":[{"id":"lid_hinge","parent":"base","child":"lid","kind":{"type":"revolute","axis":[0,1,0]},"limits":limits}]});
    let joint = scene(mechanism.clone())
        .mechanism
        .evaluate()
        .unwrap()
        .joints
        .remove(0);
    (mechanism, joint)
}
fn targets(args: &ShowMotion) -> Vec<f64> {
    args.steps
        .iter()
        .map(|step| match step.moves[0] {
            Move::Joint { to, .. } => to,
            Move::Axis { .. } => panic!("a joint move"),
        })
        .collect()
}
#[test]
fn a_joint_plays_to_both_limits_and_back() {
    let (mechanism, joint) = hinge([-1., 1.]);
    let args = joint_request("w", "r", &joint, 1.).unwrap();
    check(&args).unwrap();
    assert_eq!(args.title, "Lid hinge");
    assert_eq!(targets(&args), [1., -1., 0.]);
    let planned = plan(&args, scene(mechanism)).unwrap();
    assert!(!planned.assumed);
    // A step that would not move is left out.
    let (_, closed) = hinge([0., 1.]);
    assert_eq!(
        targets(&joint_request("w", "r", &closed, 1.).unwrap()),
        [1., 0.]
    );
}
#[test]
fn a_free_joint_turns_once() {
    let (mechanism, joint) = hinge([-FREE_TURN_RAD, FREE_TURN_RAD]);
    let args = joint_request("w", "r", &joint, 1.).unwrap();
    assert_eq!(targets(&args), [TAU]);
    let planned = plan(&args, scene(mechanism)).unwrap();
    assert!(planned.replies[0].stopped_early.is_empty());
}

#[test]
fn replay_only_drops_missing_stationary_bystanders() {
    let mut args = request(
        json!([{"label":"Open","moves":[{"type":"axis","parts":["lid"],"axis":{"instance_id":"lid","entity_id":"face:1"},"turn_deg":5}]}]),
    );
    args.still = vec!["base".into(), "steel_bolt".into()];
    args.connections.push(Connection::Fixed {
        parts: vec!["base".into(), "plate".into()],
    });
    let model = json!({"parts":[{"instance_id":"base"},{"instance_id":"lid"},{"instance_id":"plate"},{"instance_id":"printed_bolt"}]});
    reconcile_parts(&mut args, &model).unwrap();
    assert_eq!(args.still, ["base"]);
    let mut ungrounded = args.clone();
    ungrounded.still = vec!["steel_bolt".into()];
    assert!(reconcile_parts(&mut ungrounded, &model).is_err());
    args.connections.push(Connection::Fixed {
        parts: vec!["base".into(), "steel_bolt".into()],
    });
    assert!(reconcile_parts(&mut args, &model).is_err());
}
