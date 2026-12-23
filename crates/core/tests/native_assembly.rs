//! Native assembly behaviour for H02–H08: project-relative links and pinned
//! revisions, nested assemblies, shared instances versus independent variants,
//! the placement solver report, parts lists and exchange metadata.
//!
//! Register this file in `crates/core/tests/main.rs` (`mod native_assembly;`):
//! the crate builds its integration tests as one binary (`autotests = false`).
use cadpad_core::native::component::{
    UsedBy, UsedByFile, component_sources, part_definition, used_by,
};
use cadpad_core::native::project::{build_params, starter_inputs};
use cadpad_core::native::publication::{exchange_metadata, parts_list};
use cadpad_core::native::{Document, Edit, Session};
use cadpad_core::{Inputs, portable::bytes_hash};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/procedural/assembly")
}

/// Every `.cadpad` fixture loaded as one project-relative source map, the way
/// a workspace presents linked files to the compiler.
fn fixture_sources() -> BTreeMap<String, String> {
    let root = fixture_root();
    let mut sources = BTreeMap::new();
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("cadpad") {
            continue;
        }
        sources.insert(
            entry.file_name().to_string_lossy().to_string(),
            std::fs::read_to_string(&path).unwrap(),
        );
    }
    assert!(sources.len() >= 9, "assembly fixtures are missing");
    sources
}

fn inputs(entry: &str, files: &BTreeMap<String, String>) -> Inputs {
    let mut inputs = starter_inputs("Assembly").unwrap();
    inputs.files.clear();
    for (name, text) in files {
        inputs.files.insert(name.clone(), text.clone());
    }
    inputs.entry_point = entry.into();
    inputs.parameters = json!({});
    inputs
}

fn plan(entry: &str, files: &BTreeMap<String, String>) -> Value {
    build_params(&inputs(entry, files))
        .unwrap_or_else(|error| panic!("{entry} failed to build: {error:?}"))
        .expect("native plan")
        .get("plan")
        .cloned()
        .expect("plan")
}

fn occurrence<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|occurrence| occurrence["id"] == id)
        .unwrap_or_else(|| panic!("missing occurrence {id}"))
}

