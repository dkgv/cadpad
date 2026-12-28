use cadpad_core::kinematics::{self, Mechanism};
use serde_json::{Value, json};
use std::f64::consts::FRAC_PI_2;
fn parts() -> Value {
    json!([{"instance_id":"rail","position":[10,20,30]},{"instance_id":"carriage","position":[0,0,0]},{"instance_id":"arm","position":[0,0,0]}])
}
fn definition() -> Value {
    json!({"schema_version":1,"joints":[
     {"id":"hinge","parent":"carriage","child":"arm","kind":{"type":"revolute","axis":[0,0,1]},"parent_frame":{"position_m":[0.01,0,0]},"child_frame":{"position_m":[-0.01,0,0]},"initial":0,"limits":[-3.2,3.2]},
     {"id":"slide","parent":"rail","child":"carriage","kind":{"type":"prismatic","axis":[1,0,0]},"parent_frame":{"position_m":[0,0,0.013]},"initial":0.02,"limits":[-0.08,0.08]}
    ]})
}
fn near(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert!((a - b).abs() < 1e-10, "{actual:?} != {expected:?}");
    }
}
#[test]
fn nested_frames_unit_conversion_rotation_and_downstream_motion_are_exact() {
    let mut mechanism =
        Mechanism::new(kinematics::decode(&definition()).unwrap(), &parts()).unwrap();
    let first = mechanism.evaluate().unwrap();
    near(&first.poses["carriage"].position, &[30., 20., 43.]);
    near(&first.poses["arm"].position, &[50., 20., 43.]);
    assert_eq!(first.joints[0].id, "slide");
    assert_eq!(first.joints[0].unit, "m");
    assert_eq!(first.joints[1].unit, "rad");
    mechanism.set("hinge", FRAC_PI_2, "rad").unwrap();
    let second = mechanism.evaluate().unwrap();
    near(&second.poses["arm"].position, &[40., 30., 43.]);
    near(
        &second.poses["arm"].quaternion,
        &[0., 0., (0.5_f64).sqrt(), (0.5_f64).sqrt()],
    );
    let (applied, clamped) = mechanism.set("slide", 1., "m").unwrap();
    assert!(clamped);
    assert_eq!(applied, 0.08);
    let third = mechanism.evaluate().unwrap();
    near(&third.poses["carriage"].position, &[90., 20., 43.]);
    near(&third.poses["arm"].position, &[100., 30., 43.]);
    assert!(mechanism.set("slide", 10., "mm").is_err());
    assert!(mechanism.set("slide", f64::NAN, "m").is_err());
    near(
        &mechanism.evaluate().unwrap().poses["arm"].position,
        &third.poses["arm"].position,
    );
}
#[test]
fn fixed_world_frames_and_joint_frame_rotation_use_xyzw_right_handed_axes() {
    let s = (0.5_f64).sqrt();
    let value = json!({"joints":[{"id":"slide","parent":null,"child":"carriage","kind":{"type":"prismatic","axis":[1,0,0]},"parent_frame":{"position_m":[0.1,0,0],"quaternion":[0,0,s,s]},"initial":0.02,"limits":[0,0.04]}, {"id":"weld","parent":"carriage","child":"arm","kind":{"type":"fixed"},"parent_frame":{"position_m":[0.01,0,0]}}]});
    let mut mechanism = Mechanism::new(kinematics::decode(&value).unwrap(), &parts()).unwrap();
    let state = mechanism.evaluate().unwrap();
    near(&state.poses["carriage"].position, &[100., 20., 0.]);
    near(&state.poses["arm"].position, &[100., 30., 0.]);
    near(&state.joints[0].axis_world, &[0., 1., 0.]);
    assert!(mechanism.set("weld", 0., "m").is_err());
}
#[test]
fn invalid_tree_axes_frames_limits_and_missing_instances_are_rejected() {
    let mut value = definition();
    value["joints"][1]["parent"] = json!("arm");
    assert!(kinematics::decode(&value).is_err());
    let mut value = definition();
    value["joints"][0]["child"] = json!("carriage");
    assert!(kinematics::decode(&value).is_err());
    let mut value = definition();
    value["joints"][0]["id"] = json!("slide");
    assert!(kinematics::decode(&value).is_err());
    for (field, data) in [("axis", json!([0, 0, 0])), ("axis", json!([2, 0, 0]))] {
        let mut value = definition();
        value["joints"][0]["kind"][field] = data;
        assert!(kinematics::decode(&value).is_err());
    }
    let mut value = definition();
    value["joints"][0]["parent_frame"]["quaternion"] = json!([0, 0, 0, 2]);
    assert!(kinematics::decode(&value).is_err());
    let mut value = definition();
    value["joints"][0]["limits"] = json!([1, -1]);
    assert!(kinematics::decode(&value).is_err());
    let mut value = definition();
    value["joints"][0]["initial"] = json!(4);
    assert!(kinematics::decode(&value).is_err());
    let mut value = definition();
    value["joints"][0]["child"] = json!("missing");
    assert!(Mechanism::new(kinematics::decode(&value).unwrap(), &parts()).is_err());
    assert!(kinematics::decode(&json!({"schema_version":2})).is_err());
    assert!(kinematics::decode(&json!({"unsupported":true})).is_err());
}

