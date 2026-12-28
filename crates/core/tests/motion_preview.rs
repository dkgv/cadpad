//! `show_motion` on a really built part: the axis comes from its display mesh,
//! and neither the model nor its pose changes.
use crate::native_document;
use cadpad_core::{Core, tools::ToolContext, views::ViewReply, worker::WorkerConfig};
use serde_json::{Value, json};
use std::time::Duration;

async fn open(root: &std::path::Path) -> Core {
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    Core::open(root.join("app"), config).await.unwrap()
}

#[tokio::test]
async fn a_hole_gives_the_axis_and_its_link_replays_after_a_restart() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let temp = tempfile::tempdir().unwrap();
    let mut document = native_document::plate();
    document["occurrences"][0]["position"] = json!([100, 7, 30]);
    document["occurrences"][0]["rotation"] = json!([90, 0, 0]);
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("motion.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = open(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let job = core
        .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
        .await
        .unwrap();
    let job = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    let revision = job.resulting_revision.expect("build");
    let project = core.get_project(&workspace).await.unwrap();
    let faces = project["model"]["parts"][0]["face_count"].as_u64().unwrap();
    let entities: Vec<Value> = (0..faces)
        .map(|i| json!({"revision":revision,"instance_id":"plate","entity_id":format!("face:{i}")}))
        .collect();
    let measured = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "inspect",
            json!({"entities":entities,"pose_version":0}),
        )
        .await
        .unwrap();
    let hole = measured["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|face| face["surface_type"] == "CYLINDER")
        .expect("the plate has a hole");
    let pose = core.get_motion(&workspace, &revision).await.unwrap();

    let (token, mut requests) = core.attach_view();
    let args = json!({"workspace_id":workspace,"revision":revision,"title":"Plate unscrews","steps":[{"label":"Turn out","moves":[{
        "type":"axis","parts":["plate"],"axis":{"instance_id":"plate","entity_id":hole["reference"]["entity_id"]},"turn_deg":360,"slide_mm":5}]}]});
    let tool = {
        let core = core.clone();
        tokio::spawn(async move {
            let context = ToolContext {
                actor: "agent".into(),
            };
            core.dispatch(&context, "show_motion", args).await
        })
    };
    let request = requests.recv().await.unwrap();
    assert_eq!(request.command, "show_motion");
    let shown = request.arguments["plan"].clone();
    core.complete_view(
        &token,
        &request.id,
        ViewReply {
            data: Some(json!({"workspace_id":workspace,"revision":revision})),
            error: None,
        },
    )
    .unwrap();
    let reply = tool.await.unwrap().unwrap();
    let schema = cadpad_core::tools::definitions()
        .into_iter()
        .find(|tool| tool.name == "show_motion")
        .unwrap();
    assert!(
        jsonschema::validator_for(&schema.output_schema.unwrap())
            .unwrap()
            .is_valid(&reply)
    );

    // The plate stands upright, so its hole runs along Y through the hole's center.
    let axis = &reply["steps"][0]["axes"][0];
    let number = |value: &Value| value.as_f64().unwrap();
    assert!(number(&axis["direction"][1]).abs() > 0.999_999, "{axis}");
    for i in [0, 2] {
        let miss = number(&axis["point_mm"][i]) - number(&hole["world_center"][i]);
        assert!(miss.abs() < 1e-3, "{axis} {}", hole["world_center"]);
    }
    let moved = &reply["steps"][0]["moved"][0];
    assert!(
        (number(&moved["center_mm"][1]).abs() - 5.).abs() < 1e-3,
        "{moved}"
    );
    assert_eq!(reply["assumed"], true);

    let after = core.get_motion(&workspace, &revision).await.unwrap();
    assert_eq!(
        json!(after),
        json!(pose),
        "the model's own pose is untouched"
    );
    assert_eq!(
        core.get_project(&workspace).await.unwrap()["revision"],
        json!(revision)
    );
    drop(core);

    let core = open(temp.path()).await;
    let id = reply["link"]
        .as_str()
        .unwrap()
        .strip_prefix("cadpad:motion/")
        .unwrap();
    let replay = core.replay_motion(&workspace, id).await.unwrap();
    assert_eq!(json!(replay), shown);
    // A file from before anchors holds only the request. It still plays, gains
    // its anchors, and is listed.
    let file = temp.path().join(format!("app/motions/{id}.json"));
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    let saved = read();
    std::fs::write(&file, serde_json::to_vec(&saved["request"]).unwrap()).unwrap();
    assert_eq!(
        json!(core.replay_motion(&workspace, id).await.unwrap()),
        shown
    );
    assert_eq!(read()["anchors"], saved["anchors"]);
    let listed = core.list_motions(&workspace).await.unwrap();
    assert_eq!(listed.revision, revision);
    assert_eq!(listed.motions.len(), 1);
    assert_eq!(listed.motions[0].id, id);
    // Removing it takes an older movement of the same title off the list too,
    // and its link keeps playing. Showing it again lists it again.
    let mut twin = saved["request"].clone();
    twin["title"] = json!(" PLATE UNSCREWS ");
    std::fs::write(
        file.with_file_name("0000000000000001.json"),
        serde_json::to_vec(&twin).unwrap(),
    )
    .unwrap();
    for (owner, motion) in [("other", id), (workspace.as_str(), "joint:hinge")] {
        assert!(core.hide_motion(owner, motion).await.is_err());
    }
    core.hide_motion(&workspace, id).await.unwrap();
    assert!(
        core.list_motions(&workspace)
            .await
            .unwrap()
            .motions
            .is_empty()
    );
    assert_eq!(
        json!(core.replay_motion(&workspace, id).await.unwrap()),
        shown
    );
    show(&core, saved["request"].clone()).await.unwrap();
    let listed = core.list_motions(&workspace).await.unwrap();
    assert_eq!(listed.motions.len(), 1);
    assert_eq!(listed.motions[0].id, id);
    assert_eq!(
        core.replay_motion("other", id).await.unwrap_err().code(),
        "APP_UNAVAILABLE"
    );
    assert_eq!(
        core.replay_motion(&workspace, "0000000000000000")
            .await
            .unwrap_err()
            .code(),
        "NOT_FOUND"
    );
}

