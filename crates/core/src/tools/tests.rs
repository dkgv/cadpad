use super::exec::{
    feature_faces_page, section_measurements, stl_face_triangles, strip_derived_part_data,
};
use super::*;
use crate::{Core, Job, worker::WorkerConfig};

#[test]
fn get_project_projection_drops_bulky_lineage_and_face_rollups() {
    let mut project = json!({
        "workspace_id": "ws",
        "model": {
            "parts": [{
                "instance_id": "thrust_frame",
                "name": "thrust_frame",
                "volume": 12.0,
                "features": {"feat:base/top": ["face:0"]},
                "dimensions": [],
                "lineage": {"feat:base": {"generated": ["face:0"]}},
                "feature_kinds": {"base": {"entity": "face"}},
                "face_areas": [1.0],
                "face_perimeters": [4.0],
                "face_curved_perimeters": [0.0],
                "mesh": {"buffers": {}}
            }]
        }
    });
    strip_derived_part_data(&mut project);
    let part = &project["model"]["parts"][0];
    for field in [
        "lineage",
        "feature_kinds",
        "face_areas",
        "face_perimeters",
        "face_curved_perimeters",
        "mesh",
    ] {
        assert!(part.get(field).is_none(), "expected {field} to be dropped");
    }
    assert_eq!(part["instance_id"], json!("thrust_frame"));
    assert_eq!(part["volume"], json!(12.0));
    assert!(part.get("features").is_none());
    assert_eq!(part["feature_count"], json!(1));
    assert_eq!(part["dimensions"], json!([]));
}

