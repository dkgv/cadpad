use super::*;
use super::super::expr::ExprValue;

pub(super) fn plate_value() -> Value {
    json!({
        "schema": SCHEMA, "version": 1, "name": "Plate", "units": "mm",
        "parameters": {
            "width": {"value": 100.0, "unit": "mm"},
            "depth": {"value": 60.0, "unit": "mm"},
            "thickness": {"value": 5.0, "unit": "mm"},
            "hole": {"expression": "width / 10", "unit": "mm", "minimum": 1.0}
        },
        "materials": {"aluminium": {"density_kg_m3": 2700.0}},
        "parts": [{
            "id": "part:plate", "name": "plate", "material": "aluminium",
            "features": [
                {"id": "feat:base", "kind": "box",
                 "params": {"size": ["width", "depth", "thickness"]}},
                {"id": "feat:hole", "kind": "hole",
                 "params": {"diameter": "hole", "at": [20, 20]}}
            ],
            "references": [
                {"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"},
                {"id": "ref:wall", "feature": "feat:hole", "role": "wall", "expected": "one"}
            ]
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate"}],
        "outputs": [{"id": "out:main", "occurrences": ["occ:plate"], "formats": ["step", "stl"]}]
    })
}

#[test]
fn compiles_a_plate_with_stable_node_keys() {
    let document = Document::from_value(plate_value()).unwrap();
    let compiled = document.compile().unwrap();
    assert_eq!(compiled.plan.parts.len(), 1);
    assert!(!compiled.plan.parts[0].key.is_empty());
    assert_eq!(compiled.plan.occurrences.len(), 1);
    assert!(!compiled.nodes.is_empty());
    assert!(
        compiled
            .nodes
            .iter()
            .any(|node| node.id == "part:part:plate")
    );
    assert!(canonical_sort(&compiled.nodes).is_ok());
    let again = document.compile().unwrap();
    assert_eq!(compiled.digest, again.digest);
    assert_eq!(
        compiled.nodes.iter().map(|n| &n.key).collect::<Vec<_>>(),
        again.nodes.iter().map(|n| &n.key).collect::<Vec<_>>()
    );
}

#[test]
fn rejects_unknown_fields_duplicate_ids_and_unknown_operations() {
    let mut value = plate_value();
    value["extra"] = json!(1);
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "INVALID_DOCUMENT"
    );
    let mut value = plate_value();
    value["parts"][0]["features"][1]["id"] = json!("feat:base");
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "DUPLICATE_ID"
    );
    let mut value = plate_value();
    value["parts"][0]["features"][0]["kind"] = json!("teleport");
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "UNSUPPORTED_OPERATION"
    );
}

#[test]
fn invalidation_separates_geometry_from_pose_and_appearance() {
    let document = Document::from_value(plate_value()).unwrap();
    let first = document.compile().unwrap();
    let mut changed = document.clone();
    changed.parameters.get_mut("hole").unwrap().value = Some(ExprValue::Number(8.0));
    changed.parameters.get_mut("hole").unwrap().expression = None;
    let second = changed.compile().unwrap();
    let dirty = second.invalidation_from(&first);
    assert!(dirty.geometry);
    assert!(dirty.changed.contains("parameter:hole"));
    assert!(dirty.changed.iter().any(|id| id.starts_with("feature:")));

    let mut posed = document.clone();
    posed.occurrences[0].rotation = vec![json!(0), json!(0), json!(15)];
    let posed = posed.compile().unwrap();
    let pose_dirty = posed.invalidation_from(&first);
    assert!(!pose_dirty.geometry);
    assert!(pose_dirty.pose);
    assert!(pose_dirty.changed.contains("occurrence:occ:plate"));

    let mut colored = document.clone();
    colored.parts[0].color = Some([1.0, 0.0, 0.0]);
    let colored = colored.compile().unwrap();
    let appearance = colored.invalidation_from(&first);
    assert!(appearance.appearance);
    assert!(!appearance.geometry);
    assert!(!appearance.mesh_quality);
    assert!(dirty.mesh_quality && dirty.requirements);
    assert!(!pose_dirty.geometry && pose_dirty.requirements);
}

