//! Native modeling benchmark: the coarse A06/A07 rows and the A03 per-stage
//! instrumentation.
//!
//! Run with: `cargo run --release -p cadpad-core --example native_benchmark`
//!
//! The coarse rows (`cold_open_build` … `budgets_met`) are the ones committed in
//! `docs/native-benchmarks.json`. The `stages`, `memory`, `cache`, `identity`,
//! `worker_restarts` and `fixture_sweep` blocks are the A03 report documented in
//! `docs/native-procedural-bench.md`:
//!
//! * `parse` and `compile` are timed in Rust on the same file bytes the workspace reads;
//! * `generator` times `generator::expand` cold and warm, with the evaluation counter;
//! * `kernel`, `tessellation` and `export` drive one worker directly (`Worker::spawn` +
//!   `Worker::request`) so the build, the remesh and the two exports are timed apart;
//! * `display` measures the artifact handoff the desktop performs (`Core::artifact` on
//!   every display buffer handle of the publication); the viewer upload itself is not
//!   measured headless;
//! * memory: the editor row is the kernel-tracked peak RSS of this process, the worker
//!   row samples the child worker process with `ps` after every stage request;
//! * cache hits: `solid_hits`/`solid_misses` come from the worker build reply, the
//!   generator row counts real evaluations, and display reuse is reported as whether
//!   the content-addressed buffer handles stayed identical between cold and repeat.
use cadpad_core::native::{Document, Edit, ExprValue, Session, generator, project};
use cadpad_core::worker::{Worker, WorkerConfig};
use cadpad_core::{Core, JobState};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats(samples: &mut Vec<f64>) -> Value {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    json!({
        "samples": samples.len(),
        "p50_ms": (percentile(samples, 0.50) * 100.0).round() / 100.0,
        "p95_ms": (percentile(samples, 0.95) * 100.0).round() / 100.0,
        "max_ms": (samples.last().copied().unwrap_or(0.0) * 100.0).round() / 100.0,
    })
}

fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

async fn wait_ok(core: &Core, ws: &str, job_id: &str) -> cadpad_core::Job {
    let done = core
        .wait_job(ws, job_id, Duration::from_secs(60), "bench")
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Succeeded, "{:?}", done.diagnostics);
    done
}

fn iso8601_utc(now: SystemTime) -> String {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days conversion.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        (of_day % 3600) / 60,
        of_day % 60
    )
}

fn revision() -> String {
    let head = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|text| !text.is_empty());
    let dirty = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .map(|output| !output.stdout.is_empty())
        .unwrap_or(false);
    match head {
        Some(head) if dirty => format!("{head}+dirty"),
        Some(head) => head,
        None => "unknown".to_owned(),
    }
}

/// Kernel-tracked peak RSS of this process in bytes (not sampled).
fn self_peak_rss_bytes() -> u64 {
    #[cfg(unix)]
    {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            let value = usage.ru_maxrss.max(0) as u64;
            // macOS reports bytes, Linux kilobytes.
            return if cfg!(target_os = "macos") {
                value
            } else {
                value.saturating_mul(1024)
            };
        }
        0
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Kernel-tracked peak RSS of this process in MiB (not sampled).
fn self_peak_rss_mib() -> f64 {
    self_peak_rss_bytes() as f64 / (1024.0 * 1024.0)
}

/// Peak RSS of the native worker children of this process in bytes, sampled with `ps`.
/// Called right after each worker stage request, so the peak covers the loaded shape.
fn worker_peak_rss_bytes() -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss=,comm="])
        .output();
    let Ok(output) = output else {
        return 0;
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut processes: Vec<(i64, i64, f64, String)> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(rss)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(pid), Ok(ppid), Ok(rss)) = (
            pid.parse::<i64>(),
            ppid.parse::<i64>(),
            rss.parse::<f64>(),
        ) else {
            continue;
        };
        let command: String = parts.collect::<Vec<_>>().join(" ");
        processes.push((pid, ppid, rss, command));
    }
    let own = std::process::id() as i64;
    let mut peak_kib = 0.0f64;
    for (pid, _, rss, command) in &processes {
        if !command.contains("cadpad-native-worker") {
            continue;
        }
        // Walk up the parent chain: the worker may sit under a containment guardian.
        let mut current = *pid;
        let mut is_descendant = false;
        for _ in 0..8 {
            let Some(parent) = processes
                .iter()
                .find(|(candidate, _, _, _)| *candidate == current)
                .map(|(_, ppid, _, _)| *ppid)
            else {
                break;
            };
            if parent == own {
                is_descendant = true;
                break;
            }
            if parent <= 1 || parent == current {
                break;
            }
            current = parent;
        }
        if is_descendant {
            peak_kib = peak_kib.max(*rss);
        }
    }
    (peak_kib * 1024.0).round().max(0.0) as u64
}

