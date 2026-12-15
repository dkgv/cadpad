//! Builder -> edited STL reconciliation: what the open STL reports, how a
//! builder change that could not be merged is resolved, and which disk changes
//! to an edited STL are a conflict. Detection and step-region arithmetic have
//! unit tests in `mesh_reconcile.rs` itself.
use crate::mesh_selection_edits::{Opened, actor, extruded_stl, open};
use cadpad_core::mesh_canonical::{self, Triangle};
use cadpad_core::portable::bytes_hash;
use cadpad_core::{Core, JobState, worker::WorkerConfig};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn corner(x: f32, y: f32, z: f32) -> [f32; 3] {
    [x, y, z]
}

fn tri(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Triangle {
    let mut out = [0u8; 36];
    for (index, value) in a.iter().chain(&b).chain(&c).enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// A closed cube `[0, s]^3` as a canonical binary STL.
fn cube_stl(s: f32) -> Vec<u8> {
    let c = corner;
    let triangles = vec![
        tri(c(0., 0., 0.), c(0., s, 0.), c(s, s, 0.)),
        tri(c(0., 0., 0.), c(s, s, 0.), c(s, 0., 0.)),
        tri(c(0., 0., s), c(s, 0., s), c(s, s, s)),
        tri(c(0., 0., s), c(s, s, s), c(0., s, s)),
        tri(c(0., 0., 0.), c(s, 0., 0.), c(s, 0., s)),
        tri(c(0., 0., 0.), c(s, 0., s), c(0., 0., s)),
        tri(c(0., s, 0.), c(0., s, s), c(s, s, s)),
        tri(c(0., s, 0.), c(s, s, s), c(s, s, 0.)),
        tri(c(0., 0., 0.), c(0., 0., s), c(0., s, s)),
        tri(c(0., 0., 0.), c(0., s, s), c(0., s, 0.)),
        tri(c(s, 0., 0.), c(s, s, 0.), c(s, s, s)),
        tri(c(s, 0., 0.), c(s, s, s), c(s, 0., s)),
    ];
    mesh_canonical::from_triangles(triangles).unwrap()
}

fn cube() -> String {
    extruded_stl(
        &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
        0.0,
        10.0,
    )
}

async fn finished(core: &Core, workspace: &str, job_id: &str) -> cadpad_core::Job {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(workspace, job_id).await.unwrap();
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

/// Cut the 10 mm cube flat at `z` and build it. Returns the new revision.
async fn cut(opened: &Opened, base: &str, z: f64) -> String {
    let project = opened.core.get_project(&opened.tab).await.unwrap();
    let instance = project["model"]["parts"][0]["instance_id"].clone();
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({
                "workspace_id": opened.tab, "expected_base_revision": base,
                "instance_id": instance,
                "operations": [{"kind": "continue_plane", "direction": "remove",
                    "plane_point": [0.0, 0.0, z], "plane_normal": [0.0, 0.0, 1.0],
                    "boundary": [[-1.0, -1.0, z], [11.0, -1.0, z], [11.0, 11.0, z], [-1.0, 11.0, z]]}]
            }),
        )
        .await
        .unwrap();
    let job = opened
        .core
        .build(
            &opened.tab,
            base,
            staged["draft_id"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap();
    let job = finished(&opened.core, &opened.tab, &job.id).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    job.resulting_revision.unwrap()
}

fn root_of(opened: &Opened) -> PathBuf {
    opened._temp.path().join("project")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// Record that `part.stl` was exported from `builder.py` with this digest.
fn link_producer(root: &Path, digest: &str) {
    std::fs::create_dir_all(root.join(".cadpad")).unwrap();
    write_json(
        &root.join(".cadpad/mesh-sources.json"),
        &json!({"files": {"part.stl": {
            "file": "builder.py", "line": 1, "builder": "part", "stl_digest": digest}}}),
    );
}

/// The one saved edit record, with its asset key.
fn saved_record(root: &Path) -> (String, Value) {
    let manifest = read_json(&root.join(".cadpad/project.json"));
    let (key, record) = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    (key.clone(), record.clone())
}

struct Pending {
    opened: Opened,
    /// The tab that shows the edited STL, reopened from the patched project.
    tab: String,
    root: PathBuf,
    source_digest: String,
    mesh_digest: String,
    theirs_digest: String,
    steps_before: usize,
}

const BUILDER_TEXT: &str = "BUILT = 2\n";

fn builder_hash() -> String {
    bytes_hash(BUILDER_TEXT.as_bytes())
}

/// An edited STL whose saved record waits for a choice on a builder change:
/// the state the background merge leaves after a conflict.
async fn pending_conflict(base_copy: Option<&[u8]>) -> Pending {
    let opened = open(cube()).await;
    let root = root_of(&opened);
    let applied = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &applied, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&root);
    let source_digest = record["source_digest"].as_str().unwrap().to_owned();
    let mesh_digest = record["mesh_digest"].as_str().unwrap().to_owned();
    let steps_before = record["steps"].as_array().unwrap().len();

    let theirs = cube_stl(12.0);
    let theirs_digest = bytes_hash(&theirs);
    std::fs::write(
        root.join(format!(".cadpad/mesh-edits/{theirs_digest}.stl")),
        &theirs,
    )
    .unwrap();
    let mut manifest = read_json(&root.join(".cadpad/project.json"));
    let key = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    manifest["mesh_edits"][&key]["pending_builder_change"] = json!({
        "status": "conflict",
        "reason": "The builder change overlaps an edit",
        "clusters": [{"bbox": [[0.0, 0.0, 7.0], [10.0, 10.0, 10.0]], "applied": false,
            "steps": [0], "reason": "both changed this region"}],
        "steps": [{"index": 0, "status": "separate"}],
        "theirs_digest": theirs_digest,
        "sources": {"builder.py": builder_hash()},
        "key": "test",
    });
    std::fs::write(root.join("builder.py"), BUILDER_TEXT).unwrap();
    if let Some(copy) = base_copy {
        let digest = bytes_hash(copy);
        std::fs::write(root.join(format!(".cadpad/mesh-edits/{digest}.stl")), copy).unwrap();
        manifest["mesh_edits"][&key]["builder_base"] = json!(digest);
    }
    write_json(&root.join(".cadpad/project.json"), &manifest);
    link_producer(&root, &source_digest);

    let project = opened
        .core
        .open_project(root.clone(), "user")
        .await
        .unwrap();
    let (tab, job) = opened
        .core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    assert!(job.resulting_revision.is_some());
    Pending {
        opened,
        tab,
        root,
        source_digest,
        mesh_digest,
        theirs_digest,
        steps_before,
    }
}

async fn resolve(pending: &Pending, choice: &str) -> Result<Value, cadpad_core::Error> {
    pending
        .opened
        .core
        .dispatch(
            &actor(),
            "resolve_builder_change",
            json!({"workspace_id": pending.tab, "choice": choice}),
        )
        .await
}

async fn status(pending: &Pending) -> Value {
    let project = pending.opened.core.get_project(&pending.tab).await.unwrap();
    project["builder_status"].clone()
}

#[tokio::test]
async fn a_conflict_waiting_for_a_choice_is_reported_with_its_clusters() {
    let pending = pending_conflict(None).await;
    let reported = status(&pending).await;
    assert_eq!(reported["status"], "pending_conflict", "{reported}");
    assert_eq!(reported["clusters"].as_array().unwrap().len(), 1);
    assert_eq!(reported["steps"][0]["status"], "separate");
    assert_eq!(reported["choices"], json!(["use_builder", "keep_edits"]));
    assert_eq!(reported["builder"], "builder.py:1 part");
    // Nothing is waiting once the choice is made, so a second choice is refused.
    resolve(&pending, "keep_edits").await.unwrap();
    assert_eq!(
        resolve(&pending, "keep_edits").await.unwrap_err().code(),
        "INVALID_REQUEST"
    );
}

#[tokio::test]
async fn use_builder_commits_the_builder_export_as_a_builder_merge_step() {
    let pending = pending_conflict(None).await;
    let reply = resolve(&pending, "use_builder").await.unwrap();
    assert_eq!(reply["choice"], "use_builder");
    assert_eq!(reply["builder_status"]["status"], "in_sync");

    let project = pending.opened.core.get_project(&pending.tab).await.unwrap();
    assert!(
        project["assets"]
            .as_object()
            .unwrap()
            .values()
            .any(|digest| *digest == json!(pending.theirs_digest)),
        "the open mesh is the builder's export"
    );
    let revision = project["revision"].as_str().unwrap().to_owned();
    assert_eq!(revision, reply["revision"]);
    pending
        .opened
        .core
        .save_project_folder(&pending.tab, &revision, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&pending.root);
    assert_eq!(record["mesh_digest"], json!(pending.theirs_digest));
    assert_eq!(record["builder_base"], json!(pending.theirs_digest));
    assert!(record.get("pending_builder_change").is_none());
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), pending.steps_before + 1);
    let merge = steps.last().unwrap();
    assert_eq!(merge["kind"], "builder_merge");
    assert_eq!(merge["input_digest"], json!(pending.mesh_digest));
    assert_eq!(merge["output_digest"], json!(pending.theirs_digest));
    assert_eq!(merge["operations"][0]["resolution"], "use_builder");
    // The sources of the chosen export are the record's; the producer link is
    // only ever written by exports.
    assert_eq!(
        record["builder_sources"],
        json!({"builder.py": builder_hash()})
    );
    let producers = read_json(&pending.root.join(".cadpad/mesh-sources.json"));
    assert_eq!(
        producers["files"]["part.stl"]["stl_digest"],
        json!(pending.source_digest)
    );
}

#[tokio::test]
async fn keep_edits_keeps_the_mesh_and_records_the_builder_export_as_handled() {
    let pending = pending_conflict(None).await;
    let reply = resolve(&pending, "keep_edits").await.unwrap();
    assert_eq!(reply["choice"], "keep_edits");
    assert_eq!(reply["builder_status"]["status"], "in_sync");

    let project = pending.opened.core.get_project(&pending.tab).await.unwrap();
    assert!(
        project["assets"]
            .as_object()
            .unwrap()
            .values()
            .any(|digest| *digest == json!(pending.mesh_digest)),
        "the edited mesh is untouched"
    );
    let revision = project["revision"].as_str().unwrap().to_owned();
    pending
        .opened
        .core
        .save_project_folder(&pending.tab, &revision, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&pending.root);
    assert_eq!(record["mesh_digest"], json!(pending.mesh_digest));
    assert_eq!(record["builder_base"], json!(pending.theirs_digest));
    assert!(record.get("pending_builder_change").is_none());
    assert_eq!(
        record["steps"].as_array().unwrap().len(),
        pending.steps_before
    );
    assert_eq!(
        record["builder_sources"],
        json!({"builder.py": builder_hash()}),
        "the same builder change is not asked about again"
    );
    let producers = read_json(&pending.root.join(".cadpad/mesh-sources.json"));
    assert_eq!(
        producers["files"]["part.stl"]["stl_digest"],
        json!(pending.source_digest),
        "resolving never rewrites the producer link"
    );
}

#[tokio::test]
async fn saving_prunes_around_the_builder_base_and_the_pending_export() {
    let base_copy = cube_stl(11.0);
    let pending = pending_conflict(Some(&base_copy)).await;
    let project = pending.opened.core.get_project(&pending.tab).await.unwrap();
    let revision = project["revision"].as_str().unwrap().to_owned();
    pending
        .opened
        .core
        .save_project_folder(&pending.tab, &revision, None)
        .await
        .unwrap();
    let stored = |digest: &str| {
        pending
            .root
            .join(format!(".cadpad/mesh-edits/{digest}.stl"))
            .is_file()
    };
    assert!(stored(&bytes_hash(&base_copy)), "builder_base is protected");
    assert!(
        stored(&pending.theirs_digest),
        "the pending export is protected"
    );
    assert!(stored(&pending.mesh_digest));
    let (_, record) = saved_record(&pending.root);
    assert_eq!(record["builder_base"], json!(bytes_hash(&base_copy)));
    assert_eq!(record["pending_builder_change"]["status"], "conflict");
}

#[tokio::test]
async fn only_a_cadpad_re_export_is_not_an_external_source_conflict() {
    let opened = open(cube()).await;
    let root = root_of(&opened);
    let applied = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &applied, None)
        .await
        .unwrap();
    let stage = |opened: &Opened| {
        let (core, tab, applied) = (opened.core.clone(), opened.tab.clone(), applied.clone());
        async move {
            let scan = core.scan_external_changes(&tab).await.unwrap();
            core.stage_external_changes(
                &tab,
                &applied,
                scan["fingerprint"].as_str().unwrap(),
                "user",
            )
            .await
        }
    };

    // Someone else rewrote the file: the source conflict stands.
    std::fs::write(
        root.join("part.stl"),
        cube().replace("solid part", "solid changed"),
    )
    .unwrap();
    assert_eq!(
        stage(&opened).await.unwrap_err().code(),
        "REVISION_CONFLICT"
    );

    // Cadpad exported the part again over the file: the change is reconciled
    // instead, so staging the reload succeeds.
    let reexport = cube_stl(12.0);
    link_producer(&root, &bytes_hash(&reexport));
    std::fs::write(root.join("part.stl"), &reexport).unwrap();
    let draft = stage(&opened).await.expect("a re-export is not a conflict");
    assert_eq!(draft.base_revision, applied);

    // A different file that merely sits at the same path is still a conflict.
    std::fs::write(root.join("part.stl"), cube_stl(13.0)).unwrap();
    assert_eq!(
        stage(&opened).await.unwrap_err().code(),
        "REVISION_CONFLICT"
    );
}

#[tokio::test]
async fn an_stl_without_a_builder_link_reports_none() {
    let opened = open(cube()).await;
    let project = opened.core.get_project(&opened.tab).await.unwrap();
    assert_eq!(project["builder_status"]["status"], "none");
    // Nothing waits for a choice on it.
    let refused = opened
        .core
        .dispatch(
            &actor(),
            "resolve_builder_change",
            json!({"workspace_id": opened.tab, "choice": "keep_edits"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        refused.code(),
        "INVALID_REQUEST" | "UNSUPPORTED_OPERATION"
    ));
}

/// Open the saved project again, as after closing it, and its STL tab.
async fn reopen(opened: &Opened, root: &Path) -> String {
    let project = opened
        .core
        .open_project(root.to_path_buf(), "user")
        .await
        .unwrap();
    let (tab, job) = opened
        .core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    assert!(job.resulting_revision.is_some());
    tab
}

#[tokio::test]
async fn a_merge_that_was_never_saved_does_not_read_as_base_unknown() {
    let opened = open(cube()).await;
    let root = root_of(&opened);
    let applied = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &applied, None)
        .await
        .unwrap();
    let (key, record) = saved_record(&root);
    // The record carries a merge (base and sources of the builder export it was
    // merged against). The producer link still names the old export: only
    // exports write it, and the revision may be all that was saved.
    let mut manifest = read_json(&root.join(".cadpad/project.json"));
    manifest["mesh_edits"][&key]["builder_base"] = json!("d".repeat(64));
    manifest["mesh_edits"][&key]["builder_sources"] = json!({"builder.py": builder_hash()});
    write_json(&root.join(".cadpad/project.json"), &manifest);
    std::fs::write(root.join("builder.py"), BUILDER_TEXT).unwrap();
    link_producer(&root, record["source_digest"].as_str().unwrap());

    let tab = reopen(&opened, &root).await;
    let project = opened.core.get_project(&tab).await.unwrap();
    assert_eq!(
        project["builder_status"]["status"], "in_sync",
        "{}",
        project["builder_status"]
    );
    assert!(project["builder_status"].get("reconciling").is_none());
}

#[tokio::test]
async fn replace_original_works_after_a_re_export_became_the_source() {
    let opened = open(cube()).await;
    let root = root_of(&opened);
    let applied = cut(&opened, &opened.base, 8.0).await;
    opened
        .core
        .save_project_folder(&opened.tab, &applied, None)
        .await
        .unwrap();
    let (key, record) = saved_record(&root);
    let (source, mesh) = (
        record["source_digest"].as_str().unwrap().to_owned(),
        record["mesh_digest"].as_str().unwrap().to_owned(),
    );
    // What a reconciled re-export leaves: the file on disk is the new source,
    // and a builder_merge step records the rebase and the source it replaced.
    let reexport = cube_stl(12.0);
    let reexport_digest = bytes_hash(&reexport);
    std::fs::write(root.join("part.stl"), &reexport).unwrap();
    let mut manifest = read_json(&root.join(".cadpad/project.json"));
    let edit = &mut manifest["mesh_edits"][&key];
    edit["source_digest"] = json!(reexport_digest);
    edit["builder_base"] = json!(source);
    edit["steps"].as_array_mut().unwrap().push(json!({
        "kind": "builder_merge",
        "operations": [{"kind": "builder_merge", "status": "unchanged",
            "new_source_digest": reexport_digest, "previous_source_digest": source}],
        "input_digest": mesh, "output_digest": mesh, "at_ms": 1,
    }));
    write_json(&root.join(".cadpad/project.json"), &manifest);
    link_producer(&root, &reexport_digest);

    let tab = reopen(&opened, &root).await;
    let revision = opened.core.get_project(&tab).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let replaced = opened
        .core
        .dispatch(
            &actor(),
            "replace_mesh_original",
            json!({"workspace_id": tab, "expected_base_revision": revision}),
        )
        .await
        .expect("the re-export is the source, so the check against disk passes");
    assert_eq!(replaced["previous_source_sha256"], json!(reexport_digest));
    assert_eq!(
        bytes_hash(&std::fs::read(root.join("part.stl")).unwrap()),
        mesh
    );
}

fn worker() -> WorkerConfig {
    WorkerConfig::development(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap(),
    )
    .uncontained_for_trusted_tests()
}

/// Build the project workspace's current sources and wait for the job.
async fn build_project(core: &Core, workspace: &str, base: &str, draft: &str) -> String {
    let job = core.build(workspace, base, draft, "user").await.unwrap();
    let job = finished(core, workspace, &job.id).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.diagnostics);
    job.resulting_revision.unwrap()
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "needs the worker's reconcile_mesh and manifold3d"]
async fn a_builder_change_merges_into_the_edited_stl_in_the_background() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("design");
    std::fs::create_dir(&root).unwrap();
    let model = |extra: &str| {
        format!(
            "import cadquery as cq\nshow(cq.Workplane().box(20, 20, 20){extra}, name='block')\n"
        )
    };
    std::fs::write(root.join("model.py"), model("")).unwrap();
    cadpad_core::portable::initialize_folder(&root, "model.py").unwrap();
    let core = Core::open(temp.path().join("app"), worker()).await.unwrap();
    let project = core.open_project(root.clone(), "user").await.unwrap();
    let built = build_project(
        &core,
        &project.workspace_id,
        &project.base_revision,
        &project.draft.id,
    )
    .await;

    // Export the part, open the STL, and edit it.
    let export = core
        .dispatch(
            &actor(),
            "export_stl",
            json!({"workspace_id": project.workspace_id, "revision": built,
                "outputs": [{"path": "part.stl"}]}),
        )
        .await
        .unwrap();
    assert_eq!(export["files"][0]["result"]["status"], "saved");
    let (tab, opened) = core
        .open_project_model(&project.workspace_id, &built, "part.stl", "$file", "user")
        .await
        .unwrap();
    let base = opened.resulting_revision.unwrap();
    let model_view = core.get_project(&tab).await.unwrap();
    let staged = core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({"workspace_id": tab, "expected_base_revision": base,
                "instance_id": model_view["model"]["parts"][0]["instance_id"],
                "operations": [{"kind": "continue_plane", "direction": "remove",
                    "plane_point": [0.0, 0.0, 8.0], "plane_normal": [0.0, 0.0, 1.0],
                    "boundary": [[-11.0, -11.0, 8.0], [11.0, -11.0, 8.0],
                                 [11.0, 11.0, 8.0], [-11.0, 11.0, 8.0]]}]}),
        )
        .await
        .unwrap();
    let edited = build_project(&core, &tab, &base, staged["draft_id"].as_str().unwrap()).await;
    core.save_project_folder(&tab, &edited, None).await.unwrap();

    // The builder changes far from the edit. Reloading it into the project
    // workspace is a successful build, which starts the merge.
    std::fs::write(
        root.join("model.py"),
        // A blind hole from the bottom (block z -10..10, depth 6 ends at z=-4)
        // stays well clear of the user's cut above z=8.
        model(".faces('<Z').workplane().hole(4, 6)"),
    )
    .unwrap();
    let scan = core
        .scan_external_changes(&project.workspace_id)
        .await
        .unwrap();
    let draft = core
        .stage_external_changes(
            &project.workspace_id,
            &built,
            scan["fingerprint"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap();
    build_project(&core, &project.workspace_id, &built, &draft.id).await;

    let settled = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            let project = core.get_project(&tab).await.unwrap();
            let reported = project["builder_status"].clone();
            if matches!(
                reported["status"].as_str(),
                Some("merged" | "absorbed" | "pending_conflict" | "failed")
            ) {
                return (project["revision"].as_str().unwrap().to_owned(), reported);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("the background merge settles");
    assert_ne!(settled.1["status"], "failed", "{}", settled.1);
    // The STL tab still holds the old model.py, so, as in the app, it adopts the
    // external change before saving (saving would otherwise overwrite it).
    let scan = core.scan_external_changes(&tab).await.unwrap();
    let draft = core
        .stage_external_changes(
            &tab,
            &settled.0,
            scan["fingerprint"].as_str().unwrap(),
            "user",
        )
        .await
        .unwrap();
    let adopted = build_project(&core, &tab, &settled.0, &draft.id).await;
    core.save_project_folder(&tab, &adopted, None)
        .await
        .unwrap();
    let (_, record) = saved_record(&root);
    let steps = record["steps"].as_array().unwrap();
    assert!(
        steps.iter().any(|step| step["kind"] == "builder_merge"),
        "{record}"
    );
}

// ---------------------------------------------------------------------------
// Replacement, relinking and reselection (I07, I04).

/// The triangles of a canonical STL as f32 corner triples.
fn coordinates(bytes: &[u8]) -> Vec<[[f32; 3]; 3]> {
    mesh_canonical::triangles(bytes)
        .unwrap()
        .iter()
        .map(|triangle| {
            std::array::from_fn(|vertex| {
                std::array::from_fn(|axis| {
                    let at = (vertex * 3 + axis) * 4;
                    f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap())
                })
            })
        })
        .collect()
}

/// The reverse of [`coordinates`]: canonical bytes of a triangle list.
fn stl_of(triangles: Vec<[[f32; 3]; 3]>) -> Vec<u8> {
    mesh_canonical::from_triangles(
        triangles
            .into_iter()
            .map(|corners| tri(corners[0], corners[1], corners[2]))
            .collect(),
    )
    .unwrap()
}

/// The same triangles moved rigidly.
fn translated(bytes: &[u8], offset: [f32; 3]) -> Vec<u8> {
    stl_of(
        coordinates(bytes)
            .into_iter()
            .map(|triangle| {
                triangle.map(|point| -> [f32; 3] {
                    std::array::from_fn(|axis| point[axis] + offset[axis])
                })
            })
            .collect(),
    )
}

/// The same surface cut into four triangles per facet.
fn subdivided(bytes: &[u8]) -> Vec<u8> {
    let midpoint = |p: [f32; 3], q: [f32; 3]| -> [f32; 3] {
        std::array::from_fn(|axis| (p[axis] + q[axis]) / 2.0)
    };
    let mut out = Vec::new();
    for [a, b, c] in coordinates(bytes) {
        let (ab, bc, ca) = (midpoint(a, b), midpoint(b, c), midpoint(c, a));
        out.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
    }
    stl_of(out)
}

fn step_region(index: usize, bounds: [[f64; 3]; 2]) -> cadpad_core::mesh_reconcile::StepRegion {
    cadpad_core::mesh_reconcile::StepRegion {
        index,
        boxes: vec![bounds],
        removed_path: None,
        added_path: None,
    }
}

#[test]
fn classify_source_tells_shifted_retessellated_and_unrelated_apart() {
    use cadpad_core::mesh_reconcile::{SourceRelation, classify_source};
    let base = cube_stl(10.0);
    // The same bytes, and the same triangles in another order, are the same mesh.
    assert_eq!(classify_source(&base, &base).unwrap(), SourceRelation::Same);
    let mut reordered = coordinates(&base);
    reordered.reverse();
    assert_eq!(
        classify_source(&base, &stl_of(reordered)).unwrap(),
        SourceRelation::Same
    );

    // A rigid move of the same triangles is shifted by the bounds offset.
    let moved = translated(&base, [5.0, 0.0, 0.0]);
    assert_eq!(
        classify_source(&base, &moved).unwrap(),
        SourceRelation::Shifted {
            offset_mm: [5.0, 0.0, 0.0]
        }
    );

    // Each facet cut into four: same extents, area and volume, other triangles.
    assert_eq!(
        classify_source(&base, &subdivided(&base)).unwrap(),
        SourceRelation::Retessellated
    );

    // Another size is another shape.
    assert_eq!(
        classify_source(&base, &cube_stl(12.0)).unwrap(),
        SourceRelation::Unrelated
    );

    // The same extents but hollow: a different solid with the same box.
    let at = |point: [f32; 3]| -> [f32; 3] { [point[0] + 3.0, point[1] + 3.0, point[2] + 3.0] };
    let mut hollow = coordinates(&base);
    for [a, b, c] in coordinates(&cube_stl(4.0)) {
        // The cavity faces point inward.
        hollow.push([at(a), at(c), at(b)]);
    }
    assert_eq!(
        classify_source(&base, &stl_of(hollow)).unwrap(),
        SourceRelation::Unrelated
    );
}

#[test]
fn planning_a_replacement_shows_affected_steps_and_refuses_an_unrelated_source() {
    use cadpad_core::mesh_reconcile::{SourceRelation, plan_replacement};
    let base = cube_stl(10.0);
    let regions = [
        step_region(0, [[0.0, 0.0, 0.0], [10.0, 10.0, 5.0]]),
        step_region(1, [[0.0, 0.0, 5.0], [10.0, 10.0, 10.0]]),
    ];
    // An identical source changes nothing and affects no step.
    let same = plan_replacement(&base, &base, &regions).unwrap();
    assert_eq!(same.relation, SourceRelation::Same);
    assert!(same.affected_steps.is_empty() && same.ready);
    // A shifted source moves every region with it: no step is affected and the
    // caller carries the offset.
    let shifted = translated(&base, [5.0, 0.0, 0.0]);
    let plan = plan_replacement(&base, &shifted, &regions).unwrap();
    assert_eq!(
        plan.relation,
        SourceRelation::Shifted {
            offset_mm: [5.0, 0.0, 0.0]
        }
    );
    assert!(plan.affected_steps.is_empty() && plan.ready);
    // A retessellated source re-cuts every region: every step is affected and
    // the plan waits until each one has been checked or picked again.
    let plan = plan_replacement(&base, &subdivided(&base), &regions).unwrap();
    assert_eq!(plan.relation, SourceRelation::Retessellated);
    assert_eq!(plan.affected_steps, vec![0, 1]);
    assert!(!plan.ready);
    // An unrelated source is refused: nothing is recorded and the original
    // revision and source stay in place.
    let error = plan_replacement(&base, &cube_stl(12.0), &regions).unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");
    assert!(
        error.to_string().contains("original revision and source stay in place"),
        "{error}"
    );
}

#[test]
fn a_changed_source_asks_for_a_new_pick_when_a_region_no_longer_maps_to_one_face() {
    use cadpad_core::mesh_ops::features::{
        MeshFaceSample, MeshRegionReference, MeshRegionSignature, RegionRole,
    };
    use cadpad_core::mesh_reconcile::steps_needing_reselection;
    let signature = MeshRegionSignature {
        area_mm2: 100.0,
        center_mm: [10.0, 5.0, 5.0],
        normal: [1.0, 0.0, 0.0],
        bounds_min_mm: [10.0, 0.0, 0.0],
        bounds_max_mm: [10.0, 10.0, 10.0],
    };
    let region = MeshRegionReference {
        alias: Some("face:3".into()),
        role: RegionRole::Face,
        point_mm: [10.0, 5.0, 5.0],
        normal: Some([1.0, 0.0, 0.0]),
        signature: Some(signature.clone()),
    };
    let steps = json!([{
        "kind": "mesh_edit",
        "operations": [{"kind": "round_corner", "region_point": [10.0, 5.0, 5.0],
            "region_normal": [1.0, 0.0, 0.0]}],
        "regions": [serde_json::to_value(&region).unwrap()],
    }]);
    // One face of the changed source matches: the step keeps its region.
    let one = [MeshFaceSample {
        alias: "face:7".into(),
        signature: signature.clone(),
    }];
    assert!(steps_needing_reselection(&steps, &one).is_empty());
    // Two matching faces: the region is ambiguous and the step needs a pick.
    let twins = [
        MeshFaceSample {
            alias: "face:7".into(),
            signature: signature.clone(),
        },
        MeshFaceSample {
            alias: "face:11".into(),
            signature,
        },
    ];
    assert_eq!(steps_needing_reselection(&steps, &twins), vec![0]);
    // No matching face at all: also a new pick.
    assert_eq!(steps_needing_reselection(&steps, &[]), vec![0]);
}
