//! X1.9 STEP corpus harness.
//!
//! Runs the checked-in STEP corpus in `fixtures/kernel/corpus/` through the
//! pure-Rust candidate reader/writer stack (`step`, `step_units`,
//! `step_geometry`, `step_topology`, `step_heal`, `step_assembly`) and asserts
//! the recorded outcomes in `manifest.json` (parse metadata, topology,
//! validation, healing, solid/face counts, volume/bounds, names, colours and
//! hierarchy). Runtime in milliseconds is printed for each file.
//!
//! The four generated fixtures (box, plate-with-hole, cylinder, assembly) are
//! written by `step_roundtrip`/`step_writer` with a fixed header timestamp, so
//! `step_corpus_generated_fixtures_are_reproducible` can regenerate the exact
//! bytes and compare them with the checked-in files.
//!
//! Optional OCCT baseline: set `CADPAD_CORPUS_OCCT=1` to import every corpus
//! file through the OCCT worker via `Core` and print/compare the baseline
//! recorded under `occt` in the manifest. Without the env var the baseline
//! test is skipped; absence of a worker is reported honestly, never treated as
//! a pass.
use cadpad_core::native::step;
use cadpad_core::native::step_assembly::{RgbColor, RigidTransform, StepAssembly};
use cadpad_core::native::step_heal;
use cadpad_core::native::step_roundtrip::{
    AssemblyOccurrence, AssemblyProduct, PartGeometry, RoundTripAssembly,
};
use cadpad_core::native::step_topology::{self, Topology};
use cadpad_core::native::step_units::StepMetadata;
use cadpad_core::native::step_writer::StepHeader;
use cadpad_core::worker::WorkerConfig;
use cadpad_core::{Core, JobState};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CORPUS_TIMESTAMP: &str = "2026-12-15T00:00:00";

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel/corpus")
}

fn manifest_path() -> PathBuf {
    corpus_root().join("manifest.json")
}

fn header(file_name: &str) -> StepHeader {
    StepHeader::new(CORPUS_TIMESTAMP).with_file_name(file_name)
}

// ---------------------------------------------------------------------------
// Generated fixtures (deterministic writer output)
// ---------------------------------------------------------------------------

fn corpus_assembly() -> RoundTripAssembly {
    let mut assembly = RoundTripAssembly::new();
    let root = assembly.add_product(AssemblyProduct::assembly("corpus assembly"));
    let block = assembly.add_product(
        AssemblyProduct::part(
            "corpus block",
            PartGeometry::Box {
                min: [0.0, 0.0, 0.0],
                max: [40.0, 20.0, 10.0],
            },
        )
        .with_color(RgbColor::new(0.8, 0.2, 0.1)),
    );
    let pin = assembly.add_product(
        AssemblyProduct::part(
            "corpus pin",
            PartGeometry::Cylinder {
                center: [0.0, 0.0],
                z_min: 0.0,
                height: 12.0,
                radius: 4.0,
            },
        )
        .with_color(RgbColor::new(0.1, 0.3, 0.8)),
    );
    assembly.add_occurrence(AssemblyOccurrence::new(
        "1",
        "block instance",
        root,
        block,
        RigidTransform::from_translation([0.0, 0.0, 0.0]),
    ));
    assembly.add_occurrence(
        AssemblyOccurrence::new(
            "2",
            "pin instance",
            root,
            pin,
            RigidTransform::from_translation([20.0, 10.0, 10.0]),
        )
        .with_color(RgbColor::new(0.2, 0.8, 0.3)),
    );
    assembly
}

/// Generated fixture bytes keyed by the checked-in file name.
fn generated_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let box_geometry = PartGeometry::Box {
        min: [0.0, 0.0, 0.0],
        max: [100.0, 60.0, 5.0],
    };
    let plate_geometry = PartGeometry::PlateWithHole {
        min: [0.0, 0.0, 0.0],
        max: [100.0, 60.0, 5.0],
        hole_center: [50.0, 30.0],
        hole_radius: 5.0,
    };
    let cylinder_geometry = PartGeometry::Cylinder {
        center: [20.0, 10.0],
        z_min: 2.0,
        height: 12.0,
        radius: 4.0,
    };
    let assembly = corpus_assembly();
    vec![
        (
            "box.step",
            cadpad_core::native::step_roundtrip::write_geometry(
                "box",
                &box_geometry,
                &header("box.step"),
            )
            .expect("write box")
            .into_bytes(),
        ),
        (
            "plate_with_hole.step",
            cadpad_core::native::step_roundtrip::write_geometry(
                "plate_with_hole",
                &plate_geometry,
                &header("plate_with_hole.step"),
            )
            .expect("write plate_with_hole")
            .into_bytes(),
        ),
        (
            "cylinder.step",
            cadpad_core::native::step_roundtrip::write_geometry(
                "cylinder",
                &cylinder_geometry,
                &header("cylinder.step"),
            )
            .expect("write cylinder")
            .into_bytes(),
        ),
        (
            "assembly.step",
            assembly
                .write(&header("assembly.step"))
                .expect("write assembly")
                .into_bytes(),
        ),
    ]
}

fn local_assets() -> Vec<(&'static str, PathBuf)> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    vec![
        (
            "clamp.step",
            repo.join("fixtures/procedural/legacy/native_legacy_project/assets/clamp.step"),
        ),
        (
            "bracket.step",
            repo.join("fixtures/procedural/legacy/python_migration/bracket.step"),
        ),
    ]
}

fn write_generated_fixtures() {
    let root = corpus_root();
    std::fs::create_dir_all(&root).expect("create corpus dir");
    for (name, bytes) in generated_fixtures() {
        std::fs::write(root.join(name), bytes).unwrap_or_else(|e| panic!("write {name}: {e}"));
    }
    for (name, source) in local_assets() {
        let bytes = std::fs::read(&source)
            .unwrap_or_else(|e| panic!("read local asset {}: {e}", source.display()));
        std::fs::write(root.join(name), bytes).unwrap_or_else(|e| panic!("write {name}: {e}"));
    }
}

// ---------------------------------------------------------------------------
// Candidate analysis
// ---------------------------------------------------------------------------

fn step_code(error: &cadpad_core::native::step_units::StepError) -> String {
    format!("error:{}", error.code)
}