#[test]
fn named_frames_place_occurrences_and_participate_in_the_graph() {
    let mut value = plate_value();
    value["frames"] = json!({
        "frame:assembly": {"name": "assembly", "origin": [10, 20, 0], "rotation": [0, 0, 90]}
    });
    value["occurrences"][0]["frame"] = json!("frame:assembly");
    let document = Document::from_value(value).unwrap();
    let compiled = document.compile().unwrap();
    assert_eq!(
        compiled.plan.occurrences[0].frame_rotation,
        [0.0, 0.0, 90.0]
    );
    assert_eq!(compiled.plan.occurrences[0].position, [10.0, 20.0, 0.0]);
    assert!(
        compiled
            .nodes
            .iter()
            .any(|node| node.id == "frame:frame:assembly")
    );
    assert!(compiled.reverse["frame:frame:assembly"].contains(&"occurrence:occ:plate".into()));
    assert!(canonical_sort(&compiled.nodes).is_ok());
}

#[test]
fn construction_frames_reject_degenerate_plane_directions() {
    let mut value = plate_value();
    value["frames"] = json!({
        "frame:cut": {"name": "cut", "kind": "plane", "origin": [0, 0, 5], "direction": [0, 0, 0]}
    });
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "INVALID_DOCUMENT"
    );
    let mut value = plate_value();
    value["frames"] = json!({
        "frame:cut": {"name": "cut", "kind": "plane", "origin": [0, 0, 5], "direction": [0, 0, 1]}
    });
    let compiled = Document::from_value(value).unwrap().compile().unwrap();
    assert!(
        compiled
            .nodes
            .iter()
            .any(|node| node.id == "frame:frame:cut")
    );
}

#[test]
fn projected_frame_origins_land_on_the_named_plane() {
    let mut value = plate_value();
    value["frames"] = json!({
        "frame:floor": {"name": "floor", "kind": "plane", "origin": [0, 0, 5], "direction": [0, 0, 1]},
        "frame:probe": {"name": "probe", "kind": "point", "origin": [10, 20, 40], "project_onto": "frame:floor"}
    });
    value["occurrences"][0]["frame"] = json!("frame:probe");
    let compiled = Document::from_value(value).unwrap().compile().unwrap();
    assert_eq!(compiled.plan.occurrences[0].position, [10.0, 20.0, 5.0]);
    assert!(compiled.reverse["frame:frame:floor"].contains(&"frame:frame:probe".into()));
}

#[test]
fn frame_offsets_apply_after_projection_and_degenerate_supports_fail() {
    let mut value = plate_value();
    value["frames"] = json!({
        "frame:floor": {"name": "floor", "kind": "plane", "origin": [0, 0, 5], "direction": [0, 0, 1]},
        "frame:probe": {
            "name": "probe", "kind": "point", "origin": [10, 20, 40],
            "project_onto": "frame:floor", "offset": 7
        }
    });
    value["occurrences"][0]["frame"] = json!("frame:probe");
    let compiled = Document::from_value(value).unwrap().compile().unwrap();
    assert_eq!(compiled.plan.occurrences[0].position, [10.0, 20.0, 12.0]);

    let mut value = plate_value();
    value["parameters"]["zero"] = json!({"value": 0.0, "unit": "scalar"});
    value["frames"] = json!({
        "frame:cut": {"name": "cut", "kind": "axis", "origin": [0, 0, 5], "direction": ["zero", 0, 0]}
    });
    let error = Document::from_value(value).unwrap().compile().unwrap_err();
    assert_eq!(error.code(), "INVALID_DOCUMENT");
    assert!(error.to_string().contains("degenerate direction"));

    let mut value = plate_value();
    value["frames"] = json!({
        "frame:lost": {"name": "lost", "kind": "point", "project_onto": "frame:missing"}
    });
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "UNKNOWN_REFERENCE"
    );
}

