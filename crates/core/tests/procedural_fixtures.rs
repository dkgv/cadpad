//! Procedural fixture, schema and registry parity gates (M01/B08/A02).
//! Tests are written artifacts; the plan lane does not execute test runners.
use cadpad_core::native::{Document, capabilities};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/procedural")
}

/// Valid/invalid schema fixture pairs for every variant added by the procedural
/// schema (B08): new operations, generator bindings, tagged paths, profiles,
/// typed slots, measurements, part links, overrides and placements.
const REQUIRED_SCHEMA_PAIRS: &[(&str, &str)] = &[
    ("valid_thread", "invalid_thread_missing_depth"),
    ("valid_thread_internal_multistart", "invalid_thread_handedness"),
    ("valid_pattern", "invalid_pattern_kind"),
    ("valid_pattern_linear", "invalid_pattern_linear_unknown_param"),
    ("valid_pattern_path", "invalid_pattern_path_unknown_param"),
    ("valid_transform", "invalid_transform_unknown_param"),
    ("valid_transform", "invalid_transform_mirror"),
    ("valid_sweep_radial_twist", "invalid_sweep_frame"),
    ("valid_loft_sections", "invalid_loft_alignment"),
    ("valid_generator", "invalid_generator_inline"),
    ("valid_generator", "invalid_generator_path"),
    ("valid_generator", "invalid_generator_url"),
    ("valid_generator_value", "invalid_generator_value_object"),
    ("valid_generator_measurement", "invalid_generator_measurement_undeclared"),
    ("valid_path_legacy", "invalid_path_legacy"),
    ("valid_path_polyline", "invalid_path_polyline"),
    ("valid_path_line", "invalid_path_line"),
    ("valid_path_arc", "invalid_path_missing_radius"),
    ("valid_path_circle", "invalid_path_circle"),
    ("valid_path_helix", "invalid_path_helix"),
    ("valid_path_composite", "invalid_path_composite"),
    ("valid_profile_polygon", "invalid_profile_polygon"),
    ("valid_profile_rectangle", "invalid_profile_rectangle"),
    ("valid_profile_circle", "invalid_profile_circle"),
    ("valid_profile_slot", "invalid_profile_slot"),
    ("valid_profile_bezier", "invalid_profile_bezier"),
    ("valid_profile_bspline", "invalid_profile_bspline"),
    ("valid_profile_holes", "invalid_profile_holes"),
    ("valid_reference_slot", "invalid_reference_slot"),
    ("valid_measurement", "invalid_measurement_role"),
    ("valid_part_link", "invalid_part_link_features"),
    ("valid_parameter_overrides", "invalid_parameter_override_unknown"),
    ("valid_placements", "invalid_placements_unlinked"),
    ("valid_path_line", "invalid_unknown_field"),
    ("valid_path_line", "invalid_version"),
];

fn collect_sources(root: &Path) -> BTreeMap<String, String> {
    let mut sources = BTreeMap::new();
    fn walk(root: &Path, current: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(root, &path, out);
                continue;
            }
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            if relative.ends_with(".cadpad") || relative.ends_with(".js") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    out.insert(relative, text);
                }
            }
        }
    }
    walk(root, root, &mut sources);
    sources
}

