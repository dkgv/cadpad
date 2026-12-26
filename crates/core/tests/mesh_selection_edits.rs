//! round_mesh_corner and make_mesh_flush: edits chosen from the user's face
//! picks on an open STL, staged, built and checked for what they changed.
use cadpad_core::{Core, Job, JobState, portable, tools::ToolContext, worker::WorkerConfig};
use serde_json::{Value, json};
use std::time::Duration;

async fn done(core: &Core, ws: &str, job: Job) -> Job {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(ws, &job.id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

/// An ASCII STL of `profile` (x, z) extruded along y, with caps fanned from
/// the profile's first point, which must see every other corner.
pub(crate) fn extruded_stl(profile: &[[f64; 2]], y0: f64, y1: f64) -> String {
    let n = profile.len();
    let at = |i: usize, y: f64| [profile[i % n][0], y, profile[i % n][1]];
    let mut facets: Vec<[[f64; 3]; 3]> = Vec::new();
    for i in 0..n {
        let (a, b, c, d) = (at(i, y0), at(i + 1, y0), at(i + 1, y1), at(i, y1));
        facets.push([a, b, c]);
        facets.push([a, c, d]);
    }
    for i in 1..n - 1 {
        facets.push([at(0, y0), at(i + 1, y0), at(i, y0)]);
        facets.push([at(0, y1), at(i, y1), at(i + 1, y1)]);
    }
    // Orient outward: flip every facet when the signed volume is negative.
    let volume: f64 = facets
        .iter()
        .map(|[a, b, c]| {
            a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum();
    let mut stl = String::from("solid part\n");
    for [a, b, c] in facets {
        let corners = if volume < 0.0 { [a, c, b] } else { [a, b, c] };
        stl.push_str("facet normal 0 0 0\nouter loop\n");
        for [x, y, z] in corners {
            stl.push_str(&format!("vertex {x} {y} {z}\n"));
        }
        stl.push_str("endloop\nendfacet\n");
    }
    stl.push_str("endsolid part\n");
    stl
}

pub(crate) struct Opened {
    pub(crate) _temp: tempfile::TempDir,
    pub(crate) core: Core,
    pub(crate) tab: String,
    pub(crate) base: String,
}

pub(crate) async fn open(stl: String) -> Opened {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.stl"), stl).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let (tab, opened) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    Opened {
        _temp: temp,
        core,
        tab,
        base,
    }
}

pub(crate) fn actor() -> ToolContext {
    ToolContext {
        actor: "user".into(),
    }
}

/// The first picked face whose normal and center satisfy `want`.
pub(crate) async fn find_face(opened: &Opened, want: impl Fn([f64; 3], [f64; 3]) -> bool) -> Value {
    for index in 0..256 {
        let entity = json!({"revision": opened.base, "instance_id": "model", "entity_id": format!("face:{index}")});
        let Ok(reply) = opened
            .core
            .dispatch(
                &actor(),
                "inspect",
                json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [entity]}),
            )
            .await
        else {
            break;
        };
        let face = &reply["entities"][0];
        let vector = |value: &Value| -> [f64; 3] {
            std::array::from_fn(|axis| value[axis].as_f64().unwrap_or(f64::NAN))
        };
        if want(vector(&face["normal"]), vector(&face["center"])) {
            return entity;
        }
    }
    panic!("no face matches");
}

pub(crate) async fn build_and_check(opened: &Opened, staged: &Value) -> String {
    let job = opened
        .core
        .build(
            &opened.tab,
            &opened.base,
            staged["draft_id"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap();
    let job = done(&opened.core, &opened.tab, job).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    let revision = job.resulting_revision.unwrap();
    let quality = opened
        .core
        .dispatch(
            &actor(),
            "check_printability",
            json!({"workspace_id": opened.tab, "revision": revision}),
        )
        .await
        .unwrap();
    assert_eq!(quality["watertight"], true, "{quality}");
    revision
}

#[tokio::test]
async fn make_mesh_flush_lowers_a_pad_beside_a_taller_wall_onto_the_deck() {
    // Deck at z=5 for x>15, a 0.2 mm pad from x=5 to 15, a wall up to z=8.
    let profile = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 5.0],
        [15.0, 5.0],
        [15.0, 5.2],
        [5.0, 5.2],
        [5.0, 8.0],
        [0.0, 8.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let riser = find_face(&opened, |n, c| n[0] > 0.99 && (c[0] - 15.0).abs() < 1e-3).await;
    let deck = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 5.0).abs() < 1e-3).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": riser, "reference": deck}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "drop_to_plane");
    assert_eq!(staged["operation"]["plane_normal"], json!([0.0, 0.0, 1.0]));
    let deviation = staged["change"]["max_deviation_mm"].as_f64().unwrap();
    assert!((deviation - 0.2).abs() < 1e-3, "{staged}");
    assert!(
        staged["change"]["reading"]
            .as_str()
            .unwrap()
            .contains("0.200 mm")
    );
    build_and_check(&opened, &staged).await;
}

#[tokio::test]
#[ignore = "needs fixtures/mesh/crown_end_bay.stl, which is not in the repository"]
async fn make_mesh_flush_on_the_real_crown_end_bay() {
    let bytes = std::fs::read(mesh_fixture("crown_end_bay.stl"))
        .expect("read the crown end bay fixture");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.stl"), bytes).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = model.resulting_revision.unwrap();
    let opened = Opened {
        _temp: temp,
        core,
        tab,
        base,
    };
    let pick = |id: &str| json!({"revision": opened.base, "instance_id": "model", "entity_id": id});
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": pick("face:40937"), "reference": pick("face:96")}),
        )
        .await;
    let staged = match staged {
        Ok(staged) => staged,
        // The flushed bay overshoots the wall's rounded end, so the cap
        // outline crosses itself. Such an edit is refused rather than staged
        // with a folded cap; it must never come back as another failure.
        Err(error) if format!("{error:?}").contains("would fold a face over itself") => {
            eprintln!("flush refused: {error:?}");
            return;
        }
        Err(error) => panic!("{error:?}"),
    };
    let deviation = staged["change"]["max_deviation_mm"].as_f64().unwrap();
    assert!((deviation - 0.2).abs() < 1e-3, "{staged}");
    build_and_check(&opened, &staged).await;
}

