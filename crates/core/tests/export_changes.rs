//! Export diff against Git refs and non-Git workspace history.
use cadpad_core::{Core, native, worker::WorkerConfig};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
};

const ASSEMBLY: &str = "assembly.cadpad";
const PIN: &str = "parts/pin.cadpad";

fn save(directory: &Path, path: &str, parts: Value, occurrences: Value) {
    let document = native::Document::from_value(json!({
        "schema": "cadpad.native/1", "version": 1, "name": path, "units": "mm",
        "parts": parts, "occurrences": occurrences,
    }))
    .unwrap();
    native::project::save(&directory.join(path), &document).unwrap();
}

fn save_pin(directory: &Path, height: f64) {
    save(
        directory,
        PIN,
        json!([{"id": "part:pin", "name": "pin", "features": [
            {"id": "feat:body", "kind": "box", "params": {"size": [10, 10, height]}}]}]),
        json!([{"id": "occ:pin", "name": "pin", "part": "part:pin"}]),
    );
}

/// `base` is placed by the test; `extra` adds a second pin.
fn save_assembly(directory: &Path, base: Value, extra: bool) {
    let mut placed = json!({"id": "occ:base", "name": "base", "part": "part:base"});
    placed
        .as_object_mut()
        .unwrap()
        .extend(base.as_object().unwrap().clone());
    let mut occurrences = vec![json!({"id": "occ:pin", "name": "pin", "part": "part:pin"}), placed];
    if extra {
        occurrences.push(
            json!({"id": "occ:pin2", "name": "pin2", "part": "part:pin", "position": [90, 0, 0]}),
        );
    }
    save(
        directory,
        ASSEMBLY,
        json!([
            {"id": "part:pin", "name": "pin", "link": {"path": PIN, "part": "part:pin"}},
            {"id": "part:base", "name": "base", "features": [
                {"id": "feat:base", "kind": "box", "params": {"size": [30, 20, 5]}}]}
        ]),
        json!(occurrences),
    );
}