async fn built(core: &Core, path: &std::path::Path) -> (String, String) {
    let opened = core.open_native(path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let job = core
        .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
        .await
        .unwrap();
    let job = core
        .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    (workspace, job.resulting_revision.expect("build"))
}
/// Call `show_motion` with a viewport that accepts whatever it is sent.
async fn show(core: &Core, args: Value) -> cadpad_core::Result<Value> {
    let (token, mut requests) = core.attach_view();
    let shown = json!({"workspace_id":args["workspace_id"],"revision":args["revision"]});
    let tool = {
        let core = core.clone();
        tokio::spawn(async move {
            let context = ToolContext {
                actor: "agent".into(),
            };
            core.dispatch(&context, "show_motion", args).await
        })
    };
    if let Some(request) = tokio::select! {
        request = requests.recv() => request,
        () = async { while !tool.is_finished() { tokio::time::sleep(Duration::from_millis(5)).await } } => None,
    } {
        let reply = ViewReply {
            data: Some(shown),
            error: None,
        };
        core.complete_view(&token, &request.id, reply).unwrap();
    }
    tool.await.unwrap()
}

#[tokio::test]
async fn turning_a_shaft_pushes_what_its_cam_touches() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = native_document::plate();
    // A shaft in the plate's hole, a cam 4 mm off its middle and a block beside it.
    for (name, feature) in [
        (
            "shaft",
            json!({"kind":"cylinder","params":{"diameter":10,"height":20}}),
        ),
        (
            "cam",
            json!({"kind":"cylinder","params":{"diameter":20,"height":6}}),
        ),
        (
            "block",
            json!({"kind":"box","params":{"size":[10,30,6],"anchor":"corner"}}),
        ),
    ] {
        let mut feature = feature;
        feature["id"] = json!(format!("feat:{name}"));
        document["parts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":format!("part:{name}"),"name":name,"features":[feature]}));
    }
    for (name, position) in [
        ("shaft", [20, 20, -6]),
        ("cam", [24, 20, 6]),
        ("block", [34, 5, 6]),
    ] {
        document["occurrences"].as_array_mut().unwrap().push(
            json!({"id":format!("occ:{name}"),"name":name,"part":format!("part:{name}"),"position":position}),
        );
    }
    let document = cadpad_core::native::Document::from_value(document).unwrap();
    let path = temp.path().join("cam.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();
    let core = open(temp.path()).await;
    let (workspace, revision) = built(&core, &path).await;
    let context = ToolContext {
        actor: "agent".into(),
    };
    let args = json!({"workspace_id":workspace,"revision":revision,"instance_ids":["cam","shaft"]});
    let found = core
        .dispatch(&context, "find_connections", args)
        .await
        .unwrap();
    let found = found["connections"].as_array().unwrap();
    let suggested = |kind: &str, parts: [&str; 2]| {
        found
            .iter()
            .find(|c| {
                let names: Vec<&str> = match c["parts"].as_array() {
                    Some(parts) => parts.iter().filter_map(Value::as_str).collect(),
                    None => ["face", "other"]
                        .iter()
                        .filter_map(|side| c[side]["instance_id"].as_str())
                        .collect(),
                };
                c["type"] == kind && parts.iter().all(|part| names.contains(part))
            })
            .unwrap_or_else(|| panic!("no {kind} for {parts:?} in {found:#?}"))
            .clone()
    };
    let turns = suggested("turns", ["shaft", "plate"]);
    let rests = suggested("rests_against", ["cam", "block"]);
    let slide = json!({"instance_id":"block","entity_id":if rests["face"]["instance_id"] == "block" {
        rests["face"]["entity_id"].clone()
    } else {
        rests["other"]["entity_id"].clone()
    }});
    let request = |degrees: f64, connections: Value, still: Value| {
        json!({"workspace_id":workspace,"revision":revision,"title":"Cam turns","connections":connections,"still":still,
            "steps":[{"label":"Turn","moves":[{"type":"axis","parts":["shaft"],"axis":turns["axis"],"turn_deg":degrees}]}]})
    };
    let connections = json!([turns, rests,
        {"type":"fixed","parts":["shaft","cam"]},
        {"type":"slides","parts":["block","plate"],"axis":slide}]);
    let reply = show(&core, request(180., connections.clone(), json!(["plate"])))
        .await
        .unwrap();
    let step = &reply["steps"][0];
    let block = step["moved"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["instance_id"] == "block")
        .unwrap_or_else(|| panic!("the block follows: {reply:#}"));
    // Half a turn takes the cam from 4 mm out to 4 mm in.
    let moved = block["center_mm"][0].as_f64().unwrap();
    assert!((moved + 8.).abs() < 1e-2, "{moved}");
    assert!(step.get("blocked").is_none(), "{reply:#}");
    assert!(reply.get("left_behind").is_none(), "{reply:#}");
    let id = reply["link"].as_str().unwrap().rsplit('/').next().unwrap();
    let replay = core.replay_motion(&workspace, id).await.unwrap();
    assert!(replay.frames.last().unwrap().poses.contains_key("block"));

    // Without connections only the shaft turns, and the reply says so.
    let mut alone = request(180., json!([]), json!([]));
    alone.as_object_mut().unwrap().remove("connections");
    alone.as_object_mut().unwrap().remove("still");
    let reply = show(&core, alone).await.unwrap();
    assert!(
        reply["left_behind"]
            .as_array()
            .unwrap()
            .iter()
            .any(|left| left["moved"] == "shaft" && left["stayed"] == "plate"),
        "{reply:#}"
    );
    let nothing_still = show(&core, request(180., connections, json!([]))).await;
    assert!(nothing_still.unwrap_err().to_string().contains("still"));
}
