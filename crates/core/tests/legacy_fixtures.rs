//! V5 legacy project and migration fixtures.
//!
//! Each fixture under `fixtures/procedural/legacy/` is a frozen project state:
//! legacy Python projects with old metadata, native folder projects with legacy
//! envelopes and manifests, and deliberately stale fingerprint states. Tests
//! copy a fixture before any mutating operation, snapshot every byte before the
//! migration, run migration twice, exercise undo/redo and save/reopen, and
//! verify that source assets, approval boundaries and semantic references are
//! not changed or silently rebound.
//!
//! Worker-dependent geometry, display-cache and shape-cache checks skip only
//! when this machine has no OCCT worker, like the other native tests.

use cadpad_core::native::project;
use cadpad_core::native::{Document, Edit, ExprValue, Session, generator, store};
use cadpad_core::{Core, JobState, migration, portable, tools, worker::WorkerConfig};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/procedural/legacy")
}

fn fixture(name: &str) -> PathBuf {
    fixtures_root().join(name)
}

/// Every regular file below `root`, keyed by portable relative path.
fn tree_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, current: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries = std::fs::read_dir(current)
            .unwrap_or_else(|error| panic!("read {}: {error}", current.display()))
            .flatten()
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                walk(root, &path, out);
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn copied_fixture(temp: &Path, name: &str) -> PathBuf {
    let source = fixture(name);
    let destination = temp.join(name);
    copy_tree(&source, &destination);
    destination
}