#[test]
fn procedural_fixtures_round_trip_compile_and_hold_explicit_version_behaviour() {
    let root = fixtures_root();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    let fixtures = manifest["fixtures"].as_array().unwrap();
    assert!(fixtures.len() >= 7, "A02 expects at least seven fixtures");
    let sources = collect_sources(&root);
    let mut compiled_documents = 0;
    for fixture in fixtures {
        let file = fixture["file"].as_str().unwrap();
        let path = root.join(file);
        let bytes = std::fs::read(&path).unwrap();
        if file.ends_with(".stl") {
            assert!(!bytes.is_empty(), "{file} is empty");
            if file.contains("damaged") {
                // Damaged fixture must be visibly invalid/truncated or open.
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    text.contains("facet") || bytes.len() < 200,
                    "damaged fixture should be inspectable as damaged/open mesh"
                );
            }
            continue;
        }
        if file.contains("legacy_v0") {
            // Opening upgrades in memory only; the file bytes stay byte-identical.
            let before = bytes.clone();
            let document = Document::parse(&bytes).expect("v0 fixture upgrades on read");
            assert_eq!(document.version, 1);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            document
                .compile_with_sources(&sources)
                .expect("v0 fixture compiles after upgrade");
            continue;
        }
        let document = Document::parse(&bytes).unwrap_or_else(|error| {
            panic!("{file} failed to parse: {error:?}");
        });
        let round_trip = Document::parse(&document.to_bytes().unwrap()).unwrap();
        assert_eq!(document, round_trip, "{file} must round-trip losslessly");
        document.compile_with_sources(&sources).unwrap_or_else(|error| {
            panic!("{file} failed to compile: {error:?}");
        });
        compiled_documents += 1;

        // A future document version is rejected with its original bytes intact.
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value["version"] = json!(99);
        let future = serde_json::to_vec_pretty(&value).unwrap();
        let error = Document::parse(&future).unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_DOCUMENT_VERSION");
        let unchanged = std::fs::read(&path).unwrap();
        assert_eq!(unchanged, bytes);
    }
    assert!(compiled_documents >= 4);
}

#[test]
fn registry_schema_capabilities_and_examples_stay_in_parity() {
    let schema = cadpad_core::native::schema();
    let capabilities = capabilities();
    let operations = capabilities["operations"]
        .as_array()
        .expect("capabilities list operations");
    assert!(!operations.is_empty());
    let mut kinds = BTreeSet::new();
    let schema_text = schema.to_string();
    for operation in operations {
        let kind = operation["kind"].as_str().unwrap().to_owned();
        assert!(kinds.insert(kind.clone()), "duplicate operation {kind}");
        assert!(
            schema_text.contains(&format!("\"{kind}\"")),
            "schema missing operation {kind}"
        );
        assert!(operation["policy"].is_object(), "{kind} has no execution policy");
        assert!(
            operation["examples"]
                .as_array()
                .is_some_and(|examples| !examples.is_empty()),
            "{kind} has no example"
        );
    }
    // New procedural variants are present in the generated schema/capabilities.
    for required in [
        "box", "hole", "extrude", "sweep", "loft", "thread", "transform",
    ] {
        assert!(kinds.contains(required), "missing operation {required}");
    }
    assert!(schema_text.contains("\"path\""));
    assert!(schema_text.contains("\"bezier\""));
    assert!(schema_text.contains("\"bspline\""));
    assert!(schema_text.contains("\"Angles3\"") || schema_text.contains("\"angles3\""));
    assert!(capabilities["generators"].is_object());
    assert!(capabilities["generators"]["api_version"].as_u64().is_some());
    assert!(capabilities["generators"]["operations"].is_array());
    assert!(capabilities["generators"]["limits"].is_object());
    assert!(capabilities["versions"]["document"].as_u64().is_some());
    assert!(capabilities["versions"]["operation"].as_u64().is_some());
    assert!(capabilities["versions"]["generator_api"].as_u64().is_some());
    assert!(capabilities["versions"]["worker_protocol"].is_string());
    assert!(capabilities["limits"]["generator_steps"].as_u64().is_some());
    assert!(capabilities["execution_policy"].is_object());
}