#[test]
fn feature_faces_are_listed_in_pages_on_demand() {
    let faces = (0..250).map(|n| format!("face:{n}")).collect::<Vec<_>>();
    let part = json!({"features": {"feat:cam/side": faces, "feat:cam/top": ["face:250"]}});
    let page = |feature: Option<&str>, offset, limit| {
        let args = ListFeatureFaces {
            workspace_id: "ws".into(),
            revision: "rev".into(),
            instance_id: "cam".into(),
            feature: feature.map(str::to_owned),
            offset: None,
            limit: None,
        };
        feature_faces_page(&part, args, offset, limit).map(|reply| json!(reply))
    };
    let names = page(None, 0, 100).unwrap();
    assert_eq!(names["total"], 2);
    assert_eq!(
        names["features"][0],
        json!({"feature": "feat:cam/side", "entity_count": 250})
    );
    assert!(names.get("next_offset").is_none());
    let first = page(Some("feat:cam/side"), 0, 100).unwrap();
    assert_eq!(first["entities"].as_array().unwrap().len(), 100);
    assert_eq!(first["next_offset"], 100);
    let last = page(Some("feat:cam/side"), 200, 100).unwrap();
    assert_eq!(last["entities"].as_array().unwrap().len(), 50);
    assert_eq!(last["entities"][49], "face:249");
    assert!(last.get("next_offset").is_none());
    let unknown = page(Some("top"), 0, 100).unwrap_err();
    assert_eq!(unknown.code(), "INVALID_REQUEST");
    assert!(
        unknown
            .to_string()
            .contains("Unknown feature `top` on this part. It has feat:cam/top, feat:cam/side"),
        "{unknown}"
    );
    let validator = jsonschema::validator_for(
        definition("list_feature_faces")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    assert!(validator.is_valid(&names) && validator.is_valid(&first));
}

#[test]
fn k01_native_catalog_publishes_versioned_policy_limits_and_examples() {
    let native_tools = [
        "native_schema",
        "get_native_document",
        "native_graph",
        "edit_native",
        "author_generator",
        "create_native_model",
        "open_native_model",
        "inspect",
        "get_selection",
        "capture_views",
        "check_interference",
    ];
    let read_only = [
        "native_schema",
        "get_native_document",
        "native_graph",
        "inspect",
        "get_selection",
        "capture_views",
        "check_interference",
    ];
    for name in native_tools {
        let tool = definition(name).unwrap_or_else(|| panic!("missing tool {name}"));
        let policy = tool
            .execution_policy
            .as_ref()
            .unwrap_or_else(|| panic!("{name} has no execution policy"));
        assert_eq!(
            policy["version"],
            json!(NATIVE_TOOL_SCHEMA_VERSION),
            "{name} policy version"
        );
        assert!(
            tool.limits.as_ref().is_some_and(Value::is_object),
            "{name} has no limits"
        );
        assert!(
            tool.examples
                .as_ref()
                .is_some_and(|examples| !examples.is_empty()),
            "{name} has no examples"
        );
        let mutating = !read_only.contains(&name);
        assert_eq!(policy["mutates_document"], json!(mutating), "{name}");
        assert_eq!(policy["revision_checked"], json!(mutating), "{name}");
        if mutating {
            assert_eq!(policy["kind"], json!("revision_checked_draft"), "{name}");
            assert_eq!(
                policy["routing_order"],
                json!([
                    "parameter_patch",
                    "ordinary_typed_operations",
                    "internal_generator"
                ]),
                "{name}"
            );
        } else {
            assert_eq!(policy["kind"], json!("read_only"), "{name}");
        }
    }
    assert_eq!(
        definition("edit_native")
            .unwrap()
            .execution_policy
            .as_ref()
            .unwrap()["requires"],
        json!(["workspace_id", "revision", "edit"])
    );

    // Source tools work on native documents; the retired Python-only tools
    // are gone from every catalog and unknown to dispatch.
    let names: Vec<String> = definitions().into_iter().map(|tool| tool.name).collect();
    for kept in ["read_source", "search_source", "edit_native"] {
        assert!(names.contains(&kept.to_string()), "{kept}");
    }
    for removed in ["update_source", "find_symbol", "apply_python_mesh_step"] {
        assert!(!names.contains(&removed.to_string()), "{removed}");
        assert!(definition(removed).is_none(), "{removed}");
    }
    assert_eq!(canonical_name("read_source_lines"), "read_source");
    assert_eq!(canonical_name("capture_view"), "capture_views");

    // Provider-facing input projections keep the metadata for loaded tools.
    let edit = input_definitions()
        .into_iter()
        .find(|tool| tool.name == "edit_native")
        .unwrap();
    assert!(edit.output_schema.is_none());
    assert!(edit.execution_policy.is_some());
    assert!(edit.limits.is_some());
    assert!(edit.examples.is_some());
}

#[test]
fn k01_native_capabilities_expose_operation_versions_and_descriptions() {
    let capabilities = native_capabilities();
    let operations = capabilities["operations"].as_array().unwrap();
    assert!(!operations.is_empty());
    for operation in operations {
        let kind = operation["kind"].as_str().unwrap();
        assert_eq!(
            operation["version"],
            json!(crate::native::registry::OP_VERSION),
            "{kind} version"
        );
        assert!(
            operation["description"]
                .as_str()
                .is_some_and(|description| !description.is_empty()),
            "{kind} description"
        );
        assert!(operation["policy"].is_object(), "{kind} policy");
        assert!(
            operation["examples"]
                .as_array()
                .is_some_and(|examples| !examples.is_empty()),
            "{kind} examples"
        );
    }
    assert_eq!(
        capabilities["versions"]["operation"],
        json!(crate::native::registry::OP_VERSION)
    );
    assert!(capabilities["execution_policy"].is_object());
    assert!(capabilities["limits"].is_object());
}

#[test]
fn k02_targeted_read_arguments_accept_filters_and_reject_unknown_fields() {
    let document: NativeDocumentArgs = serde_json::from_value(json!({
        "workspace_id": "ws",
        "revision": "rev",
        "parameter": "blade_count",
        "feature": "feat:bore",
        "occurrence": "occ:hub",
        "selection": [{"revision":"rev","instance_id":"hub","entity_id":"part:0"}],
        "diagnostics": true
    }))
    .unwrap();
    assert_eq!(document.parameter.as_deref(), Some("blade_count"));
    assert_eq!(document.selection.unwrap().len(), 1);
    assert_eq!(document.diagnostics, Some(true));
    assert!(
        serde_json::from_value::<NativeDocumentArgs>(json!({
            "workspace_id": "ws", "revision": "rev", "unknown": 1
        }))
        .is_err()
    );

    let graph: NativeGraphArgs = serde_json::from_value(json!({
        "workspace_id": "ws",
        "revision": "rev",
        "offset": 100,
        "limit": 500,
        "parameter": "width",
        "diagnostics": true
    }))
    .unwrap();
    assert_eq!(graph.limit, Some(500));
    assert_eq!(graph.diagnostics, Some(true));
    assert!(
        serde_json::from_value::<NativeGraphArgs>(json!({
            "workspace_id": "ws", "revision": "rev", "extra": true
        }))
        .is_err()
    );
}

#[test]
fn k04_section_measurements_label_measured_readings_and_hypotheses() {
    use crate::geometry::{
        Accuracy, Bounds, EdgeProperties, EntityProperties, ExactContext, FaceProperties,
        Fingerprint, GeometryCenter, InspectedEntity, InspectionData, InspectionReply, MeshSection,
        PartProperties, Units,
    };
    use std::collections::BTreeMap;

    let bounds = Bounds {
        min: [0.0, 0.0, 0.0],
        max: [1.0, 1.0, 1.0],
        size: [1.0, 1.0, 1.0],
    };
    let anchor = || GeometryCenter::LocalPoint {
        instance_id: "plate".into(),
        point: [0.0, 0.0, 0.0],
    };
    let entity = |entity_id: &str, labels: &[&str], properties: EntityProperties| InspectedEntity {
        reference: Entity {
            revision: "r1".into(),
            instance_id: "plate".into(),
            entity_id: entity_id.into(),
        },
        bounds: bounds.clone(),
        center: [0.0, 0.0, 0.0],
        coordinate_space: crate::geometry::CoordinateSpace::PartLocal,
        world_bounds: bounds.clone(),
        world_center: [0.0, 0.0, 0.0],
        semantic_labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        history_references: None,
        history_references_status: None,
        history_references_reason: None,
        properties,
    };
    let face = |surface_type: &str, section: Option<MeshSection>| {
        EntityProperties::Face(FaceProperties {
            surface_type: surface_type.into(),
            area: 12.5,
            anchor: anchor(),
            circular_definition: None,
            normal: Some([0.0, 0.0, 1.0]),
            world_normal: Some([0.0, 0.0, 1.0]),
            radius: None,
            planarity_error_mm: section.as_ref().map(|_| 0.01),
            reading: None,
            section,
            fitted_round: None,
            folded_triangles: None,
        })
    };
    let reply = InspectionReply {
        context: ExactContext {
            revision: "r1".into(),
            pose_version: 0,
            accuracy: Accuracy::Exact,
            units: Units::Millimetres,
        },
        data: InspectionData::Entities {
            entities: vec![
                entity("face:0", &["feat:base/top"], face("PLANE", None)),
                entity(
                    "face:1",
                    &["feat:hole/wall"],
                    face(
                        "Cylinder",
                        Some(MeshSection {
                            axis: [0.0, 0.0, 1.0],
                            axis_point: [0.0, 0.0, 0.0],
                            normal: [0.0, 0.0, 1.0],
                            axial_min_mm: 0.0,
                            axial_max_mm: 5.0,
                            extent_mm: 4.0,
                            plane_offset_mm: 0.0,
                            crest_radius_mm: 4.0,
                            spans_section: true,
                        }),
                    ),
                ),
                entity("face:2", &["feat:side"], face("Cylinder", None)),
                entity(
                    "edge:0",
                    &["feat:base/edge"],
                    EntityProperties::Edge(EdgeProperties {
                        curve_type: "Line".into(),
                        length: 5.0,
                        anchor: anchor(),
                        circular_definition: None,
                        radius: None,
                        reading: None,
                    }),
                ),
                entity(
                    "part:0",
                    &["feat:base", "feat:hole"],
                    EntityProperties::Part(PartProperties {
                        id: "part:plate".into(),
                        instance_id: "plate".into(),
                        name: "plate".into(),
                        position: [0.0, 0.0, 0.0],
                        volume: Some(1000.0),
                        area: 600.0,
                        shape_kind: "Solid".into(),
                        face_count: 6,
                        edge_count: 12,
                        features: BTreeMap::new(),
                        feature_kinds: BTreeMap::new(),
                        accuracy: Accuracy::Exact,
                        units: Units::Millimetres,
                        geometry_fingerprint: Fingerprint {
                            format: "test".into(),
                            sha256: "0".repeat(64),
                        },
                        dimensions: vec![],
                        mass_kg: None,
                        source: None,
                        builder_function: None,
                        fastener: None,
                        validation: None,
                    }),
                ),
            ],
        },
        history_names: None,
        local_context: None,
        builder_status: None,
    };
    let measurements = section_measurements(&reply, 1.0e-6);
    assert_eq!(measurements.len(), 5);

    let planar = &measurements[0];
    assert_eq!(planar["kind"], json!("planar_section_face"));
    assert_eq!(planar["measured"], json!(true));
    assert_eq!(planar["exact"], json!(true));
    assert_eq!(planar["context"]["revision"], json!("r1"));
    assert_eq!(planar["context"]["units"], json!("mm"));
    assert_eq!(planar["context"]["tolerance_mm"], json!(1.0e-6));
    assert_eq!(
        planar["context"]["feature_provenance"],
        json!(["feat:base/top"])
    );

    let round = &measurements[1];
    assert_eq!(round["kind"], json!("round_section"));
    assert_eq!(round["measured"], json!(true));
    assert_eq!(round["exact"], json!(false));
    assert_eq!(round["planarity_error_mm"], json!(0.01));

    // A face with no section reading is reported as unmeasured, never filled
    // in with a guess.
    let unknown = &measurements[2];
    assert_eq!(unknown["kind"], json!("face_without_section"));
    assert_eq!(unknown["measured"], json!(false));
    assert!(
        unknown["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );

    let edge = &measurements[3];
    assert_eq!(edge["kind"], json!("edge_without_section"));
    assert_eq!(edge["measured"], json!(false));

    let part = &measurements[4];
    assert_eq!(part["kind"], json!("part_envelope_projection"));
    assert_eq!(part["measured"], json!(true));
    assert_eq!(part["exact"], json!(false));
    assert_eq!(part["volume_mm3"], json!(1000.0));
    assert_eq!(
        part["feature_provenance"],
        json!(["feat:base", "feat:hole"])
    );
}

#[test]
fn a_face_slice_uses_the_triangle_counts() {
    let triangle = |y: f32| {
        let mut bytes = Vec::new();
        for point in [[0.0, y, 0.0], [1.0, y, 0.0], [0.0, y, 1.0]] {
            for coordinate in point {
                bytes.extend(coordinate.to_le_bytes());
            }
        }
        bytes
    };
    let mut vertices = triangle(0.0);
    vertices.extend(triangle(2.0));
    let counts: Vec<u8> = [1u32, 1].into_iter().flat_map(u32::to_le_bytes).collect();
    let (all, face) = stl_face_triangles(&vertices, &counts, 1).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(face.len(), 1);
    assert!((face[0][0].y - 2.0).abs() < 1e-6);
    assert!(stl_face_triangles(&vertices, &counts, 2).is_none());
}

#[test]
fn capability_rollback_disables_generation_while_ordinary_edits_and_reads_stay_available() {
    let edit: crate::native::Edit = serde_json::from_value(json!({
        "kind": "set_generator",
        "name": "blade",
        "generator": {"api": 1, "source": {"kind": "project", "path": ".cadpad/generators/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.js", "digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}, "outputs": ["blade"]}
    }))
    .unwrap();
    assert!(edit_uses_generation(&edit));
    let ordinary: crate::native::Edit = serde_json::from_value(json!({
        "kind": "set_parameter", "name": "bore", "value": 8.0
    }))
    .unwrap();
    assert!(!edit_uses_generation(&ordinary));

    let previous = generation_enabled();
    set_generation_enabled(false);
    assert!(!generation_enabled());
    assert_eq!(capability_switches()["generation_enabled"], json!(false));
    assert_eq!(
        capability_switches()["last_valid_revision_preserved"],
        json!(true)
    );
    rollback_generation();
    assert!(!generation_enabled());
    set_generation_enabled(previous);
}

#[tokio::test]
async fn get_project_fills_diagnostics_for_inflight_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        dir.path().into(),
        WorkerConfig::bundled("unused-worker".into()),
    )
    .await
    .unwrap();
    let context = ToolContext {
        actor: "external-session".into(),
    };
    let ws = core.create_workspace("local-user").await.unwrap();
    {
        let mut all = core.workspaces.lock().await;
        let stored = &mut all.get_mut(&ws).unwrap().stored;
        let queued: Job = serde_json::from_value(json!({
            "id": "queued",
            "draft_id": "draft",
            "actor": "local-user",
            "state": "running",
            "diagnostics": null,
            "created_at": 1
        }))
        .unwrap();
        let failed: Job = serde_json::from_value(json!({
            "id": "failed",
            "draft_id": "draft",
            "actor": "local-user",
            "state": "failed",
            "diagnostics": {
                "code": "BUILD_FAILED",
                "message": "boom",
                "details": {"logs": "traceback"}
            },
            "created_at": 2
        }))
        .unwrap();
        stored.jobs.insert(queued.id.clone(), queued);
        stored.jobs.insert(failed.id.clone(), failed);
    }

    let schema = jsonschema::validator_for(
        definition("get_project")
            .unwrap()
            .output_schema
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    let project = core
        .dispatch(
            &context,
            "get_project",
            json!({"workspace_id": ws, "sections": ["activity"]}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&project), "{project}");
    let activity = project["activity"].as_array().unwrap();
    assert_eq!(activity.len(), 2);
    assert_eq!(activity[0]["id"], "queued");
    assert_eq!(activity[0]["state"], "running");
    assert_eq!(activity[0]["diagnostics"], json!({}));
    assert_eq!(activity[1]["diagnostics"]["code"], "BUILD_FAILED");
    assert_eq!(activity[1]["diagnostics"]["message"], "boom");
    assert!(activity[1]["diagnostics"].get("details").is_none());

    let header = core
        .dispatch(
            &context,
            "get_project",
            json!({"workspace_id": ws, "sections": []}),
        )
        .await
        .unwrap();
    assert!(schema.is_valid(&header), "{header}");
    assert!(header.get("activity").is_none());
    assert_eq!(header["revision"], project["revision"]);
}

#[test]
fn native_edits_accept_json_text_and_explain_misplaced_fields() {
    let edit = json!({"kind":"batch","edits":[
        {"kind":"set_parameter","name":"length","value":12.5},
    ]});
    assert_eq!(
        exec::parse_edit(json!(edit.to_string())).unwrap(),
        exec::parse_edit(edit).unwrap()
    );
    assert_eq!(
        exec::parse_edit(json!("not json")).unwrap_err().code(),
        "INVALID_EDIT"
    );
    let error = exec::parse_edit(json!({
        "kind":"add_parameter","name":"length","description":"Thread length",
        "parameter":{"value":12.5}
    }))
    .unwrap_err()
    .to_string();
    assert!(error.contains("inside parameter"), "{error}");
    let error = exec::parse_edit(json!({
        "kind":"duplicate_occurrence","occurrence":{"id":"occ:plate"},"id":"occ:copy","name":"copy"
    }))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("`occurrence` in duplicate_occurrence must be an ID string, not an object"),
        "{error}"
    );
    let error = exec::parse_edit(json!({"kind":"batch","edits":[
        {"kind":"set_parameter","name":"length","value":12.5},
        {"kind":"duplicate_occurrence","occurrence":{"id":"occ:plate"},"id":"occ:copy","name":"copy"}
    ]}))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(
            "edits[1]: `occurrence` in duplicate_occurrence must be an ID string, not an object"
        ),
        "{error}"
    );
}

#[test]
fn native_edits_without_a_kind_show_where_it_belongs() {
    let message = |edit: Value| exec::parse_edit(edit).unwrap_err().to_string();
    let error = message(json!({"part":"part:plate","feature":"feat:hole","params":{}}));
    assert!(error.contains(r#"{"kind":"update_feature""#), "{error}");
    let error = message(json!({"kind":"batch","edits":[{"name":"length","value":1}]}));
    assert!(error.contains("edits[0]: Name the edit in `kind`"), "{error}");
    let error = message(json!({"kind":"add_feature","part":"part:plate","feature":{"id":"feat:a"}}));
    assert!(error.contains("`feature` in add_feature needs its own `kind`"), "{error}");
}

#[test]
fn native_files_open_with_the_native_builder() {
    for builder in [None, Some("$native"), Some("$file")] {
        assert_eq!(
            model_builder("parts/screw.cadpad", builder).unwrap(),
            "$native"
        );
    }
    assert_eq!(model_builder("parts/knob.stl", None).unwrap(), "$file");
    assert!(model_builder("parts/knob.py", None).is_err());
    assert!(model_builder("../screw.cadpad", None).is_err());
}

#[test]
fn native_schema_is_an_overview_until_details_are_asked_for() {
    let size = |value: &Value| value.to_string().len();
    let overview = native_schema_reply(None, None, None).unwrap();
    assert!(size(&overview) < 20_000, "{}", size(&overview));
    assert!(overview.get("schema").is_none());
    let operations = overview["capabilities"]["operations"].as_array().unwrap();
    assert_eq!(operations.len(), crate::native::registry::OPERATIONS.len());
    let cylinder = operations.iter().find(|item| item["kind"] == "cylinder").unwrap();
    assert_eq!(cylinder["params"]["diameter"], "length, required");
    let axis = cylinder["params"]["axis"].as_str().unwrap();
    assert!(axis.starts_with("axis, default \"z\", one of "), "{axis}");

    // Everything a detailed reply refers to is in it.
    let detail = native_schema_reply(Some("extrude, fillet"), None, None).unwrap();
    assert!(size(&detail) < 20_000, "{}", size(&detail));
    let described = detail["capabilities"]["operations"].as_array().unwrap();
    assert_eq!(described.len(), 2);
    assert!(described[0]["examples"].is_array());
    assert_eq!(detail["schema"]["features"].as_array().unwrap().len(), 2);
    assert!(detail["schema"]["$defs"]["profile"].is_object());

    for section in overview["sections"].as_array().unwrap() {
        let section = section.as_str().unwrap();
        let reply = native_schema_reply(None, Some(section), None).unwrap();
        let mut names = Vec::new();
        schema_references(&reply["schema"], &mut names);
        for name in names {
            assert!(reply["schema"]["$defs"][&name].is_object(), "{section} lacks {name}");
        }
    }
    let generators = native_schema_reply(None, Some("generators"), None).unwrap();
    assert!(generators["capabilities"]["generators"]["helpers"].is_object());
    assert!(generators["capabilities"]["generator_examples"].is_object());

    for (operation, section, listed) in [
        (Some("extrood"), None, "extrude"),
        (None, Some("mats"), "mate"),
    ] {
        let error = native_schema_reply(operation, section, None).unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
        assert!(error.to_string().contains(listed), "{error}");
    }
    eprintln!("overview {} extrude+fillet {} generators {}", size(&overview), size(&detail), size(&generators));
}

#[test]
fn a_large_model_opens_as_an_outline_with_every_id() {
    let outline = super::exec::document_outline(&json!({
        "schema": "cadpad.native/1", "version": 0, "name": "Clamp", "description": "", "units": "mm",
        "parameters": {
            "bore": {"value": 8.6, "unit": "mm", "minimum": 8.2, "description": "long text"},
            "swing": {"expression": "bore * 2", "unit": "deg"},
        },
        "parts": [
            {"id": "part:arm", "name": "arm", "features": [
                {"id": "feat:body", "kind": "extrude", "operation": "add", "params": {"depth": 4}},
                {"id": "feat:round", "kind": "fillet", "suppressed": true, "params": {}},
            ]},
            {"id": "part:pin", "name": "pin", "link": {"path": "pin.cadpad"}, "features": []},
        ],
        "occurrences": [
            {"id": "occ:arm", "name": "arm", "part": "part:arm", "position": [0, 0, "bore"], "rotation": [], "visible": true},
            {"id": "occ:pin", "name": "pin", "part": "part:pin", "position": [], "visible": false},
        ],
        "mates": [{"id": "mate:hinge", "kind": "revolute"}],
        "generators": {"gen:teeth": {"source": "long"}},
        "constraints": [],
    }));
    assert_eq!(
        outline,
        json!({
            "name": "Clamp", "description": "", "units": "mm",
            "parameters": {"bore": "8.6 mm", "swing": "bore * 2 deg"},
            "parts": [
                {"id": "part:arm", "name": "arm", "features": ["feat:body extrude add", "feat:round fillet (suppressed)"]},
                {"id": "part:pin", "name": "pin", "link": {"path": "pin.cadpad"}, "features": []},
            ],
            "occurrences": [
                {"id": "occ:arm", "part": "part:arm", "position": [0, 0, "bore"]},
                {"id": "occ:pin", "part": "part:pin", "visible": false},
            ],
            "also_has": {"mates": ["mate:hinge"], "generators": ["gen:teeth"]},
        })
    );
}

#[test]
fn native_schema_edit_examples_match_the_parser() {
    let list = native_schema_reply(None, Some("edits"), None).unwrap();
    let entries = list["capabilities"]["edits"].as_object().unwrap();
    assert_eq!(entries.len(), 32);
    assert!(entries.values().all(|v| v.get("example").is_none()));
    let names = entries.keys().cloned().collect::<Vec<_>>().join(",");
    let details = native_schema_reply(None, None, Some(&names)).unwrap();
    for kind in entries.keys() {
        let example = &details["capabilities"]["edits"][kind]["example"];
        assert_eq!(&example["kind"], kind);
        exec::parse_edit(example.clone()).unwrap();
    }
    let reply = native_schema_reply(None, None, Some("update_feature, update_occurrence")).unwrap();
    let edits = &reply["capabilities"]["edits"];
    assert_eq!(edits.as_object().unwrap().len(), 2);
    assert!(edits["update_feature"]["example"]["feature"].is_string());
    assert!(edits["update_occurrence"]["example"]["occurrence"].is_object());
    assert!(reply["capabilities"].get("operations").is_none());
    assert!(native_schema_reply(None, None, Some("bogus")).is_err());
}