#[test]
fn mates_reference_occurrences_and_reject_cycles() {
    let mut value = plate_value();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:pin","name":"pin","features":[
            {"id":"feat:pin","kind":"cylinder","params":{"diameter":4,"height":10}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:pin","name":"pin","part":"part:pin","position":[0,0,5]
    }));
    value["mates"] = json!([
        {"id":"mate:seat","kind":"coincident","moving":"occ:pin","fixed":"occ:plate","moving_feature":"feat:pin","fixed_feature":"feat:base","offset_mm":12.0}
    ]);
    let compiled = Document::from_value(value.clone())
        .unwrap()
        .compile()
        .unwrap();
    assert!(
        compiled
            .nodes
            .iter()
            .any(|node| node.id == "mate:mate:seat")
    );
    assert!(compiled.reverse["occurrence:occ:pin"].contains(&"mate:mate:seat".into()));
    let pin = compiled
        .plan
        .occurrences
        .iter()
        .find(|occurrence| occurrence.id == "occ:pin")
        .unwrap();
    // Coincident+offset places the pin on the plate origin raised by 12 mm,
    // replacing the authored [0,0,5] translation.
    assert_eq!(pin.position, [0.0, 0.0, 12.0]);

    value["mates"] = json!([
        {"id":"mate:a","kind":"coincident","moving":"occ:pin","fixed":"occ:plate"},
        {"id":"mate:b","kind":"coincident","moving":"occ:plate","fixed":"occ:pin"}
    ]);
    assert_eq!(
        Document::from_value(value.clone()).unwrap_err().code(),
        "DEPENDENCY_CYCLE"
    );
    value["mates"] = json!([
        {"id":"mate:missing","kind":"coincident","moving":"occ:ghost","fixed":"occ:plate"}
    ]);
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "UNKNOWN_REFERENCE"
    );
}

#[test]
fn joints_constraints_and_mounts_compile_and_reject_missing_or_cycles() {
    let mut value = plate_value();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:pin","name":"pin","features":[
            {"id":"feat:pin","kind":"cylinder","params":{"diameter":4,"height":10}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:pin","name":"pin","part":"part:pin","position":[0,0,0]
    }));
    value["joints"] = json!([
        {"id":"joint:slide","kind":"prismatic","parent":"occ:plate","child":"occ:pin","axis":[0,0,1],"initial":15.0,"limits":[0.0,30.0]}
    ]);
    value["constraints"] = json!([
        {"id":"con:dist","kind":"distance","target_a":"occ:plate","target_b":"occ:pin","value":15.0}
    ]);
    value["mounts"] = json!([
        {"id":"mount:base","occurrence":"occ:plate","face_ref":"feat:base/top","opening_refs":["feat:hole/wall"]}
    ]);
    let compiled = Document::from_value(value.clone())
        .unwrap()
        .compile()
        .unwrap();
    assert!(compiled.nodes.iter().any(|n| n.id == "joint:joint:slide"));
    assert!(compiled.nodes.iter().any(|n| n.id == "constraint:con:dist"));
    assert!(compiled.nodes.iter().any(|n| n.id == "mount:mount:base"));
    let pin = compiled
        .plan
        .occurrences
        .iter()
        .find(|o| o.id == "occ:pin")
        .unwrap();
    assert_eq!(pin.position, [0.0, 0.0, 15.0]);

    // Joint + mate cycle is detected.
    let mut cycled = value.clone();
    cycled["mates"] = json!([
        {"id":"mate:back","kind":"coincident","moving":"occ:plate","fixed":"occ:pin"}
    ]);
    assert_eq!(
        Document::from_value(cycled).unwrap_err().code(),
        "DEPENDENCY_CYCLE"
    );

    // Missing joint target in gear constraint is detected.
    let mut missing_gear = value.clone();
    missing_gear["constraints"] = json!([
        {"id":"con:gear","kind":"gear","target_a":"joint:slide","target_b":"joint:ghost","ratio":2.0}
    ]);
    assert_eq!(
        Document::from_value(missing_gear).unwrap_err().code(),
        "UNKNOWN_REFERENCE"
    );

    // Missing occurrence in mount is detected.
    let mut missing_mount = value;
    missing_mount["mounts"] = json!([
        {"id":"mount:bad","occurrence":"occ:ghost","face_ref":"feat:base/top"}
    ]);
    assert_eq!(
        Document::from_value(missing_mount).unwrap_err().code(),
        "UNKNOWN_REFERENCE"
    );
}