fn git_run(directory: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn part_changes(diff: &Value, entry: &str) -> serde_json::Map<String, Value> {
    diff["models"][entry]["parts"]
        .as_array()
        .expect("expected parts array")
        .iter()
        .map(|part| {
            (
                part["instance_id"].as_str().unwrap().to_owned(),
                part.get("change")
                    .cloned()
                    .unwrap_or_else(|| json!("unchanged")),
            )
        })
        .collect()
}

#[tokio::test]
async fn git_diff_tells_edited_parts_from_moved_ones_and_supports_commits() {
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native().unwrap().uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let directory = temp.path().join("project");
    std::fs::create_dir_all(directory.join("parts")).unwrap();
    save_pin(&directory, 20.0);
    save_assembly(&directory, json!({}), false);
    cadpad_core::portable::initialize_folder(&directory, ASSEMBLY).unwrap();
    git_run(&directory, &["init", "-q"]);
    git_run(&directory, &["add", "."]);
    git_run(&directory, &["commit", "-q", "-m", "initial assembly"]);

    let opened = core.open_project(directory.clone(), "test").await.unwrap();
    let project = opened.workspace_id;

    // Clean HEAD.
    let clean = core.export_diff(&project, None).await.unwrap();
    assert_eq!(clean["mode"], json!("git"));
    assert_eq!(clean["base"], json!("HEAD"));
    assert_eq!(clean["models"], json!({}));

    // Moving a part edits the file, but no part shape changed.
    save_assembly(
        &directory,
        json!({"position": [40, 0, 0], "rotation": [0, 0, 90]}),
        false,
    );
    let moved = core.export_diff(&project, None).await.unwrap();
    assert!(moved["models"].get(ASSEMBLY).is_none());

    // Mirroring a part makes it a different print.
    save_assembly(
        &directory,
        json!({"mirror": {"plane": "x", "offset": 0.0}}),
        false,
    );
    let mirrored = core.export_diff(&project, None).await.unwrap();
    let parts = part_changes(&mirrored, ASSEMBLY);
    assert_eq!(parts["pin"], json!("unchanged"));
    assert_eq!(parts["base"], json!("changed"));

    // Editing a linked file reaches the assembly, and a second pin is new.
    save_assembly(&directory, json!({}), true);
    save_pin(&directory, 25.0);
    let edited = core.export_diff(&project, None).await.unwrap();
    let parts = part_changes(&edited, ASSEMBLY);
    assert_eq!(parts["pin"], json!("changed"));
    assert_eq!(parts["base"], json!("unchanged"));
    assert_eq!(parts["pin2"], json!("new"));
    assert_eq!(edited["models"][PIN]["change"], json!("changed"));

    // Untracked new model is reported as new.
    save(
        &directory,
        "parts/spacer.cadpad",
        json!([{"id": "part:spacer", "name": "spacer", "features": [
            {"id": "feat:body", "kind": "box", "params": {"size": [5, 5, 2]}}]}]),
        json!([{"id": "occ:spacer", "name": "spacer", "part": "part:spacer"}]),
    );
    let with_new = core.export_diff(&project, None).await.unwrap();
    assert_eq!(with_new["models"]["parts/spacer.cadpad"]["change"], json!("new"));

    // Commit changes, then diff against the previous commit from `bases`.
    git_run(&directory, &["add", "."]);
    git_run(&directory, &["commit", "-q", "-m", "longer pin and spacer"]);
    let after_commit = core.export_diff(&project, None).await.unwrap();
    assert_eq!(after_commit["models"], json!({}));
    let prev = after_commit["bases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|base| base["group"] == json!("commit"))
        .expect("expected previous commit in bases")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let vs_prev = core.export_diff(&project, Some(&prev)).await.unwrap();
    assert_eq!(vs_prev["base"], json!(prev));
    let parts = part_changes(&vs_prev, ASSEMBLY);
    assert_eq!(parts["pin"], json!("changed"));
    assert_eq!(parts["base"], json!("unchanged"));
    assert_eq!(parts["pin2"], json!("new"));
    assert_eq!(vs_prev["models"]["parts/spacer.cadpad"]["change"], json!("new"));
}

#[tokio::test]
async fn history_fallback_diffs_since_opened_and_recent_mtime() {
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native().unwrap().uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    let directory = temp.path().join("project");
    std::fs::create_dir_all(directory.join("parts")).unwrap();
    save_pin(&directory, 20.0);
    save_assembly(&directory, json!({}), false);
    cadpad_core::portable::initialize_folder(&directory, ASSEMBLY).unwrap();

    let opened = core.open_project(directory.clone(), "test").await.unwrap();
    let project = opened.workspace_id;

    let initial = core.export_diff(&project, None).await.unwrap();
    assert_eq!(initial["mode"], json!("history"));
    assert_eq!(initial["bases"][0]["label"], json!("Since opened"));
    assert_eq!(initial["models"], json!({}));

    // Moving a part is still unchanged.
    save_assembly(&directory, json!({"position": [40, 0, 0]}), false);
    let moved = core.export_diff(&project, None).await.unwrap();
    assert!(moved["models"].get(ASSEMBLY).is_none());

    // Editing the linked pin and adding a second pin shows up per part.
    save_pin(&directory, 30.0);
    save_assembly(&directory, json!({}), true);
    let edited = core.export_diff(&project, None).await.unwrap();
    let parts = part_changes(&edited, ASSEMBLY);
    assert_eq!(parts["pin"], json!("changed"));
    assert_eq!(parts["base"], json!("unchanged"));
    assert_eq!(parts["pin2"], json!("new"));

    // Recent mtime window marks files touched within the last hour.
    let recent = core.export_diff(&project, Some("mtime:1h")).await.unwrap();
    assert_eq!(recent["base"], json!("mtime:1h"));
    assert_eq!(recent["models"][ASSEMBLY]["change"], json!("changed"));
    assert_eq!(recent["models"][PIN]["change"], json!("changed"));
    assert!(recent["models"][ASSEMBLY].get("parts").is_none());
}