#[test]
fn valid_and_invalid_schema_fixture_pairs_agree_with_document_validation() {
    let root = fixtures_root().join("schema");
    if !root.is_dir() {
        panic!("missing fixtures/procedural/schema variant pairs");
    }
    let schema = cadpad_core::native::schema();
    let validator = jsonschema::validator_for(&schema).expect("valid generated schema");
    let mut valid = 0;
    let mut invalid = 0;
    let mut valid_names = BTreeSet::new();
    let mut invalid_names = BTreeSet::new();
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("cadpad") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|error| panic!("{name} is not valid JSON: {error}"));
        let schema_ok = validator.is_valid(&value);
        let document_ok = Document::from_value(value.clone()).is_ok();
        if name.starts_with("valid_") {
            assert!(
                schema_ok,
                "{name} rejected by generated schema: {:?}",
                validator
                    .iter_errors(&value)
                    .map(|error| format!("{} at {}", error, error.instance_path))
                    .collect::<Vec<_>>()
            );
            assert!(
                document_ok,
                "{name} rejected by document validation: {:?}",
                Document::from_value(value).err()
            );
            valid += 1;
            valid_names.insert(stem);
        } else if name.starts_with("invalid_") {
            assert!(
                !schema_ok || !document_ok,
                "{name} must be rejected by schema or document validation"
            );
            invalid += 1;
            invalid_names.insert(stem);
        } else {
            panic!("{name} must start with valid_ or invalid_");
        }
    }
    for (valid_fixture, invalid_fixture) in REQUIRED_SCHEMA_PAIRS {
        assert!(
            valid_names.contains(*valid_fixture),
            "missing valid fixture {valid_fixture}.cadpad for a new schema variant"
        );
        assert!(
            invalid_names.contains(*invalid_fixture),
            "missing invalid fixture {invalid_fixture}.cadpad for a new schema variant"
        );
    }
    let expected_valid: BTreeSet<&str> = REQUIRED_SCHEMA_PAIRS.iter().map(|(valid, _)| *valid).collect();
    let expected_invalid: BTreeSet<&str> = REQUIRED_SCHEMA_PAIRS.iter().map(|(_, invalid)| *invalid).collect();
    assert!(valid >= expected_valid.len(), "expected valid fixture pairs, found {valid}");
    assert!(invalid >= expected_invalid.len(), "expected invalid fixture pairs, found {invalid}");
}

// ---------------------------------------------------------------------------
// Native helical threads (regression for the Stringer crank screw hang).
//
// The old thread builder lofted every turn into one B-spline face, which made
// the fuse against the screw core effectively never finish. These tests build
// real threads through the OCCT worker and skip only when the machine has no
// worker. They are written artifacts; the plan lane does not execute them.
// ---------------------------------------------------------------------------

mod threads {
    use super::fixtures_root;
    use cadpad_core::worker::WorkerConfig;
    use cadpad_core::{Core, JobState};
    use serde_json::{Value, json};
    use std::f64::consts::PI;
    use std::time::{Duration, Instant};

    /// Wall-clock budget for the whole crank screw fixture (with every part).
    const FIXTURE_BUDGET: Duration = Duration::from_secs(5);

    fn worker_available() -> bool {
        assert!(
            cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
            "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
        );
        true
    }

    async fn core(temp: &std::path::Path) -> Core {
        let config = WorkerConfig::native()
            .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
            .uncontained_for_trusted_tests();
        Core::open(temp.join("app"), config).await.unwrap()
    }

    struct Built {
        core: Core,
        workspace: String,
        revision: String,
        project: Value,
        elapsed: Duration,
    }

    impl Built {
        fn part(&self, name: &str) -> &Value {
            self.project["model"]["parts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|part| part["name"] == name)
                .unwrap_or_else(|| panic!("part {name} missing from the build"))
        }

        async fn export(&self, format: &str) -> Vec<u8> {
            let reply = self
                .core
                .query_as_actor(
                    "test",
                    &self.workspace,
                    &self.revision,
                    "export",
                    json!({"format": format, "pose_version": 0}),
                )
                .await
                .unwrap();
            self.core
                .artifact(&self.workspace, &self.revision, reply["handle"].as_str().unwrap())
                .await
                .unwrap()
        }
    }