#[test]
fn reference_diagnostics_detect_broken_suppressed_and_mate_bindings() {
    let mut value = plate_value();
    value["parts"][0]["references"] = json!([
        {"id":"ref:top","feature":"feat:base","role":"top","expected":"one"},
        {"id":"ref:wall","feature":"feat:hole","role":"wall","expected":"one"}
    ]);
    value["annotations"] = json!([
        {"id":"ann:w","label":"width","part":"part:plate"}
    ]);
    let mut doc = Document::from_value(value).unwrap();
    // Simulate a suppressed feature and a stale role after an operation edit.
    doc.parts[0].features[1].suppressed = true;
    doc.parts[0].references[0].role = "missing_role".into();
    let diags = doc.diagnose_references();
    let bad = diags.iter().find(|d| d.id == "ref:top").unwrap();
    assert_eq!(bad.status, "broken");
    assert!(bad.candidates.contains(&"top".to_string()));
    let suppressed = diags.iter().find(|d| d.id == "ref:wall").unwrap();
    assert_eq!(suppressed.status, "suppressed");
    assert!(
        diags
            .iter()
            .any(|d| d.scope == "annotation" && d.status == "ok")
    );
}

#[test]
fn native_joints_and_constraints_convert_to_mechanism_and_validate_poses() {
    let mut value = plate_value();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:arm","name":"arm","features":[
            {"id":"feat:arm","kind":"box","params":{"size":[50,10,5]}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:arm","name":"arm","part":"part:arm","position":[0,0,0]
    }));
    value["joints"] = json!([
        {"id":"joint:hinge","kind":"revolute","parent":"occ:plate","child":"occ:arm","axis":[0,0,1],"initial":0.0,"limits":[0.0,1.57]}
    ]);
    let compiled = Document::from_value(value).unwrap().compile().unwrap();
    let mech_def = compiled.plan.to_mechanism_definition().unwrap();
    let parts = json!([
        {"instance_id":"occ:plate","name":"plate","position":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0]},
        {"instance_id":"occ:arm","name":"arm","position":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0]}
    ]);
    let mut mech = crate::kinematics::Mechanism::new(mech_def, &parts).unwrap();
    let (applied, clamped) = mech.set("joint:hinge", 0.5, "rad").unwrap();
    assert!(!clamped);
    assert!((applied - 0.5).abs() < 1e-9);
    assert!(mech.evaluate().is_ok());
    let (clamped_val, was_clamped) = mech.set("joint:hinge", 2.5, "rad").unwrap();
    assert!(was_clamped);
    assert!((clamped_val - 1.57).abs() < 1e-9);
}

#[test]
fn nested_occurrences_parent_in_the_graph_and_reject_cycles() {
    let mut value = plate_value();
    value["parts"].as_array_mut().unwrap().push(json!({
        "id":"part:pin","name":"pin","features":[
            {"id":"feat:pin","kind":"cylinder","params":{"diameter":4,"height":10}}
        ]
    }));
    value["occurrences"].as_array_mut().unwrap().push(json!({
        "id":"occ:pin","name":"pin","part":"part:pin","parent":"occ:plate","position":[20,0,5],
        "fastener":{"kind":"bolt","size":"M4","length":16}
    }));
    let compiled = Document::from_value(value.clone())
        .unwrap()
        .compile()
        .unwrap();
    let pin = compiled
        .plan
        .occurrences
        .iter()
        .find(|occurrence| occurrence.id == "occ:pin")
        .unwrap();
    assert_eq!(pin.parent.as_deref(), Some("occ:plate"));
    assert_eq!(pin.position, [20.0, 0.0, 5.0]);
    assert_eq!(pin.fastener.as_ref().unwrap().size, "M4");
    assert!(compiled.reverse["occurrence:occ:plate"].contains(&"occurrence:occ:pin".into()));

    value["occurrences"][0]["parent"] = json!("occ:pin");
    assert_eq!(
        Document::from_value(value).unwrap_err().code(),
        "INVALID_DOCUMENT"
    );
}