fn mesh_buffer_handles(model: &Value) -> Vec<String> {
    let mut handles = Vec::new();
    if let Some(parts) = model["parts"].as_array() {
        for part in parts {
            if let Some(buffers) = part["mesh"]["buffers"].as_object() {
                for buffer in buffers.values() {
                    if let Some(handle) = buffer["handle"].as_str() {
                        handles.push(handle.to_owned());
                    }
                }
            }
        }
    }
    handles
}

/// Entity IDs published for one part: every id under `features`.
fn part_entity_ids(part: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(features) = part["features"].as_object() {
        for entries in features.values() {
            if let Some(entries) = entries.as_array() {
                for entry in entries {
                    if let Some(id) = entry.as_str() {
                        ids.push(id.to_owned());
                    }
                }
            }
        }
    }
    ids
}

fn plate_document() -> Document {
    Document::from_value(json!({
        "schema":"cadpad.native/1","version":1,"name":"BenchPlate","units":"mm",
        "parameters":{"hole":{"value":10.0,"unit":"mm","minimum":2.0,"maximum":40.0}},
        "parts":[{"id":"part:plate","name":"plate","features":[
            {"id":"feat:base","kind":"box","params":{"size":[100,60,5],"anchor":"corner"}},
            {"id":"feat:hole","kind":"hole","params":{"diameter":"hole","at":[20,20]}}
        ]}],
        "occurrences":[{"id":"occ:plate","name":"plate","part":"part:plate"}],
        "outputs":[{"id":"out:plate","occurrences":["occ:plate"],"formats":["step","stl"]}]
    }))
    .unwrap()
}

struct CoreRows {
    cold: Vec<f64>,
    repeat: Vec<f64>,
    edit: Vec<f64>,
    undo: Vec<f64>,
    thumbnail: Vec<f64>,
    display: Vec<f64>,
    display_bytes: Vec<u64>,
    export: Vec<f64>,
    triangles: u64,
    volume_relative_error: f64,
    display_handles_cold: Vec<String>,
    display_handles_repeat: Vec<String>,
}

/// The end-to-end rows measured through `Core`, one fresh workspace per iteration.
async fn measure_core(config: &WorkerConfig, plate: &Document, iterations: usize) -> CoreRows {
    let mut rows = CoreRows {
        cold: Vec::new(),
        repeat: Vec::new(),
        edit: Vec::new(),
        undo: Vec::new(),
        thumbnail: Vec::new(),
        display: Vec::new(),
        display_bytes: Vec::new(),
        export: Vec::new(),
        triangles: 0,
        volume_relative_error: 0.0,
        display_handles_cold: Vec::new(),
        display_handles_repeat: Vec::new(),
    };
    for i in 0..iterations {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("plate.cadpad");
        project::save(&path, plate).unwrap();
        let core = Core::open(temp.path().join("app"), config.clone())
            .await
            .unwrap();

        let t0 = Instant::now();
        let opened = core.open_native(&path, "bench").await.unwrap();
        let job = core
            .build(&opened.workspace_id, &opened.base_revision, &opened.draft.id, "bench")
            .await
            .unwrap();
        let built = wait_ok(&core, &opened.workspace_id, &job.id).await;
        rows.cold.push(t0.elapsed().as_secs_f64() * 1000.0);
        let rev1 = built.resulting_revision.unwrap();

        if i == 0 {
            let proj = core.get_project(&opened.workspace_id).await.unwrap();
            let part = &proj["model"]["parts"][0];
            let part_id = part["instance_id"].as_str().unwrap();
            let inspected = core
                .query_as_actor(
                    "bench",
                    &opened.workspace_id,
                    &rev1,
                    "inspect",
                    json!({"entities":[{"instance_id":part_id,"entity_id":"part:0"}],"pose_version":0}),
                )
                .await
                .unwrap();
            let vol = inspected["entities"][0]["volume"]
                .as_f64()
                .or_else(|| part["volume"].as_f64())
                .unwrap_or(0.0);
            let analytic = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
            rows.volume_relative_error = (vol - analytic).abs() / analytic;
            let stl = core
                .query_as_actor("bench", &opened.workspace_id, &rev1, "export", json!({"format":"STL","pose_version":0}))
                .await
                .unwrap();
            let stl_bytes = core.artifact(&opened.workspace_id, &rev1, stl["handle"].as_str().unwrap()).await.unwrap();
            rows.triangles = u32::from_le_bytes(stl_bytes[80..84].try_into().unwrap()) as u64;
        }

        // Display handoff: read every display buffer the publication points at.
        let publication = core.get_project(&opened.workspace_id).await.unwrap();
        let handles = mesh_buffer_handles(&publication["model"]);
        let t_display = Instant::now();
        let mut display_total_bytes = 0u64;
        for handle in &handles {
            let bytes = core
                .artifact(&opened.workspace_id, &rev1, handle)
                .await
                .unwrap();
            assert!(!bytes.is_empty());
            display_total_bytes += bytes.len() as u64;
        }
        rows.display.push(t_display.elapsed().as_secs_f64() * 1000.0);
        rows.display_bytes.push(display_total_bytes);
        if rows.display_handles_cold.is_empty() {
            rows.display_handles_cold = handles.clone();
        }

        // Repeat open (warm worker)
        let t1 = Instant::now();
        let reopened = core.open_native(&path, "bench").await.unwrap();
        let job_r = core
            .build(
                &reopened.workspace_id,
                &reopened.base_revision,
                &reopened.draft.id,
                "bench",
            )
            .await
            .unwrap();
        let _ = wait_ok(&core, &reopened.workspace_id, &job_r.id).await;
        rows.repeat.push(t1.elapsed().as_secs_f64() * 1000.0);
        let repeat_publication = core.get_project(&reopened.workspace_id).await.unwrap();
        if rows.display_handles_repeat.is_empty() {
            rows.display_handles_repeat = mesh_buffer_handles(&repeat_publication["model"]);
        }

        // Parameter edit + rebuild
        let t2 = Instant::now();
        let (draft, _, _) = core
            .edit_native(
                &opened.workspace_id,
                &rev1,
                None,
                Edit::SetParameter {
                    name: "hole".into(),
                    value: ExprValue::Number(8.0),
                },
                false,
                "bench",
            )
            .await
            .unwrap();
        let job_e = core
            .build(&opened.workspace_id, &rev1, &draft.id, "bench")
            .await
            .unwrap();
        let built_e = wait_ok(&core, &opened.workspace_id, &job_e.id).await;
        rows.edit.push(t2.elapsed().as_secs_f64() * 1000.0);
        let rev2 = built_e.resulting_revision.unwrap();

        // Undo rebuild
        let t3 = Instant::now();
        let job_u = core.undo(&opened.workspace_id, &rev2, "bench").await.unwrap();
        let built_u = wait_ok(&core, &opened.workspace_id, &job_u.id).await;
        rows.undo.push(t3.elapsed().as_secs_f64() * 1000.0);
        let rev3 = built_u.resulting_revision.unwrap();

        // Thumbnail
        let proj_dir = temp.path().join("proj");
        core.save_project_folder(&opened.workspace_id, &rev3, Some(proj_dir.clone()))
            .await
            .unwrap();
        let t4 = Instant::now();
        let _ = core
            .project_mesh_thumbnail(&opened.workspace_id, "plate.cadpad#$native", 256)
            .await
            .unwrap();
        rows.thumbnail.push(t4.elapsed().as_secs_f64() * 1000.0);

        // STEP + STL export
        let t5 = Instant::now();
        let _ = core
            .query_as_actor("bench", &opened.workspace_id, &rev3, "export", json!({"format":"STEP","pose_version":0}))
            .await
            .unwrap();
        let _ = core
            .query_as_actor("bench", &opened.workspace_id, &rev3, "export", json!({"format":"STL","pose_version":0}))
            .await
            .unwrap();
        rows.export.push(t5.elapsed().as_secs_f64() * 1000.0);
    }
    rows
}