    async fn build_value(temp: &std::path::Path, value: Value) -> Built {
        let document = cadpad_core::native::Document::from_value(value).unwrap();
        document.compile().unwrap();
        let path = temp.join("thread-model.cadpad");
        cadpad_core::native::project::save(&path, &document).unwrap();
        let core = core(temp).await;
        let opened = core.open_native(&path, "test").await.unwrap();
        let workspace = opened.workspace_id;
        let started = Instant::now();
        let job = core
            .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
            .await
            .unwrap();
        let done = core
            .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(done.state, JobState::Succeeded, "native build failed: {:?}", done.diagnostics);
        let revision = done.resulting_revision.unwrap();
        let project = core.get_project(&workspace).await.unwrap();
        Built { core, workspace, revision, project, elapsed }
    }

    fn assert_closed_solid(part: &Value) {
        assert_eq!(part["shape_kind"], "Solid", "part is not a single solid");
        assert!(part["volume"].as_f64().unwrap() > 0.0, "volume must be positive");
        assert_eq!(part["topology"]["loose_edges"], 0, "closed solids have no loose edges");
        assert!(part["face_count"].as_u64().unwrap() > 0);
    }

    fn stl_triangles(bytes: &[u8]) -> usize {
        let triangles = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
        assert_eq!(bytes.len(), 84 + triangles * 50, "binary STL must be self-consistent");
        triangles
    }