#[test]
fn graph_cycles_report_the_full_failing_path() {
    let nodes = vec![
        Node {
            id: "a".into(),
            kind: "test".into(),
            key: "a".into(),
            dependencies: vec!["b".into()],
        },
        Node {
            id: "b".into(),
            kind: "test".into(),
            key: "b".into(),
            dependencies: vec!["c".into()],
        },
        Node {
            id: "c".into(),
            kind: "test".into(),
            key: "c".into(),
            dependencies: vec!["a".into()],
        },
    ];
    let error = canonical_sort(&nodes).unwrap_err();
    assert_eq!(error.code(), "DEPENDENCY_CYCLE");
    let details = match error {
        Error::Domain { details, .. } => details,
        _ => unreachable!(),
    };
    assert_eq!(details["cycle"], json!(["a", "b", "c", "a"]));
}

#[test]
fn python_source_is_not_opened_as_an_empty_native_document() {
    let error = Document::parse(b"import cadquery as cq\nresult = cq.Workplane().box(1,1,1)\n")
        .unwrap_err();
    assert_eq!(error.code(), "LEGACY_PYTHON_MODEL");
    let error = Document::parse(b"from cadquery import Workplane\n").unwrap_err();
    assert_eq!(error.code(), "LEGACY_PYTHON_MODEL");
}

#[test]
fn legacy_v0_upgrades_and_future_versions_fail_closed() {
    let mut legacy = plate_value();
    legacy.as_object_mut().unwrap().remove("schema");
    legacy.as_object_mut().unwrap().remove("version");
    let document = Document::from_value(legacy).unwrap();
    assert_eq!(document.schema, SCHEMA);
    assert_eq!(document.version, VERSION);
    let mut future = plate_value();
    future["version"] = json!(99);
    let error = Document::from_value(future).unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_DOCUMENT_VERSION");
    let mut wrong = plate_value();
    wrong["schema"] = json!("cadpad.native/9");
    assert_eq!(
        Document::from_value(wrong).unwrap_err().code(),
        "UNSUPPORTED_DOCUMENT_VERSION"
    );
}

#[test]
fn external_assets_are_metadata_with_checked_paths_and_digests() {
    let mut value = plate_value();
    value["assets"] = json!({
        "bearing": {"path": "bearing.step", "kind": "step", "sha256": "a".repeat(64)}
    });
    let document = Document::from_value(value.clone()).unwrap();
    assert_eq!(document.assets["bearing"].path, "bearing.step");
    let reopened = Document::parse(&document.to_bytes().unwrap()).unwrap();
    assert_eq!(reopened, document);
    let mut broken = value.clone();
    broken["assets"]["bearing"]["path"] = json!("../outside.step");
    assert_eq!(
        Document::from_value(broken).unwrap_err().code(),
        "INVALID_REQUEST"
    );
    let mut broken = value;
    broken["assets"]["bearing"]["sha256"] = json!("not-a-hash");
    assert_eq!(
        Document::from_value(broken).unwrap_err().code(),
        "INVALID_DOCUMENT"
    );
}

fn profile_value(profile: Value) -> Value {
    let mut value = plate_value();
    value["parts"][0]["features"] = json!([{
        "id":"feat:profile","kind":"extrude",
        "params":{"profile":profile,"height":5}
    }]);
    value["parts"][0]["references"] = json!([]);
    value
}