fn position(plan: &Value, id: &str) -> Vec<f64> {
    occurrence(plan, id)["position"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .collect()
}

fn part_key(plan: &Value, id: &str) -> String {
    plan["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["id"] == id)
        .unwrap_or_else(|| panic!("missing part {id}"))["key"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// H02/H08 fixture hygiene: every digest recorded in the assembly manifest
/// still matches the file bytes, and the pinned link pins the leaf bytes.
#[test]
fn native_assembly_manifest_digests_match_fixture_bytes() {
    let root = fixture_root();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    let fixtures = manifest["fixtures"].as_array().unwrap();
    assert!(
        fixtures.len() >= 9,
        "expected the full assembly fixture set"
    );
    let leaf = bytes_hash(&std::fs::read(root.join("nested_leaf.cadpad")).unwrap());
    for fixture in fixtures {
        let file = fixture["file"].as_str().unwrap();
        let bytes = std::fs::read(root.join(file)).unwrap();
        assert_eq!(
            fixture["sha256"].as_str().unwrap(),
            bytes_hash(&bytes),
            "{file} digest drifted from manifest.json"
        );
    }
    let pinned: Value =
        serde_json::from_slice(&std::fs::read(root.join("pinned_link.cadpad")).unwrap()).unwrap();
    let link = &pinned["parts"][0]["link"];
    assert_eq!(link["digest"], leaf.as_str());
    assert_eq!(link["revision"], leaf.as_str());
}

/// H02/H03/H05 — the linked rotor seats on the grounded shaft: links resolve
/// project-relative part entries, the solver reports grounded anchors,
/// residuals and degrees of freedom, and the saved positions follow the mates.
#[test]
fn native_assembly_linked_rotor_seats_on_grounded_shaft() {
    let sources = fixture_sources();
    let rotor_on_shaft = plan("rotor_to_shaft.cadpad", &sources);
    assert_eq!(position(&rotor_on_shaft, "occ:shaft"), vec![0.0, 0.0, 0.0]);
    assert_eq!(position(&rotor_on_shaft, "occ:rotor"), vec![0.0, 0.0, 10.0]);
    let assembly = &rotor_on_shaft["assembly"];
    assert_eq!(assembly["grounded"], json!(["occ:shaft"]));
    assert_eq!(assembly["conflicts"], json!([]));
    assert_eq!(assembly["redundant"], json!([]));
    assert_eq!(assembly["degrees_of_freedom"], 0);
    assert_eq!(assembly["motion_gated"], true);
    assert_eq!(assembly["preserved_last_valid_pose"], false);
    assert!(assembly["residual_max_mm"].as_f64().unwrap() <= 1e-9);
    assert!(assembly["residual_max_deg"].as_f64().unwrap() <= 1e-9);
    assert_eq!(
        assembly["solve_order"],
        json!(["mate:m:concentric", "mate:m:flush", "constraint:c:seat"])
    );
    // A linked part's key covers the link as well, so it never masquerades as
    // the standalone definition from the source file.
    assert_ne!(
        part_key(&rotor_on_shaft, "part:rotor"),
        part_key(&plan("rotor.cadpad", &sources), "part:rotor")
    );
}

/// H02 — nested assemblies, stable IDs, renames, moves, duplicate names and
/// cycles all resolve or fail closed with a named cause.
#[test]
fn native_assembly_links_resolve_nested_entries_and_fail_closed() {
    let sources = fixture_sources();

    let nested = plan("nested_top.cadpad", &sources);
    let ids: Vec<&str> = nested["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|occurrence| occurrence["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "occ:bank/occ:first/occ:block",
            "occ:bank/occ:second/occ:block",
            "occ:peg"
        ]
    );
    let names: Vec<&str> = nested["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|occurrence| occurrence["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["bank/first/block", "bank/second/block", "peg"]);
    assert_eq!(
        position(&nested, "occ:bank/occ:first/occ:block"),
        vec![0.0, 0.0, 100.0]
    );
    assert_eq!(
        position(&nested, "occ:bank/occ:second/occ:block"),
        vec![20.0, 0.0, 100.0]
    );
    assert_eq!(position(&nested, "occ:peg"), vec![60.0, 0.0, 0.0]);
    assert_eq!(part_key(&nested, "part:bank/part:row/part:block").len(), 64);

    // Pinned link: unchanged bytes build, changed bytes fail closed with a
    // relink action instead of silently using a different revision.
    plan("pinned_link.cadpad", &sources);
    let mut changed = sources.clone();
    changed.insert(
        "nested_leaf.cadpad".into(),
        sources["nested_leaf.cadpad"].replace("\"value\": 10", "\"value\": 11"),
    );
    let error = build_params(&inputs("pinned_link.cadpad", &changed)).unwrap_err();
    assert_eq!(error.code(), "REVISION_CONFLICT");
    let cadpad_core::Error::Domain { details, .. } = &error else {
        panic!("expected a domain error, got {error:?}");
    };
    assert_eq!(details["safe_action"], "relink", "{details}");

    // Missing or moved linked file.
    let mut moved = sources.clone();
    moved.remove("nested_leaf.cadpad");
    let error = build_params(&inputs("nested_mid.cadpad", &moved)).unwrap_err();
    assert_eq!(error.code(), "UNKNOWN_REFERENCE");
    let mut relocated = sources.clone();
    relocated.insert(
        "nested_mid.cadpad".into(),
        sources["nested_mid.cadpad"].replace(
            "\"path\": \"nested_leaf.cadpad\"",
            "\"path\": \"components/nested_leaf.cadpad\"",
        ),
    );
    let error = build_params(&inputs("nested_mid.cadpad", &relocated)).unwrap_err();
    assert_eq!(error.code(), "UNKNOWN_REFERENCE");

    // Renamed definition in the source file.
    let mut renamed = sources.clone();
    renamed.insert(
        "shaft.cadpad".into(),
        sources["shaft.cadpad"].replace("\"part:shaft\"", "\"part:axle\""),
    );
    let error = build_params(&inputs("rotor_to_shaft.cadpad", &renamed)).unwrap_err();
    assert_eq!(error.code(), "UNKNOWN_REFERENCE");

    // Circular nesting: the leaf links back to the row that links it.
    let mut cycle = sources.clone();
    cycle.insert(
        "nested_leaf.cadpad".into(),
        sources["nested_leaf.cadpad"].replacen(
            "\"parts\": [\n",
            "\"parts\": [\n    {\"id\":\"part:up\",\"name\":\"up\",\"link\":{\"path\":\"nested_mid.cadpad\"}},\n",
            1,
        ),
    );
    let error = build_params(&inputs("nested_top.cadpad", &cycle)).unwrap_err();
    assert_eq!(error.code(), "CYCLIC_REFERENCE", "{error:?}");

    // Duplicate occurrence names and duplicate occurrence IDs are refused
    // before a second whole-file instance could expand to the same names.
    let mut duplicate_name = sources.clone();
    duplicate_name.insert(
        "nested_top.cadpad".into(),
        sources["nested_top.cadpad"].replacen(
            "\"occurrences\": [\n",
            "\"occurrences\": [\n    {\"id\":\"occ:bank_copy\",\"name\":\"bank\",\"part\":\"part:bank\"},\n",
            1,
        ),
    );
    let error = build_params(&inputs("nested_top.cadpad", &duplicate_name)).unwrap_err();
    assert_eq!(error.code(), "DUPLICATE_NAME", "{error:?}");
    let mut duplicate_id = sources.clone();
    duplicate_id.insert(
        "nested_top.cadpad".into(),
        sources["nested_top.cadpad"].replacen(
            "\"occurrences\": [\n",
            "\"occurrences\": [\n    {\"id\":\"occ:peg\",\"name\":\"peg_copy\",\"part\":\"part:peg\"},\n",
            1,
        ),
    );
    let error = build_params(&inputs("nested_top.cadpad", &duplicate_id)).unwrap_err();
    assert_eq!(error.code(), "DUPLICATE_ID", "{error:?}");
}

/// H04 — edit-all stays one shared part and cache key, while an independent
/// copy or an explicit parameter override becomes its own variant key.
#[test]
fn native_assembly_edit_all_and_make_independent_keep_separate_keys() {
    let sources = fixture_sources();
    let before = plan("variants.cadpad", &sources);
    assert_eq!(position(&before, "occ:left"), vec![0.0, 0.0, 0.0]);
    assert_eq!(position(&before, "occ:right"), vec![30.0, 0.0, 0.0]);
    assert_eq!(position(&before, "occ:tall"), vec![60.0, 0.0, 0.0]);
    // Two occurrences of one definition: one plan part, one geometry key.
    assert_eq!(occurrence(&before, "occ:left")["part"], "part:spacer");
    assert_eq!(occurrence(&before, "occ:right")["part"], "part:spacer");
    let shared_key = part_key(&before, "part:spacer");
    let variant_key = part_key(&before, "part:spacer_tall");
    assert_ne!(shared_key, variant_key);

    let document = Document::parse(sources["variants.cadpad"].as_bytes()).unwrap();
    let mut session = Session::new(document).unwrap();

    // Variant parameter edit: only the overridden part changes key.
    let preview = session
        .commit(
            session.revision(),
            Edit::SetPartParameter {
                part: "part:spacer_tall".into(),
                parameter: "height".into(),
                value: Some(json!(18)),
            },
        )
        .unwrap();
    let edited = serde_json::to_value(&preview.compiled.plan).unwrap();
    assert_eq!(part_key(&edited, "part:spacer"), shared_key);
    assert_ne!(part_key(&edited, "part:spacer_tall"), variant_key);
    assert_eq!(
        edited["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["id"] == "part:spacer_tall")
            .unwrap()["features"][0]["params"]["height"],
        json!(18.0)
    );

    // Make independent: one occurrence gets its own local copy, the other two
    // keep the shared definition and its key.
    let preview = session
        .commit(
            session.revision(),
            Edit::MakeIndependent {
                occurrence: "occ:right".into(),
                new_part: "part:spacer_right".into(),
                new_name: "spacer_right".into(),
            },
        )
        .unwrap();
    let independent = serde_json::to_value(&preview.compiled.plan).unwrap();
    assert_eq!(
        occurrence(&independent, "occ:right")["part"],
        "part:spacer_right"
    );
    assert_eq!(occurrence(&independent, "occ:left")["part"], "part:spacer");
    assert_eq!(part_key(&independent, "part:spacer"), shared_key);
    assert_ne!(
        part_key(&independent, "part:spacer_right"),
        part_key(&independent, "part:spacer_tall")
    );
    assert_eq!(independent["parts"].as_array().unwrap().len(), 3);
    // The copy keeps its own values: a later model-wide change misses it, and
    // its own change misses the others.
    let copy_key = part_key(&independent, "part:spacer_right");
    let preview = session
        .commit(
            session.revision(),
            Edit::SetParameter {
                name: "height".into(),
                value: serde_json::from_value(json!(9)).unwrap(),
            },
        )
        .unwrap();
    let model_wide = serde_json::to_value(&preview.compiled.plan).unwrap();
    assert_eq!(part_key(&model_wide, "part:spacer_right"), copy_key);
    let changed_key = part_key(&model_wide, "part:spacer");
    assert_ne!(changed_key, shared_key);
    let preview = session
        .commit(
            session.revision(),
            Edit::SetPartParameter {
                part: "part:spacer_right".into(),
                parameter: "height".into(),
                value: Some(json!(3)),
            },
        )
        .unwrap();
    let own = serde_json::to_value(&preview.compiled.plan).unwrap();
    assert_ne!(part_key(&own, "part:spacer_right"), copy_key);
    assert_eq!(part_key(&own, "part:spacer"), changed_key);
    // Making the now-single instance independent again is a no-op, not an error.
    let preview = session
        .commit(
            session.revision(),
            Edit::MakeIndependent {
                occurrence: "occ:left".into(),
                new_part: "part:spacer_left".into(),
                new_name: "spacer_left".into(),
            },
        )
        .unwrap();
    assert!(
        preview
            .changes
            .iter()
            .any(|change| change.starts_with("occurrence:already_independent")),
        "{:?}",
        preview.changes
    );
    assert!(!session.can_redo());

    // A linked definition is edited by editing its source, so making it
    // independent fails with a plain next action instead of copying a link.
    let linked = Document::parse(sources["rotor_to_shaft.cadpad"].as_bytes()).unwrap();
    let mut linked_session = Session::new(linked).unwrap();
    let error = linked_session
        .commit(
            linked_session.revision(),
            Edit::MakeIndependent {
                occurrence: "occ:rotor".into(),
                new_part: "part:rotor_local".into(),
                new_name: "rotor local".into(),
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_OPERATION");
}

/// H05/H06 — a driver that overrides another is a reported conflict, the last
/// valid poses are kept, and the compile is reproducible.
#[test]
fn native_assembly_solver_conflict_keeps_last_valid_pose_and_is_reproducible() {
    let value = json!({
        "schema":"cadpad.native/1","version":1,"name":"Conflicting seat","units":"mm",
        "parts":[{
            "id":"part:block","name":"block",
            "features":[{"id":"feat:block","kind":"box","params":{"size":[10,10,10]}}]
        }],
        "occurrences":[
            {"id":"occ:shaft","name":"shaft","part":"part:block"},
            {"id":"occ:rotor","name":"rotor","part":"part:block","position":[5,0,4]}
        ],
        "mates":[{"id":"m:flush","kind":"coincident","moving":"occ:rotor","fixed":"occ:shaft","offset_mm":2,"axis":[0,0,1]}],
        "constraints":[{"id":"c:gap","kind":"distance","target_a":"occ:rotor","target_b":"occ:shaft","value":30}],
        "outputs":[{"id":"out:main","occurrences":["occ:shaft","occ:rotor"]}]
    });
    let document = Document::from_value(value).unwrap();
    let compiled = document.compile().unwrap();
    let assembly = compiled.plan.assembly.clone().expect("assembly report");
    assert_eq!(assembly["conflicts"], json!(["m:flush"]));
    assert_eq!(assembly["preserved_last_valid_pose"], true);
    assert_eq!(assembly["motion_gated"], true);
    // The authored pose survives because the broken solve was rolled back.
    let rotor = compiled
        .plan
        .occurrences
        .iter()
        .find(|occurrence| occurrence.id == "occ:rotor")
        .unwrap();
    assert_eq!(rotor.position, [5.0, 0.0, 4.0]);
    assert_eq!(
        assembly["solve_order"],
        json!(["mate:m:flush", "constraint:c:gap"])
    );
    // Same document, same report: the solve order and residuals are stable.
    assert_eq!(
        serde_json::to_string(&document.compile().unwrap().plan.assembly).unwrap(),
        serde_json::to_string(&compiled.plan.assembly).unwrap()
    );
}

/// H07/H08 — parts lists separate shared instances from independent copies and
/// exchange metadata states plainly what STEP and STL carry.
#[test]
fn native_assembly_parts_list_and_exchange_metadata_state_what_is_shared() {
    let published = json!({
        "units":"mm",
        "parts":[
            {"instance_id":"tall/body","name":"tall/body","volume":960.0,"mass_kg":0.002592,
             "accuracy":"exact","units":"mm","visible":true,"position":[60.0,0.0,0.0],
             "material":"aluminium","native":{"part":"part:spacer_tall","occurrence":"occ:tall"}},
            {"instance_id":"left/body","name":"left/body","volume":480.0,"mass_kg":0.001296,
             "accuracy":"exact","units":"mm","visible":true,"position":[0.0,0.0,0.0],
             "material":"aluminium","native":{"part":"part:spacer","occurrence":"occ:left"}},
            {"instance_id":"right/body","name":"right/body","volume":480.0,"mass_kg":0.001296,
             "accuracy":"exact","units":"mm","visible":true,"position":[30.0,0.0,0.0],
             "material":"aluminium","native":{"part":"part:spacer","occurrence":"occ:right"}}
        ]
    });
    let rows = parts_list(&published);
    assert_eq!(rows.len(), 3);
    let ids: Vec<&str> = rows
        .iter()
        .map(|row| row["instance_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["left/body", "right/body", "tall/body"]);
    for row in &rows {
        let shared = row["part_id"] == "part:spacer";
        assert_eq!(
            row["kind"],
            json!(if shared { "shared" } else { "independent" })
        );
        assert_eq!(row["shared_instances"], json!(if shared { 2 } else { 1 }));
        assert_eq!(row["accuracy"], "exact");
        assert_eq!(row["units"], "mm");
    }
    assert_eq!(rows[0]["occurrence_id"], "occ:left");
    assert_eq!(rows[2]["definition_id"], "part:spacer_tall");
    assert!(rows[0]["volume_mm3"].as_f64().unwrap() > 0.0);
    assert!(rows[0]["mass_kg"].as_f64().unwrap() > 0.0);

    let step = exchange_metadata("STEP");
    assert_eq!(step["representation"], "exact_brep");
    assert_eq!(step["flattened_mesh"], false);
    assert_eq!(step["preserves_placement"], true);
    assert_eq!(step["preserves_occurrence_names"], true);
    assert_eq!(step["units"], "mm");
    let step_unsupported = step["unsupported_metadata"].as_array().unwrap();
    for expected in ["mates", "joints", "constraints", "motion"] {
        assert!(
            step_unsupported.iter().any(|value| value == expected),
            "STEP metadata must name {expected} as unsupported"
        );
    }
    let stl = exchange_metadata("stl");
    assert_eq!(stl["representation"], "flattened_mesh");
    assert_eq!(stl["flattened_mesh"], true);
    assert_eq!(stl["preserves_occurrence_names"], false);
    assert!(
        stl["plain_language"]
            .as_str()
            .unwrap()
            .contains("Flattened triangle mesh")
    );
    let stl_unsupported = stl["unsupported_metadata"].as_array().unwrap();
    for expected in ["brep_topology", "named_assemblies", "mates"] {
        assert!(
            stl_unsupported.iter().any(|value| value == expected),
            "STL metadata must name {expected} as unsupported"
        );
    }
}

#[test]
fn the_worker_plan_omits_only_unplaced_linked_parts() {
    let part = |id: &str| {
        json!({"id": id, "name": id, "features": [
            {"id": "feat:box", "kind": "box", "params": {"size": [1, 1, 1]}}
        ]})
    };
    let library = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Library", "units": "mm",
        "parts": [part("part:used"), part("part:hidden"), part("part:spare")],
        "occurrences": [
            {"id": "occ:used", "name": "used", "part": "part:used"},
            {"id": "occ:hidden", "name": "hidden", "part": "part:hidden", "visible": false}
        ]
    });
    let entry = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Entry", "units": "mm",
        "parts": [{"id": "part:lib", "name": "lib", "link": {"path": "library.cadpad"}}, part("part:own")],
        "occurrences": [{"id": "occ:lib", "name": "lib", "part": "part:lib"}]
    });
    let files = BTreeMap::from([
        ("library.cadpad".to_owned(), library.to_string()),
        ("entry.cadpad".to_owned(), entry.to_string()),
    ]);
    let plan = plan("entry.cadpad", &files);
    let mut ids: Vec<&str> = plan["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["part:lib/part:hidden", "part:lib/part:used", "part:own"]
    );
}

fn linked_document(parts: Value, occurrences: Value) -> String {
    json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Linked", "units": "mm",
        "parts": parts, "occurrences": occurrences
    })
    .to_string()
}

fn definitions(
    entry: &str,
    files: &BTreeMap<String, String>,
) -> BTreeMap<String, (String, String)> {
    let document = Document::parse(files[entry].as_bytes()).unwrap();
    let inputs = inputs(entry, files);
    plan(entry, files)["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|occurrence| {
            let part = occurrence["part"].as_str().unwrap();
            (
                occurrence["id"].as_str().unwrap().to_owned(),
                part_definition(&document, entry, &inputs, part)
                    .unwrap_or_else(|| panic!("no definition for {part}")),
            )
        })
        .collect()
}

#[test]
fn component_sources_follow_single_whole_nested_and_patterned_links() {
    let pin = |id: &str| {
        json!({"id": id, "name": "pin", "features": [
            {"id": "feat:body", "kind": "box", "params": {"size": [2, 2, 4]}}
        ]})
    };
    let files = BTreeMap::from([
        (
            "parts/pin.cadpad".to_owned(),
            linked_document(
                json!([pin("part:pin")]),
                json!([{"id": "occ:pin", "name": "pin", "part": "part:pin",
                    "pattern": {"kind": "linear", "count": 2, "step": [5, 0, 0]}}]),
            ),
        ),
        (
            "row.cadpad".to_owned(),
            linked_document(
                json!([{"id": "part:pins", "name": "pins", "link": {"path": "parts/pin.cadpad"}}]),
                json!([{"id": "occ:pins", "name": "pins", "part": "part:pins"}]),
            ),
        ),
        (
            "alias.cadpad".to_owned(),
            linked_document(
                json!([{"id": "part:alias", "name": "alias",
                    "link": {"path": "parts/pin.cadpad", "part": "part:pin"}}]),
                json!([{"id": "occ:alias", "name": "alias", "part": "part:alias"}]),
            ),
        ),
        (
            "top.cadpad".to_owned(),
            linked_document(
                json!([
                    {"id": "part:row", "name": "row", "link": {"path": "row.cadpad"}},
                    {"id": "part:one", "name": "one",
                     "link": {"path": "alias.cadpad", "part": "part:alias"}},
                    pin("part:local")
                ]),
                json!([
                    {"id": "occ:row", "name": "row", "part": "part:row",
                     "pattern": {"kind": "linear", "count": 2, "step": [0, 20, 0]}},
                    {"id": "occ:one", "name": "one", "part": "part:one", "position": [0, 0, 30]},
                    {"id": "occ:local", "name": "local", "part": "part:local", "position": [0, 0, 60]}
                ]),
            ),
        ),
    ]);
    let found = definitions("top.cadpad", &files);
    let pin_source = ("parts/pin.cadpad".to_owned(), "part:pin".to_owned());
    // Two patterned rows of two patterned pins, one single-part link through
    // another file's link and one local part.
    assert_eq!(found.len(), 6, "{found:?}");
    for (occurrence, source) in &found {
        if occurrence == "occ:local" {
            assert_eq!(source.0, "top.cadpad");
        } else {
            assert_eq!(source, &pin_source, "{occurrence}");
        }
    }
    let document = Document::parse(files["top.cadpad"].as_bytes()).unwrap();
    let sources = component_sources(
        &document,
        "top.cadpad",
        &inputs("top.cadpad", &files),
        [
            "part:local",
            "part:one",
            "part:row/part:pins/part:pin",
            "part:row",
        ],
    );
    assert_eq!(
        sources.keys().map(String::as_str).collect::<Vec<_>>(),
        ["part:one", "part:row/part:pins/part:pin"]
    );
    assert!(sources.values().all(|source| source.path == pin_source.0
        && source.part == pin_source.1
        && source.feature.is_none()));
}

#[test]
fn component_sources_are_omitted_for_missing_files_and_cycles() {
    let link = |target: &str| {
        linked_document(
            json!([{"id": "part:x", "name": "x", "link": {"path": target, "part": "part:x"}}]),
            json!([{"id": "occ:x", "name": "x", "part": "part:x"}]),
        )
    };
    let files = BTreeMap::from([
        ("a.cadpad".to_owned(), link("b.cadpad")),
        ("b.cadpad".to_owned(), link("a.cadpad")),
        ("lost.cadpad".to_owned(), link("gone.cadpad")),
    ]);
    for entry in ["a.cadpad", "lost.cadpad"] {
        let document = Document::parse(files[entry].as_bytes()).unwrap();
        let inputs = inputs(entry, &files);
        for id in ["part:x", "part:unknown", "part:x/part:x"] {
            assert_eq!(part_definition(&document, entry, &inputs, id), None);
        }
    }
}

fn links_document(links: &[(&str, Value)]) -> String {
    let mut parts = Vec::new();
    let mut occurrences = Vec::new();
    for (name, link) in links {
        let part = format!("part:{name}");
        parts.push(if link.is_null() {
            json!({"id": part, "name": name, "features": [
                {"id": "feat:body", "kind": "box", "params": {"size": [2, 2, 4]}}
            ]})
        } else {
            json!({"id": part, "name": name, "link": link})
        });
        occurrences.push(json!({"id": format!("occ:{name}"), "name": name, "part": part}));
    }
    linked_document(json!(parts), json!(occurrences))
}

#[test]
fn used_by_names_direct_and_transitive_users_and_broken_pins() {
    let pin = links_document(&[("pin", Value::Null)]);
    let digest = bytes_hash(pin.as_bytes());
    let revision = Document::parse(pin.as_bytes()).unwrap().digest().unwrap();
    let plain = json!({"path": "pin.cadpad", "part": "part:pin"});
    let mut files = BTreeMap::from([
        ("pin.cadpad".to_owned(), pin.clone()),
        (
            "mid.cadpad".to_owned(),
            links_document(&[("own", Value::Null), ("linked", plain.clone())]),
        ),
        // Only one part of `mid` comes from the pin.
        (
            "uses_own.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "mid.cadpad", "part": "part:own"}))]),
        ),
        (
            "uses_linked.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "mid.cadpad", "part": "part:linked"}))]),
        ),
        (
            "uses_whole.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "mid.cadpad"}))]),
        ),
        (
            "digest.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "pin.cadpad", "digest": digest}))]),
        ),
        (
            "revision.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "pin.cadpad", "revision": revision}))]),
        ),
        (
            "above_pin.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "digest.cadpad"}))]),
        ),
        (
            "loop_a.cadpad".to_owned(),
            links_document(&[("a", plain), ("b", json!({"path": "loop_b.cadpad"}))]),
        ),
        (
            "loop_b.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "loop_a.cadpad"}))]),
        ),
        (
            "unrelated.cadpad".to_owned(),
            links_document(&[("a", json!({"path": "gone.cadpad"}))]),
        ),
        ("invalid.cadpad".to_owned(), "{".to_owned()),
    ]);
    let users = |files: &BTreeMap<String, String>| {
        used_by("pin.cadpad", files)
            .into_iter()
            .map(|user| (user.path, user.direct, user.pinned, user.pin_breaks))
            .collect::<Vec<_>>()
    };
    let expected = |broken: bool| {
        [
            ("above_pin", false, true, broken),
            ("digest", true, true, broken),
            ("loop_a", true, false, false),
            ("loop_b", false, false, false),
            ("mid", true, false, false),
            ("revision", true, true, broken),
            ("uses_linked", false, false, false),
            ("uses_whole", false, false, false),
        ]
        .map(|(name, direct, pinned, breaks)| (format!("{name}.cadpad"), direct, pinned, breaks))
        .to_vec()
    };
    assert_eq!(users(&files), expected(false));
    files.insert(
        "pin.cadpad".to_owned(),
        pin.replace("\"size\":[2,2,4]", "\"size\":[2,2,9]"),
    );
    assert_ne!(files["pin.cadpad"], pin);
    assert_eq!(users(&files), expected(true));
    assert!(used_by("unrelated.cadpad", &files).is_empty());
    assert!(UsedBy::summarize(Vec::new()).is_none());

    let many = (0..25)
        .map(|index| UsedByFile {
            path: format!("{index:02}.cadpad"),
            direct: true,
            pinned: index == 24,
            pin_breaks: index == 24,
        })
        .collect();
    let bounded = UsedBy::summarize(many).unwrap();
    assert_eq!((bounded.total, bounded.files.len()), (25, 20));
    assert_eq!(bounded.files.last().unwrap().path, "24.cadpad");
    assert!(bounded.note.unwrap().contains("until they are relinked"));
}