    fn fixture_value() -> Value {
        let path = fixtures_root().join("stringer_crank_screw.cadpad");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn release_path_fixture_value() -> Value {
        let path = fixtures_root().join("stringer_thrust_frame_release.cadpad");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Keep only the named parts of the fixture (and their occurrences).
    fn subset(mut value: Value, names: &[&str]) -> Value {
        let parts: Vec<Value> = value["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|part| names.iter().any(|name| part["name"] == *name))
            .cloned()
            .collect();
        let ids: Vec<Value> = parts.iter().map(|part| part["id"].clone()).collect();
        let occurrences: Vec<Value> = value["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|occurrence| ids.contains(&occurrence["part"]))
            .cloned()
            .collect();
        let output_ids: Vec<Value> = occurrences.iter().map(|occurrence| occurrence["id"].clone()).collect();
        value["parts"] = json!(parts);
        value["occurrences"] = json!(occurrences);
        value["outputs"] = json!([{"id": "out:subset", "occurrences": output_ids, "formats": ["step", "stl"]}]);
        value
    }

    fn model(parts: Value) -> Value {
        let occurrences: Vec<Value> = parts
            .as_array()
            .unwrap()
            .iter()
            .map(|part| {
                json!({
                    "id": format!("occ:{}", part["name"].as_str().unwrap()),
                    "name": part["name"],
                    "part": part["id"],
                })
            })
            .collect();
        json!({
            "schema": "cadpad.native/1",
            "version": 1,
            "name": "thread regression",
            "units": "mm",
            "parameters": {},
            "parts": parts,
            "occurrences": occurrences,
            "outputs": [{
                "id": "out:all",
                "occurrences": occurrences.iter().map(|o| o["id"].clone()).collect::<Vec<_>>(),
                "formats": ["step", "stl"],
            }],
        })
    }

    /// Ø13 core with a 70-turn external thread (pitch 2, 140 mm) fused on it.
    fn external_thread_model() -> Value {
        model(json!([{
            "id": "part:bolt",
            "name": "bolt",
            "features": [
                {"id": "feat:core", "kind": "cylinder", "params": {"diameter": 13, "height": 145, "at": [0, 0, 0], "axis": "z"}},
                {"id": "feat:thread", "kind": "thread", "operation": "add", "params": {
                    "diameter": 15.8, "pitch": 2.0, "length": 140.0, "depth": 1.4, "starts": 1,
                    "handedness": "right", "internal": false, "axis": "z", "at": [0, 0, 2.5]}}
            ]
        }]))
    }

    fn bare_cylinder_model() -> Value {
        model(json!([{
            "id": "part:bare",
            "name": "bare",
            "features": [
                {"id": "feat:core", "kind": "cylinder", "params": {"diameter": 13, "height": 145, "at": [0, 0, 0], "axis": "z"}}
            ]
        }]))
    }

    /// Ø30 x 40 block with a Ø14.2 bore and a 14-turn internal thread cut into it.
    fn internal_thread_model() -> Value {
        model(json!([{
            "id": "part:nut",
            "name": "nut",
            "features": [
                {"id": "feat:body", "kind": "cylinder", "params": {"diameter": 30, "height": 40, "at": [0, 0, 0], "axis": "z"}},
                {"id": "feat:bore", "kind": "cylinder", "operation": "cut", "params": {"diameter": 14.2, "height": 42, "at": [0, 0, -1], "axis": "z"}},
                {"id": "feat:thread", "kind": "thread", "operation": "cut", "params": {
                    "diameter": 17.0, "pitch": 2.0, "length": 28.0, "depth": 1.4, "starts": 1,
                    "handedness": "right", "internal": true, "axis": "z", "at": [0, 0, 6]}}
            ]
        }]))
    }

    #[tokio::test]
    async fn stringer_crank_screw_builds_within_budget_with_valid_threaded_solids() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let built = build_value(temp.path(), fixture_value()).await;
        assert!(
            built.elapsed <= FIXTURE_BUDGET,
            "crank screw fixture took {:?}, budget {:?}",
            built.elapsed,
            FIXTURE_BUDGET
        );
        for name in ["screw", "upper_nut"] {
            assert_closed_solid(built.part(name));
        }
        // The screw is a Ø13 core with a real 70-turn thread: helical faces
        // add hundreds of faces beyond the few analytic collars and journals.
        assert!(built.part("screw")["face_count"].as_u64().unwrap() > 100);
        assert!(built.part("upper_nut")["face_count"].as_u64().unwrap() > 40);
    }

    #[tokio::test]
    async fn stringer_thrust_frame_release_path_cut_stays_within_budget() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let built = build_value(temp.path(), release_path_fixture_value()).await;
        let budget = Duration::from_secs(55);
        assert!(
            built.elapsed <= budget,
            "thrust_frame release path cut took {:?}, budget {:?}",
            built.elapsed,
            budget
        );
        assert!(built.part("thrust_frame")["volume"].as_f64().unwrap() > 0.0);
        assert!(built.part("thrust_frame")["face_count"].as_u64().unwrap() > 0);
        // Later planar cuts must not erase which faces earlier features own.
        let roles = built.part("thrust_frame")["features"].as_object().unwrap();
        for feature in ["feat:side_pos", "feat:saddle_pocket", "feat:keyed_shoe", "feat:shoe_hollow"] {
            assert!(
                roles.keys().any(|key| key.starts_with(&format!("{feature}/"))),
                "{feature} lost its faces: {:?}",
                roles.keys().collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn stringer_screw_exports_keep_full_thread_geometry() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let built = build_value(temp.path(), subset(fixture_value(), &["screw"])).await;
        assert_closed_solid(built.part("screw"));
        let step = String::from_utf8(built.export("STEP").await).unwrap();
        assert!(step.starts_with("ISO-10303-21;"));
        assert!(step.contains("B_SPLINE_SURFACE"), "thread flanks must stay exact B-spline surfaces in STEP");
        assert!(step.contains("CYLINDRICAL_SURFACE"));
        let stl = built.export("STL").await;
        // A tessellated 70-turn helix is tens of thousands of triangles; the
        // collars, journals and core alone are a few thousand at most.
        assert!(stl_triangles(&stl) > 20_000, "STL lost the thread");
    }

    #[tokio::test]
    async fn seventy_turn_external_thread_on_a_cylinder_is_a_valid_solid_and_exports_the_thread() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let bare_dir = temp.path().join("bare");
        std::fs::create_dir_all(&bare_dir).unwrap();
        let bare = build_value(&bare_dir, bare_cylinder_model()).await;
        let bare_volume = bare.part("bare")["volume"].as_f64().unwrap();
        let bare_faces = bare.part("bare")["face_count"].as_u64().unwrap();
        let bare_stl = stl_triangles(&bare.export("STL").await);

        let built = build_value(temp.path(), external_thread_model()).await;
        let part = built.part("bolt");
        assert_closed_solid(part);
        let volume = part["volume"].as_f64().unwrap();
        // Exact core volume plus the thread above the minor diameter: the
        // profile there is a 2.016 mm2 trapezoid whose centroid sits at radius
        // 7.13 mm, so 70 turns add about 6320 mm3 (Pappus), less the axial trim
        // at both ends.
        let core_volume = PI * 6.5 * 6.5 * 145.0;
        assert!((bare_volume - core_volume).abs() < 1e-6 * core_volume);
        assert!(
            volume > core_volume + 6000.0 && volume < core_volume + 6500.0,
            "thread volume off: {volume} vs core {core_volume}"
        );
        // Bounds: the thread occupies exactly its 140 mm span inside the core
        // length and reaches the Ø15.8 major diameter.
        let size = part["bounds"]["size"].as_array().unwrap();
        assert!((size[0].as_f64().unwrap() - 15.8).abs() < 1e-3);
        assert!((size[2].as_f64().unwrap() - 145.0).abs() < 1e-6);
        assert!(part["face_count"].as_u64().unwrap() > bare_faces + 100);        let stl = stl_triangles(&built.export("STL").await);
        assert!(stl > bare_stl * 10, "thread must tessellate far beyond a bare cylinder ({stl} vs {bare_stl})");
        let step = String::from_utf8(built.export("STEP").await).unwrap();
        assert!(step.contains("B_SPLINE_SURFACE"));
    }

    #[tokio::test]
    async fn internal_thread_cut_in_a_block_is_a_valid_solid() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let built = build_value(temp.path(), internal_thread_model()).await;
        let part = built.part("nut");
        assert_closed_solid(part);
        let blank = PI * (15.0 * 15.0 - 7.1 * 7.1) * 40.0;
        let volume = part["volume"].as_f64().unwrap();
        assert!(volume < blank - 100.0, "the thread groove must remove material");
        assert!(volume > blank - 2500.0, "the groove cannot remove more than the thread volume");
        assert!(part["face_count"].as_u64().unwrap() > 30);
        let stl = built.export("STL").await;
        assert!(stl_triangles(&stl) > 3_000);
    }

    #[tokio::test]
    async fn multi_start_left_handed_thread_builds_a_valid_solid() {
        if !worker_available() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut value = external_thread_model();
        let params = &mut value["parts"][0]["features"][1]["params"];
        params["starts"] = json!(2);
        params["handedness"] = json!("left");
        params["length"] = json!(40.0);
        let built = build_value(temp.path(), value).await;
        assert_closed_solid(built.part("bolt"));
    }
}

#[test]
fn support_matrix_covers_registry_operations_options_and_fixture_paths() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let matrix_path = repo_root.join("fixtures/kernel/support-matrix.json");
    let matrix: Value = serde_json::from_slice(
        &std::fs::read(&matrix_path).expect("fixtures/kernel/support-matrix.json must exist"),
    )
    .expect("support matrix must be valid JSON");
    let rows = matrix["rows"]
        .as_array()
        .expect("support matrix must have a `rows` array");
    assert!(!rows.is_empty(), "support matrix must not be empty");

    let dispositions = ["required", "extension", "unsupported"];
    let mut fixture_paths = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let label = format!("support-matrix row {index}");
        for field in [
            "operation",
            "option",
            "input_kind",
            "expected",
            "fixture",
            "task_id",
            "reference_status",
            "candidate_status",
            "disposition",
        ] {
            let text = row
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("{label} missing string field `{field}`"));
            assert!(!text.trim().is_empty(), "{label} has empty `{field}`");
        }
        assert!(
            row.get("option_value").is_some(),
            "{label} must carry `option_value` (null for whole-param rows)"
        );
        let disposition = row["disposition"].as_str().unwrap();
        assert!(
            dispositions.contains(&disposition),
            "{label} has unknown disposition `{disposition}`"
        );
        let fixture = row["fixture"].as_str().unwrap();
        let path = repo_root.join(fixture);
        assert!(
            path.is_file(),
            "{label} fixture `{fixture}` does not exist at {}",
            path.display()
        );
        fixture_paths.insert(fixture.to_owned());
    }