#[test]
fn nested_profile_loops_are_resolved_validated_and_oriented() {
    let value = profile_value(json!({
        "kind":"rectangle","size":[40,30],"holes":[
            {"kind":"circle","diameter":10},
            {"kind":"polygon","points":[[-15,-10],[-10,-10],[-10,-5],[-15,-5]]},
            {"kind":"slot","length":12,"width":4,"center":[10,5]}
        ]
    }));
    let document = Document::from_value(value).unwrap();
    let compiled = document.compile().unwrap();
    let profile = &compiled.plan.parts[0].features[0].params["profile"];
    assert_eq!(profile["holes"].as_array().unwrap().len(), 3);
    // Polygons are normalized counter-clockwise for deterministic keys.
    let points = profile["holes"][1]["points"].as_array().unwrap();
    assert_eq!(points[0], json!([-15.0, -10.0]));

    let outside = profile_value(json!({
        "kind":"rectangle","size":[40,30],"holes":[{"kind":"circle","diameter":10,"center":[100,100]}]
    }));
    let error = Document::from_value(outside)
        .unwrap()
        .compile()
        .unwrap_err();
    assert_eq!(error.code(), "INVALID_PROFILE");
    assert!(error.to_string().contains("not inside"));

    let crossing = profile_value(json!({
        "kind":"rectangle","size":[40,30],"holes":[{"kind":"circle","diameter":10,"center":[19,0]}]
    }));
    assert_eq!(
        Document::from_value(crossing)
            .unwrap()
            .compile()
            .unwrap_err()
            .code(),
        "INVALID_PROFILE"
    );

    let nested = profile_value(json!({
        "kind":"rectangle","size":[40,30],"holes":[{
            "kind":"circle","diameter":20,
            "holes":[{"kind":"circle","diameter":5}]
        }]
    }));
    let error = Document::from_value(nested).unwrap().compile().unwrap_err();
    assert_eq!(error.code(), "INVALID_PROFILE");
    assert!(error.to_string().contains("cannot contain further loops"));
}

#[test]
fn polygon_bulges_are_bounded_and_must_match_points() {
    let arc = profile_value(json!({
        "kind":"polygon","points":[[0,0],[20,0],[20,20],[0,20]],"bulges":[0,0,0,-1]
    }));
    Document::from_value(arc.clone())
        .unwrap()
        .compile()
        .unwrap();
    let mut mismatched = arc.clone();
    mismatched["parts"][0]["features"][0]["params"]["profile"]["bulges"] = json!([0, 0]);
    assert_eq!(
        Document::from_value(mismatched)
            .unwrap()
            .compile()
            .unwrap_err()
            .code(),
        "INVALID_PROFILE"
    );
    let mut excessive = arc;
    excessive["parts"][0]["features"][0]["params"]["profile"]["bulges"][3] = json!(1e4);
    assert_eq!(
        Document::from_value(excessive)
            .unwrap()
            .compile()
            .unwrap_err()
            .code(),
        "INVALID_PROFILE"
    );
}

#[test]
fn malformed_documents_never_panic_or_become_empty_models() {
    let document = Document::from_value(plate_value()).unwrap();
    let canonical = document.to_bytes().unwrap();
    let mut state = 0x12345678u64;
    for iteration in 0..256 {
        state = state
            .wrapping_mul(2862933555777941757)
            .wrapping_add(3037000493);
        let mut bytes = canonical.clone();
        match iteration % 4 {
            0 => {
                let length = (state as usize) % bytes.len().max(1);
                bytes.truncate(length);
            }
            1 => {
                let index = (state as usize) % bytes.len().max(1);
                bytes[index] = b"{[]}:,"[(state >> 8) as usize % 6];
            }
            2 => {
                let index = (state as usize) % bytes.len().max(1);
                bytes.insert(index, b'{');
            }
            _ => {
                let index = (state as usize) % bytes.len().max(1);
                bytes.remove(index);
            }
        }
        if let Ok(parsed) = Document::parse(&bytes) {
            let _ = parsed.validate();
            let _ = parsed.compile();
            assert!(
                parsed.schema == SCHEMA && parsed.version == VERSION,
                "a malformed document must not downgrade its schema"
            );
        }
    }
}