struct GeneratorStage {
    cold_ms: f64,
    warm_ms: f64,
    cold_evaluations: u64,
    warm_evaluations: u64,
    document_compile_cold_ms: f64,
    document_compile_warm_ms: f64,
    document_compile_ok: bool,
    document_compile_error: String,
}

/// Generator stage: one validated expansion, then a cache hit on the same inputs.
fn measure_generator() -> GeneratorStage {
    let code = "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 2, 3] }); return { outputs: { base: b } }; }";
    let digest = cadpad_core::portable::bytes_hash(code.as_bytes());
    let definition = generator::Generator {
        api: generator::GENERATOR_API_VERSION,
        source: generator::GeneratorSource::managed(digest.clone()),
        inputs: BTreeMap::from([(
            "w".to_owned(),
            generator::GeneratorBinding::Parameter {
                parameter: "w".to_owned(),
            },
        )]),
        outputs: vec!["base".to_owned()],
        description: None,
    };
    let sources = BTreeMap::from([(generator::managed_path(&digest), code.to_owned())]);
    let inputs = BTreeMap::from([("w".to_owned(), json!(4.0))]);
    generator::clear_cache();
    generator::reset_evaluation_count();
    let started = Instant::now();
    let cold = generator::expand("gen:bench", &definition, &inputs, &sources, "bench");
    let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
    let cold_evaluations = generator::evaluation_count();
    let started = Instant::now();
    let warm = generator::expand("gen:bench", &definition, &inputs, &sources, "bench");
    let warm_ms = started.elapsed().as_secs_f64() * 1000.0;
    let warm_evaluations = generator::evaluation_count() - cold_evaluations;
    assert!(cold.is_ok(), "generator fixture must expand: {:?}", cold.err());
    assert!(warm.is_ok());

    // The same definition inside a document: compile cold and warm.
    let document_value = json!({
        "schema":"cadpad.native/1","version":1,"name":"BenchGenerated","units":"mm",
        "parameters":{"w":{"value":4.0,"unit":"mm","minimum":1.0,"maximum":40.0}},
        "generators":{"gen:base":{
            "api":1,
            "source":{"kind":"project","path":generator::managed_path(&digest),"digest":digest},
            "inputs":{"w":{"kind":"parameter","parameter":"w"}},
            "outputs":["base"]
        }},
        "parts":[{"id":"part:body","name":"body","features":[
            {"id":"feat:gen","kind":"generator","params":{"generator":"gen:base"}}
        ]}],
        "occurrences":[{"id":"occ:body","name":"body","part":"part:body"}],
        "outputs":[{"id":"out:body","occurrences":["occ:body"],"formats":["step"]}]
    });
    let mut document_compile_cold_ms = 0.0;
    let mut document_compile_warm_ms = 0.0;
    let mut document_compile_ok = false;
    let mut document_compile_error = String::new();
    match Document::from_value(document_value) {
        Ok(document) => {
            generator::clear_cache();
            let started = Instant::now();
            let compiled = document.compile_with_sources(&sources);
            document_compile_cold_ms = started.elapsed().as_secs_f64() * 1000.0;
            match compiled {
                Ok(_) => {
                    document_compile_ok = true;
                    let started = Instant::now();
                    let _ = document.compile_with_sources(&sources).unwrap();
                    document_compile_warm_ms = started.elapsed().as_secs_f64() * 1000.0;
                }
                Err(error) => document_compile_error = format!("{error}"),
            }
        }
        Err(error) => document_compile_error = format!("{error}"),
    }
    GeneratorStage {
        cold_ms,
        warm_ms,
        cold_evaluations,
        warm_evaluations,
        document_compile_cold_ms,
        document_compile_warm_ms,
        document_compile_ok,
        document_compile_error,
    }
}