async fn metadata_core(temp: &Path) -> Core {
    Core::open(
        temp.join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap()
}

fn worker_available() -> bool {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    true
}

async fn native_core(temp: &Path) -> Core {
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

fn requirement_list(workspace: &str) -> (String, Value) {
    (
        "list_requirements".into(),
        json!({"workspace_id": workspace}),
    )
}

fn context() -> tools::ToolContext {
    tools::ToolContext {
        actor: "test".into(),
    }
}

/// A frozen byte snapshot must survive every operation performed on a copy.
fn assert_tree_unchanged(root: &Path, snapshot: &BTreeMap<String, Vec<u8>>, what: &str) {
    let after = tree_files(root);
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        snapshot.keys().collect::<Vec<_>>(),
        "{what}: fixture file list changed"
    );
    for (path, bytes) in snapshot {
        assert_eq!(
            after.get(path).map(Vec::as_slice),
            Some(bytes.as_slice()),
            "{what}: `{path}` changed"
        );
    }
}

/// Original source files stay byte-identical even when a migration target was
/// legitimately created inside the source folder.
fn assert_original_sources_unchanged(
    root: &Path,
    snapshot: &BTreeMap<String, Vec<u8>>,
    what: &str,
) {
    for (path, bytes) in snapshot {
        assert_eq!(
            std::fs::read(root.join(path)).unwrap_or_default(),
            *bytes,
            "{what}: `{path}` changed"
        );
    }
}

#[test]
fn legacy_fixture_manifest_and_frozen_bytes_match_checked_in_projects() {
    let root = fixtures_root();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    let fixtures = manifest["fixtures"].as_array().unwrap();
    assert!(fixtures.len() >= 4, "expected the frozen legacy fixture set");

    let before = tree_files(&root);
    for fixture in fixtures {
        let dir = fixture["directory"].as_str().unwrap();
        let files = fixture["files"].as_object().unwrap();
        for (relative, expected) in files {
            let actual = before
                .get(&format!("{dir}/{relative}"))
                .unwrap_or_else(|| panic!("missing fixture file {dir}/{relative}"));
            assert_eq!(
                portable::bytes_hash(actual),
                expected.as_str().unwrap(),
                "{dir}/{relative} drifted from the frozen manifest"
            );
        }
        // Every checked-in file in the directory is accounted for, so a new
        // mutable cache or metadata file cannot silently join a fixture.
        let listed = files
            .keys()
            .map(|path| format!("{dir}/{path}"))
            .collect::<std::collections::BTreeSet<_>>();
        let present = before
            .keys()
            .filter(|path| path.starts_with(&format!("{dir}/")))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(present, listed, "{dir} files are not fully frozen in manifest.json");
    }
    assert_tree_unchanged(&root, &before, "reading the legacy fixtures");

    // Every checked-in native document parses; the two intentionally stale
    // projects still parse as source and fail closed when opened or compiled.
    for path in [
        "native_legacy_project/legacy_assembly.cadpad",
        "native_legacy_project/sub/row.cadpad",
        "native_legacy_project/sub/leaf.cadpad",
        "stale_requirements_fingerprint/plate.cadpad",
        "stale_link_fingerprint/stale_link.cadpad",
        "stale_link_fingerprint/leaf.cadpad",
    ] {
        let bytes = std::fs::read(fixture(path)).unwrap();
        let document = Document::parse(&bytes).unwrap_or_else(|error| {
            panic!("{path} did not parse: {error:?}");
        });
        assert_eq!(document.version, 1, "{path} opens after in-memory upgrade");
        assert_eq!(std::fs::read(fixture(path)).unwrap(), bytes);
    }
    // The legacy Python migration fixture is a Python project, never a native
    // document; opening it as one must fail with the explicit legacy error.
    let error = Document::parse(&std::fs::read(fixture("python_migration/main.py")).unwrap())
        .unwrap_err();
    assert_eq!(error.code(), "LEGACY_PYTHON_MODEL");
}

#[test]
fn legacy_native_document_compiles_without_rebinding_and_pinned_links_fail_closed() {
    let root = fixture("native_legacy_project");
    let before = tree_files(&root);
    let entry = root.join("legacy_assembly.cadpad");
    let document = Document::parse(&std::fs::read(&entry).unwrap()).unwrap();
    let inputs = project::read_file_inputs(&entry).unwrap();
    let params = project::build_params(&inputs).unwrap().expect("native plan");
    let plan = params["plan"].clone();

    let occurrence_ids = plan["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|occurrence| occurrence["id"].as_str().unwrap().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    for expected in [
        "occ:row/occ:first/occ:block",
        "occ:row/occ:second/occ:block",
        "occ:peg",
        "occ:flange",
        "occ:flange_mirror",
        "occ:imported",
        "occ:rib",
    ] {
        assert!(
            occurrence_ids.contains(expected),
            "missing expanded occurrence {expected}: {occurrence_ids:?}"
        );
    }
    let occurrence = |id: &str| {
        plan["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|occurrence| occurrence["id"] == id)
            .unwrap_or_else(|| panic!("missing occurrence {id}"))
    };
    assert_eq!(occurrence("occ:peg")["mirror"], json!("x"));
    assert_eq!(occurrence("occ:flange_mirror")["mirror"], json!("x"));
    assert_eq!(
        occurrence("occ:row/occ:first/occ:block")["name"],
        json!("row/first/block")
    );
    assert_eq!(
        occurrence("occ:row/occ:second/occ:block")["name"],
        json!("row/second/block")
    );
    // Every semantic reference resolves to its original feature/role; the
    // compiled plan keeps the reference records rather than rebinding by
    // position.
    let references = plan["parts"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|part| {
            part["references"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .map(|reference| {
            (
                reference["id"].as_str().unwrap().to_owned(),
                reference["feature"].as_str().unwrap().to_owned(),
                reference["role"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    for (id, feature, role) in [
        ("ref:block_top", "feat:block", "top"),
        ("ref:flange_top", "feat:base", "top"),
        ("ref:flange_wall", "feat:hole", "wall"),
        ("ref:import_body", "feat:import", "body"),
        ("ref:rib_body", "feat:rib:body", "top"),
    ] {
        assert!(
            references.contains(&(id.into(), feature.into(), role.into())),
            "reference {id} moved: {references:?}"
        );
    }
    // The authored reference still names the generator feature and its
    // declared output; compilation resolves only that output's stable key.
    let rib = document.parts.iter().find(|part| part.id == "part:rib").unwrap();
    assert!(rib.references.iter().any(|reference| {
        reference.id == "ref:rib_body"
            && reference.feature == "feat:rib"
            && reference.role == "top"
    }));
    // The generated rib is still emitted under its stable generator key.
    assert!(
        plan["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|part| part["id"] == "part:rib"
                && part["features"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|feature| feature["id"] == "feat:rib:body")),
        "approved generator did not emit its declared output"
    );

    // A missing or renamed feature/role fails closed instead of choosing a
    // nearby face or index.
    let mut renamed = inputs.clone();
    let source = renamed.files.get("legacy_assembly.cadpad").unwrap().clone();
    let renamed_source = source.replacen(
        "\"id\": \"feat:base\"",
        "\"id\": \"feat:base_renamed\"",
        1,
    );
    assert_ne!(renamed_source, source);
    renamed
        .files
        .insert("legacy_assembly.cadpad".into(), renamed_source);
    let error = project::build_params(&renamed).unwrap_err();
    assert_eq!(error.code(), "UNKNOWN_REFERENCE", "{error:?}");

    // A changed linked document violates the frozen pin; the error names the
    // relink action and never silently re-resolves to the new bytes.
    let mut changed_leaf = inputs.clone();
    let leaf = changed_leaf.files.get("sub/leaf.cadpad").unwrap().clone();
    changed_leaf
        .files
        .insert("sub/leaf.cadpad".into(), leaf.replace("\"value\": 10", "\"value\": 11"));
    let error = project::build_params(&changed_leaf).unwrap_err();
    assert_eq!(error.code(), "REVISION_CONFLICT", "{error:?}");
    let cadpad_core::Error::Domain { details, .. } = &error else {
        panic!("expected a domain error, got {error:?}");
    };
    assert_eq!(details["safe_action"], json!("relink"), "{details}");

    assert_tree_unchanged(&root, &before, "compiling the read-only native fixture");
}

#[test]
fn legacy_generator_approval_is_bound_to_source_digest_and_never_inherited() {
    let root = fixture("native_legacy_project");
    let before = tree_files(&root);
    let inputs = project::read_file_inputs(&root.join("legacy_assembly.cadpad")).unwrap();
    let document = project::document_from_inputs(&inputs).unwrap().unwrap();
    let generator = document.generators.get("gen:rib").unwrap();
    let sources = (*inputs.files).clone();

    assert!(generator::is_approved(
        &root,
        "gen:rib",
        generator,
        &sources
    ));
    assert!(generator::require_approval(&root, "gen:rib", generator, &sources).is_ok());
    let approvals = generator::load_approvals(&root);
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].generator, "gen:rib");
    assert_eq!(approvals[0].api, generator::GENERATOR_API_VERSION);
    assert_eq!(approvals[0].runtime, generator::RUNTIME_ID);

    // Changed source bytes drop back to inspect-only: the digest no longer
    // matches the approved record, and the store read itself fails closed.
    let digest = generator.source.digest().to_owned();
    let path = generator.source.path().to_owned();
    let store = store::ManagedStore::open(&root).unwrap();
    let mut tampered = sources.clone();
    let code = tampered.get(&path).unwrap().clone();
    tampered.insert(path.clone(), format!("{code}\n// changed after approval"));
    assert!(!generator::is_approved(
        &root,
        "gen:rib",
        generator,
        &tampered
    ));
    assert_eq!(
        generator::approval_for("gen:rib", generator, &tampered)
            .unwrap_err()
            .code(),
        "SOURCE_DIGEST_MISMATCH"
    );

    // Approval is scoped to the project directory; a copied project does not
    // inherit it until the user approves the exact bytes there.
    let temp = tempfile::tempdir().unwrap();
    let clone = temp.path().join("clone");
    copy_tree(&root, &clone);
    std::fs::remove_file(generator::approvals_path(&clone)).unwrap();
    assert!(!generator::is_approved(
        &clone,
        "gen:rib",
        generator,
        &sources
    ));
    assert!(store.read(&digest).is_ok());
    let approval = generator::approve_generator(&clone, "gen:rib", generator, &sources).unwrap();
    assert_eq!(approval.source_digest, digest);
    assert!(generator::is_approved(
        &clone,
        "gen:rib",
        generator,
        &sources
    ));
    // Restoring the original bytes on a revoked project cannot reuse another
    // project's approval; the record is checked per directory.
    std::fs::remove_file(generator::approvals_path(&clone)).unwrap();
    assert!(!generator::is_approved(
        &clone,
        "gen:rib",
        generator,
        &sources
    ));

    assert_tree_unchanged(&root, &before, "checking generator approval boundaries");
}

#[tokio::test]
async fn legacy_missing_or_changed_generator_approval_blocks_generation() {
    let root = fixture("native_legacy_project");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let clone = temp.path().join("unapproved");
    copy_tree(&root, &clone);
    std::fs::remove_file(generator::approvals_path(&clone)).unwrap();
    let before = tree_files(&clone);

    let core = metadata_core(temp.path()).await;
    let opened = core.open_project(clone.clone(), "test").await.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["annotations"].as_array().unwrap().len(), 3);
    let error = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "test",
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), "GENERATOR_APPROVAL_REQUIRED", "{error:?}");
    let cadpad_core::Error::Domain { details, .. } = &error else {
        panic!("expected a domain error, got {error:?}");
    };
    assert_eq!(details["generator"], json!("gen:rib"), "{details}");
    assert_eq!(details["state"], json!("inspect_only"), "{details}");
    assert_tree_unchanged(&clone, &before, "refused unapproved generation");

    // Tampering with the digest-addressed source is rejected before any open
    // or approval check, and the tampered bytes are left for the user to
    // restore instead of being overwritten.
    let tampered = temp.path().join("tampered");
    copy_tree(&root, &tampered);
    let inputs = project::read_file_inputs(&tampered.join("legacy_assembly.cadpad")).unwrap();
    let document = project::document_from_inputs(&inputs).unwrap().unwrap();
    let source_path = document
        .generators
        .get("gen:rib")
        .unwrap()
        .source
        .path()
        .to_owned();
    let tampered_path = tampered.join(&source_path);
    let tampered_bytes = b"function generate(inputs) { return { outputs: { top: null } }; }".to_vec();
    std::fs::write(&tampered_path, &tampered_bytes).unwrap();
    let error = core
        .open_project(tampered.clone(), "test")
        .await
        .unwrap_err();
    assert_eq!(error.code(), "SOURCE_DIGEST_MISMATCH", "{error:?}");
    assert_eq!(std::fs::read(&tampered_path).unwrap(), tampered_bytes);
    assert_tree_unchanged(&root, &frozen, "original fixture after approval checks");
}

#[tokio::test]
async fn legacy_python_project_scans_migrates_twice_and_preserves_source_bytes() {
    let root = fixture("python_migration");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let source = copied_fixture(temp.path(), "python_migration");
    let before = tree_files(&source);

    // Scanning is deterministic, non-executing and classifies models,
    // assemblies, helpers and reference geometry.
    let first = migration::scan_legacy_project(&source).unwrap();
    let second = migration::scan_legacy_project(&source).unwrap();
    assert_eq!(first, second);
    assert!(first.has_legacy_python);
    assert_eq!(first.project_name, "python_migration");
    assert_eq!(first.step_files, vec!["bracket.step".to_string()]);
    assert_eq!(first.stl_files, vec!["bracket.stl".to_string()]);
    let main = first.python_files.iter().find(|f| f.path == "main.py").unwrap();
    assert_eq!(main.kind, migration::LegacyPythonKind::Assembly);
    let bracket = first
        .python_files
        .iter()
        .find(|f| f.path == "parts/bracket.py")
        .unwrap();
    assert_eq!(bracket.kind, migration::LegacyPythonKind::Model);
    assert_eq!(bracket.matched_reference.as_deref(), Some("bracket.step"));
    let dimensions = first
        .python_files
        .iter()
        .find(|f| f.path == "dimensions.py")
        .unwrap();
    assert_eq!(dimensions.kind, migration::LegacyPythonKind::Dependency);

    // Opening the legacy project reads its schema-2 manifest, metadata files
    // and retired motion-tests catalog in memory without rewriting anything.
    let core = metadata_core(temp.path()).await;
    let opened = core.open_project(source.clone(), "test").await.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["entry_point"], json!("main.py"));
    assert_eq!(project["annotations"].as_array().unwrap().len(), 1);
    assert_eq!(
        project["annotations"][0]["id"],
        json!("ann:bracket-width")
    );
    let (tool, args) = requirement_list(&opened.workspace_id);
    let listed = core.dispatch(&context(), &tool, args).await.unwrap();
    let requirements = listed["requirements"].as_array().unwrap();
    assert_eq!(requirements.len(), 1, "{listed}");
    assert_eq!(requirements[0]["id"], json!("req:legacy-python"));
    assert_eq!(requirements[0]["approval"], json!("draft"));
    assert_eq!(listed["settings"]["max_states"], json!(256));

    // Migration once: a non-destructive native directory with only copied STEP
    // exchange files and a fresh project browser; no Python, STL, annotations,
    // requirements or approvals are moved into the target.
    let target = migration::prepare_native_migration_directory(&source, None).unwrap();
    assert_eq!(target, source.canonicalize().unwrap().join("native"));
    assert!(target.join(".cadpad/project.json").is_file());
    assert!(target.join(".cadpad/entries/cadpad_view_0.py").is_file());
    assert_eq!(
        std::fs::read(target.join("bracket.step")).unwrap(),
        before["bracket.step"]
    );
    for absent in [
        "main.py",
        "parts/bracket.py",
        "dimensions.py",
        "bracket.stl",
        "annotations.json",
        "parameters.json",
        "motion-tests",
        ".cadpad/requirements.json",
        ".cadpad/generator-approvals.json",
    ] {
        assert!(
            !target.join(absent).exists(),
            "migration unexpectedly copied {absent} into the native target"
        );
    }
    assert_eq!(
        serde_json::from_slice::<Value>(
            &std::fs::read(target.join(".cadpad/annotations.json")).unwrap()
        )
        .unwrap(),
        json!([])
    );
    assert_eq!(
        serde_json::from_slice::<Value>(
            &std::fs::read(target.join(".cadpad/parameters.json")).unwrap()
        )
        .unwrap(),
        json!({})
    );
    assert_original_sources_unchanged(&source, &before, "first legacy Python migration");

    // Migration twice: a second default migration selects the next free
    // native-2 directory and produces identical bytes; naming the existing
    // target explicitly refuses with ALREADY_EXISTS and leaves both trees
    // untouched.
    let target_bytes = tree_files(&target);
    let second_target = migration::prepare_native_migration_directory(&source, None).unwrap();
    assert_eq!(second_target, source.canonicalize().unwrap().join("native-2"));
    assert_eq!(tree_files(&second_target), target_bytes);
    assert_eq!(tree_files(&target), target_bytes);
    let error =
        migration::prepare_native_migration_directory(&source, Some(&target)).unwrap_err();
    assert_eq!(error.code(), "ALREADY_EXISTS");
    assert_eq!(tree_files(&target), target_bytes);
    assert_original_sources_unchanged(&source, &before, "second legacy Python migration to same target");

    // Core-level migration prepares and opens the target; running it again
    // fails without changing the source or target. The target has no source
    // approval records and its own empty requirement catalog.
    let core_target = temp.path().join("prepared-by-core");
    let prepared = core
        .prepare_migration_project(
            &opened.workspace_id,
            Some(core_target.clone()),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(prepared["scan"]["project_name"], json!("python_migration"));
    assert_eq!(
        prepared["target_project"]["project_directory"],
        json!(core_target.canonicalize().unwrap().to_string_lossy())
    );
    assert!(core_target.join("bracket.step").is_file());
    assert!(!core_target.join("main.py").exists());
    let prepared_bytes = tree_files(&core_target);
    let again = core
        .prepare_migration_project(
            &opened.workspace_id,
            Some(core_target.clone()),
            "test",
        )
        .await
        .unwrap_err();
    assert_eq!(again.code(), "ALREADY_EXISTS");
    assert_eq!(tree_files(&core_target), prepared_bytes);
    assert_original_sources_unchanged(&source, &before, "Core migration twice");
    assert_tree_unchanged(&root, &frozen, "original Python fixture");
}

#[tokio::test]
async fn legacy_native_project_migration_preserves_metadata_undoes_and_reopens() {
    let root = fixture("native_legacy_project");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let directory = copied_fixture(temp.path(), "native_legacy_project");
    let before = tree_files(&directory);
    let entry_bytes = before["legacy_assembly.cadpad"].clone();
    let original_doc = Document::parse(&entry_bytes).unwrap();
    // Upgrade is deterministic and idempotent in memory; the version-0 file
    // bytes remain frozen on disk.
    let upgraded_again = Document::parse(&original_doc.to_bytes().unwrap()).unwrap();
    assert_eq!(original_doc, upgraded_again);
    assert_eq!(std::fs::read(directory.join("legacy_assembly.cadpad")).unwrap(), entry_bytes);

    let core = metadata_core(temp.path()).await;
    let first = core.open_project(directory.clone(), "test").await.unwrap();
    let project = core.get_project(&first.workspace_id).await.unwrap();
    assert_eq!(project["entry_point"], json!("legacy_assembly.cadpad"));
    assert_eq!(project["annotations"].as_array().unwrap().len(), 3);
    assert_eq!(
        project["assets"]["clamp.step"],
        json!(portable::bytes_hash(&before["assets/clamp.step"]))
    );
    assert!(
        project["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| path
                .as_str()
                .unwrap()
                .starts_with(".cadpad/generators/")),
        "managed generator sidecar missing from project files: {project}"
    );
    let (tool, args) = requirement_list(&first.workspace_id);
    let listed = core.dispatch(&context(), &tool, args).await.unwrap();
    let requirements = listed["requirements"].as_array().unwrap();
    assert_eq!(requirements.len(), 1, "{listed}");
    assert_eq!(requirements[0]["id"], json!("req:legacy-assembly"));
    assert_eq!(requirements[0]["approval"], json!("draft"));
    assert!(requirements[0]["approved"].is_null());
    assert_eq!(
        requirements[0]["name"],
        json!("Legacy assembly intent")
    );

    // Migration twice: a second independent open sees the same inputs and
    // metadata, and recomputes the same deterministic fingerprint.
    let inputs = project::read_file_inputs(&directory.join("legacy_assembly.cadpad")).unwrap();
    let fingerprint = portable::fingerprint(&inputs).unwrap();
    let reopened = core.open_project(directory.clone(), "test").await.unwrap();
    let second_project = core.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(second_project["annotations"], project["annotations"]);
    assert_eq!(second_project["assets"], project["assets"]);
    assert_eq!(second_project["files"], project["files"]);
    let second_inputs =
        project::read_file_inputs(&directory.join("legacy_assembly.cadpad")).unwrap();
    assert_eq!(portable::fingerprint(&second_inputs).unwrap(), fingerprint);

    // Undo/redo through the document session: the committed edit changes only
    // the requested parameter and leaves annotations, links, mirrors and
    // generator references untouched; undo restores the exact digest and redo
    // reproduces it.
    let mut session =
        Session::new_with_sources(original_doc.clone(), (*inputs.files).clone()).unwrap();
    let start_digest = session.digest().to_owned();
    let preview = session
        .commit(
            0,
            Edit::SetParameter {
                name: "rib_length".into(),
                value: ExprValue::Number(30.0),
            },
        )
        .unwrap();
    assert_ne!(preview.digest, start_digest);
    let edited = session.document().clone();
    assert_eq!(edited.annotations, original_doc.annotations);
    assert_eq!(edited.occurrences, original_doc.occurrences);
    assert_eq!(edited.parts.iter().map(|p| &p.link).collect::<Vec<_>>(), original_doc.parts.iter().map(|p| &p.link).collect::<Vec<_>>());
    assert_eq!(
        session.compiled().parameters["rib_length"].value,
        30.0
    );
    let undone = session.undo().unwrap();
    assert_eq!(undone.digest, start_digest);
    assert_eq!(session.document(), &original_doc);
    let redone = session.redo().unwrap();
    assert_eq!(redone.digest, preview.digest);
    assert_eq!(session.document(), &edited);
    session.undo().unwrap();
    assert_eq!(session.digest(), start_digest);
    // The original source bytes are still untouched after session edits.
    assert_eq!(std::fs::read(directory.join("legacy_assembly.cadpad")).unwrap(), entry_bytes);

    // Save/reopen: folder save upgrades the legacy manifest from schema 1 to
    // the current folder schema, writes the requirement catalog beside it,
    // keeps the source documents, assets, managed generator and approval
    // records, and the reopened project compiles and lists the same intent.
    let approvals_before = std::fs::read(directory.join(".cadpad/generator-approvals.json")).unwrap();
    let requirements_before = std::fs::read(directory.join(".cadpad/requirements.json")).unwrap();
    let saved = core
        .save_project_folder(&first.workspace_id, &first.base_revision, None)
        .await
        .unwrap();
    assert!(saved.requirements.is_some());
    assert_eq!(
        std::fs::read(directory.join(".cadpad/generator-approvals.json")).unwrap(),
        approvals_before
    );
    assert_eq!(
        std::fs::read(directory.join("legacy_assembly.cadpad")).unwrap(),
        entry_bytes
    );
    assert_eq!(std::fs::read(directory.join("sub/leaf.cadpad")).unwrap(), before["sub/leaf.cadpad"]);
    assert_eq!(std::fs::read(directory.join("sub/row.cadpad")).unwrap(), before["sub/row.cadpad"]);
    assert_eq!(std::fs::read(directory.join("assets/clamp.step")).unwrap(), before["assets/clamp.step"]);
    assert_ne!(
        std::fs::read(directory.join(".cadpad/requirements.json")).unwrap(),
        requirements_before,
        "saving migrates the catalog to compact canonical bytes"
    );
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(directory.join(".cadpad/project.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["schema_version"], json!(3));
    assert!(manifest["requirements"].as_str().is_some());
    assert!(manifest["source_files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|path| path
            .as_str()
            .unwrap()
            .starts_with(".cadpad/generators/")));

    let fresh_temp = tempfile::tempdir().unwrap();
    let fresh = metadata_core(fresh_temp.path()).await;
    let opened = fresh.open_project(directory.clone(), "test").await.unwrap();
    let reopened_project = fresh.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(reopened_project["annotations"], project["annotations"]);
    assert_eq!(reopened_project["assets"], project["assets"]);
    let (tool, args) = requirement_list(&opened.workspace_id);
    let reloaded = fresh.dispatch(&context(), &tool, args).await.unwrap();
    assert_eq!(reloaded["requirements"][0]["id"], json!("req:legacy-assembly"));
    assert_eq!(reloaded["requirements"][0]["approval"], json!("draft"));
    assert_eq!(
        project::read_file_inputs(&directory.join("legacy_assembly.cadpad"))
            .map(|loaded| portable::fingerprint(&loaded).unwrap())
            .unwrap(),
        fingerprint,
        "save/reopen changed the source input fingerprint"
    );
    assert_tree_unchanged(&root, &frozen, "original native legacy fixture");
}

#[tokio::test]
async fn legacy_project_interrupted_save_preserves_last_complete_state_and_reopens() {
    let root = fixture("native_legacy_project");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let directory = copied_fixture(temp.path(), "native_legacy_project");
    let before = tree_files(&directory);

    // Simulate crash leftovers from an interrupted atomic write: truncated
    // staging files beside the manifest, model, generator store and metadata.
    let staging = [
        (".cadpad/.cadpad-interrupted.tmp", b"{truncated".as_slice()),
        ("legacy_assembly.cadpad.tmp", b"{\"name\":".as_slice()),
        (
            ".cadpad/generators/.tmp-interrupted",
            b"half written generator".as_slice(),
        ),
        (".cadpad-native-interrupted.tmp", b"{truncated".as_slice()),
    ];
    for (path, bytes) in staging {
        std::fs::write(directory.join(path), bytes).unwrap();
    }
    let core = metadata_core(temp.path()).await;
    let opened = core.open_project(directory.clone(), "test").await.unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(project["entry_point"], json!("legacy_assembly.cadpad"));
    assert_eq!(project["annotations"].as_array().unwrap().len(), 3);
    // The committed files stay byte-identical while staging files are ignored.
    for (path, bytes) in &before {
        assert_eq!(
            std::fs::read(directory.join(path)).unwrap(),
            *bytes,
            "interrupted staging altered committed {path}"
        );
    }
    assert_eq!(
        std::fs::read(directory.join(".cadpad/.cadpad-interrupted.tmp")).unwrap(),
        b"{truncated"
    );
    // A subsequent save succeeds atomically and leaves every committed file
    // complete and reopenable; staging leftovers cannot poison the manifest or
    // the managed generator listing.
    core.save_project_folder(&opened.workspace_id, &opened.base_revision, None)
        .await
        .unwrap();
    let fresh_temp = tempfile::tempdir().unwrap();
    let fresh = metadata_core(fresh_temp.path()).await;
    let reopened = fresh.open_project(directory.clone(), "test").await.unwrap();
    let reopened_project = fresh.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(reopened_project["annotations"].as_array().unwrap().len(), 3);
    let inputs = project::read_file_inputs(&directory.join("legacy_assembly.cadpad")).unwrap();
    project::build_params(&inputs).unwrap().expect("plan after interrupted save");
    let resolved = Path::new(&directory).canonicalize().unwrap();
    let listing = store::ManagedStore::open(&resolved)
        .unwrap()
        .inspect_listing()
        .unwrap();
    assert!(!listing.uncertain);
    assert!(listing.unexpected.is_empty());
    assert_eq!(listing.entries.len(), 1);
    assert_tree_unchanged(&root, &frozen, "original native fixture after interrupted save");
    // The temp copy's committed bytes are still valid, and the leftover
    // staging files never became the live manifest.
    assert!(std::fs::read(directory.join(".cadpad/project.json"))
        .is_ok_and(|bytes| serde_json::from_slice::<Value>(&bytes).is_ok()));
}

#[tokio::test]
async fn stale_fingerprint_projects_fail_closed_without_rewriting_bytes() {
    let root = fixture("stale_requirements_fingerprint");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let directory = copied_fixture(temp.path(), "stale_requirements_fingerprint");
    let before = tree_files(&directory);
    let core = metadata_core(temp.path()).await;
    for attempt in 0..2 {
        let error = core
            .open_project(directory.clone(), "test")
            .await
            .unwrap_err();
        assert_eq!(
            error.code(),
            "INVALID_REQUIREMENT",
            "attempt {attempt}: {error:?}"
        );
        assert!(error.to_string().contains("digest"), "{error}");
        assert_tree_unchanged(
            &directory,
            &before,
            "failed open of stale requirement fingerprint",
        );
    }
    assert_tree_unchanged(&root, &frozen, "original stale requirements fixture");

    // A stale pinned link is readable metadata, but compiling fails closed
    // with the relink action instead of selecting the current leaf bytes.
    let stale_root = fixture("stale_link_fingerprint");
    let stale_frozen = tree_files(&stale_root);
    let stale_dir = temp.path().join("stale_link");
    copy_tree(&stale_root, &stale_dir);
    let stale_before = tree_files(&stale_dir);
    let opened = core.open_project(stale_dir.clone(), "test").await.unwrap();
    let _ = core.get_project(&opened.workspace_id).await.unwrap();
    let inputs = project::read_file_inputs(&stale_dir.join("stale_link.cadpad")).unwrap();
    let error = project::build_params(&inputs).unwrap_err();
    assert_eq!(error.code(), "REVISION_CONFLICT", "{error:?}");
    let cadpad_core::Error::Domain { details, .. } = &error else {
        panic!("expected a domain error, got {error:?}");
    };
    assert_eq!(details["safe_action"], json!("relink"), "{details}");
    assert_tree_unchanged(&stale_dir, &stale_before, "stale link compile");
    assert_tree_unchanged(&stale_root, &stale_frozen, "original stale link fixture");
}

#[tokio::test]
async fn legacy_native_project_builds_undoes_redoes_and_survives_cache_loss() {
    if !worker_available() {
        return;
    }
    let root = fixture("native_legacy_project");
    let frozen = tree_files(&root);
    let temp = tempfile::tempdir().unwrap();
    let directory = copied_fixture(temp.path(), "native_legacy_project");
    let core = native_core(temp.path()).await;
    let opened = core.open_project(directory.clone(), "test").await.unwrap();
    let first = build(
        &core,
        &opened.workspace_id,
        &opened.base_revision,
        &opened.draft.id,
    )
    .await;
    assert_eq!(first.state, JobState::Succeeded, "{:?}", first.diagnostics);
    let first_revision = first.resulting_revision.clone().unwrap();
    let project = core.get_project(&opened.workspace_id).await.unwrap();
    assert!(project["display_error"].is_null(), "{project}");
    let model = &project["model"];
    let parts = model["parts"].as_array().unwrap();
    assert!(parts.len() >= 6, "expected the expanded legacy assembly parts: {model}");
    assert!(parts.iter().all(|part| {
        part["volume"].as_f64().is_some_and(|volume| volume > 0.0)
    }));
    let flange = parts
        .iter()
        .find(|part| part["instance_id"] == "flange")
        .unwrap();
    let mirrored = parts
        .iter()
        .find(|part| part["instance_id"] == "flange_mirror")
        .unwrap();
    assert_eq!(flange["bounds"]["min"][0], json!(0.0), "{flange}");
    assert_eq!(flange["bounds"]["max"][0], json!(60.0), "{flange}");
    assert_eq!(
        mirrored["bounds"]["min"][0],
        json!(-60.0),
        "mirrored occurrence lost its reflection: {mirrored}"
    );
    assert_eq!(mirrored["bounds"]["max"][0], json!(0.0), "{mirrored}");
    let fingerprint_before = fingerprint_map(model);

    // Undo / redo after a real parameter edit: annotations, references,
    // approval record and linked documents keep their identity.
    let effective = core
        .native_document(&opened.workspace_id, &first_revision)
        .await
        .unwrap();
    let document_digest = effective["document_digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let edit = Edit::SetParameter {
        name: "rib_length".into(),
        value: ExprValue::Number(30.0),
    };
    let (draft, _preview, _job) = core
        .edit_native(
            &opened.workspace_id,
            &first_revision,
            Some(document_digest.as_str()),
            edit,
            false,
            "test",
        )
        .await
        .unwrap();
    let edited_job = build(&core, &opened.workspace_id, &first_revision, &draft.id).await;
    assert_eq!(edited_job.state, JobState::Succeeded, "{:?}", edited_job.diagnostics);
    let edited_revision = edited_job.resulting_revision.clone().unwrap();
    let edited = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(edited["model"]["parameters"]["rib_length"]["value"], json!(30.0));
    assert_eq!(edited["annotations"].as_array().unwrap().len(), 3);
    let approvals_before = std::fs::read(directory.join(".cadpad/generator-approvals.json")).unwrap();
    let undo_job = core
        .undo(&opened.workspace_id, &edited_revision, "test")
        .await
        .unwrap();
    let undo_job = core
        .wait_job(
            &opened.workspace_id,
            &undo_job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(undo_job.state, JobState::Succeeded, "{:?}", undo_job.diagnostics);
    let undone_revision = undo_job.resulting_revision.clone().unwrap();
    let undone = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(undone["model"]["parameters"]["rib_length"]["value"], json!(24.0));
    assert_eq!(fingerprint_map(&undone["model"]), fingerprint_before);
    let redo_job = core
        .redo(&opened.workspace_id, &undone_revision, "test")
        .await
        .unwrap();
    let redo_job = core
        .wait_job(
            &opened.workspace_id,
            &redo_job.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(redo_job.state, JobState::Succeeded, "{:?}", redo_job.diagnostics);
    let redone = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(redone["model"]["parameters"]["rib_length"]["value"], json!(30.0));
    assert_eq!(
        std::fs::read(directory.join(".cadpad/generator-approvals.json")).unwrap(),
        approvals_before
    );
    let current_revision = redone["revision"].as_str().unwrap().to_owned();

    // Missing display cache: reading the project reports a repairable display
    // error without moving the revision or rewriting the design.
    let handle = redone["model"]["parts"][0]["mesh"]["buffers"]["vertices"]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let cache_dir = temp
        .path()
        .join("app/artifacts")
        .join(&opened.workspace_id)
        .join(&current_revision);
    let cache_file = cache_dir.join(&handle);
    assert!(cache_file.is_file(), "built display buffer missing");
    std::fs::remove_file(&cache_file).unwrap();
    let missing = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(missing["revision"], json!(current_revision));
    assert_eq!(
        missing["display_error"]["code"],
        json!("DISPLAY_CACHE_MISSING"),
        "{missing}"
    );
    let repair = core
        .repair_display(
            "test",
            cadpad_core::recovery::RepairDisplay {
                workspace_id: opened.workspace_id.clone(),
                revision: current_revision.clone(),
            },
        )
        .await
        .unwrap();
    let repair = core
        .wait_job(
            &opened.workspace_id,
            &repair.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(repair.state, JobState::Succeeded, "{:?}", repair.diagnostics);
    assert!(cache_file.is_file());
    let repaired = core.get_project(&opened.workspace_id).await.unwrap();
    assert!(repaired["display_error"].is_null(), "{repaired}");
    assert_eq!(repaired["revision"], json!(current_revision));

    // Corrupt display cache: a damaged buffer is detected and repaired the
    // same way, still without advancing the design revision.
    std::fs::write(&cache_file, b"corrupt buffer bytes").unwrap();
    let corrupt = core.get_project(&opened.workspace_id).await.unwrap();
    assert_eq!(
        corrupt["display_error"]["code"],
        json!("DISPLAY_CACHE_MISSING"),
        "{corrupt}"
    );
    let repair = core
        .repair_display(
            "test",
            cadpad_core::recovery::RepairDisplay {
                workspace_id: opened.workspace_id.clone(),
                revision: current_revision.clone(),
            },
        )
        .await
        .unwrap();
    let repair = core
        .wait_job(
            &opened.workspace_id,
            &repair.id,
            Duration::from_secs(120),
            "test",
        )
        .await
        .unwrap();
    assert_eq!(repair.state, JobState::Succeeded, "{:?}", repair.diagnostics);
    let repaired = core.get_project(&opened.workspace_id).await.unwrap();
    assert!(repaired["display_error"].is_null(), "{repaired}");
    assert_eq!(repaired["revision"], json!(current_revision));

    // Save the migrated project and reopen it with a fresh app root (no
    // caches at all). It must rebuild to the same geometry fingerprints, with
    // annotations, requirements and approvals intact.
    core.save_project_folder(&opened.workspace_id, &current_revision, None)
        .await
        .unwrap();
    let fresh_temp = tempfile::tempdir().unwrap();
    let fresh = native_core(fresh_temp.path()).await;
    let reopened = fresh.open_project(directory.clone(), "test").await.unwrap();
    let reopened_project = fresh.get_project(&reopened.workspace_id).await.unwrap();
    assert_eq!(
        reopened_project["annotations"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        std::fs::read(directory.join(".cadpad/generator-approvals.json")).unwrap(),
        approvals_before
    );
    let rebuilt = build(
        &fresh,
        &reopened.workspace_id,
        &reopened.base_revision,
        &reopened.draft.id,
    )
    .await;
    assert_eq!(rebuilt.state, JobState::Succeeded, "{:?}", rebuilt.diagnostics);
    let rebuilt_project = fresh.get_project(&reopened.workspace_id).await.unwrap();
    assert!(rebuilt_project["display_error"].is_null(), "{rebuilt_project}");
    assert_eq!(rebuilt_project["model"]["parameters"]["rib_length"]["value"], json!(30.0));
    assert_eq!(
        fingerprint_map(&rebuilt_project["model"]),
        fingerprint_map(&repaired["model"]),
        "fresh caches changed the rebuilt geometry fingerprints"
    );

    // Shape cache corruption and loss are misses, never wrong geometry. A
    // stale/fingerprint-mismatched solid cache entry is discarded and rebuilt.
    let shape_cache = fresh_temp.path().join("app/shape-cache");
    assert!(shape_cache.is_dir(), "shape cache was not populated");
    let mut corrupted = 0;
    drop(fresh);
    for entry in std::fs::read_dir(&shape_cache).unwrap().flatten() {
        let path = entry.path();
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("brep") => {
                std::fs::write(&path, b"corrupt brep payload").unwrap();
                corrupted += 1;
            }
            Some("json") => {
                let mut value: Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                value["producer"] = json!("occt-7.7-stale");
                std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            }
            _ => {}
        }
    }
    assert!(corrupted > 0, "no BRep entries were cached");
    let recovered = native_core(fresh_temp.path()).await;
    let recovered_open = recovered
        .open_project(directory.clone(), "test")
        .await
        .unwrap();
    let recovered_job = build(
        &recovered,
        &recovered_open.workspace_id,
        &recovered_open.base_revision,
        &recovered_open.draft.id,
    )
    .await;
    assert_eq!(
        recovered_job.state,
        JobState::Succeeded,
        "corrupt shape cache broke rebuild: {:?}",
        recovered_job.diagnostics
    );
    let recovered_project = recovered
        .get_project(&recovered_open.workspace_id)
        .await
        .unwrap();
    assert_eq!(
        fingerprint_map(&recovered_project["model"]),
        fingerprint_map(&rebuilt_project["model"])
    );

    // Missing shape cache directory: a clean rebuild from the saved project
    // source produces identical fingerprints and requires no cache.
    let missing_temp = tempfile::tempdir().unwrap();
    let missing_core = native_core(missing_temp.path()).await;
    assert!(!missing_temp.path().join("app/shape-cache").exists());
    let missing_open = missing_core
        .open_project(directory.clone(), "test")
        .await
        .unwrap();
    let missing_job = build(
        &missing_core,
        &missing_open.workspace_id,
        &missing_open.base_revision,
        &missing_open.draft.id,
    )
    .await;
    assert_eq!(
        missing_job.state,
        JobState::Succeeded,
        "missing shape cache broke rebuild: {:?}",
        missing_job.diagnostics
    );
    let missing_project = missing_core
        .get_project(&missing_open.workspace_id)
        .await
        .unwrap();
    assert_eq!(
        fingerprint_map(&missing_project["model"]),
        fingerprint_map(&rebuilt_project["model"])
    );
    assert_tree_unchanged(&root, &frozen, "original native fixture after worker checks");
}

fn fingerprint_map(model: &Value) -> BTreeMap<String, String> {
    model["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["instance_id"].as_str().unwrap().to_owned(),
                part["geometry_fingerprint"]["sha256"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect()
}
