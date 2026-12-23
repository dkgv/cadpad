//! Checks that a project saved on one system opens on another without a
//! conflict or a changed file.
//! Usage: project_exchange save <empty folder>   also writes <folder>.cadpack
//!        project_exchange open <folder>         and that archive, if present
//!        project_exchange resave <folder>       saves until it is killed
use cadpad_core::{Core, JobState, native::project, worker::WorkerConfig};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, path::PathBuf, time::Duration};

/// Loft and thread models: their geometry hashes differ between systems.
const MODELS: [(&str, &str); 4] = [
    ("screw.cadpad", include_str!("../../../fixtures/procedural/stringer_crank_screw.cadpad")),
    ("parts/løft é.cadpad", include_str!("../../../fixtures/procedural/schema/valid_loft_sections.cadpad")),
    // The same letter as two characters, as some macOS programs write it.
    ("parts/cafe\u{301}.cadpad", include_str!("../../../fixtures/procedural/schema/valid_path_helix.cadpad")),
    ("parts/deep/helix.cadpad", include_str!("../../../fixtures/procedural/schema/valid_path_helix.cadpad")),
];

/// Unpack an archive, then replace the result while one of its files is open.
fn unpack(archive: &Path, root: &Path, temp: &Path) {
    use cadpad_core::cadpack::{Collision, UnpackOptions, unpack_archive};
    let target = temp.join("unpacked");
    let report = unpack_archive(archive, &target, &UnpackOptions::fail()).unwrap();
    let same = |target: &Path| {
        for (name, _) in &MODELS[..1] {
            let (a, b) = (std::fs::read(target.join(name)), std::fs::read(root.join(name)));
            assert_eq!(a.unwrap(), b.unwrap(), "{name} changed in the archive");
        }
    };
    same(&target);
    let held = std::fs::File::open(target.join(MODELS[0].0)).unwrap();
    let replace = UnpackOptions { collision: Collision::Replace, max_expanded_bytes: None };
    let while_open = unpack_archive(archive, &target, &replace);
    println!("replaced while open: {:?}", while_open.map(|_| ()).map_err(|e| e.to_string()));
    same(&target);
    drop(held);
    unpack_archive(archive, &target, &replace).unwrap();
    same(&target);
    let rest: Vec<_> = std::fs::read_dir(temp)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("cadpack-"))
        .collect();
    println!("unpacked {} files, left behind {rest:?}", report.files.len());
}

fn contents(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            contents(root, &path, files);
        } else {
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            let hash = format!("{:x}", Sha256::digest(std::fs::read(&path).unwrap()));
            files.insert(name.replace('\\', "/"), hash);
        }
    }
}

#[tokio::main]
async fn main() {
    let mode = std::env::args().nth(1).expect("save or open");
    let root = PathBuf::from(std::env::args_os().nth(2).expect("project folder"));
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native().unwrap().uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config).await.unwrap();
    if mode == "save" {
        for (name, source) in MODELS {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        cadpad_core::portable::initialize_folder(&root, MODELS[0].0).unwrap();
    }
    let mut before = BTreeMap::new();
    contents(&root, &root, &mut before);
    for (name, _) in MODELS {
        project::read(&root.join(name)).unwrap();
    }
    let opened = core.open_project(root.clone(), "check").await.unwrap();
    let job = core
        .build(&opened.workspace_id, &opened.base_revision, &opened.draft.id, "check")
        .await
        .unwrap();
    let job = core
        .wait_job(&opened.workspace_id, &job.id, Duration::from_secs(300), "check")
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    let archive = root.with_extension("cadpack");
    if mode == "resave" {
        let revision = job.resulting_revision.unwrap();
        println!("saving");
        loop {
            core.save_project_folder(&opened.workspace_id, &revision, None).await.unwrap();
        }
    }
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    println!("fingerprint {}", project["model"]["parts"][0]["geometry_fingerprint"]["sha256"]);
    println!("external changes {}", project["external_changes"]);
    if mode == "save" {
        let revision = job.resulting_revision.unwrap();
        core.save_project_folder(&opened.workspace_id, &revision, None).await.unwrap();
        cadpad_core::cadpack::export_folder_archive(&root, MODELS[0].0, &archive).unwrap();
        println!("saved");
        return;
    }
    let mut after = BTreeMap::new();
    contents(&root, &root, &mut after);
    assert_eq!(before, after, "opening or building changed the project folder");
    println!("opened and built {} files, none changed", after.len());
    if archive.is_file() {
        unpack(&archive, &root, temp.path());
    }
}