struct StageRows {
    parse: Vec<f64>,
    compile: Vec<f64>,
    kernel_cold: Vec<f64>,
    kernel_warm: Vec<f64>,
    kernel_restart: Vec<f64>,
    tessellation: Vec<f64>,
    export_step: Vec<f64>,
    export_stl: Vec<f64>,
    worker_spawn: Vec<f64>,
    cold_solid_hits: Vec<f64>,
    warm_solid_hits: Vec<f64>,
    restart_solid_hits: Vec<f64>,
    cold_solid_misses: Vec<f64>,
    warm_solid_misses: Vec<f64>,
    restart_solid_misses: Vec<f64>,
    ipc_build_bytes: Vec<u64>,
    sample_worker_peak_rss_bytes: Vec<u64>,
    sample_editor_peak_rss_bytes: Vec<u64>,
    worker_restarts: u64,
    worker_peak_rss_bytes: u64,
}

/// Stage rows measured apart: Rust parse/compile, then one directly driven worker for
/// kernel, tessellation and export, a second worker for the restart row.
async fn measure_stages(
    config: &WorkerConfig,
    fixture_bytes: &[u8],
    iterations: usize,
) -> StageRows {
    let mut rows = StageRows {
        parse: Vec::new(),
        compile: Vec::new(),
        kernel_cold: Vec::new(),
        kernel_warm: Vec::new(),
        kernel_restart: Vec::new(),
        tessellation: Vec::new(),
        export_step: Vec::new(),
        export_stl: Vec::new(),
        worker_spawn: Vec::new(),
        cold_solid_hits: Vec::new(),
        warm_solid_hits: Vec::new(),
        restart_solid_hits: Vec::new(),
        cold_solid_misses: Vec::new(),
        warm_solid_misses: Vec::new(),
        restart_solid_misses: Vec::new(),
        ipc_build_bytes: Vec::new(),
        sample_worker_peak_rss_bytes: Vec::new(),
        sample_editor_peak_rss_bytes: Vec::new(),
        worker_restarts: 0,
        worker_peak_rss_bytes: 0,
    };
    let (_cancel_send, cancel) = tokio::sync::watch::channel(false);
    for _ in 0..iterations {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("project");
        let cache_dir = temp.path().join("cache");
        let solid_cache = temp.path().join("shape-cache");
        std::fs::create_dir_all(&source_root).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::create_dir_all(&solid_cache).unwrap();

        // Stage 1: parse the file bytes.
        let started = Instant::now();
        let document = Document::parse(fixture_bytes).unwrap();
        rows.parse.push(started.elapsed().as_secs_f64() * 1000.0);

        // Stage 2: compile the document into the typed plan and node keys.
        let started = Instant::now();
        let compiled = document.compile().unwrap();
        rows.compile.push(started.elapsed().as_secs_f64() * 1000.0);
        let plan = serde_json::to_value(&compiled.plan).unwrap();
        let build_params = json!({
            "plan": plan,
            "generate_mesh": false,
            "source_root": source_root.to_string_lossy(),
            "solid_cache": solid_cache.to_string_lossy(),
        });

        // Stages 4–7: one worker, cold shape cache.
        let mut iter_worker_peak_bytes = 0u64;
        let ipc_req_bytes = serde_json::to_vec(&build_params).map(|v| v.len() as u64).unwrap_or(0);
        let started = Instant::now();
        let mut worker = Worker::spawn(config, cache_dir.clone()).await.unwrap();
        rows.worker_spawn.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let cold_reply = worker
            .request("bench", "build", build_params.clone(), cancel.clone())
            .await
            .unwrap();
        rows.kernel_cold.push(started.elapsed().as_secs_f64() * 1000.0);
        let ipc_resp_bytes = serde_json::to_vec(&cold_reply).map(|v| v.len() as u64).unwrap_or(0);
        rows.ipc_build_bytes.push(ipc_req_bytes + ipc_resp_bytes);
        rows.cold_solid_hits
            .push(cold_reply["data"]["cache"]["solid_hits"].as_f64().unwrap_or(0.0));
        rows.cold_solid_misses
            .push(cold_reply["data"]["cache"]["solid_misses"].as_f64().unwrap_or(0.0));
        iter_worker_peak_bytes = iter_worker_peak_bytes.max(worker_peak_rss_bytes());

        let started = Instant::now();
        let _ = worker
            .request("bench", "remesh", json!({"deflection":0.1}), cancel.clone())
            .await
            .unwrap();
        rows.tessellation.push(started.elapsed().as_secs_f64() * 1000.0);
        iter_worker_peak_bytes = iter_worker_peak_bytes.max(worker_peak_rss_bytes());

        let started = Instant::now();
        let _ = worker
            .request("bench", "export", json!({"format":"STEP"}), cancel.clone())
            .await
            .unwrap();
        rows.export_step.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let _ = worker
            .request("bench", "export", json!({"format":"STL"}), cancel.clone())
            .await
            .unwrap();
        rows.export_stl.push(started.elapsed().as_secs_f64() * 1000.0);
        iter_worker_peak_bytes = iter_worker_peak_bytes.max(worker_peak_rss_bytes());
        rows.worker_peak_rss_bytes = rows.worker_peak_rss_bytes.max(iter_worker_peak_bytes);
        rows.sample_worker_peak_rss_bytes.push(iter_worker_peak_bytes);
        rows.sample_editor_peak_rss_bytes.push(self_peak_rss_bytes());

        // Warm kernel row: same worker, same shape cache, one shape cache hit.
        let started = Instant::now();
        let warm_reply = worker
            .request("bench", "build", build_params.clone(), cancel.clone())
            .await
            .unwrap();
        rows.kernel_warm.push(started.elapsed().as_secs_f64() * 1000.0);
        rows.warm_solid_hits
            .push(warm_reply["data"]["cache"]["solid_hits"].as_f64().unwrap_or(0.0));
        rows.warm_solid_misses
            .push(warm_reply["data"]["cache"]["solid_misses"].as_f64().unwrap_or(0.0));
        let _ = worker.stop().await;

        // Restart row: a new worker process against the same shape cache.
        let mut restarted = Worker::spawn(config, cache_dir.clone()).await.unwrap();
        rows.worker_restarts += 1;
        let started = Instant::now();
        let restart_reply = restarted
            .request("bench", "build", build_params, cancel.clone())
            .await
            .unwrap();
        rows.kernel_restart.push(started.elapsed().as_secs_f64() * 1000.0);
        rows.restart_solid_hits
            .push(restart_reply["data"]["cache"]["solid_hits"].as_f64().unwrap_or(0.0));
        rows.restart_solid_misses
            .push(restart_reply["data"]["cache"]["solid_misses"].as_f64().unwrap_or(0.0));
        let _ = restarted.stop().await;
    }
    rows
}