    // Every newly authored native support fixture must be a valid document.
    for fixture in &fixture_paths {
        if fixture.starts_with("fixtures/kernel/support/") && fixture.ends_with(".cadpad") {
            let bytes = std::fs::read(repo_root.join(fixture)).unwrap();
            Document::parse(&bytes)
                .unwrap_or_else(|error| panic!("support fixture `{fixture}` failed to parse: {error:?}"));
        }
    }

    let mut by_operation: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for row in rows {
        by_operation
            .entry(row["operation"].as_str().unwrap())
            .or_default()
            .push(row);
    }

    let schema = cadpad_core::native::registry::document_schema();
    let operation_schemas = schema["$defs"]["part"]["properties"]["features"]["items"]["oneOf"]
        .as_array()
        .expect("generated schema must list operation feature variants");
    let mut operation_schema_by_kind = BTreeMap::new();
    for operation in operation_schemas {
        let kind = operation["properties"]["kind"]["const"]
            .as_str()
            .expect("operation variant has a kind const");
        operation_schema_by_kind.insert(kind, operation);
    }

    let capabilities = capabilities();
    let operations = capabilities["operations"]
        .as_array()
        .expect("capabilities list operations");
    for operation in operations {
        let kind = operation["kind"].as_str().unwrap();
        let operation_rows = by_operation
            .get(kind)
            .unwrap_or_else(|| panic!("support matrix has no rows for operation `{kind}`"));

        let combos = operation["operations"]
            .as_array()
            .expect("operation lists supported boolean operations");
        if combos.is_empty() {
            assert!(
                operation_rows.iter().any(|row| {
                    row["option"].as_str() == Some("operation")
                        && row["option_value"].as_str() == Some("none")
                }),
                "finish operation `{kind}` needs an explicit `operation: none` row"
            );
        } else {
            for combo in combos {
                let combo = combo.as_str().unwrap();
                assert!(
                    operation_rows.iter().any(|row| {
                        row["option"].as_str() == Some("operation")
                            && row["option_value"].as_str() == Some(combo)
                    }),
                    "operation `{kind}` needs a row for operation `{combo}`"
                );
            }
        }

        let operation_schema = operation_schema_by_kind
            .get(kind)
            .unwrap_or_else(|| panic!("generated schema missing operation `{kind}`"));
        let param_schemas = operation_schema["properties"]["params"]["properties"]
            .as_object()
            .expect("operation schema has params properties");
        for param in operation["params"]
            .as_array()
            .expect("operation lists params")
        {
            let name = param["name"].as_str().unwrap();
            let param_rows: Vec<&&Value> = operation_rows
                .iter()
                .filter(|row| row["option"].as_str() == Some(name))
                .collect();
            assert!(
                !param_rows.is_empty(),
                "operation `{kind}` needs a support-matrix row for param `{name}`"
            );
            let param_schema = param_schemas
                .get(name)
                .unwrap_or_else(|| panic!("schema missing param `{kind}.{name}`"));
            if let Some(values) = param_schema["enum"].as_array() {
                for value in values {
                    let value = value.as_str().unwrap();
                    assert!(
                        param_rows
                            .iter()
                            .any(|row| row["option_value"].as_str() == Some(value)),
                        "operation `{kind}` param `{name}` needs a row for option value `{value}`"
                    );
                }
            } else if param_schema["x-cadpad-type"].as_str() == Some("Bool") {
                for value in [true, false] {
                    assert!(
                        param_rows
                            .iter()
                            .any(|row| row["option_value"].as_bool() == Some(value)),
                        "operation `{kind}` bool param `{name}` needs rows for true and false"
                    );
                }
            }
        }
    }