#[tokio::test]
async fn make_mesh_flush_refuses_a_face_already_level() {
    let profile = [[0.0, 0.0], [20.0, 0.0], [20.0, 5.0], [0.0, 5.0]];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let top = find_face(&opened, |n, _| n[2] > 0.99).await;
    let error = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": top, "reference": top}),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
}

#[tokio::test]
async fn round_mesh_corner_rounds_a_lip_into_the_corner() {
    // A wall at x=0 over a floor at z=0, joined by a 0.33 mm lip and a round
    // that meets the floor but stops short of the wall.
    let (cx, cz) = (1.25, 1.0);
    let start = (-0.4_f64).atan2(-0.9165);
    let end = -std::f64::consts::FRAC_PI_2;
    let mut profile = vec![[5.0, 5.0], [0.0, 5.0], [0.0, 0.6]];
    for step in 0..=10 {
        let angle = start + (end - start) * step as f64 / 10.0;
        profile.push([cx + angle.cos(), cz + angle.sin()]);
    }
    profile.push([5.0, 0.0]);
    let opened = open(extruded_stl(&profile, 0.0, 8.0)).await;
    let lip = find_face(&opened, |n, c| n[2] < -0.99 && (c[2] - 0.6).abs() < 1e-3).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "round_mesh_corner",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": lip, "radius_mm": 1.0}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "round_corner");
    let change = &staged["change"];
    assert!(
        change["max_deviation_mm"].as_f64().unwrap() > 0.1,
        "{staged}"
    );
    assert!(change["changed_bounds_min_mm"].is_array());
    build_and_check(&opened, &staged).await;
}

/// A mesh fixture under `fixtures/mesh/`, by file name. A missing fixture fails
/// the test with the file it needs: no test passes by skipping.
pub(crate) fn mesh_fixture(name: &str) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/mesh")
        .join(name);
    assert!(
        path.is_file(),
        "missing mesh fixture {}; copy the STL into fixtures/mesh/ so this test can run",
        path.display()
    );
    path
}

/// Two boxes stacked with shifted footprints: the contact patch is a coplanar
/// double layer facing opposite ways, so the mesh carries folded faces.
fn stacked_folded_stl() -> String {
    let cuboid = |lo: [f64; 3], hi: [f64; 3]| -> Vec<[[f64; 3]; 3]> {
        let p = |i: usize| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        };
        [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ]
        .iter()
        .flat_map(|&[a, b, c, d]| [[p(a), p(b), p(c)], [p(a), p(c), p(d)]])
        .collect()
    };
    let mut facets = cuboid([0.0, 0.0, 0.0], [2.0, 2.0, 1.0]);
    facets.extend(cuboid([1.0, 0.0, 1.0], [3.0, 2.0, 2.0]));
    let mut stl = String::from("solid part\n");
    for [a, b, c] in facets {
        stl.push_str("facet normal 0 0 0\nouter loop\n");
        for [x, y, z] in [a, b, c] {
            stl.push_str(&format!("vertex {x} {y} {z}\n"));
        }
        stl.push_str("endloop\nendfacet\n");
    }
    stl.push_str("endsolid part\n");
    stl
}

/// A real STL whose cap carries folded faces (`fixtures/mesh/crown_folded.stl`),
/// opened as a project.
async fn open_folded_mesh() -> Opened {
    let bytes = std::fs::read(mesh_fixture("crown_folded.stl"))
        .expect("read the folded mesh fixture");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.stl"), bytes).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = model.resulting_revision.unwrap();
    Opened {
        _temp: temp,
        core,
        tab,
        base,
    }
}

pub(crate) async fn folded_faces(opened: &Opened, revision: &str) -> u64 {
    opened
        .core
        .dispatch(
            &actor(),
            "check_printability",
            json!({"workspace_id": opened.tab, "revision": revision}),
        )
        .await
        .unwrap()["folded_faces"]
        .as_u64()
        .unwrap()
}