struct IdentityRows {
    recomputed_part_keys_unchanged: usize,
    reused_part_keys_unchanged: usize,
    recomputed_part_keys_edited: usize,
    reused_part_keys_edited: usize,
    regenerated_entity_ids: usize,
    entity_ids_per_part: usize,
    unchanged_keys_stable: bool,
}

/// Identity: node keys that change on an edit, and the entity IDs that follow them.
async fn measure_identity(config: &WorkerConfig, fixture_bytes: &[u8]) -> IdentityRows {
    let document = Document::parse(fixture_bytes).unwrap();
    let compiled = document.compile().unwrap();
    let unchanged = document.compile().unwrap();
    let unchanged_invalidation = unchanged.invalidation_from(&compiled);
    let count_parts = |source: &[cadpad_core::native::doc::Node], changed: &BTreeSet<String>| -> (usize, usize) {
        let mut recomputed = 0;
        let mut reused = 0;
        for node in source.iter().filter(|node| node.kind == "part") {
            if changed.contains(&node.id) {
                recomputed += 1;
            } else {
                reused += 1;
            }
        }
        (recomputed, reused)
    };
    let (recomputed_part_keys_unchanged, reused_part_keys_unchanged) =
        count_parts(&unchanged.nodes, &unchanged_invalidation.changed);

    let mut session = Session::new(document.clone()).unwrap();
    let preview = session
        .commit(
            0,
            Edit::SetParameter {
                name: "hole".into(),
                value: ExprValue::Number(8.0),
            },
        )
        .unwrap();
    let edited_invalidation = preview.compiled.invalidation_from(&compiled);
    let (recomputed_part_keys_edited, reused_part_keys_edited) =
        count_parts(&preview.compiled.nodes, &edited_invalidation.changed);

    // Published entity IDs of the parts whose node key changed.
    let temp = tempfile::tempdir().unwrap();
    let cache_dir = temp.path().join("cache");
    let solid_cache = temp.path().join("shape-cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    std::fs::create_dir_all(&solid_cache).unwrap();
    let mut worker = Worker::spawn(config, cache_dir).await.unwrap();
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let edited_plan = serde_json::to_value(&preview.compiled.plan).unwrap();
    let reply = worker
        .request(
            "bench",
            "build",
            json!({
                "plan": edited_plan,
                "generate_mesh": false,
                "source_root": temp.path().to_string_lossy(),
                "solid_cache": solid_cache.to_string_lossy(),
            }),
            cancel,
        )
        .await
        .unwrap();
    let _ = worker.stop().await;
    let changed_part_ids: BTreeSet<String> = edited_invalidation
        .changed
        .iter()
        .filter_map(|id| id.strip_prefix("part:").map(str::to_owned))
        .collect();
    let mut regenerated_entity_ids = 0;
    let mut entity_ids_per_part = 0;
    if let Some(parts) = reply["data"]["parts"].as_array() {
        for part in parts {
            let plan_part = part["native"]["part"].as_str().unwrap_or_default().to_owned();
            let ids = part_entity_ids(part);
            if changed_part_ids.contains(&plan_part) {
                regenerated_entity_ids += ids.len();
            }
            entity_ids_per_part = entity_ids_per_part.max(ids.len());
        }
    }
    // An unchanged document keeps every part key, so nothing is recomputed.
    let unchanged_keys_stable = recomputed_part_keys_unchanged == 0
        && reused_part_keys_unchanged > 0
        && recomputed_part_keys_edited == 1;
    IdentityRows {
        recomputed_part_keys_unchanged,
        reused_part_keys_unchanged,
        recomputed_part_keys_edited,
        reused_part_keys_edited,
        regenerated_entity_ids,
        entity_ids_per_part,
        unchanged_keys_stable,
    }
}

/// Parse and compile each frozen procedural document fixture, when the directory is
/// present. No worker is involved, so this row is safe to run before the fixture set has
/// kernel-pass expectations attached.
fn fixture_sweep() -> Vec<Value> {
    let mut rows = Vec::new();
    let candidates = [
        ("rotor", "rotor.cadpad"),
        ("threaded_shaft", "threaded_shaft.cadpad"),
        ("two_instances", "two_instances.cadpad"),
        ("legacy_v0_plate", "legacy_v0_plate.cadpad"),
        ("step_import", "step_import.cadpad"),
    ];
    for (id, name) in candidates {
        let mut found = None;
        for prefix in ["", "../", "../../"] {
            let path = format!("{prefix}fixtures/procedural/{name}");
            if Path::new(&path).is_file() {
                found = Some(path);
                break;
            }
        }
        let Some(path) = found else {
            rows.push(json!({"fixture": id, "state": "missing"}));
            continue;
        };
        let bytes = std::fs::read(&path).unwrap();
        let started = Instant::now();
        let parsed = Document::parse(&bytes);
        let parse_ms = started.elapsed().as_secs_f64() * 1000.0;
        match parsed {
            Ok(document) => {
                let started = Instant::now();
                let compiled = document.compile();
                let compile_ms = started.elapsed().as_secs_f64() * 1000.0;
                match compiled {
                    Ok(compiled) => rows.push(json!({
                        "fixture": id,
                        "state": "parsed_and_compiled",
                        "bytes": bytes.len(),
                        "parse_ms": rounded(parse_ms),
                        "compile_ms": rounded(compile_ms),
                        "parts": compiled.plan.parts.len(),
                        "nodes": compiled.nodes.len(),
                    })),
                    Err(error) => rows.push(json!({
                        "fixture": id,
                        "state": "compile_error",
                        "bytes": bytes.len(),
                        "parse_ms": rounded(parse_ms),
                        "error": format!("{error}"),
                    })),
                }
            }
            Err(error) => rows.push(json!({
                "fixture": id,
                "state": "parse_error",
                "bytes": bytes.len(),
                "parse_ms": rounded(parse_ms),
                "error": format!("{error}"),
            })),
        }
    }
    rows
}

fn parse_cli_args() -> (usize, Option<std::path::PathBuf>) {
    let mut samples = 100usize;
    let mut csv_path: Option<std::path::PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--samples" => {
                let value = args
                    .next()
                    .expect("--samples requires an integer argument");
                samples = value.parse::<usize>().expect("--samples must be a positive integer");
                assert!(samples > 0, "--samples must be > 0");
            }
            "--csv" => {
                let value = args.next().expect("--csv requires a file path");
                csv_path = Some(std::path::PathBuf::from(value));
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    (samples, csv_path)
}

fn write_samples_csv(
    path: &Path,
    iterations: usize,
    fixture_bytes_len: usize,
    core_rows: &CoreRows,
    stage_rows: &StageRows,
) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).unwrap();
        }
    }
    let mut out = String::from(
        "sample_index,cold_open_build_ms,repeat_open_build_ms,parameter_edit_rebuild_ms,undo_rebuild_ms,native_thumbnail_ms,step_and_stl_export_ms,display_ms,parse_ms,compile_ms,worker_spawn_ms,kernel_cold_ms,kernel_warm_ms,kernel_restart_ms,tessellation_ms,export_step_ms,export_stl_ms,fixture_bytes,display_bytes,ipc_build_bytes,cold_solid_hits,cold_solid_misses,warm_solid_hits,warm_solid_misses,restart_solid_hits,restart_solid_misses,worker_peak_rss_bytes,editor_peak_rss_bytes\n",
    );
    for i in 0..iterations {
        out.push_str(&format!(
            "{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{},{},{},{},{},{},{},{},{},{},{}\n",
            i,
            core_rows.cold[i],
            core_rows.repeat[i],
            core_rows.edit[i],
            core_rows.undo[i],
            core_rows.thumbnail[i],
            core_rows.export[i],
            core_rows.display[i],
            stage_rows.parse[i],
            stage_rows.compile[i],
            stage_rows.worker_spawn[i],
            stage_rows.kernel_cold[i],
            stage_rows.kernel_warm[i],
            stage_rows.kernel_restart[i],
            stage_rows.tessellation[i],
            stage_rows.export_step[i],
            stage_rows.export_stl[i],
            fixture_bytes_len,
            core_rows.display_bytes[i],
            stage_rows.ipc_build_bytes[i],
            stage_rows.cold_solid_hits[i] as u64,
            stage_rows.cold_solid_misses[i] as u64,
            stage_rows.warm_solid_hits[i] as u64,
            stage_rows.warm_solid_misses[i] as u64,
            stage_rows.restart_solid_hits[i] as u64,
            stage_rows.restart_solid_misses[i] as u64,
            stage_rows.sample_worker_peak_rss_bytes[i],
            stage_rows.sample_editor_peak_rss_bytes[i],
        ));
    }
    std::fs::write(path, out).unwrap();
}