    // Nested schema variants: profiles, paths and loft section options.
    let profile_kinds: BTreeSet<&str> = schema["$defs"]["profile"]["oneOf"]
        .as_array()
        .expect("schema defines profile variants")
        .iter()
        .filter_map(|variant| variant["properties"]["kind"]["const"].as_str())
        .collect();
    assert!(!profile_kinds.is_empty());
    for kind in profile_kinds {
        assert!(
            rows.iter().any(|row| {
                row["option"].as_str() == Some("profile_kind")
                    && row["option_value"].as_str() == Some(kind)
            }),
            "support matrix needs a row for profile kind `{kind}`"
        );
    }

    let mut path_kinds = BTreeSet::new();
    for variant in schema["$defs"]["path"]["oneOf"]
        .as_array()
        .expect("schema defines path variants")
    {
        if let Some(kind) = variant["properties"]["kind"]["const"].as_str() {
            path_kinds.insert(kind.to_owned());
        } else if variant["type"].as_str() == Some("array") {
            path_kinds.insert("legacy".to_owned());
        }
    }
    assert!(!path_kinds.is_empty());
    for kind in &path_kinds {
        assert!(
            rows.iter().any(|row| {
                row["option"].as_str() == Some("path_kind")
                    && row["option_value"].as_str() == Some(kind.as_str())
            }),
            "support matrix needs a row for path kind `{kind}`"
        );
    }