#[test]
fn unrepresentable_wire_pose_rolls_back_the_coordinate() {
    let mut value = definition();
    value["joints"][1]["limits"] = json!([0, 1e308]);
    let mut mechanism = Mechanism::new(kinematics::decode(&value).unwrap(), &parts()).unwrap();
    let before = mechanism.evaluate().unwrap();
    assert!(mechanism.set("slide", 1e308, "m").is_err());
    near(
        &mechanism.evaluate().unwrap().poses["carriage"].position,
        &before.poses["carriage"].position,
    );
}

fn one_part(joints: Value, links: &[&str]) -> Mechanism {
    let value = json!({"joints":joints,"links":links});
    let parts = json!([{"instance_id":"part","position":[0,0,0]}]);
    Mechanism::new(kinematics::decode(&value).unwrap(), &parts).unwrap()
}
#[test]
fn a_screw_advances_its_lead_per_turn_and_left_hand_threads_reverse() {
    for (lead, expected) in [(0.002, 1.), (-0.002, -1.)] {
        let mut mechanism = one_part(
            json!([{"id":"thread","parent":null,"child":"part","kind":{"type":"screw","axis":[0,0,1],"lead_m":lead},"parent_frame":{"position_m":[0.01,0,0]},"child_frame":{"position_m":[0.005,0,0]},"initial":0,"limits":[0,20]}]),
            &[],
        );
        mechanism
            .set("thread", std::f64::consts::PI, "rad")
            .unwrap();
        let state = mechanism.evaluate().unwrap();
        near(&state.poses["part"].position, &[15., 0., expected]);
        assert_eq!(state.joints[0].kind, "screw");
        assert!(mechanism.set("thread", 0.001, "m").is_err());

        // The swept spans must carry the part along the same helix.
        let target = std::f64::consts::TAU;
        let spans = mechanism.sweep_spans("thread", target).unwrap();
        let mut point = glam::DVec3::from_array(state.poses["part"].position) * 0.001;
        for span in &spans {
            let turn = glam::DQuat::from_scaled_axis(span.rotation_vector);
            point = turn * (point - span.pivot_m) + span.pivot_m + span.translation_m;
        }
        mechanism.set("thread", target, "rad").unwrap();
        near(
            &(point * 1000.).to_array(),
            &mechanism.evaluate().unwrap().poses["part"].position,
        );
    }
    for lead in [json!(0), json!(1e9)] {
        let value = json!({"joints":[{"id":"thread","parent":null,"child":"part","kind":{"type":"screw","axis":[0,0,1],"lead_m":lead},"limits":[0,1]}]});
        assert!(kinematics::decode(&value).is_err());
    }
}
#[test]
fn links_give_one_part_several_freedoms_without_being_published() {
    // A shaft in a hole: slides along and turns about the same axis.
    let mut shaft = one_part(
        json!([
            {"id":"slide","parent":null,"child":"sleeve","kind":{"type":"prismatic","axis":[0,0,1]},"limits":[0,0.1]},
            {"id":"turn","parent":"sleeve","child":"part","kind":{"type":"revolute","axis":[0,0,1]},"child_frame":{"position_m":[-0.01,0,0]},"limits":[-4,4]}
        ]),
        &["sleeve"],
    );
    shaft.set("slide", 0.03, "m").unwrap();
    shaft.set("turn", FRAC_PI_2, "rad").unwrap();
    let state = shaft.evaluate().unwrap();
    near(&state.poses["part"].position, &[0., 10., 30.]);
    assert_eq!(state.poses.len(), 1);
    let spans = shaft.sweep_spans("turn", 0.).unwrap();
    near(&spans[0].pivot_m.to_array(), &[0., 0., 0.03]);

    // A ball joint: three turns through one point.
    let mut ball = one_part(
        json!([
            {"id":"x","parent":null,"child":"l1","kind":{"type":"revolute","axis":[1,0,0]},"limits":[-4,4]},
            {"id":"y","parent":"l1","child":"l2","kind":{"type":"revolute","axis":[0,1,0]},"limits":[-4,4]},
            {"id":"z","parent":"l2","child":"part","kind":{"type":"revolute","axis":[0,0,1]},"child_frame":{"position_m":[-0.01,0,0]},"limits":[-4,4]}
        ]),
        &["l1", "l2"],
    );
    ball.set("z", FRAC_PI_2, "rad").unwrap();
    ball.set("x", FRAC_PI_2, "rad").unwrap();
    near(
        &ball.evaluate().unwrap().poses["part"].position,
        &[0., 0., 10.],
    );
}
#[test]
fn links_must_be_moved_by_a_joint_and_not_reuse_an_instance() {
    let joint = json!([{"id":"slide","parent":null,"child":"part","kind":{"type":"prismatic","axis":[0,0,1]},"limits":[0,1]}]);
    assert!(kinematics::decode(&json!({"joints":joint,"links":["loose"]})).is_err());
    let definition = kinematics::decode(&json!({"joints":joint,"links":["part"]})).unwrap();
    let parts = json!([{"instance_id":"part","position":[0,0,0]}]);
    assert!(Mechanism::new(definition, &parts).is_err());
}