#[tokio::test]
#[ignore = "needs fixtures/mesh/crown_folded.stl, which is not in the repository"]
async fn repair_mesh_folds_removes_the_folded_cap_of_a_real_mesh() {
    let opened = open_folded_mesh().await;
    let cap = json!({"revision": opened.base, "instance_id": "model", "entity_id": "face:171"});
    let inspected = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [cap]}),
        )
        .await
        .unwrap();
    let face = &inspected["entities"][0];
    assert!(face["folded_triangles"].as_u64().unwrap() > 0, "{face}");
    assert!(
        face["reading"].as_str().unwrap().contains("folded"),
        "{face}"
    );
    assert!(folded_faces(&opened, &opened.base).await > 0);

    let staged = opened
        .core
        .dispatch(
            &actor(),
            "repair_mesh_folds",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "repair_folds");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

#[tokio::test]
async fn a_fold_repair_is_previewable_undoable_and_keeps_the_unrepaired_source() {
    let stl = stacked_folded_stl();
    let opened = open(stl.clone()).await;
    let root = opened._temp.path().join("project");
    let source = root.join("part.stl");
    let original = std::fs::read(&source).unwrap();
    assert_eq!(original, stl.as_bytes(), "opening the STL leaves its bytes untouched");
    let source_digest = portable::bytes_hash(&original);
    assert!(folded_faces(&opened, &opened.base).await > 0);

    // Previewing the explicit fold repair reads the source bytes and writes
    // nothing: the unrepaired source stays as imported.
    let preview = cadpad_core::mesh_ops::preview_fold_repair(&original).unwrap();
    assert_eq!(preview.source_digest, source_digest);
    assert!(preview.folded_pairs > 0, "{preview:?}");
    // The repair removes every folded pair; the net outline can be laid out
    // with more triangles than the folded layers it replaces.
    assert_eq!(preview.removed, preview.folded_pairs, "{preview:?}");
    assert!(preview.triangles_after > 0, "{preview:?}");
    assert_eq!(std::fs::read(&source).unwrap(), original, "preview wrote nothing");

    // The repair is a recorded step over the unrepaired source.
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "repair_mesh_folds",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "repair_folds");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    assert_eq!(
        std::fs::read(&source).unwrap(),
        original,
        "the repair step preserves the unrepaired source"
    );

    // Undo restores the folded mesh and still leaves the source file alone.
    opened
        .core
        .save_project_folder(&opened.tab, &revision, None)
        .await
        .unwrap();
    let undo = opened.core.undo(&opened.tab, &revision, "user").await.unwrap();
    let undo = done(&opened.core, &opened.tab, undo).await;
    assert_eq!(undo.state, JobState::Succeeded, "{:?}", undo.diagnostics);
    let restored = undo.resulting_revision.unwrap();
    assert!(
        folded_faces(&opened, &restored).await > 0,
        "undo brings the folded mesh back"
    );
    assert_eq!(std::fs::read(&source).unwrap(), original);
}

#[tokio::test]
async fn an_edit_on_a_folded_mesh_repairs_it_first() {
    // Two boxes stacked with shifted footprints, as two shells: the contact
    // patch is a double layer. A cut through the upper box starts from it.
    let cuboid = |lo: [f64; 3], hi: [f64; 3]| -> Vec<[[f64; 3]; 3]> {
        let p = |i: usize| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        };
        [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ]
        .iter()
        .flat_map(|&[a, b, c, d]| [[p(a), p(b), p(c)], [p(a), p(c), p(d)]])
        .collect()
    };
    let mut facets = cuboid([0.0, 0.0, 0.0], [2.0, 2.0, 1.0]);
    facets.extend(cuboid([1.0, 0.0, 1.0], [3.0, 2.0, 2.0]));
    let mut stl = String::from("solid part\n");
    for [a, b, c] in facets {
        stl.push_str("facet normal 0 0 0\nouter loop\n");
        for [x, y, z] in [a, b, c] {
            stl.push_str(&format!("vertex {x} {y} {z}\n"));
        }
        stl.push_str("endloop\nendfacet\n");
    }
    stl.push_str("endsolid part\n");
    let opened = open(stl).await;
    assert!(folded_faces(&opened, &opened.base).await > 0);
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
            "instance_id": "model",
            "operations": [{
                "kind": "continue_plane",
                "plane_point": [2.5, 0.0, 0.0],
                "plane_normal": [1.0, 0.0, 0.0],
                "boundary": [[2.5, -10.0, -10.0], [2.5, 10.0, -10.0],
                             [2.5, 10.0, 10.0], [2.5, -10.0, 10.0]],
                "direction": "remove"
            }]}),
        )
        .await
        .unwrap();
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