fn colored_definitions(assembly: &StepAssembly) -> Value {
    let mut entries: Vec<(String, [f64; 3])> = assembly
        .definitions
        .iter()
        .filter_map(|definition| {
            definition
                .color
                .map(|color| (definition.name.clone(), color.to_array()))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Array(
        entries
            .into_iter()
            .map(|(name, color)| json!({"name": name, "color": color}))
            .collect(),
    )
}

fn colored_instances(assembly: &StepAssembly) -> Value {
    let mut entries: Vec<(String, [f64; 3])> = assembly
        .occurrences
        .iter()
        .filter_map(|occurrence| {
            occurrence
                .instance_color
                .map(|color| (occurrence.name.clone(), color.to_array()))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Array(
        entries
            .into_iter()
            .map(|(name, color)| json!({"name": name, "color": color}))
            .collect(),
    )
}

/// World-space bounds and volume for assembly occurrences, applying each
/// occurrence's composed rigid transform to the definition-local solid bounds.
fn assembly_world_metrics(assembly: &StepAssembly, topology: &Topology) -> Option<Value> {
    let mut solids: HashMap<u64, (f64, [f64; 3], [f64; 3])> = HashMap::new();
    for (solid_id, solid) in topology.solids.iter().enumerate() {
        if let Some(properties) = topology.solid_properties(solid_id) {
            solids.insert(
                solid.step_id,
                (properties.volume, properties.bounds_min, properties.bounds_max),
            );
        }
    }
    let mut volume = 0.0;
    let mut bounds_min = [f64::INFINITY; 3];
    let mut bounds_max = [f64::NEG_INFINITY; 3];
    let mut have_bounds = false;
    for occurrence in &assembly.occurrences {
        for solid in &occurrence.solids {
            let Some((solid_volume, local_min, local_max)) = solids.get(&solid.solid) else {
                continue;
            };
            volume += *solid_volume;
            for bits in 0..8 {
                let corner = [
                    if bits & 1 == 0 { local_min[0] } else { local_max[0] },
                    if bits & 2 == 0 { local_min[1] } else { local_max[1] },
                    if bits & 4 == 0 { local_min[2] } else { local_max[2] },
                ];
                let transformed = occurrence.transform.apply_point(corner);
                for axis in 0..3 {
                    bounds_min[axis] = bounds_min[axis].min(transformed[axis]);
                    bounds_max[axis] = bounds_max[axis].max(transformed[axis]);
                }
                have_bounds = true;
            }
        }
    }
    have_bounds.then(|| {
        json!({
            "volume": volume,
            "bounds_min": bounds_min,
            "bounds_max": bounds_max,
            "placed_solids": assembly
                .occurrences
                .iter()
                .map(|occurrence| occurrence.solids.len())
                .sum::<usize>(),
        })
    })
}

fn hierarchy_node_count(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(hierarchy_node_count).sum(),
        Value::Object(object) => {
            1 + object
                .get("children")
                .map(hierarchy_node_count)
                .unwrap_or(0)
        }
        _ => 0,
    }
}

fn topology_metrics(topology: &Topology) -> Value {
    let solids = topology.solids.len();
    let faces = topology.faces.len();
    let mut volume = 0.0;
    let mut area = 0.0;
    let mut bounds_min = [f64::INFINITY; 3];
    let mut bounds_max = [f64::NEG_INFINITY; 3];
    let mut have_bounds = false;
    for solid_id in 0..solids {
        if let Some(properties) = topology.solid_properties(solid_id) {
            volume += properties.volume;
            area += properties.area;
            for axis in 0..3 {
                bounds_min[axis] = bounds_min[axis].min(properties.bounds_min[axis]);
                bounds_max[axis] = bounds_max[axis].max(properties.bounds_max[axis]);
            }
            have_bounds = true;
        }
    }
    if !have_bounds {
        if let Some((min, max)) = topology.bounds() {
            bounds_min = min;
            bounds_max = max;
            have_bounds = true;
        }
    }
    json!({
        "solids": solids,
        "faces": faces,
        "volume": if have_bounds { Some(volume) } else { None },
        "area": if have_bounds { Some(area) } else { None },
        "bounds_min": if have_bounds { Some(bounds_min) } else { None },
        "bounds_max": if have_bounds { Some(bounds_max) } else { None },
    })
}

fn analysis(bytes: &[u8]) -> Value {
    let mut result = serde_json::Map::new();

    let started = Instant::now();
    let parsed = step::parse(bytes);
    result.insert(
        "parse".into(),
        match &parsed {
            Ok(file) => json!({"status": "ok", "instances": file.instances.len(), "header_entities": file.header.entities.len()}),
            Err(error) => json!({"status": format!("error:{}", error.code), "message": error.message}),
        },
    );

    let metadata = StepMetadata::parse(bytes);
    result.insert(
        "metadata".into(),
        match &metadata {
            Ok(meta) => json!({
                "status": "ok",
                "schema": meta.schema.name(),
                "length_unit": meta.length_unit.name,
                "mm_per_unit": meta.length_unit.mm_per_unit,
                "angle_unit": meta.angle_unit.name,
                "uncertainty_mm": meta.uncertainty_mm(),
                "representations": meta.representations.len(),
            }),
            Err(error) => json!({"status": step_code(error), "message": error.message}),
        },
    );

    let topology = step_topology::parse_topology(bytes);
    result.insert(
        "topology".into(),
        match &topology {
            Ok(raw) => {
                let validate = match raw.validate() {
                    Ok(()) => json!({"status": "ok"}),
                    Err(error) => json!({
                        "status": format!("error:{}", error.code.name()),
                        "message": error.message,
                    }),
                };
                let heal = match step_heal::heal(raw) {
                    Ok((healed, report)) => json!({
                        "status": "ok",
                        "metrics": topology_metrics(&healed),
                        "merged_edges": report.merged_edges.len(),
                        "raised_tolerances": report.raised_tolerances.len(),
                        "flipped_faces": report.flipped_faces.len(),
                        "flipped_shells": report.flipped_shells.len(),
                        "recomputed_pcurves": report.recomputed_pcurves.len(),
                        "tolerance_mm": report.tolerance_mm,
                    }),
                    Err(error) => json!({"status": step_code(&error), "message": error.message}),
                };
                json!({
                    "status": "ok",
                    "metrics": topology_metrics(raw),
                    "validate": validate,
                    "heal": heal,
                })
            }
            Err(error) => json!({"status": step_code(error), "message": error.message}),
        },
    );

    result.insert(
        "assembly".into(),
        match StepAssembly::parse(bytes) {
            Ok(assembly) => {
                let hierarchy = assembly.hierarchy_json();
                let world = topology
                    .as_ref()
                    .ok()
                    .and_then(|topology| assembly_world_metrics(&assembly, topology));
                let mut definition_names: Vec<&str> = assembly
                    .definitions
                    .iter()
                    .map(|definition| definition.name.as_str())
                    .collect();
                definition_names.sort_unstable();
                let mut occurrence_names: Vec<&str> = assembly
                    .occurrences
                    .iter()
                    .map(|occurrence| occurrence.name.as_str())
                    .collect();
                occurrence_names.sort_unstable();
                let mut instance_names: Vec<&str> = assembly
                    .instances
                    .iter()
                    .map(|instance| instance.name.as_str())
                    .collect();
                instance_names.sort_unstable();
                json!({
                    "status": "ok",
                    "definitions": assembly.definitions.len(),
                    "instances": assembly.instances.len(),
                    "roots": assembly.roots.len(),
                    "occurrences": assembly.occurrences.len(),
                    "styles": assembly.styles.len(),
                    "layers": assembly.layers.len(),
                    "face_colors": assembly.face_colors.len(),
                    "solid_colors": assembly.solid_colors.len(),
                    "instance_colors": assembly.instance_colors.len(),
                    "definition_colors": assembly.definition_colors.len(),
                    "definition_names": definition_names,
                    "instance_names": instance_names,
                    "occurrence_names": occurrence_names,
                    "colored_definitions": colored_definitions(&assembly),
                    "colored_instances": colored_instances(&assembly),
                    "hierarchy_roots": hierarchy.as_array().map(Vec::len).unwrap_or(0),
                    "hierarchy_nodes": hierarchy_node_count(&hierarchy),
                    "world": world,
                })
            }
            Err(error) => json!({"status": step_code(&error), "message": error.message}),
        },
    );

    result.insert("bytes".into(), json!(bytes.len()));
    result.insert(
        "runtime_ms".into(),
        json!(started.elapsed().as_secs_f64() * 1000.0),
    );
    Value::Object(result)
}

// ---------------------------------------------------------------------------
// Manifest helpers
// ---------------------------------------------------------------------------

fn manifest_files(manifest: &Value) -> Vec<Value> {
    manifest["files"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest files must be an array"))
        .clone()
}

fn close_enough(actual: f64, expected: f64, relative: f64, absolute: f64) -> bool {
    let delta = (actual - expected).abs();
    delta <= absolute || delta <= relative * expected.abs()
}

fn assert_close(actual: f64, expected: f64, relative: f64, absolute: f64, what: &str) {
    assert!(
        close_enough(actual, expected, relative, absolute),
        "{what}: actual {actual} != expected {expected} (delta {:.3e})",
        (actual - expected).abs()
    );
}

fn assert_point_close(actual: &Value, expected: &Value, tolerance: f64, what: &str) {
    let a = actual.as_array().expect("actual point array");
    let e = expected.as_array().expect("expected point array");
    for axis in 0..3 {
        let av = a[axis].as_f64().unwrap_or_else(|| panic!("{what}[{axis}] actual"));
        let ev = e[axis].as_f64().unwrap_or_else(|| panic!("{what}[{axis}] expected"));
        assert_close(av, ev, 0.0, tolerance, &format!("{what}[{axis}]"));
    }
}

fn assert_string_list(actual: &Value, expected: &Value, what: &str) {
    let actual: Vec<&str> = actual
        .as_array()
        .unwrap_or_else(|| panic!("{what} actual array"))
        .iter()
        .map(|item| item.as_str().expect("string"))
        .collect();
    let expected: Vec<&str> = expected
        .as_array()
        .unwrap_or_else(|| panic!("{what} expected array"))
        .iter()
        .map(|item| item.as_str().expect("string"))
        .collect();
    assert_eq!(actual, expected, "{what}");
}

fn assert_colors(actual: &Value, expected: &Value, what: &str) {
    let actual = actual.as_array().unwrap_or_else(|| panic!("{what} actual array"));
    let expected = expected
        .as_array()
        .unwrap_or_else(|| panic!("{what} expected array"));
    assert_eq!(actual.len(), expected.len(), "{what} length");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            a["name"].as_str(),
            e["name"].as_str(),
            "{what}[{index}] name"
        );
        let ac = a["color"].as_array().expect("actual color");
        let ec = e["color"].as_array().expect("expected color");
        for channel in 0..3 {
            assert_close(
                ac[channel].as_f64().expect("actual channel"),
                ec[channel].as_f64().expect("expected channel"),
                0.0,
                1e-9,
                &format!("{what}[{index}] channel {channel}"),
            );
        }
    }
}

fn assert_manifest_entry(entry: &Value, result: &Value) {
    let id = entry["id"].as_str().expect("entry id");
    let expected = &entry["expected"];

    assert_eq!(result["parse"]["status"], expected["parse_status"], "{id}: parse status");
    if expected["parse_status"] == "ok" {
        assert_eq!(
            result["parse"]["instances"], expected["instance_count"],
            "{id}: instance count"
        );
    }

    assert_eq!(result["metadata"]["status"], expected["metadata_status"], "{id}: metadata status");
    if expected["metadata_status"] == "ok" {
        assert_eq!(result["metadata"]["schema"], expected["schema"], "{id}: schema");
        assert_eq!(
            result["metadata"]["length_unit"],
            expected["length_unit"],
            "{id}: length unit"
        );
        assert_eq!(
            result["metadata"]["angle_unit"],
            expected["angle_unit"],
            "{id}: angle unit"
        );
        assert_eq!(
            result["metadata"]["representations"],
            expected["representations"],
            "{id}: representation count"
        );
        match expected["uncertainty_mm"].as_f64() {
            Some(value) => assert_close(
                result["metadata"]["uncertainty_mm"]
                    .as_f64()
                    .unwrap_or_else(|| panic!("{id}: uncertainty missing")),
                value,
                0.0,
                1e-12,
                &format!("{id}: uncertainty_mm"),
            ),
            None => assert!(result["metadata"]["uncertainty_mm"].is_null(), "{id}: uncertainty should be null"),
        }
    }

    assert_eq!(
        result["topology"]["status"], expected["topology_status"],
        "{id}: topology status"
    );
    if expected["topology_status"] == "ok" {
        let metrics = &result["topology"]["metrics"];
        assert_eq!(metrics["solids"], expected["solids"], "{id}: solids");
        assert_eq!(metrics["faces"], expected["faces"], "{id}: faces");
        let volume = metrics["volume"]
            .as_f64()
            .unwrap_or_else(|| panic!("{id}: volume missing"));
        assert_close(
            volume,
            expected["volume"].as_f64().expect("expected volume"),
            1e-9,
            1e-6,
            &format!("{id}: volume"),
        );
        assert_point_close(
            &metrics["bounds_min"],
            &expected["bounds_min"],
            1e-5,
            &format!("{id}: bounds_min"),
        );
        assert_point_close(
            &metrics["bounds_max"],
            &expected["bounds_max"],
            1e-5,
            &format!("{id}: bounds_max"),
        );
        assert_eq!(
            result["topology"]["validate"]["status"],
            expected["validate_status"],
            "{id}: validate status"
        );
        assert_eq!(
            result["topology"]["heal"]["status"],
            expected["heal_status"],
            "{id}: heal status"
        );
        if expected["heal_status"] == "ok" {
            let healing = &expected["healing"];
            for field in [
                "merged_edges",
                "raised_tolerances",
                "flipped_faces",
                "flipped_shells",
                "recomputed_pcurves",
            ] {
                assert_eq!(
                    result["topology"]["heal"][field], healing[field],
                    "{id}: healing {field}"
                );
            }
            let healed_metrics = &result["topology"]["heal"]["metrics"];
            assert_eq!(
                healed_metrics["solids"], expected["healed"]["solids"],
                "{id}: healed solids"
            );
            assert_eq!(
                healed_metrics["faces"], expected["healed"]["faces"],
                "{id}: healed faces"
            );
            assert_close(
                healed_metrics["volume"].as_f64().expect("healed volume"),
                expected["healed"]["volume"].as_f64().expect("expected healed volume"),
                1e-9,
                1e-6,
                &format!("{id}: healed volume"),
            );
            assert_point_close(
                &healed_metrics["bounds_min"],
                &expected["healed"]["bounds_min"],
                1e-5,
                &format!("{id}: healed bounds_min"),
            );
            assert_point_close(
                &healed_metrics["bounds_max"],
                &expected["healed"]["bounds_max"],
                1e-5,
                &format!("{id}: healed bounds_max"),
            );
        }
    }

    assert_eq!(
        result["assembly"]["status"], expected["assembly_status"],
        "{id}: assembly status"
    );
    if expected["assembly_status"] == "ok" {
        let assembly = &result["assembly"];
        for field in [
            "definitions",
            "instances",
            "roots",
            "occurrences",
            "styles",
            "layers",
            "face_colors",
            "solid_colors",
            "instance_colors",
            "definition_colors",
            "hierarchy_roots",
            "hierarchy_nodes",
        ] {
            assert_eq!(
                assembly[field], expected[field],
                "{id}: assembly {field}"
            );
        }
        assert_string_list(
            &assembly["definition_names"],
            &expected["definition_names"],
            &format!("{id}: definition_names"),
        );
        assert_string_list(
            &assembly["instance_names"],
            &expected["instance_names"],
            &format!("{id}: instance_names"),
        );
        assert_string_list(
            &assembly["occurrence_names"],
            &expected["occurrence_names"],
            &format!("{id}: occurrence_names"),
        );
        assert_colors(
            &assembly["colored_definitions"],
            &expected["colored_definitions"],
            &format!("{id}: colored_definitions"),
        );
        assert_colors(
            &assembly["colored_instances"],
            &expected["colored_instances"],
            &format!("{id}: colored_instances"),
        );
        if let Some(expected_world) = expected.get("world") {
            let world = &assembly["world"];
            assert_eq!(
                world["placed_solids"], expected_world["placed_solids"],
                "{id}: world placed_solids"
            );
            assert_close(
                world["volume"].as_f64().expect("world volume"),
                expected_world["volume"].as_f64().expect("expected world volume"),
                1e-9,
                1e-6,
                &format!("{id}: world volume"),
            );
            assert_point_close(
                &world["bounds_min"],
                &expected_world["bounds_min"],
                1e-5,
                &format!("{id}: world bounds_min"),
            );
            assert_point_close(
                &world["bounds_max"],
                &expected_world["bounds_max"],
                1e-5,
                &format!("{id}: world bounds_max"),
            );
        }
    }
}

fn format_point(value: &Value) -> String {
    value
        .as_array()
        .map(|values| {
            format!(
                "[{}]",
                values
                    .iter()
                    .map(|value| format!("{}", value.as_f64().unwrap_or(0.0)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .unwrap_or_else(|| "-".into())
}

fn print_result(id: &str, result: &Value) {
    let runtime = result["runtime_ms"].as_f64().unwrap_or(0.0);
    let bytes = result["bytes"].as_f64().unwrap_or(0.0);
    let throughput_mb_s = if runtime > 0.0 {
        (bytes / 1_000_000.0) / (runtime / 1000.0)
    } else {
        0.0
    };
    let topology = &result["topology"];
    let assembly = &result["assembly"];
    let parse_status = result["parse"]["status"].as_str().unwrap_or("?");
    let metadata = &result["metadata"];
    let faces = topology["metrics"]["faces"].as_u64().unwrap_or(0);
    let ms_per_face = if faces > 0 {
        runtime / faces as f64
    } else {
        0.0
    };
    println!(
        "{id}: bytes={} parse={parse_status} schema={} units={}/{} uncertainty={} topology={} validate={} heal={} assembly={} solids={} faces={} volume={} bounds={}..{}",
        result["bytes"],
        metadata["schema"].as_str().unwrap_or("-"),
        metadata["length_unit"].as_str().unwrap_or("-"),
        metadata["angle_unit"].as_str().unwrap_or("-"),
        metadata["uncertainty_mm"]
            .as_f64()
            .map(|value| format!("{value:.3e}"))
            .unwrap_or_else(|| "-".into()),
        topology["status"].as_str().unwrap_or("?"),
        topology["validate"]["status"].as_str().unwrap_or("-"),
        topology["heal"]["status"].as_str().unwrap_or("-"),
        assembly["status"].as_str().unwrap_or("-"),
        topology["metrics"]["solids"].as_u64().unwrap_or(0),
        faces,
        topology["metrics"]["volume"]
            .as_f64()
            .map(|value| format!("{value:.9}"))
            .unwrap_or_else(|| "-".into()),
        format_point(&topology["metrics"]["bounds_min"]),
        format_point(&topology["metrics"]["bounds_max"]),
    );
    println!(
        "  runtime_ms={runtime:.3} throughput_MB_s={throughput_mb_s:.3} ms_per_face={ms_per_face:.3} world_bounds={}..{} world_volume={} names={} colored_defs={} colored_instances={} styles={} hierarchy={}/{}",
        format_point(&assembly["world"]["bounds_min"]),
        format_point(&assembly["world"]["bounds_max"]),
        assembly["world"]["volume"]
            .as_f64()
            .map(|value| format!("{value:.9}"))
            .unwrap_or_else(|| "-".into()),
        assembly["definition_names"],
        assembly["colored_definitions"]
            .as_array()
            .map(|items| format!("{items:?}"))
            .unwrap_or_else(|| "-".into()),
        assembly["colored_instances"]
            .as_array()
            .map(|items| format!("{items:?}"))
            .unwrap_or_else(|| "-".into()),
        assembly["styles"].as_u64().unwrap_or(0),
        assembly["definitions"].as_u64().unwrap_or(0),
        assembly["occurrences"].as_u64().unwrap_or(0),
    );
}

// ---------------------------------------------------------------------------
// Corpus manifest specification and generation
// ---------------------------------------------------------------------------

fn corpus_specs() -> Vec<Value> {
    let box_geometry = PartGeometry::Box {
        min: [0.0, 0.0, 0.0],
        max: [100.0, 60.0, 5.0],
    };
    let plate_geometry = PartGeometry::PlateWithHole {
        min: [0.0, 0.0, 0.0],
        max: [100.0, 60.0, 5.0],
        hole_center: [50.0, 30.0],
        hole_radius: 5.0,
    };
    let cylinder_geometry = PartGeometry::Cylinder {
        center: [20.0, 10.0],
        z_min: 2.0,
        height: 12.0,
        radius: 4.0,
    };
    let analytic = |geometry: &PartGeometry, tolerance: f64| {
        let properties = geometry.analytic();
        json!({
            "solids": 1,
            "faces": properties.plane_faces + properties.cylindrical_faces + properties.other_faces,
            "volume": properties.volume,
            "bounds_min": properties.bounds_min,
            "bounds_max": properties.bounds_max,
            "volume_tolerance_rel": tolerance,
        })
    };
    vec![
        json!({
            "id": "box",
            "path": "box.step",
            "kind": "generated",
            "assembly_applicable": false,
            "license": "LicenseRef-Proprietary",
            "provenance": "Generated by cadpad_core::native::step_roundtrip::write_geometry (X2 writer, AP214, mm/rad, uncertainty 1e-7 mm); deterministic header timestamp 2026-12-15T00:00:00.",
            "description": "Axis-aligned 100 x 60 x 5 mm box.",
            "analytic": analytic(&box_geometry, 1e-9),
        }),
        json!({
            "id": "plate_with_hole",
            "path": "plate_with_hole.step",
            "kind": "generated",
            "assembly_applicable": false,
            "license": "LicenseRef-Proprietary",
            "provenance": "Generated by cadpad_core::native::step_roundtrip::write_geometry (X2 writer, AP214, mm/rad, uncertainty 1e-7 mm); deterministic header timestamp 2026-12-15T00:00:00.",
            "description": "100 x 60 x 5 mm plate with one centred diameter-10 mm through hole along Z.",
            "analytic": analytic(&plate_geometry, 1e-5),
        }),
        json!({
            "id": "cylinder",
            "path": "cylinder.step",
            "kind": "generated",
            "assembly_applicable": false,
            "license": "LicenseRef-Proprietary",
            "provenance": "Generated by cadpad_core::native::step_roundtrip::write_geometry (X2 writer, AP214, mm/rad, uncertainty 1e-7 mm); deterministic header timestamp 2026-12-15T00:00:00.",
            "description": "Right circular cylinder, radius 4 mm, height 12 mm, axis at (20, 10) from z=2 mm.",
            "analytic": analytic(&cylinder_geometry, 1e-5),
        }),
        json!({
            "id": "assembly",
            "path": "assembly.step",
            "kind": "generated",
            "assembly_applicable": true,
            "license": "LicenseRef-Proprietary",
            "provenance": "Generated by cadpad_core::native::step_roundtrip::RoundTripAssembly (two products, two occurrences, definition colours and one occurrence colour override; AP214, mm/rad, uncertainty 1e-7 mm).",
            "description": "Corpus assembly: corpus assembly root placing a 40 x 20 x 10 mm block and a radius-4 x 12 mm pin; colours on both products and on the pin occurrence.",
            "analytic": {
                "solids": 2,
                "faces": 9,
                "volume": 40.0 * 20.0 * 10.0 + std::f64::consts::PI * 4.0 * 4.0 * 12.0,
                "bounds_min": [0.0, 0.0, 0.0],
                "bounds_max": [40.0, 20.0, 22.0],
                "bounds_space": "world",
                "volume_tolerance_rel": 1e-5,
            },
        }),
        json!({
            "id": "clamp",
            "path": "clamp.step",
            "kind": "local_asset",
            "license": "LicenseRef-Proprietary",
            "assembly_applicable": true,
            "provenance": "Copied from cadpad-app fixtures/procedural/legacy/native_legacy_project/assets/clamp.step, originally exported by Open CASCADE 7.9 STEP processor (AP214).",
            "description": "Existing Cadpad clamp STEP asset (6 planar faces, no cylindrical surfaces).",
        }),
        json!({
            "id": "bracket",
            "path": "bracket.step",
            "kind": "local_asset",
            "license": "LicenseRef-Proprietary",
            "assembly_applicable": true,
            "provenance": "Copied from cadpad-app fixtures/procedural/legacy/python_migration/bracket.step, originally exported by Open CASCADE 7.9 STEP processor (AP214).",
            "description": "Existing Cadpad bracket STEP asset (byte-identical to clamp.step in this checkout).",
        }),
    ]
}

fn expected_from_analysis(result: &Value) -> Value {
    let parse = &result["parse"];
    let metadata = &result["metadata"];
    let topology = &result["topology"];
    let assembly = &result["assembly"];
    let mut expected = serde_json::Map::new();
    expected.insert("parse_status".into(), parse["status"].clone());
    if parse["status"] == "ok" {
        expected.insert("instance_count".into(), parse["instances"].clone());
    }
    expected.insert("metadata_status".into(), metadata["status"].clone());
    if metadata["status"] == "ok" {
        for field in [
            "schema",
            "length_unit",
            "angle_unit",
            "representations",
            "uncertainty_mm",
        ] {
            expected.insert(field.into(), metadata[field].clone());
        }
    }
    expected.insert("topology_status".into(), topology["status"].clone());
    if topology["status"] == "ok" {
        for field in ["solids", "faces", "volume", "bounds_min", "bounds_max"] {
            expected.insert(field.into(), topology["metrics"][field].clone());
        }
        expected.insert(
            "validate_status".into(),
            topology["validate"]["status"].clone(),
        );
        expected.insert("heal_status".into(), topology["heal"]["status"].clone());
        if topology["heal"]["status"] == "ok" {
            let healing = json!({
                "merged_edges": topology["heal"]["merged_edges"],
                "raised_tolerances": topology["heal"]["raised_tolerances"],
                "flipped_faces": topology["heal"]["flipped_faces"],
                "flipped_shells": topology["heal"]["flipped_shells"],
                "recomputed_pcurves": topology["heal"]["recomputed_pcurves"],
                "tolerance_mm": topology["heal"]["tolerance_mm"],
            });
            expected.insert("healing".into(), healing);
            let healed = &topology["heal"]["metrics"];
            expected.insert(
                "healed".into(),
                json!({
                    "solids": healed["solids"],
                    "faces": healed["faces"],
                    "volume": healed["volume"],
                    "bounds_min": healed["bounds_min"],
                    "bounds_max": healed["bounds_max"],
                }),
            );
        }
    }
    expected.insert("assembly_status".into(), assembly["status"].clone());
    if assembly["status"] == "ok" {
        for field in [
            "definitions",
            "instances",
            "roots",
            "occurrences",
            "styles",
            "layers",
            "face_colors",
            "solid_colors",
            "instance_colors",
            "definition_colors",
            "definition_names",
            "instance_names",
            "occurrence_names",
            "colored_definitions",
            "colored_instances",
            "hierarchy_roots",
            "hierarchy_nodes",
        ] {
            expected.insert(field.into(), assembly[field].clone());
        }
        if !assembly["world"].is_null() {
            expected.insert("world".into(), assembly["world"].clone());
        }
    }
    Value::Object(expected)
}

fn write_manifest() {
    let previous: Value = std::fs::read_to_string(manifest_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let previous_files = previous["files"].as_array().cloned().unwrap_or_default();
    let mut entries = Vec::new();
    let mut all_ok = true;
    for spec in corpus_specs() {
        let id = spec["id"].as_str().expect("spec id");
        let path = corpus_root().join(spec["path"].as_str().expect("spec path"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {id}: {e}"));
        let result = analysis(&bytes);
        print_result(id, &result);
        let applicable = spec["assembly_applicable"].as_bool().unwrap_or(false);
        if result["parse"]["status"] != "ok"
            || result["metadata"]["status"] != "ok"
            || result["topology"]["status"] != "ok"
            || result["topology"]["validate"]["status"] != "ok"
            || result["topology"]["heal"]["status"] != "ok"
            || (applicable && result["assembly"]["status"] != "ok")
        {
            all_ok = false;
        }
        let mut entry = serde_json::Map::new();
        for (key, value) in spec.as_object().expect("spec object") {
            if key != "analytic" {
                entry.insert(key.clone(), value.clone());
            }
        }
        if let Some(analytic) = spec.get("analytic") {
            entry.insert("analytic".into(), analytic.clone());
        }
        entry.insert("expected".into(), expected_from_analysis(&result));
        if let Some(previous_occt) = previous_files
            .iter()
            .find(|item| item["id"].as_str() == Some(id))
            .and_then(|item| item.get("occt"))
        {
            entry.insert("occt".into(), previous_occt.clone());
        }
        entries.push(Value::Object(entry));
    }
    let manifest = json!({
        "schema": "cadpad.step-corpus/1",
        "description": "X1.9 local STEP corpus. Generated fixtures are deterministic outputs of the pure-Rust X2 writer; local_asset entries are the existing Cadpad clamp/bracket files. External NIST/ABC/Onshape/Fusion/SolidWorks/Creo/FreeCAD corpora are not present in this checkout and are recorded as unavailable in docs/kernel-experiments/X1.9.md.",
        "generated_timestamp": CORPUS_TIMESTAMP,
        "all_candidate_ok": all_ok,
        "files": entries,
    });
    std::fs::write(
        manifest_path(),
        serde_json::to_string_pretty(&manifest).expect("serialize manifest") + "\n",
    )
    .expect("write corpus manifest");
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn step_corpus_generated_fixtures_are_reproducible() {
    if std::env::var_os("CADPAD_CORPUS_REGENERATE").is_some() {
        write_generated_fixtures();
    }
    let root = corpus_root();
    for (name, expected) in generated_fixtures() {
        let path = root.join(name);
        let actual = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("missing corpus fixture {}: {e}", path.display()));
        assert_eq!(
            actual, expected,
            "generated fixture {name} does not match fresh deterministic writer output"
        );
    }
    for (name, source) in local_assets() {
        let path = root.join(name);
        let actual = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("missing corpus fixture {}: {e}", path.display()));
        let source_bytes = std::fs::read(&source)
            .unwrap_or_else(|e| panic!("missing local asset {}: {e}", source.display()));
        assert_eq!(actual, source_bytes, "local fixture {name} differs from source asset");
    }
}

#[test]
fn step_corpus_manifest_outcomes() {
    if std::env::var_os("CADPAD_CORPUS_WRITE_MANIFEST").is_some() {
        write_manifest();
    }
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_path()).expect("read corpus manifest"),
    )
    .expect("parse corpus manifest");
    assert_eq!(manifest["schema"], "cadpad.step-corpus/1");

    let entries = manifest_files(&manifest);
    assert!(!entries.is_empty(), "corpus manifest must list files");

    // Every .step file under the corpus directory must be listed in the
    // manifest, and every manifest path must exist.
    let mut listed = BTreeSet::new();
    for entry in &entries {
        let path = entry["path"].as_str().expect("entry path");
        assert!(listed.insert(path.to_string()), "duplicate manifest path {path}");
        assert!(
            corpus_root().join(path).is_file(),
            "manifest path {} is missing",
            path
        );
    }
    let mut on_disk = BTreeSet::new();
    for entry in std::fs::read_dir(corpus_root()).expect("read corpus dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("step") {
            on_disk.insert(path.file_name().unwrap().to_string_lossy().to_string());
        }
    }
    assert_eq!(listed, on_disk, "corpus directory files and manifest paths must match");

    let mut all_ok = true;
    for entry in &entries {
        let id = entry["id"].as_str().expect("entry id");
        let path = corpus_root().join(entry["path"].as_str().expect("entry path"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {id}: {e}"));
        let result = analysis(&bytes);
        print_result(id, &result);
        assert_manifest_entry(entry, &result);
        let runtime = result["runtime_ms"].as_f64().expect("runtime_ms");
        assert!(
            runtime.is_finite() && (0.0..=5000.0).contains(&runtime),
            "{id}: implausible candidate runtime {runtime} ms"
        );
        let applicable = entry["assembly_applicable"].as_bool().unwrap_or(false);
        if result["parse"]["status"] != "ok"
            || result["metadata"]["status"] != "ok"
            || result["topology"]["status"] != "ok"
            || result["topology"]["validate"]["status"] != "ok"
            || result["topology"]["heal"]["status"] != "ok"
            || (applicable && result["assembly"]["status"] != "ok")
        {
            all_ok = false;
        }
    }
    let expected_all_ok = manifest["all_candidate_ok"].as_bool().unwrap_or(true);
    assert_eq!(all_ok, expected_all_ok, "all_candidate_ok summary mismatch");
    println!(
        "corpus summary: {} files, all_candidate_ok={all_ok}",
        entries.len()
    );
}

fn collect_hierarchy_nodes(node: &Value, names: &mut Vec<String>, colored: &mut Vec<Value>, count: &mut usize) {
    *count += 1;
    let name = node["name"].as_str().unwrap_or("");
    names.push(name.to_string());
    if let Some(color) = node.get("color").filter(|color| !color.is_null()) {
        colored.push(json!({"name": name, "color": color}));
    }
    if let Some(children) = node["children"].as_array() {
        for child in children {
            collect_hierarchy_nodes(child, names, colored, count);
        }
    }
}

fn write_new_manifest_with_occt(manifest: &mut Value, occt_results: &[(String, Value)]) {
    for (id, occt) in occt_results {
        if let Some(entry) = manifest["files"]
            .as_array_mut()
            .expect("files array")
            .iter_mut()
            .find(|entry| entry["id"].as_str() == Some(id.as_str()))
        {
            entry["occt"] = occt.clone();
        }
    }
    std::fs::write(
        manifest_path(),
        serde_json::to_string_pretty(manifest).expect("serialize manifest") + "\n",
    )
    .expect("write manifest with OCCT baseline");
}

async fn occt_baseline_entry(core: &Core, temp: &Path, id: &str, bytes: &[u8]) -> Value {
    let project_dir = temp.join(format!("occt-{id}"));
    let assets = project_dir.join("assets");
    std::fs::create_dir_all(&assets).expect("create assets dir");
    let file_name = format!("{id}.step");
    std::fs::write(assets.join(&file_name), bytes).expect("write staged asset");
    let document = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": format!("corpus {id}"),
        "units": "mm",
        "assets": {file_name.clone(): {"path": file_name.clone(), "kind": "step"}},
        "parts": [{
            "id": "part:imported",
            "name": "imported",
            "features": [{
                "id": "feat:import",
                "kind": "step_import",
                "params": {"asset": file_name.clone()}
            }]
        }],
        "occurrences": [{"id": "occ:imported", "name": "imported", "part": "part:imported"}],
        "outputs": [{"id": "out:imported", "occurrences": ["occ:imported"], "formats": ["step"]}]
    });
    let native_path = project_dir.join("model.cadpad");
    cadpad_core::native::project::save(
        &native_path,
        &cadpad_core::native::Document::from_value(document).expect("native document"),
    )
    .expect("save project");

    let started = Instant::now();
    let opened = core
        .open_native(&native_path, "corpus-occt")
        .await
        .expect("open native project");
    let job = core
        .build(
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
            "corpus-occt",
        )
        .await
        .expect("build request");
    let done = core
        .wait_job(
            &opened.workspace_id,
            &job.id,
            Duration::from_secs(120),
            "corpus-occt",
        )
        .await
        .expect("wait build");
    let runtime_ms = started.elapsed().as_secs_f64() * 1000.0;
    if done.state != JobState::Succeeded {
        return json!({
            "status": "error",
            "message": done.diagnostics["message"].as_str().unwrap_or("build failed").to_string(),
            "runtime_ms": runtime_ms,
        });
    }
    let _revision = done.resulting_revision.expect("resulting revision");
    let project = core.get_project(&opened.workspace_id).await.expect("project");
    let parts = project["model"]["parts"]
        .as_array()
        .unwrap_or_else(|| panic!("OCCT project for {id} has no parts: {project}"));
    let part = parts
        .iter()
        .find(|part| part["step_imports"].is_object())
        .unwrap_or(parts.first().expect("part"));
    let meta = &part["step_imports"]["feat:import"];
    let hierarchy = meta["hierarchy"].clone();
    let mut names = Vec::new();
    let mut colored = Vec::new();
    let mut nodes = 0usize;
    collect_hierarchy_nodes(&hierarchy, &mut names, &mut colored, &mut nodes);
    let roots = hierarchy.as_array().map(Vec::len).unwrap_or(0);
    json!({
        "status": "ok",
        "runtime_ms": runtime_ms,
        "volume": part["volume"].as_f64(),
        "area": part["area"].as_f64(),
        "face_count": part["face_count"].as_u64(),
        "solids": part["solids"].as_u64(),
        "bounds_min": part["bounds"]["min"].clone(),
        "bounds_max": part["bounds"]["max"].clone(),
        "imported_name": meta["imported_name"].clone(),
        "imported_roots": meta["imported_roots"].as_u64(),
        "hierarchy_roots": roots,
        "hierarchy_nodes": nodes,
        "hierarchy_names": names,
        "colored_nodes": colored,
    })
}

#[tokio::test]
async fn step_corpus_occt_baseline() {
    if std::env::var_os("CADPAD_CORPUS_OCCT").is_none() {
        eprintln!("skipped: set CADPAD_CORPUS_OCCT=1 to run the OCCT baseline");
        return;
    }
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_path()).expect("read corpus manifest"),
    )
    .expect("parse corpus manifest");
    let temp = tempfile::tempdir().expect("tempdir");
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    let core = Core::open(temp.path().join("app"), config)
        .await
        .expect("open core");
    let write = std::env::var_os("CADPAD_CORPUS_WRITE_OCCT").is_some();
    let mut results = Vec::new();
    for entry in manifest_files(&manifest) {
        let id = entry["id"].as_str().expect("entry id");
        let path = corpus_root().join(entry["path"].as_str().expect("entry path"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {id}: {e}"));
        let occt = occt_baseline_entry(&core, temp.path(), id, &bytes).await;
        println!("occt {id}: {}", occt);
        if write {
            results.push((id.to_string(), occt.clone()));
            continue;
        }
        if let Some(expected) = entry.get("occt") {
            assert_eq!(occt["status"], expected["status"], "{id}: OCCT status");
            if expected["status"] == "ok" {
                for field in ["face_count", "solids", "imported_roots"] {
                    assert_eq!(occt[field], expected[field], "{id}: OCCT {field}");
                }
                let volume = occt["volume"].as_f64().expect("OCCT volume");
                assert_close(
                    volume,
                    expected["volume"].as_f64().expect("expected OCCT volume"),
                    1e-6,
                    1e-6,
                    &format!("{id}: OCCT volume"),
                );
                assert_point_close(
                    &occt["bounds_min"],
                    &expected["bounds_min"],
                    1e-3,
                    &format!("{id}: OCCT bounds_min"),
                );
                assert_point_close(
                    &occt["bounds_max"],
                    &expected["bounds_max"],
                    1e-3,
                    &format!("{id}: OCCT bounds_max"),
                );
                assert_eq!(
                    occt["hierarchy_names"], expected["hierarchy_names"],
                    "{id}: OCCT hierarchy names"
                );
                assert_colors(
                    &occt["colored_nodes"],
                    &expected["colored_nodes"],
                    &format!("{id}: OCCT colored nodes"),
                );
            }
        } else {
            panic!("manifest entry {id} has no recorded OCCT baseline; run with CADPAD_CORPUS_WRITE_OCCT=1");
        }
    }
    if write {
        let mut updated = manifest.clone();
        write_new_manifest_with_occt(&mut updated, &results);
        println!("wrote OCCT baseline into corpus manifest");
    }
}

#[test]
fn step_corpus_generated_geometry_matches_analytic_values() {
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_path()).expect("read corpus manifest"),
    )
    .expect("parse corpus manifest");
    let entries = manifest_files(&manifest);
    let mut verified = 0usize;
    for entry in &entries {
        let Some(analytic) = entry.get("analytic") else {
            continue;
        };
        let id = entry["id"].as_str().expect("entry id");
        let path = corpus_root().join(entry["path"].as_str().expect("entry path"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {id}: {e}"));
        let result = analysis(&bytes);
        let metrics = &result["topology"]["metrics"];
        let world = &result["assembly"]["world"];
        let use_world = analytic["bounds_space"].as_str() == Some("world");
        assert_eq!(metrics["solids"], analytic["solids"], "{id}: analytic solids");
        assert_eq!(metrics["faces"], analytic["faces"], "{id}: analytic faces");
        let relative = analytic["volume_tolerance_rel"].as_f64().unwrap_or(1e-5);
        let (volume, bounds_min, bounds_max) = if use_world {
            (
                world["volume"].as_f64().expect("world volume"),
                &world["bounds_min"],
                &world["bounds_max"],
            )
        } else {
            (
                metrics["volume"].as_f64().expect("volume"),
                &metrics["bounds_min"],
                &metrics["bounds_max"],
            )
        };
        assert_close(
            volume,
            analytic["volume"].as_f64().expect("analytic volume"),
            relative,
            1e-6,
            &format!("{id}: analytic volume"),
        );
        assert_point_close(
            bounds_min,
            &analytic["bounds_min"],
            1e-5,
            &format!("{id}: analytic bounds_min"),
        );
        assert_point_close(
            bounds_max,
            &analytic["bounds_max"],
            1e-5,
            &format!("{id}: analytic bounds_max"),
        );
        verified += 1;
    }
    assert!(verified > 0, "no generated fixtures carried analytic expectations");
}

// ---------------------------------------------------------------------------
// Curved and trimmed faces
// ---------------------------------------------------------------------------

/// Decode and heal a file the way an import does.
fn healed(text: &[u8]) -> Topology {
    let topology = step_topology::parse_topology(text).expect("topology");
    step_heal::heal(&topology).expect("healing").0
}

/// Triangle edges of a solid that no neighbouring triangle closes.
fn open_edges(topology: &Topology, solid_id: usize) -> usize {
    let mut uses: HashMap<[[u64; 3]; 2], i32> = HashMap::new();
    for shell_id in topology.solids[solid_id].shell_ids() {
        for &face_id in &topology.shells[shell_id].faces {
            for triangle in topology.triangulate_face(face_id) {
                let corners = triangle.map(|point| point.map(|value| (value + 0.0).to_bits()));
                for index in 0..3 {
                    let (from, to) = (corners[index], corners[(index + 1) % 3]);
                    if from < to {
                        *uses.entry([from, to]).or_default() += 1;
                    } else if to < from {
                        *uses.entry([to, from]).or_default() -= 1;
                    }
                }
            }
        }
    }
    uses.values().filter(|&&count| count != 0).count()
}

/// Solids written by OCCT 7.8, with the volume and area OCCT reports for them.
#[test]
fn occt_curved_solids_are_watertight_and_measure_correctly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel/step_surfaces");
    let solids = [
        ("cylinder", 1696.4600329384882, 791.681348704665),
        ("sphere", 523.598775598299, 314.1592653589792),
        ("torus", 1598.8759129765344, 1065.9172753177209),
        ("cone_tip", 314.15926535876827, 282.74333882297793),
        // Fillets, holes and arcs of a few hundredths of a millimetre.
        ("tiny_bracket", 0.10001468376117906, 2.4520393941100256),
    ];
    let check = |(name, volume, area): (&str, f64, f64)| {
        let text = std::fs::read(root.join(format!("{name}.step"))).expect("fixture");
        let topology = healed(&text);
        assert_eq!(topology.solids.len(), 1, "{name}");
        let properties = topology.solid_properties(0).expect("properties");
        let volume_error = (properties.volume / volume - 1.0).abs();
        let area_error = (properties.area / area - 1.0).abs();
        assert!(volume_error < 2e-3, "{name}: volume off by {volume_error:.2e}");
        assert!(area_error < 1e-3, "{name}: area off by {area_error:.2e}");
        assert_eq!(open_edges(&topology, 0), 0, "{name}: open edges");
    };
    std::thread::scope(|scope| {
        for solid in solids {
            scope.spawn(move || check(solid));
        }
    });
}

/// `FACE_BOUND`s may list a hole before the outer boundary.
#[test]
fn unmarked_face_bounds_are_accepted_in_any_order() {
    let text = std::fs::read_to_string(corpus_root().join("plate_with_hole.step")).unwrap();
    let mut swapped = 0;
    let reordered: Vec<String> = text
        .replace("FACE_OUTER_BOUND", "FACE_BOUND")
        .lines()
        .map(|line| {
            let Some((head, rest)) = line.split_once("(#").filter(|_| line.contains("ADVANCED_FACE"))
            else {
                return line.to_owned();
            };
            let (bounds, tail) = rest.split_once(')').expect("bound list");
            let mut bounds: Vec<&str> = bounds.split(',').collect();
            swapped += (bounds.len() > 1) as usize;
            bounds.reverse();
            let first = bounds[0].trim_start_matches('#').to_owned();
            let others: String = bounds[1..]
                .iter()
                .map(|bound| format!(",#{}", bound.trim_start_matches('#')))
                .collect();
            format!("{head}(#{first}{others}){tail}")
        })
        .collect();
    assert!(swapped >= 2, "the plate has two faces with a hole");
    let expected = healed(text.as_bytes()).solid_properties(0).unwrap();
    let topology = healed(reordered.join("\n").as_bytes());
    let actual = topology.solid_properties(0).unwrap();
    assert!((actual.volume / expected.volume - 1.0).abs() < 1e-9);
    assert_eq!(open_edges(&topology, 0), 0);
}