    let section_properties =
        operation_schema_by_kind["loft"]["properties"]["params"]["properties"]["sections"]["items"]
            ["properties"]
            .as_object()
            .expect("loft sections schema has item properties");
    for key in section_properties.keys() {
        let option = format!("sections.{key}");
        assert!(
            rows.iter()
                .any(|row| row["operation"].as_str() == Some("loft")
                    && row["option"].as_str() == Some(option.as_str())),
            "support matrix needs a loft row for nested option `{option}`"
        );
    }
    for alignment in section_properties["alignment"]["enum"]
        .as_array()
        .expect("loft section alignment enum")
    {
        let alignment = alignment.as_str().unwrap();
        assert!(
            rows.iter().any(|row| {
                row["operation"].as_str() == Some("loft")
                    && row["option"].as_str() == Some("sections.alignment")
                    && row["option_value"].as_str() == Some(alignment)
            }),
            "support matrix needs a loft row for section alignment `{alignment}`"
        );
    }

    // Generated and imported inputs are explicit.
    assert!(
        rows.iter()
            .any(|row| row["input_kind"].as_str() == Some("generated")),
        "support matrix must include a generated input row"
    );
    assert!(
        rows.iter()
            .any(|row| row["input_kind"].as_str() == Some("imported")),
        "support matrix must include an imported input row"
    );

    // Open questions named by D4/cards are rows, and extension dispositions stay explicit.
    let question_ids: BTreeSet<&str> = rows
        .iter()
        .filter_map(|row| row["question_id"].as_str())
        .collect();
    for required in [
        "B2",
        "A-A",
        "SE2",
        "SE3",
        "OE2",
        "C4",
        "STEP_SCHEMA",
        "MIRRORS",
        "S4",
        "VARIABLE_RADIUS",
    ] {
        assert!(
            question_ids.contains(required),
            "support matrix missing open-question row `{required}`"
        );
    }
    let variable_radius = rows
        .iter()
        .find(|row| row["question_id"].as_str() == Some("VARIABLE_RADIUS"))
        .unwrap();
    assert_eq!(variable_radius["disposition"].as_str(), Some("extension"));
    assert!(
        rows.iter()
            .any(|row| row["disposition"].as_str() == Some("extension")),
        "support matrix must mark extension rows explicitly"
    );
}