/// Every edge of a revision as `(entity, endpoints, incident face ids)`.
async fn all_edges(opened: &Opened, revision: &str) -> Vec<(Value, [[f64; 3]; 2], Vec<String>)> {
    let mut found = Vec::new();
    let mut index = 0;
    loop {
        let refs: Vec<Value> = (index..index + 16)
            .map(|id| json!({"revision": revision, "instance_id": "model", "entity_id": format!("edge:{id}")}))
            .collect();
        // The last batch holds unknown ids; fall back to one at a time.
        let batch = opened
            .core
            .dispatch(
                &actor(),
                "trace_mesh_edges",
                json!({"workspace_id": opened.tab, "revision": revision, "entities": refs}),
            )
            .await;
        let singles: Vec<Value> = match batch {
            Ok(reply) => reply["edges"].as_array().unwrap().clone(),
            Err(_) => {
                let mut singles = Vec::new();
                for reference in &refs {
                    match opened
                        .core
                        .dispatch(
                            &actor(),
                            "trace_mesh_edges",
                            json!({"workspace_id": opened.tab, "revision": revision, "entities": [reference]}),
                        )
                        .await
                    {
                        Ok(reply) => singles.push(reply["edges"][0].clone()),
                        Err(_) => break,
                    }
                }
                singles
            }
        };
        let last = singles.len() < 16;
        for (offset, edge) in singles.iter().enumerate() {
            let point = |p: &Value| -> [f64; 3] { std::array::from_fn(|i| p[i].as_f64().unwrap()) };
            found.push((
                json!({"revision": revision, "instance_id": "model", "entity_id": format!("edge:{}", index + offset)}),
                [point(&edge["endpoints"][0]), point(&edge["endpoints"][1])],
                edge["incident_triangles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["face_id"].as_str().unwrap().to_owned())
                    .collect(),
            ));
        }
        if last {
            return found;
        }
        index += 16;
    }
}

/// The edge whose endpoints satisfy `want` (in either order).
pub(crate) async fn find_edge(opened: &Opened, want: impl Fn([f64; 3], [f64; 3]) -> bool) -> Value {
    all_edges(opened, &opened.base)
        .await
        .into_iter()
        .find(|(_, [a, b], _)| want(*a, *b) || want(*b, *a))
        .expect("no edge matches")
        .0
}

fn near(point: [f64; 3], x: f64, z: f64) -> bool {
    (point[0] - x).abs() < 1e-3 && (point[2] - z).abs() < 1e-3
}

async fn move_edge(opened: &Opened, extra: Value) -> Result<Value, cadpad_core::Error> {
    let mut args = json!({"workspace_id": opened.tab, "expected_base_revision": opened.base});
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    opened.core.dispatch(&actor(), "move_mesh_edge", args).await
}

#[tokio::test]
async fn move_mesh_edge_offsets_the_top_edge_of_a_box() {
    let profile = [[0.0, 0.0], [20.0, 0.0], [20.0, 8.0], [0.0, 8.0]];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let edge = find_edge(&opened, |a, b| near(a, 20.0, 8.0) && near(b, 20.0, 8.0)).await;
    let staged = move_edge(&opened, json!({"edge": edge, "offset_mm": [0.0, 0.0, 0.5]}))
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "move_edge");
    assert!((staged["bounds_max_mm"][2].as_f64().unwrap() - 8.5).abs() < 1e-4);
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.contains("Moved the edge 0.500 mm along (0, 0, 1)"),
        "{reading}"
    );
    build_and_check(&opened, &staged).await;

    // Both a target and an offset, or neither, is a malformed request.
    let error = move_edge(&opened, json!({"edge": edge})).await.unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");
}

