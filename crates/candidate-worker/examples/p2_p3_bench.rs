//! P2 (whole-part cache vs pose-only zero-eval) and P3 (prismatic hole-count sweep)
//! release benchmarks for `cadpad-candidate-worker`.
//!
//! Run with:
//! `cargo run --release --locked -p cadpad-candidate-worker --example p2_p3_bench`

use cadpad_candidate_worker::Worker;
use cadpad_candidate_worker::finish::{ProfiledBoxShape, ProfiledHole};
use cadpad_candidate_worker::geometry::BoxShape;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
struct ModelState {
    base_width: f64,
    h2_diameter: f64,
    h4_diameter: f64,
    occ_a_pos: [f64; 3],
    occ_a_rot: [f64; 3],
}

fn temp_cache_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "cadpad-p2-p3-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn request(worker: &mut Worker, seq: u64, method: &str, revision: &str, params: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": seq,
        "protocol_version": 1,
        "worker_generation": worker.generation(),
        "producer": "cadpad-kernel-0.1",
        "producer_protocol": "cadpad-native-1",
        "revision": revision,
        "method": method,
        "params": params,
    });
    let resp = worker.handle_request(&req);
    assert!(resp.get("error").is_none(), "worker error on {method}: {resp}");
    resp
}

fn build_plan(state: ModelState) -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parts": [
            {
                "id": "part-a",
                "name": "PlateA",
                "key": "part-a-key",
                "density_kg_m3": 2700.0,
                "color": null,
                "features": [
                    {
                        "id": "feat:base",
                        "kind": "box",
                        "operation": "add",
                        "params": {"size": [state.base_width, 50.0, 12.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                        "suppressed": false,
                        "version": 1,
                    },
                    {
                        "id": "feat:h1",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {"at": [15.0, 25.0], "diameter": 6.0, "through": true},
                        "suppressed": false,
                        "version": 1,
                    },
                    {
                        "id": "feat:h2",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {"at": [35.0, 25.0], "diameter": state.h2_diameter, "through": true},
                        "suppressed": false,
                        "version": 1,
                    },
                    {
                        "id": "feat:h3",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {"at": [55.0, 25.0], "diameter": 6.0, "through": true},
                        "suppressed": false,
                        "version": 1,
                    },
                    {
                        "id": "feat:h4",
                        "kind": "hole",
                        "operation": "cut",
                        "params": {"at": [70.0, 25.0], "diameter": state.h4_diameter, "through": true},
                        "suppressed": false,
                        "version": 1,
                    }
                ],
                "references": [],
            },
            {
                "id": "part-b",
                "name": "BlockB",
                "key": "part-b-key",
                "density_kg_m3": 2700.0,
                "color": null,
                "features": [
                    {
                        "id": "feat:b_base",
                        "kind": "box",
                        "operation": "add",
                        "params": {"size": [40.0, 30.0, 10.0], "at": [0.0, 0.0, 0.0], "anchor": "corner"},
                        "suppressed": false,
                        "version": 1,
                    }
                ],
                "references": [],
            }
        ],
        "occurrences": [
            {
                "id": "occ-a",
                "name": "PlateA-1",
                "part": "part-a",
                "position": state.occ_a_pos,
                "rotation": state.occ_a_rot,
                "visible": true,
            },
            {
                "id": "occ-b",
                "name": "BlockB-1",
                "part": "part-b",
                "position": [120.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0],
                "visible": true,
            }
        ]
    })
}