#[test]
fn representation_is_canonical_and_readable() {
    let document = Document::from_value(plate_value()).unwrap();
    let bytes = document.to_bytes().unwrap();
    assert!(bytes.starts_with(b"{\n  \"schema\""));
    let reopened = Document::parse(&bytes).unwrap();
    assert_eq!(document, reopened);
    assert_eq!(document.digest().unwrap(), reopened.digest().unwrap());
}

#[test]
fn dense_polygon_profiles_have_a_bounded_vertex_budget() {
    for count in [257, 4096, 4097] {
        let points: Vec<_> = (0..count)
            .map(|i| {
                let angle = std::f64::consts::TAU * i as f64 / count as f64;
                [10.0 * angle.cos(), 10.0 * angle.sin()]
            })
            .collect();
        let value = profile_value(json!({"kind":"polygon","points":points}));
        let result = Document::from_value(value).unwrap().compile();
        if count > 4096 {
            assert_eq!(result.unwrap_err().code(), "INVALID_PROFILE");
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn shamos_hoey_detects_simple_and_self_intersecting_loops() {
    use super::helpers::{loop_self_intersects, segments_cross, ProfilePoint};

    // Simple polygons (including vertical/horizontal and concave shapes)
    assert!(!loop_self_intersects(&[[0.0, 0.0], [10.0, 0.0], [5.0, 10.0]]));
    assert!(!loop_self_intersects(&[
        [0.0, 0.0],
        [10.0, 0.0],
        [10.0, 10.0],
        [0.0, 10.0],
    ]));
    assert!(!loop_self_intersects(&[
        [0.0, 0.0],
        [10.0, 0.0],
        [10.0, 4.0],
        [4.0, 4.0],
        [4.0, 10.0],
        [0.0, 10.0],
    ]));

    // Bowtie / figure-eight
    assert!(loop_self_intersects(&[
        [0.0, 0.0],
        [10.0, 10.0],
        [0.0, 10.0],
        [10.0, 0.0],
    ]));

    // Vertical segment crossing a horizontal segment with another segment in between
    assert!(loop_self_intersects(&[
        [0.0, 0.0],
        [2.0, 0.0],
        [2.0, 1.0],
        [1.0, 1.0],
        [1.0, -1.0],
        [0.0, -1.0],
    ]));

    // Randomized differential test against brute-force O(n^2) segments_cross
    fn brute_force(points: &[ProfilePoint]) -> bool {
        let count = points.len();
        if count < 4 {
            return false;
        }
        for i in 0..count {
            let a = points[i];
            let b = points[(i + 1) % count];
            for j in (i + 1)..count {
                if j == i || j == (i + 1) % count || (j + 1) % count == i {
                    continue;
                }
                let c = points[j];
                let d = points[(j + 1) % count];
                if segments_cross(a, b, c, d) {
                    return true;
                }
            }
        }
        false
    }

    let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };

    for case in 0..300 {
        let n = 4 + (next_u64() % 28) as usize;
        let pts: Vec<ProfilePoint> = (0..n)
            .map(|_| {
                if case % 2 == 0 {
                    // Integer grid coordinates to exercise vertical, horizontal, and shared-x events
                    let x = ((next_u64() % 11) as i64 - 5) as f64;
                    let y = ((next_u64() % 11) as i64 - 5) as f64;
                    [x, y]
                } else {
                    let x = ((next_u64() % 10_000) as f64) / 100.0;
                    let y = ((next_u64() % 10_000) as f64) / 100.0;
                    [x, y]
                }
            })
            .collect();
        assert_eq!(
            loop_self_intersects(&pts),
            brute_force(&pts),
            "mismatch on random case {case} (n={n}): {pts:?}"
        );
    }

    // Large polygon (20,000 vertices) — simple circle and self-intersecting
    let large_n = 20_000;
    let mut circle: Vec<ProfilePoint> = (0..large_n)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / large_n as f64;
            [100.0 * angle.cos(), 100.0 * angle.sin()]
        })
        .collect();
    assert!(!loop_self_intersects(&circle));

    // Swap two nearby points to introduce a local self-intersection
    circle.swap(large_n / 2, large_n / 2 + 20);
    assert!(loop_self_intersects(&circle));
}