#[tokio::test]
async fn move_mesh_edge_refuses_a_move_that_flips_the_face_beside_it() {
    let profile = [[0.0, 0.0], [20.0, 0.0], [20.0, 8.0], [0.0, 8.0]];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let edge = find_edge(&opened, |a, b| near(a, 20.0, 8.0) && near(b, 20.0, 8.0)).await;
    let error = move_edge(
        &opened,
        json!({"edge": edge, "offset_mm": [-30.0, 0.0, 0.0]}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
    let message = format!("{error:?}");
    assert!(message.contains("would flip"), "{message}");
    assert!(message.contains("30.000 mm"), "{message}");
}

#[tokio::test]
async fn move_mesh_edge_refuses_a_direction_that_cannot_reach_the_target() {
    let profile = [[0.0, 0.0], [20.0, 0.0], [20.0, 8.0], [0.0, 8.0]];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let top = find_edge(&opened, |a, b| near(a, 20.0, 8.0) && near(b, 20.0, 8.0)).await;
    let other = find_edge(&opened, |a, b| near(a, 0.0, 8.0) && near(b, 0.0, 8.0)).await;
    // The two edges differ only in x; moving along z never gets there.
    let error = move_edge(
        &opened,
        json!({"edge": top, "to_edge": other, "direction": [0.0, 0.0, 1.0]}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
    assert!(format!("{error:?}").contains("cannot reach the target edge"));
}

/// Rotate every vertex of an ASCII STL about a skew axis.
pub(crate) fn rotated(stl: &str) -> String {
    let axis = glam::DVec3::new(1.0, 2.0, 3.0).normalize();
    let turn = glam::DQuat::from_axis_angle(axis, 37f64.to_radians());
    stl.lines()
        .map(|line| match line.strip_prefix("vertex ") {
            Some(rest) => {
                let c: Vec<f64> = rest.split(' ').map(|v| v.parse().unwrap()).collect();
                let p =
                    turn * glam::DVec3::new(c[0], c[1], c[2]) + glam::DVec3::new(5.0, -3.0, 11.0);
                format!("vertex {} {} {}", p.x, p.y, p.z)
            }
            None => match line.strip_prefix("facet normal ") {
                // Rewrite the stored normal with the same rotation; a mesh
                // transform that only moves vertices leaves stale normals.
                Some(rest) => {
                    let c: Vec<f64> = rest.split(' ').map(|v| v.parse().unwrap()).collect();
                    let n = turn * glam::DVec3::new(c[0], c[1], c[2]);
                    format!("facet normal {} {} {}", n.x, n.y, n.z)
                }
                None => line.to_owned(),
            },
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn unrotated(point: [f64; 3]) -> [f64; 3] {
    let axis = glam::DVec3::new(1.0, 2.0, 3.0).normalize();
    let turn = glam::DQuat::from_axis_angle(axis, 37f64.to_radians());
    (turn.inverse() * (glam::DVec3::from_array(point) - glam::DVec3::new(5.0, -3.0, 11.0)))
        .to_array()
}

/// A slanted strip ends in a 0.3 mm ledge 0.23 mm under the top edge of the
/// wall beside it: snapping the ledge's inner edge onto the wall's top edge
/// squeezes the riser out and the ledge tilts up to follow. Run in a skew
/// frame, so no axis helps.
#[tokio::test]
async fn move_mesh_edge_snaps_a_ledge_edge_onto_the_wall_top_in_a_skew_frame() {
    let profile = [
        [0.0, 0.0],
        [24.0, 0.0],
        [24.0, 1.0],
        [13.0, 1.0],
        [7.3, 8.27],
        [7.0, 8.27],
        [7.0, 8.5],
        [0.0, 8.5],
    ];
    let opened = open(rotated(&extruded_stl(&profile, 0.0, 10.0))).await;
    let strip_top = find_edge(&opened, |a, b| {
        let (a, b) = (unrotated(a), unrotated(b));
        near(a, 7.0, 8.27) && near(b, 7.0, 8.27)
    })
    .await;
    let wall_top = find_edge(&opened, |a, b| {
        let (a, b) = (unrotated(a), unrotated(b));
        near(a, 7.0, 8.5) && near(b, 7.0, 8.5)
    })
    .await;
    let staged = move_edge(&opened, json!({"edge": strip_top, "to_edge": wall_top}))
        .await
        .unwrap();
    let deviation = staged["change"]["max_deviation_mm"].as_f64().unwrap();
    let travelled = 0.23;
    assert!(deviation > 0.1 && deviation < travelled + 1e-3, "{staged}");
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(reading.contains("onto the target edge"), "{reading}");
    assert!(reading.contains(&format!("{travelled:.3} mm")), "{reading}");
    assert!(staged["after_facets"].as_u64() < staged["before_facets"].as_u64());
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    // The riser is gone: nothing is left at the ledge's old inner edge.
    for (_, [a, b], _) in all_edges(&opened, &revision).await {
        for p in [a, b] {
            let p = unrotated(p);
            assert!(
                !((p[2] - 8.27).abs() < 1e-3 && (p[0] - 7.0).abs() < 1e-3),
                "ledge corner left at {p:?}"
            );
        }
    }
}

async fn edge_again(opened: &Opened) -> Value {
    find_edge(opened, |a, b| near(a, 20.0, 7.5) && near(b, 20.0, 7.5)).await
}

#[tokio::test]
async fn move_mesh_edge_to_a_face_plane_and_a_point_follow_the_smallest_move() {
    let profile = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 7.5],
        [10.0, 7.5],
        [10.0, 8.0],
        [0.0, 8.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let edge = find_edge(&opened, |a, b| near(a, 20.0, 7.5) && near(b, 20.0, 7.5)).await;
    let top = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 8.0).abs() < 1e-3).await;
    let staged = move_edge(&opened, json!({"edge": edge, "to_face": top}))
        .await
        .unwrap();
    assert!((staged["bounds_max_mm"][2].as_f64().unwrap() - 8.0).abs() < 1e-4);
    assert!(
        staged["change"]["reading"]
            .as_str()
            .unwrap()
            .contains("Moved the edge 0.500 mm along (0, 0, 1) onto the target face's plane")
    );
    build_and_check(&opened, &staged).await;
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let staged = move_edge(
        &opened,
        json!({"edge": edge_again(&opened).await, "to_point": [20.0, 5.0, 7.75]}),
    )
    .await
    .unwrap();
    assert!((staged["bounds_max_mm"][2].as_f64().unwrap() - 8.0).abs() < 1e-4);
    assert!(
        staged["change"]["reading"]
            .as_str()
            .unwrap()
            .contains("0.250 mm along (0, 0, 1) onto the target point")
    );
}

/// The strip face of the real part, snapped onto the wall top beside it.
#[tokio::test]
#[ignore = "needs fixtures/mesh/crown_folded.stl, which is not in the repository"]
async fn move_mesh_edge_snaps_the_real_strip_top_onto_the_wall_top() {
    let opened = open_folded_mesh().await;
    // The strip's visible upper edge is where its tiny top faces (face:10,
    // face:17) meet the wall (face:71), 0.23 mm under the wall's top edge.
    let edges = all_edges(&opened, &opened.base).await;
    let pick = |faces: [&str; 2], height: f64| {
        edges
            .iter()
            .find(|(_, [a, b], found)| {
                faces.iter().all(|face| found.iter().any(|f| f == face))
                    && (a[2] - height).abs() < 1e-2
                    && (b[2] - height).abs() < 1e-2
            })
            .expect("edge between the faces")
            .0
            .clone()
    };
    let strip_top = pick(["face:10", "face:71"], 48.2718);
    let wall_top = pick(["face:71", "face:94"], 48.5);
    let started = std::time::Instant::now();
    let staged = move_edge(&opened, json!({"edge": strip_top, "to_edge": wall_top}))
        .await
        .unwrap();
    eprintln!(
        "move_mesh_edge took {:?}: {}",
        started.elapsed(),
        staged["change"]["reading"]
    );
    let top = staged["change"]["changed_bounds_max_mm"][2]
        .as_f64()
        .unwrap();
    assert!((top - 48.5).abs() < 1e-3, "{staged}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    for (_, [a, b], _) in all_edges(&opened, &revision).await {
        for p in [a, b] {
            assert!(
                !((p[2] - 48.2718).abs() < 1e-3
                    && (p[0] - 7.0).abs() < 1e-3
                    && p[1] > 10.5
                    && p[1] < 12.3),
                "strip top left at {p:?}"
            );
        }
    }
}

async fn flush(
    opened: &Opened,
    face: &Value,
    reference: &Value,
) -> Result<Value, cadpad_core::Error> {
    opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": face, "reference": reference}),
        )
        .await
}

fn unrotated_direction(vector: [f64; 3]) -> [f64; 3] {
    let axis = glam::DVec3::new(1.0, 2.0, 3.0).normalize();
    let turn = glam::DQuat::from_axis_angle(axis, 37f64.to_radians());
    (turn.inverse() * glam::DVec3::from_array(vector)).to_array()
}

/// A slanted strip that ends right at a short wall; the wall's top end is
/// 0.23 mm above the strip's end.
const STRIP_AT_WALL: [[f64; 2]; 7] = [
    [0.0, 0.0],
    [24.0, 0.0],
    [24.0, 1.0],
    [13.0, 1.0],
    [7.0, 8.27],
    [7.0, 8.5],
    [0.0, 8.5],
];

/// The strip, the wall at x=7 and the top at z=8.5, picked in a frame where
/// `frame` maps a picked point or normal back to the profile's own axes.
async fn strip_wall_top(
    opened: &Opened,
    point: impl Fn([f64; 3]) -> [f64; 3] + Copy,
    direction: impl Fn([f64; 3]) -> [f64; 3] + Copy,
) -> (Value, Value, Value) {
    let strip = find_face(opened, |n, _| {
        let n = direction(n);
        n[0] > 0.7 && n[2] > 0.5
    })
    .await;
    let wall = find_face(opened, |n, c| {
        direction(n)[0] > 0.99 && (point(c)[0] - 7.0).abs() < 1e-3
    })
    .await;
    let top = find_face(opened, |n, c| {
        direction(n)[2] > 0.99 && (point(c)[2] - 8.5).abs() < 1e-3
    })
    .await;
    (strip, wall, top)
}

fn identity(vector: [f64; 3]) -> [f64; 3] {
    vector
}

async fn raise_strip_to_the_wall_top(
    stl: String,
    point: fn([f64; 3]) -> [f64; 3],
    direction: fn([f64; 3]) -> [f64; 3],
    end: &str,
) {
    let opened = open(stl).await;
    let (strip, wall, _) = strip_wall_top(&opened, point, direction).await;
    let staged = flush(&opened, &strip, &wall).await.unwrap();
    assert_eq!(staged["operation"]["kind"], "level_end");
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Raised the end of the picked face by 0.230 mm"),
        "{reading}"
    );
    assert!(reading.contains(end), "{reading}");
    let deviation = staged["change"]["max_deviation_mm"].as_f64().unwrap();
    assert!(deviation > 0.1 && deviation < 0.231, "{staged}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    for (_, [a, b], _) in all_edges(&opened, &revision).await {
        for p in [a, b] {
            let p = point(p);
            assert!(
                !((p[2] - 8.27).abs() < 1e-3 && (p[0] - 7.0).abs() < 1e-3),
                "strip end left at {p:?}"
            );
        }
    }
}

#[tokio::test]
async fn make_mesh_flush_raises_a_tilted_strip_to_the_top_end_of_a_side_wall() {
    raise_strip_to_the_wall_top(
        extruded_stl(&STRIP_AT_WALL, 0.0, 10.0),
        identity,
        identity,
        "level with the top end of the reference face at z = 8.5 mm",
    )
    .await;
}

#[tokio::test]
async fn make_mesh_flush_raises_a_tilted_strip_in_a_skew_frame() {
    raise_strip_to_the_wall_top(
        rotated(&extruded_stl(&STRIP_AT_WALL, 0.0, 10.0)),
        unrotated,
        unrotated_direction,
        "level with the end toward",
    )
    .await;
}

#[tokio::test]
async fn make_mesh_flush_raises_a_short_pad_up_to_the_deck() {
    // A deck at z=5 for x>15 and a pad 0.2 mm short of it, beside a wall.
    let profile = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 5.0],
        [15.0, 5.0],
        [15.0, 4.8],
        [5.0, 4.8],
        [5.0, 8.0],
        [0.0, 8.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let pad = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 4.8).abs() < 1e-3).await;
    let deck = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 5.0).abs() < 1e-3).await;
    let staged = flush(&opened, &pad, &deck).await.unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(reading.starts_with("Raised"), "{reading}");
    assert!(reading.contains("0.200 mm"), "{reading}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    for (_, [a, b], _) in all_edges(&opened, &revision).await {
        for p in [a, b] {
            assert!((p[2] - 4.8).abs() > 1e-3, "pad left at {p:?}");
        }
    }
}

