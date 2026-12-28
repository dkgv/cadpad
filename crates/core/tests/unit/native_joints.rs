use super::*;
use serde_json::json;

fn document(extra: Value) -> Document {
    let occurrence = |id: &str, extra: Value| {
        let mut value = json!({"id":format!("occ:{id}"),"name":id,"part":"part:box"});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
    };
    let mut value = json!({
        "schema":"cadpad.native/1","version":1,"name":"Joints","units":"mm",
        "parameters":{"reach":{"value":30,"unit":"mm"}},
        "frames":{"pin":{"origin":["reach",0,0]}},
        "parts":[{"id":"part:box","name":"box","features":[{"id":"feat:box","kind":"box","params":{"size":[1,1,1]}}]}],
        "occurrences":[
            occurrence("base", json!({})),
            occurrence("arm", json!({"position":[10,0,5]})),
            occurrence("tip", json!({"parent":"occ:arm","position":[10,0,0]})),
            occurrence("wheels", json!({"position":[0,50,0],"pattern":{"kind":"linear","count":2,"step":[20,0,0]}}))
        ],
        "outputs":[{"id":"out:all","occurrences":["occ:base","occ:arm","occ:tip","occ:wheels"],"formats":["stl"]}]
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Document::from_value(value).unwrap()
}
fn parts() -> Value {
    let part = |name: &str, occurrence: &str, position: [f64; 3]| json!({"instance_id":name,"position":position,"native":{"occurrence":occurrence}});
    json!([
        part("base", "occ:base", [0., 0., 0.]),
        part("arm", "occ:arm", [10., 0., 5.]),
        part("tip", "occ:tip", [20., 0., 5.]),
        part("wheels", "occ:wheels", [0., 50., 0.]),
        part("wheels#2", "occ:wheels[1]", [20., 50., 0.])
    ])
}
fn mechanism(extra: Value) -> (Mechanism, Vec<String>) {
    let (definition, issues) = convert(&document(extra), &parts()).unwrap();
    (Mechanism::new(definition, &parts()).unwrap(), issues)
}
fn position(mechanism: &Mechanism, part: &str) -> [f64; 3] {
    mechanism.evaluate().unwrap().poses[part].position
}
fn near(actual: [f64; 3], expected: [f64; 3]) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "{actual:?} != {expected:?}"
    );
}
fn assert_as_built(mechanism: &Mechanism) {
    let evaluation = mechanism.evaluate().unwrap();
    for part in parts().as_array().unwrap() {
        let pose = &evaluation.poses[part["instance_id"].as_str().unwrap()];
        near(
            pose.position,
            serde_json::from_value(part["position"].clone()).unwrap(),
        );
        assert!((pose.quaternion[3].abs() - 1.).abs() < 1e-12, "{pose:?}");
    }
}

#[test]
fn rest_is_what_was_built_and_nested_parts_are_carried() {
    let (mut hinge, issues) = mechanism(json!({"joints":[
        {"id":"hinge","kind":"revolute","parent":"occ:base","child":"occ:arm","axis":[0,0,2],"initial":30,"limits":[0,120]}
    ]}));
    assert!(issues.is_empty(), "{issues:?}");
    assert_as_built(&hinge);
    // Rest is 30 degrees, so 120 degrees is a quarter turn about the arm's origin.
    let (reached, clamped) = hinge.set("hinge", 120_f64.to_radians(), "rad").unwrap();
    assert!(!clamped && (reached.to_degrees() - 120.).abs() < 1e-9);
    near(position(&hinge, "arm"), [10., 0., 5.]);
    near(position(&hinge, "tip"), [10., 10., 5.]);
    near(position(&hinge, "base"), [0., 0., 0.]);
    assert!(
        hinge.set("hinge", 3., "rad").unwrap().1,
        "limits are in degrees"
    );
}
#[test]
fn slides_are_millimetres_and_a_pattern_moves_as_one() {
    let (mut slide, issues) = mechanism(json!({"joints":[
        {"id":"slide","kind":"prismatic","child":"occ:wheels","axis":[0,1,0],"initial":12,"limits":[0,25]}
    ]}));
    assert!(issues.is_empty(), "{issues:?}");
    assert_as_built(&slide);
    slide.set("slide", 0.025, "m").unwrap();
    near(position(&slide, "wheels"), [0., 63., 0.]);
    near(position(&slide, "wheels#2"), [20., 63., 0.]);
}
#[test]
fn a_frame_sets_the_pivot_from_parameters() {
    let (mut hinge, _) = mechanism(json!({"joints":[
        {"id":"hinge","kind":"revolute","child":"occ:arm","parent_frame":"pin","axis":[0,0,1]}
    ]}));
    assert_as_built(&hinge);
    hinge.set("hinge", std::f64::consts::PI, "rad").unwrap();
    near(position(&hinge, "arm"), [50., 0., 5.]);
    near(position(&hinge, "tip"), [40., 0., 5.]);
}
#[test]
fn gears_convert_units_and_drive_the_second_joint() {
    let (mut rack, issues) = mechanism(json!({
        "joints":[
            {"id":"pinion","kind":"revolute","child":"occ:arm","axis":[0,0,1],"initial":10},
            {"id":"rack","kind":"prismatic","child":"occ:base","axis":[1,0,0]}
        ],
        "constraints":[{"id":"mesh","kind":"gear","target_a":"pinion","target_b":"rack","ratio":0.5,"offset":1}]
    }));
    assert!(issues.is_empty(), "{issues:?}");
    assert_as_built(&rack);
    // Half a millimetre per degree over 80 degrees.
    rack.set("pinion", 90_f64.to_radians(), "rad").unwrap();
    near(position(&rack, "base"), [40., 0., 0.]);
}
#[test]
fn joints_that_cannot_move_are_reported_and_leave_the_rest_working() {
    let (mechanism, issues) = mechanism(json!({
        "joints":[
            {"id":"a","kind":"revolute","child":"occ:arm","axis":[0,0,1]},
            {"id":"b","kind":"revolute","child":"occ:arm","axis":[1,0,0]},
            {"id":"c","kind":"path","child":"occ:base"},
            {"id":"d","kind":"prismatic","child":"occ:wheels","axis":[1,0,0],"initial":9,"limits":[0,5]}
        ],
        "constraints":[{"id":"mesh","kind":"gear","target_a":"a","target_b":"d"}]
    }));
    assert_as_built(&mechanism);
    assert_eq!(issues.len(), 4, "{issues:?}");
    assert_eq!(
        mechanism
            .evaluate()
            .unwrap()
            .joints
            .iter()
            .filter(|joint| joint.kind != "fixed")
            .count(),
        1
    );
}