#[tokio::main]
async fn main() {
    let (iterations, csv_path) = parse_cli_args();
    let config = WorkerConfig::native()
        .expect("cadpad-native-worker-candidate must be built")
        .uncontained_for_trusted_tests();
    let plate = plate_document();
    let fixture_dir = tempfile::tempdir().unwrap();
    let fixture_path = fixture_dir.path().join("plate.cadpad");
    project::save(&fixture_path, &plate).unwrap();
    let fixture_bytes = std::fs::read(&fixture_path).unwrap();

    let core_rows = measure_core(&config, &plate, iterations).await;
    let stage_rows = measure_stages(&config, &fixture_bytes, iterations).await;
    if let Some(csv) = &csv_path {
        write_samples_csv(csv, iterations, fixture_bytes.len(), &core_rows, &stage_rows);
    }
    let generator_stage = measure_generator();
    let identity = measure_identity(&config, &fixture_bytes).await;
    let fixture_rows = fixture_sweep();

    let mut cold_ms = core_rows.cold;
    let mut repeat_ms = core_rows.repeat;
    let mut edit_ms = core_rows.edit;
    let mut undo_ms = core_rows.undo;
    let mut thumb_ms = core_rows.thumbnail;
    let mut export_ms = core_rows.export;
    let mut display_ms = core_rows.display;
    let mut parse_ms = stage_rows.parse;
    let mut compile_ms = stage_rows.compile;
    let mut kernel_cold_ms = stage_rows.kernel_cold;
    let mut kernel_warm_ms = stage_rows.kernel_warm;
    let mut kernel_restart_ms = stage_rows.kernel_restart;
    let mut tessellation_ms = stage_rows.tessellation;
    let mut export_step_ms = stage_rows.export_step;
    let mut export_stl_ms = stage_rows.export_stl;
    let mut worker_spawn_ms = stage_rows.worker_spawn;

    let display_handles_identical = core_rows.display_handles_cold == core_rows.display_handles_repeat
        && !core_rows.display_handles_cold.is_empty();
    let display_cache_hits = if display_handles_identical {
        core_rows.display_handles_repeat.len()
    } else {
        0
    };
    let display_cache_misses = if display_handles_identical {
        0
    } else {
        core_rows.display_handles_repeat.len()
    };

    let mut tessellation_stats = stats(&mut tessellation_ms);
    tessellation_stats["deflection_mm"] = json!(0.1);
    let report = json!({
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "recorded_at": iso8601_utc(SystemTime::now()),
        "revision": revision(),
        "platform": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH, "app_checksum": Value::Null},
        "conditions": {"cache": "cold_then_warm", "worker": "cold_then_warm_then_restarted", "samples": iterations, "fixture": "inline_plate (100x60x5 mm with a diameter 10 mm hole at 20,20)"},
        "fixtures": ["inline_plate"],
        "pending_fixtures": ["rotor", "threaded_shaft", "two_instances", "legacy_v0_plate", "step_import", "closed_cube", "damaged_open"],
        "cold_open_build": stats(&mut cold_ms),
        "repeat_open_build": stats(&mut repeat_ms),
        "parameter_edit_rebuild": stats(&mut edit_ms),
        "undo_rebuild": stats(&mut undo_ms),
        "native_thumbnail": stats(&mut thumb_ms),
        "step_and_stl_export": stats(&mut export_ms),
        "triangle_count": core_rows.triangles,
        "volume_relative_error": core_rows.volume_relative_error,
        "budgets_met": {
            "cold_p95_under_8000ms": percentile(&cold_ms, 0.95) < 8000.0,
            "repeat_p95_under_2000ms": percentile(&repeat_ms, 0.95) < 2000.0,
            "edit_p95_under_2000ms": percentile(&edit_ms, 0.95) < 2000.0,
            "undo_p95_under_2000ms": percentile(&undo_ms, 0.95) < 2000.0,
            "thumbnail_p95_under_2000ms": percentile(&thumb_ms, 0.95) < 2000.0,
            "export_p95_under_5000ms": percentile(&export_ms, 0.95) < 5000.0,
            "volume_error_under_1e_6": core_rows.volume_relative_error < 1e-6,
        },
        "stages": {
            "parse": stats(&mut parse_ms),
            "compile": stats(&mut compile_ms),
            "generator": {
                "cold_ms": rounded(generator_stage.cold_ms),
                "warm_ms": rounded(generator_stage.warm_ms),
                "cold_evaluations": generator_stage.cold_evaluations,
                "warm_evaluations": generator_stage.warm_evaluations,
                "document_compile_cold_ms": rounded(generator_stage.document_compile_cold_ms),
                "document_compile_warm_ms": rounded(generator_stage.document_compile_warm_ms),
                "document_compile_ok": generator_stage.document_compile_ok,
                "document_compile_error": generator_stage.document_compile_error,
            },
            "kernel_cold": stats(&mut kernel_cold_ms),
            "kernel_warm": stats(&mut kernel_warm_ms),
            "kernel_restart": stats(&mut kernel_restart_ms),
            "tessellation": tessellation_stats,
            "display": stats(&mut display_ms),
            "export_step": stats(&mut export_step_ms),
            "export_stl": stats(&mut export_stl_ms),
            "worker_spawn": stats(&mut worker_spawn_ms),
        },
        "cache": {
            "solid_hits_cold": percentile(&stage_rows.cold_solid_hits, 0.5),
            "solid_misses_cold": percentile(&stage_rows.cold_solid_misses, 0.5),
            "solid_hits_warm": percentile(&stage_rows.warm_solid_hits, 0.5),
            "solid_misses_warm": percentile(&stage_rows.warm_solid_misses, 0.5),
            "solid_hits_after_restart": percentile(&stage_rows.restart_solid_hits, 0.5),
            "solid_misses_after_restart": percentile(&stage_rows.restart_solid_misses, 0.5),
            "generator_evaluations": generator_stage.cold_evaluations,
            "generator_cache_hits": if generator_stage.warm_evaluations == 0 { 1 } else { 0 },
            "display_buffer_handles_identical": display_handles_identical,
            "display_cache_hits": display_cache_hits,
            "display_cache_misses": display_cache_misses,
        },
        "memory": {
            "worker_peak_rss_mib": rounded(stage_rows.worker_peak_rss_bytes as f64 / (1024.0 * 1024.0)),
            "editor_peak_rss_mib": rounded(self_peak_rss_mib()),
            "worker_peak_rss_bytes": stage_rows.worker_peak_rss_bytes,
            "editor_peak_rss_bytes": self_peak_rss_bytes(),
            "peak_rss_bytes": stage_rows.worker_peak_rss_bytes.max(self_peak_rss_bytes()),
            "worker_peak_method": "ps sample of the cadpad-native-worker child after every stage request",
            "editor_peak_method": "getrusage(RUSAGE_SELF).ru_maxrss at the end of the run",
        },
        "identity": {
            "recomputed_part_keys_unchanged": identity.recomputed_part_keys_unchanged,
            "reused_part_keys_unchanged": identity.reused_part_keys_unchanged,
            "recomputed_part_keys_edited": identity.recomputed_part_keys_edited,
            "reused_part_keys_edited": identity.reused_part_keys_edited,
            "regenerated_entity_ids": identity.regenerated_entity_ids,
            "entity_ids_per_part": identity.entity_ids_per_part,
            "unchanged_keys_stable": identity.unchanged_keys_stable,
        },
        "worker_restarts": stage_rows.worker_restarts,
        "fixture_sweep": fixture_rows,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