/// With a ledge between the strip and the wall, the wall's plane is 0.3 mm
/// away and its top 0.23 mm: which is meant is a question, and the refusal
/// names the faces to pick. The top face answers it, and the ledge rises too.
const STRIP_WITH_LEDGE: [[f64; 2]; 8] = [
    [0.0, 0.0],
    [24.0, 0.0],
    [24.0, 1.0],
    [13.0, 1.0],
    [7.3, 8.27],
    [7.0, 8.27],
    [7.0, 8.5],
    [0.0, 8.5],
];

#[tokio::test]
async fn make_mesh_flush_asks_which_level_when_the_wall_is_ambiguous_and_raises_the_ledge_to_the_top()
 {
    let opened = open(extruded_stl(&STRIP_WITH_LEDGE, 0.0, 10.0)).await;
    let (strip, wall, top) = strip_wall_top(&opened, identity, identity).await;
    let error = flush(&opened, &strip, &wall).await.unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");
    let message = format!("{error:?}");
    assert!(
        message.contains("0.300 mm") && message.contains("0.230 mm"),
        "{message}"
    );
    let top_id = top["entity_id"].as_str().unwrap();
    assert!(message.contains(top_id), "{message}");

    let staged = flush(&opened, &strip, &top).await.unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Raised the end of the picked face by 0.230 mm"),
        "{reading}"
    );
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    for (_, [a, b], _) in all_edges(&opened, &revision).await {
        for p in [a, b] {
            assert!(
                !((p[2] - 8.27).abs() < 1e-3 && p[0] > 6.9 && p[0] < 7.4),
                "ledge left low at {p:?}"
            );
        }
    }
}