fn parse_remesh_log_metric(logs: &str, key: &str) -> usize {
    for token in logs.split_whitespace() {
        if let Some(val) = token.strip_prefix(&format!("{key}=")) {
            if let Ok(n) = val.parse::<usize>() {
                return n;
            }
        }
    }
    0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn run_p2(out_csv: &Path) {
    let cache = temp_cache_dir("p2");
    let mut worker = Worker::new(cache.clone(), "gen-p2-bench".to_owned());

    let mut steps: Vec<(&'static str, ModelState)> = Vec::with_capacity(100);
    let mut cur = ModelState {
        base_width: 80.0,
        h2_diameter: 6.0,
        h4_diameter: 6.0,
        occ_a_pos: [0.0, 0.0, 0.0],
        occ_a_rot: [0.0, 0.0, 0.0],
    };

    // Step 1: initial cold build
    steps.push(("initial_build", cur));
    let mut history_stack: Vec<ModelState> = vec![cur];

    // Steps 2..=20 (19 steps): edit first feature
    for i in 1..=19 {
        cur.base_width = 80.0 + (i as f64) * 0.5;
        steps.push(("edit_first", cur));
        history_stack.push(cur);
    }

    // Steps 21..=40 (20 steps): edit middle feature
    for i in 1..=20 {
        cur.h2_diameter = 6.0 + (i as f64) * 0.1;
        steps.push(("edit_middle", cur));
        history_stack.push(cur);
    }

    // Steps 41..=60 (20 steps): edit last feature
    for i in 1..=20 {
        cur.h4_diameter = 6.0 + (i as f64) * 0.1;
        steps.push(("edit_last", cur));
        history_stack.push(cur);
    }

    // Steps 61..=75 (15 steps): undo
    let top = history_stack.len() - 1;
    for i in 1..=15 {
        let state = history_stack[top - i];
        steps.push(("undo", state));
    }

    // Steps 76..=90 (15 steps): redo
    for i in (0..15).rev() {
        let state = history_stack[top - i];
        steps.push(("redo", state));
    }
    cur = history_stack[top];

    // Steps 91..=100 (10 steps): pose-only edits (5 translation, 5 rotation+translation)
    for i in 1..=10 {
        let mut pose_state = cur;
        pose_state.occ_a_pos = [(i as f64) * 5.0, (i as f64) * 2.0, 0.0];
        if i > 5 {
            pose_state.occ_a_rot = [0.0, 0.0, ((i - 5) as f64) * 15.0];
        }
        steps.push(("pose_only", pose_state));
    }

    assert_eq!(steps.len(), 100);

    if let Some(parent) = out_csv.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut csv = BufWriter::new(File::create(out_csv).unwrap());
    writeln!(
        csv,
        "step,phase,revision,build_ms,remesh_ms,total_ms,solid_hits,solid_misses,mesh_hits,mesh_misses,mesh_transforms,part_a_fp_changed"
    )
    .unwrap();

    let mut reuse_meshes: Map<String, Value> = Map::new();
    let mut prev_part_a_fp = String::new();
    let mut seq = 0u64;
    let mut phase_stats: BTreeMap<&'static str, (usize, usize, usize, Vec<f64>, Vec<f64>)> =
        BTreeMap::new();

    for (idx, (phase, state)) in steps.iter().enumerate() {
        let step_num = idx + 1;
        let rev = format!("rev-{step_num:03}");
        let plan = build_plan(*state);

        seq += 1;
        let t_build = Instant::now();
        let build_resp = request(
            &mut worker,
            seq,
            "build",
            &rev,
            json!({"plan": plan, "generate_mesh": false, "deflection": 0.1}),
        );
        let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

        let solid_hits = build_resp["result"]["cache"]["solid_hits"]
            .as_u64()
            .unwrap() as usize;
        let solid_misses = build_resp["result"]["cache"]["solid_misses"]
            .as_u64()
            .unwrap() as usize;
        let part_a_fp = build_resp["result"]["parts"][0]["geometry_fingerprint"]["sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let fp_changed = part_a_fp != prev_part_a_fp;
        prev_part_a_fp = part_a_fp;

        seq += 1;
        let t_remesh = Instant::now();
        let remesh_resp = request(
            &mut worker,
            seq,
            "remesh",
            &rev,
            json!({"deflection": 0.1, "reuse_meshes": Value::Object(reuse_meshes.clone())}),
        );
        let remesh_ms = t_remesh.elapsed().as_secs_f64() * 1000.0;

        let remesh_logs = remesh_resp["result"]["logs"].as_str().unwrap_or("");
        let mesh_hits = parse_remesh_log_metric(remesh_logs, "mesh_hits");
        let mesh_misses = parse_remesh_log_metric(remesh_logs, "mesh_misses");
        let mesh_transforms = parse_remesh_log_metric(remesh_logs, "mesh_transforms");

        if let Some(parts) = remesh_resp["result"]["parts"].as_array() {
            for part in parts {
                if let (Some(fp), Some(mesh)) = (
                    part["geometry_fingerprint"]["sha256"].as_str(),
                    part.get("mesh").filter(|m| m.is_object()),
                ) {
                    reuse_meshes.insert(fp.to_owned(), mesh.clone());
                }
            }
        }

        if matches!(*phase, "undo" | "redo" | "pose_only") {
            assert_eq!(
                solid_misses, 0,
                "step {step_num} ({phase}) had unexpected solid_misses={solid_misses}"
            );
            assert_eq!(
                solid_hits, 2,
                "step {step_num} ({phase}) expected solid_hits=2, got {solid_hits}"
            );
            assert_eq!(
                mesh_misses, 0,
                "step {step_num} ({phase}) had unexpected mesh_misses={mesh_misses}"
            );
        }

        let total_ms = build_ms + remesh_ms;
        writeln!(
            csv,
            "{step_num},{phase},{rev},{build_ms:.4},{remesh_ms:.4},{total_ms:.4},{solid_hits},{solid_misses},{mesh_hits},{mesh_misses},{mesh_transforms},{fp_changed}"
        )
        .unwrap();

        let entry = phase_stats
            .entry(*phase)
            .or_insert_with(|| (0, 0, 0, Vec::new(), Vec::new()));
        entry.0 += 1;
        entry.1 += solid_hits;
        entry.2 += solid_misses;
        entry.3.push(build_ms);
        entry.4.push(remesh_ms);
    }

    csv.flush().unwrap();
    let _ = fs::remove_dir_all(&cache);

    println!("=== P2: 100-Step History Summary ===");
    for phase in [
        "initial_build",
        "edit_first",
        "edit_middle",
        "edit_last",
        "undo",
        "redo",
        "pose_only",
    ] {
        let (count, hits, misses, mut builds, mut remeshes) = phase_stats.remove(phase).unwrap();
        builds.sort_by(|a, b| a.total_cmp(b));
        remeshes.sort_by(|a, b| a.total_cmp(b));
        println!(
            "phase={phase:13} steps={count:2} solid_hits={hits:3} solid_misses={misses:2} build_p50={:.3}ms build_p95={:.3}ms remesh_p50={:.3}ms remesh_p95={:.3}ms",
            percentile(&builds, 0.50),
            percentile(&builds, 0.95),
            percentile(&remeshes, 0.50),
            percentile(&remeshes, 0.95),
        );
    }
}

fn run_p3(out_csv: &Path) {
    let configs: &[(usize, usize)] = &[(1, 1), (5, 2), (10, 10), (40, 25)];
    let pitch = 12.0_f64;
    let radius = 2.5_f64;
    let margin = 10.0_f64;
    let thickness = 10.0_f64;
    let samples = 25usize;
    let warmup = 2usize;

    if let Some(parent) = out_csv.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut csv = BufWriter::new(File::create(out_csv).unwrap());
    writeln!(
        csv,
        "variant,hole_count,cols,rows,sample_index,build_ms,volume_mm3,expected_volume_mm3,rel_volume_err,face_count,hole_wall_role_count"
    )
    .unwrap();

    println!("=== P3: Prismatic Hole-Count Sweep ===");
    for &(cols, rows) in configs {
        let n = cols * rows;
        let width = 2.0 * (margin + radius) + ((cols - 1) as f64) * pitch;
        let depth = 2.0 * (margin + radius) + ((rows - 1) as f64) * pitch;
        let base = BoxShape {
            min: [0.0, 0.0, 0.0],
            max: [width, depth, thickness],
            feature_id: "feat:base".to_owned(),
        };
        let mut centers = Vec::with_capacity(n);
        for r in 0..rows {
            for c in 0..cols {
                centers.push([
                    margin + radius + (c as f64) * pitch,
                    margin + radius + (r as f64) * pitch,
                ]);
            }
        }
        let expected_vol = width * depth * thickness - (n as f64) * PI * radius * radius * thickness;

        // 1. hole_pattern
        for _ in 0..warmup {
            let _ = ProfiledBoxShape::hole_pattern(&base, radius, centers.clone(), "feat:hole")
                .unwrap();
        }
        let mut times_pattern = Vec::with_capacity(samples);
        for sample_idx in 0..samples {
            let c_clone = centers.clone();
            let t0 = Instant::now();
            let shape =
                ProfiledBoxShape::hole_pattern(&base, radius, c_clone, "feat:hole").unwrap();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let vol = shape.volume();
            let rel_err = (vol - expected_vol).abs() / expected_vol;
            assert!(rel_err < 1.0e-12, "hole_pattern volume mismatch: {rel_err}");
            let face_count = shape.face_count();
            assert_eq!(face_count, 6 + n);
            let wall_roles = shape
                .feature_roles()
                .iter()
                .filter(|(role, _)| role == "feat:hole/wall")
                .count();
            assert_eq!(wall_roles, n);
            times_pattern.push(ms);
            writeln!(
                csv,
                "hole_pattern,{n},{cols},{rows},{sample_idx},{ms:.4},{vol:.6},{expected_vol:.6},{rel_err:.3e},{face_count},{wall_roles}"
            )
            .unwrap();
        }
        times_pattern.sort_by(|a, b| a.total_cmp(b));
        println!(
            "variant=hole_pattern n={n:4} ({cols}x{rows}) p50={:.3}ms p95={:.3}ms max={:.3}ms faces={} wall_roles={}",
            percentile(&times_pattern, 0.50),
            percentile(&times_pattern, 0.95),
            *times_pattern.last().unwrap(),
            6 + n,
            n
        );

        // 2. multi_hole
        let holes: Vec<ProfiledHole> = centers
            .iter()
            .enumerate()
            .map(|(i, &center)| ProfiledHole {
                feature_id: format!("feat:hole_{i}"),
                center,
                radius,
            })
            .collect();
        for _ in 0..warmup {
            let _ = ProfiledBoxShape::multi_hole(&base, holes.clone()).unwrap();
        }
        let mut times_multi = Vec::with_capacity(samples);
        for sample_idx in 0..samples {
            let h_clone = holes.clone();
            let t0 = Instant::now();
            let shape = ProfiledBoxShape::multi_hole(&base, h_clone).unwrap();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let vol = shape.volume();
            let rel_err = (vol - expected_vol).abs() / expected_vol;
            assert!(rel_err < 1.0e-12, "multi_hole volume mismatch: {rel_err}");
            let face_count = shape.face_count();
            assert_eq!(face_count, 6 + n);
            let wall_roles = shape
                .feature_roles()
                .iter()
                .filter(|(role, _)| role.ends_with("/wall"))
                .count();
            assert_eq!(wall_roles, n);
            times_multi.push(ms);
            writeln!(
                csv,
                "multi_hole,{n},{cols},{rows},{sample_idx},{ms:.4},{vol:.6},{expected_vol:.6},{rel_err:.3e},{face_count},{wall_roles}"
            )
            .unwrap();
        }
        times_multi.sort_by(|a, b| a.total_cmp(b));
        println!(
            "variant=multi_hole   n={n:4} ({cols}x{rows}) p50={:.3}ms p95={:.3}ms max={:.3}ms faces={} wall_roles={}",
            percentile(&times_multi, 0.50),
            percentile(&times_multi, 0.95),
            *times_multi.last().unwrap(),
            6 + n,
            n
        );
    }
    csv.flush().unwrap();
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    run_p2(&root.join("docs/kernel-experiments/data/P2/samples.csv"));
    run_p3(&root.join("docs/kernel-experiments/data/P3/samples.csv"));
}
