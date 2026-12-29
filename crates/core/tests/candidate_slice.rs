//! N7 forced-candidate vertical slice: build a box through core with the
//! pure-Rust candidate worker, inspect a picked face, edit a parameter, export
//! STL and rebuild from a cold core instance without OCCT.
use cadpad_core::worker::WorkerConfig;
use cadpad_core::{Core, JobState};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

fn candidate_worker() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CADPAD_CANDIDATE_WORKER")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for profile in ["debug", "release"] {
        for name in ["cadpad-native-worker", "cadpad-native-worker-candidate"] {
            let path = root
                .join("target")
                .join(profile)
                .join(cadpad_core::platform::executable_name(name));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn box_document() -> Value {
    json!({
        "schema":"cadpad.native/1","version":1,"name":"Candidate box","units":"mm",
        "parameters":{"width":{"value":10,"unit":"mm"}},
        "parts":[{"id":"part:box","name":"box","features":[
            {"id":"feat:base","kind":"box","params":{"size":["width",20,30],"anchor":"corner"}}
        ]}],
        "occurrences":[{"id":"occ:box","name":"box","part":"part:box"}],
        "outputs":[{"id":"out:box","occurrences":["occ:box"],"formats":["stl"]}]
    })
}

async fn open_core(temp: &std::path::Path) -> Core {
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    Core::open(temp.join("app"), config).await.unwrap()
}

async fn build(core: &Core, workspace: &str, base: &str, draft: &str) -> cadpad_core::Job {
    let job = core.build(workspace, base, draft, "test").await.unwrap();
    core.wait_job(workspace, &job.id, Duration::from_secs(120), "test")
        .await
        .unwrap()
}

#[tokio::test]
async fn forced_candidate_worker_builds_inspects_edits_exports_and_rebuilds() {
    let worker = candidate_worker().unwrap_or_else(|| {
        panic!("missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first")
    });
    // Isolated test target: set the forced candidate selection for this process.
    unsafe {
        std::env::set_var("CADPAD_FORCE_CANDIDATE", "1");
        std::env::set_var("CADPAD_CANDIDATE_WORKER", &worker);
    }
    assert_eq!(
        cadpad_core::native::compat::requested_producer().unwrap().producer,
        "cadpad-kernel-0.1"
    );
    let temp = tempfile::tempdir().unwrap();
    let document = cadpad_core::native::Document::from_value(box_document()).unwrap();
    document.compile().unwrap();
    let path = temp.path().join("candidate-box.cadpad");
    cadpad_core::native::project::save(&path, &document).unwrap();

    let core = open_core(temp.path()).await;
    let opened = core.open_native(&path, "test").await.unwrap();
    let workspace = opened.workspace_id.clone();
    let first = build(
        &core,
        &workspace,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{:?}", first.diagnostics);
    assert!(
        first.diagnostics["logs"]
            .as_str()
            .unwrap_or_default()
            .contains("producer=cadpad-kernel-0.1"),
        "{:?}",
        first.diagnostics
    );
    let revision = first.resulting_revision.clone().unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!((part["volume"].as_f64().unwrap() - 6000.0).abs() < 1e-9, "{part}");
    assert!((part["area"].as_f64().unwrap() - 2200.0).abs() < 1e-9, "{part}");
    assert_eq!(part["face_count"], 6);
    assert_eq!(part["geometry_fingerprint"]["producer"], "cadpad-kernel-0.1");
    assert_eq!(
        part["geometry_fingerprint"]["format"],
        "cadpad-brep-v1-no-display-v1"
    );
    assert_eq!(part["features"]["feat:base/top"].as_array().unwrap().len(), 1);
    let first_fingerprint = part["geometry_fingerprint"].clone();
    let top = part["features"]["feat:base/top"][0].as_str().unwrap().to_string();

    // Pick a face and inspect it exactly.
    let inspected = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "inspect",
            json!({"entities":[{"revision":revision,"instance_id":"box","entity_id":top}],"pose_version":0}),
        )
        .await
        .unwrap();
    let entity = &inspected["entities"][0];
    assert_eq!(entity["kind"], "face", "{entity}");
    assert_eq!(entity["surface_type"], "PLANE", "{entity}");
    assert_eq!(entity["normal"], json!([0.0, 0.0, 1.0]));
    assert!((entity["area"].as_f64().unwrap() - 200.0).abs() < 1e-9, "{entity}");
    let resolved = core
        .query_as_actor(
            "test",
            &workspace,
            &revision,
            "resolve_features",
            json!({"references":[{"part":"box","feature":"feat:base","role":"top","expected":"one"}]}),
        )
        .await
        .unwrap();
    assert_eq!(resolved["references"][0]["status"], "resolved", "{resolved}");
    assert_eq!(resolved["references"][0]["entities"][0], top.as_str());
    assert_eq!(resolved["producer"], "cadpad-kernel-0.1");

    // Parameter edit keeps geometry identities stable and changes the volume.
    let edit = core
        .set_parameter(&workspace, &revision, "width", 12.0, "mm", "test")
        .await
        .unwrap();
    let edit = core
        .wait_job(&workspace, &edit.id, Duration::from_secs(120), "test")
        .await
        .unwrap();
    assert_eq!(edit.state, JobState::Succeeded, "{:?}", edit.diagnostics);
    let edited = edit.resulting_revision.unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    let part = &project["model"]["parts"][0];
    assert!((part["volume"].as_f64().unwrap() - 7200.0).abs() < 1e-9, "{part}");

    // STL export through the candidate worker.
    let exported = core
        .query_as_actor(
            "test",
            &workspace,
            &edited,
            "export",
            json!({"format":"STL","pose_version":0}),
        )
        .await
        .unwrap();
    let bytes = core
        .artifact(&workspace, &edited, exported["handle"].as_str().unwrap())
        .await
        .unwrap();
    assert!(bytes.len() > 84, "STL export is empty");
    let triangles = u32::from_le_bytes(bytes[80..84].try_into().unwrap());
    assert_eq!(triangles, 12);

    // Cold core rebuild without any cache produces the same fingerprint.
    let second_temp = tempfile::tempdir().unwrap();
    let cold = open_core(second_temp.path()).await;
    let reopened = cold.open_native(&path, "test").await.unwrap();
    let rebuilt = build(
        &cold,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    assert_eq!(rebuilt.state, JobState::Succeeded, "{:?}", rebuilt.diagnostics);
    let cold_project = cold.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(
        cold_project["model"]["parts"][0]["geometry_fingerprint"],
        first_fingerprint
    );

    // M1/Q1: analytic primitives through core with the candidate worker.
    let primitives = json!({
        "schema":"cadpad.native/1","version":1,"name":"Candidate primitives","units":"mm",
        "parts":[
            {"id":"part:cyl","name":"cyl","features":[
                {"id":"feat:cyl","kind":"cylinder","params":{"diameter":10,"height":20,"at":[0,0,0],"axis":"z"}}
            ]},
            {"id":"part:sph","name":"sph","features":[
                {"id":"feat:sph","kind":"sphere","params":{"diameter":12,"at":[0,0,0]}}
            ]},
            {"id":"part:cone","name":"cone","features":[
                {"id":"feat:cone","kind":"cone","params":{"bottom_diameter":10,"top_diameter":4,"height":15,"at":[0,0,0],"axis":"z"}}
            ]}
        ],
        "occurrences":[
            {"id":"occ:cyl","name":"cyl","part":"part:cyl"},
            {"id":"occ:sph","name":"sph","part":"part:sph","position":[50,0,0]},
            {"id":"occ:cone","name":"cone","part":"part:cone","position":[100,0,0]}
        ],
        "outputs":[{"id":"out:prims","occurrences":["occ:cyl","occ:sph","occ:cone"]}]
    });
    let primitives_doc = cadpad_core::native::Document::from_value(primitives).unwrap();
    primitives_doc.compile().unwrap();
    let prim_temp = tempfile::tempdir().unwrap();
    let primitives_path = prim_temp.path().join("candidate-primitives.cadpad");
    cadpad_core::native::project::save(&primitives_path, &primitives_doc).unwrap();
    let prim_core = open_core(prim_temp.path()).await;
    let prim_opened = prim_core.open_native(&primitives_path, "test").await.unwrap();
    let prim_job = build(
        &prim_core,
        &prim_opened.workspace_id,
        &prim_opened.base_revision,
        &prim_opened.draft.id,
    )
    .await;
    assert_eq!(prim_job.state, JobState::Succeeded, "{:?}", prim_job.diagnostics);
    let prim_project = prim_core.get_project(&prim_opened.workspace_id).await.unwrap();
    let by_name = |name: &str| {
        prim_project["model"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["instance_id"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("missing part {name}"))
            .clone()
    };
    let pi = std::f64::consts::PI;
    let cyl = by_name("cyl");
    assert!((cyl["volume"].as_f64().unwrap() - 500.0 * pi).abs() < 1e-6 * 500.0 * pi);
    assert!((cyl["area"].as_f64().unwrap() - 250.0 * pi).abs() < 1e-6 * 250.0 * pi);
    assert!(cyl["features"]["feat:cyl/side"].as_array().is_some_and(|v| !v.is_empty()));
    let sph = by_name("sph");
    assert!((sph["volume"].as_f64().unwrap() - 288.0 * pi).abs() < 1e-6 * 288.0 * pi);
    assert!((sph["area"].as_f64().unwrap() - 144.0 * pi).abs() < 1e-6 * 144.0 * pi);
    let cone = by_name("cone");
    let cone_volume = 195.0 * pi;
    let cone_area = pi * (25.0 + 4.0 + 21.0 * 26.0_f64.sqrt());
    assert!((cone["volume"].as_f64().unwrap() - cone_volume).abs() < 1e-6 * cone_volume);
    assert!((cone["area"].as_f64().unwrap() - cone_area).abs() < 1e-6 * cone_area);
    assert!(cone["centroid"].is_array(), "{cone}");
    assert!(cone["inertia"].is_array(), "{cone}");
}