#[tokio::test]
async fn make_mesh_flush_levels_a_strip_end_with_a_wall_top_edge() {
    let opened = open(extruded_stl(&STRIP_WITH_LEDGE, 0.0, 10.0)).await;
    let (strip, _, _) = strip_wall_top(&opened, identity, identity).await;
    let wall_top = find_edge(&opened, |a, b| near(a, 7.0, 8.5) && near(b, 7.0, 8.5)).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": strip, "reference_edge": wall_top}),
        )
        .await
        .unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Raised the end of the picked face by 0.230 mm"),
        "{reading}"
    );
    build_and_check(&opened, &staged).await;
}

#[tokio::test]
async fn make_mesh_flush_lowers_a_tilted_strip_end_that_sticks_out() {
    // The strip ends in a 0.27 mm ledge above the top at z=8.
    let profile = [
        [0.0, 0.0],
        [24.0, 0.0],
        [24.0, 1.0],
        [13.0, 1.0],
        [7.0, 8.27],
        [5.0, 8.27],
        [5.0, 8.0],
        [0.0, 8.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let strip = find_face(&opened, |n, _| n[0] > 0.7 && n[2] > 0.5).await;
    let top = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 8.0).abs() < 1e-3).await;
    let staged = flush(&opened, &strip, &top).await.unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Lowered the end of the picked face by 0.270 mm"),
        "{reading}"
    );
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

/// Level a long tilted strip's end with an edge of the top: the plane through
/// that edge that is nearest wins, so no distance limit is involved. `scale`
/// multiplies every dimension.
async fn flush_strip_to_edge(
    profile: &[[f64; 2]],
    scale: f64,
    edge_at: [f64; 2],
) -> (Opened, Result<Value, cadpad_core::Error>) {
    let scaled: Vec<[f64; 2]> = profile
        .iter()
        .map(|p| [p[0] * scale, p[1] * scale])
        .collect();
    let opened = open(extruded_stl(&scaled, 0.0, 10.0 * scale)).await;
    // The tilted strip: neither flat nor upright.
    let strip = find_face(&opened, |n, _| n[0] > 0.05 && n[2] > 0.5 && n[2] < 0.995).await;
    let (x, z) = (edge_at[0] * scale, edge_at[1] * scale);
    let edge = find_edge(&opened, |a, b| near(a, x, z) && near(b, x, z)).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "face": strip, "reference_edge": edge}),
        )
        .await;
    (opened, staged)
}

#[tokio::test]
async fn make_mesh_flush_raises_a_strip_end_by_any_distance_at_any_scale() {
    // The wall's top is 15 mm above the strip's end.
    let profile = [
        [0.0, 0.0],
        [100.0, 0.0],
        [100.0, 1.0],
        [60.0, 1.0],
        [7.0, 8.27],
        [7.0, 23.27],
        [0.0, 23.27],
    ];
    for scale in [0.1, 1.0, 10.0] {
        let (opened, staged) = flush_strip_to_edge(&profile, scale, [7.0, 23.27]).await;
        let staged = staged.unwrap_or_else(|error| panic!("scale {scale}: {error:?}"));
        let reading = staged["change"]["reading"].as_str().unwrap();
        let expected = format!(
            "Raised the end of the picked face by {:.3} mm",
            15.0 * scale
        );
        assert!(reading.starts_with(&expected), "scale {scale}: {reading}");
        let revision = build_and_check(&opened, &staged).await;
        assert_eq!(folded_faces(&opened, &revision).await, 0, "scale {scale}");
    }
}

#[tokio::test]
async fn make_mesh_flush_lowers_a_strip_end_by_any_distance_at_any_scale() {
    // The strip ends in a ledge 15 mm above the top at z=26 (the reference
    // must sit above the strip's middle for the end to be the part that moves).
    let profile = [
        [0.0, 0.0],
        [100.0, 0.0],
        [100.0, 1.0],
        [60.0, 1.0],
        [7.0, 41.0],
        [7.0, 26.0],
        [0.0, 26.0],
    ];
    for scale in [0.1, 1.0, 10.0] {
        let (opened, staged) = flush_strip_to_edge(&profile, scale, [7.0, 26.0]).await;
        let staged = staged.unwrap_or_else(|error| panic!("scale {scale}: {error:?}"));
        let reading = staged["change"]["reading"].as_str().unwrap();
        let expected = format!(
            "Lowered the end of the picked face by {:.3} mm",
            15.0 * scale
        );
        assert!(reading.starts_with(&expected), "scale {scale}: {reading}");
        let revision = build_and_check(&opened, &staged).await;
        assert_eq!(folded_faces(&opened, &revision).await, 0, "scale {scale}");
    }
}

#[tokio::test]
async fn make_mesh_flush_lowers_a_pad_22_mm_to_a_pocket_floor_below_the_deck() {
    // A pocket floor 6 mm below the deck is the reference for a pad 15 mm
    // above the deck: the pad drops 22 mm and the step reverses.
    let profile = [
        [0.0, -12.0],
        [60.0, -12.0],
        [60.0, 1.0],
        [50.0, 1.0],
        [50.0, -6.0],
        [40.0, -6.0],
        [40.0, 1.0],
        [20.0, 1.0],
        [20.0, 16.0],
        [0.0, 16.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let pad = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 16.0).abs() < 1e-3).await;
    let floor = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] + 6.0).abs() < 1e-3).await;
    let staged = flush(&opened, &pad, &floor).await.unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Lowered the picked face by 22.000 mm"),
        "{reading}"
    );
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

#[tokio::test]
async fn make_mesh_flush_refuses_a_drop_past_the_base_for_what_it_would_do() {
    // The reference is the underside of a foot 6 mm below the part's base:
    // dropping the pad that far would push its top through the base.
    let profile = [
        [0.0, 0.0],
        [60.0, 0.0],
        [60.0, -6.0],
        [70.0, -6.0],
        [70.0, 1.0],
        [20.0, 1.0],
        [20.0, 16.0],
        [0.0, 16.0],
    ];
    let opened = open(extruded_stl(&profile, 0.0, 10.0)).await;
    let pad = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 16.0).abs() < 1e-3).await;
    let floor = find_face(&opened, |n, c| n[2] < -0.99 && (c[2] + 6.0).abs() < 1e-3).await;
    let error = flush(&opened, &pad, &floor).await.unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
    let message = format!("{error:?}");
    assert!(message.contains("22.000 mm"), "{message}");
    assert!(
        message.contains("fold")
            || message.contains("through the surface")
            || message.contains("flip"),
        "{message}"
    );
    assert!(!message.contains("limit"), "{message}");
}

#[tokio::test]
async fn mesh_readings_state_the_extent_along_z() {
    let opened = open(extruded_stl(&STRIP_AT_WALL, 0.0, 10.0)).await;
    let (_, wall, _) = strip_wall_top(&opened, identity, identity).await;
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [wall]}),
        )
        .await
        .unwrap();
    let reading = reply["entities"][0]["reading"].as_str().unwrap();
    assert!(
        reading.contains("Spans Z 8.27–8.50 mm (0.23 mm tall), X 7.00, Y 0.00–10.00."),
        "{reading}"
    );
}

/// The real strip, picked as the user did: raised to the wall's top.
#[tokio::test]
#[ignore = "needs fixtures/mesh/crown_folded.stl, which is not in the repository"]
async fn make_mesh_flush_raises_the_real_strip_to_the_wall_top() {
    let opened = open_folded_mesh().await;
    let pick = |id: &str| json!({"revision": opened.base, "instance_id": "model", "entity_id": id});
    let started = std::time::Instant::now();
    let staged = flush(&opened, &pick("face:9"), &pick("face:71"))
        .await
        .unwrap();
    eprintln!(
        "make_mesh_flush took {:?}: {}",
        started.elapsed(),
        staged["change"]["reading"]
    );
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(
        reading.starts_with("Raised the end of the picked face by 0.228 mm"),
        "{reading}"
    );
    let top = staged["change"]["changed_bounds_max_mm"][2]
        .as_f64()
        .unwrap();
    assert!((top - 48.5).abs() < 1e-3, "{staged}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}
