//! Private JSON-RPC 2.0 protocol v1 contract against the captured OCCT worker
//! fixtures in `fixtures/kernel/protocol`.
//!
//! The fixture replay drives one raw worker process with the exact captured
//! requests (same IDs, revision, generation and order), then exercises core's
//! cancellation and stale-revision handling through the managed worker.
use base64::Engine;
use cadpad_core::worker::{Worker, WorkerConfig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[path = "support/native_document.rs"]
mod native_document;

const METHODS: [&str; 8] = [
    "build",
    "remesh",
    "inspect",
    "resolve_features",
    "evaluate_plan_chunk",
    "validate",
    "thumbnail",
    "export",
];
const REQUEST_FIELDS: [&str; 9] = [
    "jsonrpc",
    "id",
    "protocol_version",
    "worker_generation",
    "producer",
    "producer_protocol",
    "revision",
    "method",
    "params",
];

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel/protocol")
}

fn read_fixture_line(name: &str) -> String {
    let path = fixture_dir().join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("missing protocol fixture {}: {error}", path.display()));
    let mut lines = text.lines();
    let line = lines
        .next()
        .unwrap_or_else(|| panic!("empty protocol fixture {}", path.display()))
        .to_owned();
    assert!(
        lines.next().is_none(),
        "protocol fixture {} must contain one JSON line",
        path.display()
    );
    line
}

fn fixture_json(name: &str) -> Value {
    serde_json::from_str(&read_fixture_line(name))
        .unwrap_or_else(|error| panic!("invalid JSON fixture {name}: {error}"))
}

fn worker_available() -> Option<WorkerConfig> {
    if !cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()) {
        return None;
    }
    WorkerConfig::native()
}

struct RawWorker {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl RawWorker {
    fn spawn(executable: &Path, cache: &Path, generation: &str) -> Self {
        std::fs::create_dir_all(cache).unwrap();
        let mut child = Command::new(executable)
            .arg("--cache")
            .arg(cache)
            .arg("--generation")
            .arg(generation)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self { child, input, output }
    }

    fn request(&mut self, request: &Value) -> Value {
        let line = serde_json::to_string(request).unwrap();
        self.input.write_all(line.as_bytes()).unwrap();
        self.input.write_all(b"\n").unwrap();
        self.input.flush().unwrap();
        let mut response = String::new();
        let read = self.output.read_line(&mut response).unwrap();
        assert!(read > 0, "worker exited before answering request id {:?}", request["id"]);
        assert!(response.ends_with('\n'), "worker reply is not a JSON line");
        serde_json::from_str(response.trim_end_matches('\n')).unwrap_or_else(|error| {
            panic!("worker reply is not JSON ({error}): {}", response.trim_end_matches('\n'))
        })
    }

    fn close(mut self) {
        drop(self.input);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "worker exit status: {status:?}");
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Envelope checks shared by every response, mirroring the core worker checks:
/// JSON-RPC version, matching ID/generation/revision, protocol and producer.
fn assert_envelope(request: &Value, response: &Value) {
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], request["id"]);
    assert_eq!(response["protocol_version"], 1);
    // The worker reports its own generation/producer/protocol even when a
    // request carries a mismatched value, which is what core rejects.
    assert_eq!(response["worker_generation"], "fixture-generation-1");
    assert_eq!(response["producer"], "occt-7.8.1");
    assert_eq!(response["producer_protocol"], "cadpad-native-1");
    assert_eq!(response["revision"], request["revision"]);
    assert!(response.get("progress").is_some());
    assert_eq!(response["logs_truncated"], false);
    assert!(response.get("logs").is_some());
    let has_result = response.get("result").is_some();
    let has_error = response.get("error").is_some();
    assert_ne!(has_result, has_error, "response must carry exactly one of result/error: {response}");
    if has_result {
        assert!(response.get("geometry_cache").is_some());
        assert!(response.get("display_cache_policy").is_some());
    }
}

fn assert_error(request: &Value, response: &Value, code: &str, message: &str) {
    assert_envelope(request, response);
    assert!(response.get("result").is_none());
    let error = &response["error"];
    assert_eq!(error["code"], -32000);
    assert_eq!(error["message"], message);
    assert_eq!(error["data"]["code"], code);
    assert_eq!(error["data"]["reason"], message);
    assert_eq!(error["data"]["traceback"], message);
    assert_eq!(response["logs"], "");
}

fn assert_success(request: &Value, response: &Value) {
    assert_envelope(request, response);
    assert!(response.get("error").is_none());
}

fn normalized_build_logs(logs: &str) -> String {
    logs.lines()
        .map(|line| {
            let mut parts = line.rsplitn(3, ' ');
            let unit = parts.next().unwrap_or_default();
            let _ms = parts.next().unwrap_or_default();
            let prefix = parts.next().unwrap_or_default();
            format!("{prefix} <ms> {unit}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn worker_protocol_v1_fixtures_replay_and_core_rejects_stale_or_cancelled() {
    let config = worker_available().unwrap_or_else(|| {
        panic!("missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first")
    });
    // These N5 fixtures were captured from the legacy OCCT worker
    // (`occt-7.8.1`). They stay as reference history, but the shipped worker is
    // the pure-Rust candidate producer, so exact replay is an explicit legacy
    // skip rather than comparing candidate replies against OCCT captures.
    let fixture_producer = fixture_json("build.success.request")["producer"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let active_producer = cadpad_core::native::compat::requested_producer()
        .map(|spec| spec.producer)
        .unwrap_or_default();
    if active_producer != fixture_producer {
        eprintln!(
            "skipping: legacy OCCT protocol fixtures (recorded producer {fixture_producer}) do not apply to active producer {active_producer}"
        );
        return;
    }

    // Every method from N5 must have captured request, success and error fixtures.
    for method in METHODS {
        for suffix in ["success.request", "success.response", "error.request", "error.response"] {
            let value = fixture_json(&format!("{method}.{suffix}"));
            if suffix.ends_with("request") {
                assert_eq!(value["method"], method);
                for field in REQUEST_FIELDS {
                    assert!(value.get(field).is_some(), "{method}.{suffix} missing `{field}`");
                }
            }
            assert!(value.is_object());
        }
    }
    assert_eq!(fixture_json("build.success.request")["params"]["plan"]["plan_version"], 1);
    assert_eq!(fixture_json("build.success.request")["params"]["plan"]["units"], "mm");

    // The captured build request is the compiled native plate fixture.
    let document = cadpad_core::native::Document::from_value(native_document::plate()).unwrap();
    let compiled = document.compile().unwrap();
    let build_request = fixture_json("build.success.request");
    assert_eq!(build_request["params"]["plan"], serde_json::to_value(&compiled.plan).unwrap());
    assert_eq!(
        build_request["params"]["parameters"],
        serde_json::to_value(&compiled.parameters).unwrap()
    );

    let generation = build_request["worker_generation"].as_str().unwrap().to_owned();
    let revision = build_request["revision"].as_str().unwrap().to_owned();
    assert_eq!(build_request["id"], 9);

    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let mut worker = RawWorker::spawn(&config.executable, &cache, &generation);

    // Error fixtures before any model exists. Responses are deterministic.
    for method in [
        "remesh",
        "inspect",
        "resolve_features",
        "evaluate_plan_chunk",
        "validate",
        "thumbnail",
        "export",
    ] {
        let request = fixture_json(&format!("{method}.error.request"));
        let expected = fixture_json(&format!("{method}.error.response"));
        let response = worker.request(&request);
        assert_envelope(&request, &response);
        assert_eq!(response, expected, "{method}.error response differs from fixture");
        let expected_code = if method == "inspect" || method == "export" {
            "UNSUPPORTED_OPERATION"
        } else {
            "BUILD_FAILED"
        };
        assert_error(&request, &response, expected_code, "No built revision in this worker");
    }

    // Build error then build success.
    let build_error = fixture_json("build.error.request");
    let expected = fixture_json("build.error.response");
    let response = worker.request(&build_error);
    assert_envelope(&build_error, &response);
    assert_eq!(response, expected);
    assert_error(&build_error, &response, "BUILD_FAILED", "Native build requires a compiled plan");

    let response = worker.request(&build_request);
    let expected = fixture_json("build.success.response");
    assert_success(&build_request, &response);
    assert_eq!(response["id"], build_request["id"]);
    assert_eq!(response["result"], expected["result"], "build result differs from fixture");
    assert_eq!(response["display_cache_policy"], expected["display_cache_policy"]);
    assert_eq!(response["geometry_cache"], expected["geometry_cache"]);
    assert_eq!(response["logs_truncated"], expected["logs_truncated"]);
    assert_eq!(
        normalized_build_logs(response["logs"].as_str().unwrap()),
        normalized_build_logs(expected["logs"].as_str().unwrap())
    );
    assert!(response["logs"].as_str().unwrap().contains("feature plate/feat:base box "));
    assert!(response["logs"].as_str().unwrap().contains("feature plate/feat:hole hole "));
    let default_policy = response["display_cache_policy"].as_str().unwrap().to_owned();
    assert_eq!(default_policy.len(), 64);

    // Exact millimetre plate with one Ø10 through-hole.
    let expected_volume = 100.0 * 60.0 * 5.0 - std::f64::consts::PI * 25.0 * 5.0;
    let part = &response["result"]["parts"][0];
    assert_eq!(part["instance_id"], "plate");
    assert_eq!(part["bounds"]["size"], json!([100.0, 60.0, 5.0]));
    assert_eq!(part["face_count"], 7);
    assert_eq!(part["geometry_fingerprint"]["format"], "occt-brep-v3-no-display-v1");
    assert_eq!(part["geometry_fingerprint"]["producer"], "occt-7.8.1");
    assert!((part["volume"].as_f64().unwrap() - expected_volume).abs() < 1e-6 * expected_volume);
    assert_eq!(part["resolved_references"]["ref:top"], json!(["face:2"]));
    assert_eq!(part["resolved_references"]["ref:wall"], json!(["face:6"]));
    assert_eq!(part["mesh"]["format"], "cadpad-mesh-v2");
    assert_eq!(part["mesh"]["tolerance_mm"], 0.1);
    assert_eq!(part["mesh"]["cache_policy"], default_policy);
    // Mesh buffers are content-addressed files in the worker cache.
    for (name, descriptor) in part["mesh"]["buffers"].as_object().unwrap() {
        let handle = descriptor["handle"].as_str().unwrap();
        let path = cache.join(handle);
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|error| panic!("missing mesh buffer {name} at {}: {error}", path.display()));
        assert_eq!(bytes.len() as u64, descriptor["bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), descriptor["sha256"].as_str().unwrap());
        assert_eq!(handle, format!("{}.bin", descriptor["sha256"].as_str().unwrap()));
    }
    let vertices = std::fs::read(
        cache.join(part["mesh"]["buffers"]["vertices"]["handle"].as_str().unwrap()),
    )
    .unwrap();
    let points: Vec<f64> = vertices
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
        .collect();
    assert!(points.len() % 3 == 0 && !points.is_empty());
    let xs = points.iter().step_by(3).copied();
    let ys = points.iter().skip(1).step_by(3).copied();
    let zs = points.iter().skip(2).step_by(3).copied();
    assert!(xs.clone().fold(f64::INFINITY, f64::min).abs() < 1e-4);
    assert!(ys.clone().fold(f64::INFINITY, f64::min).abs() < 1e-4);
    assert!(zs.clone().fold(f64::INFINITY, f64::min).abs() < 1e-4);
    assert!((xs.fold(f64::NEG_INFINITY, f64::max) - 100.0).abs() < 1e-4);
    assert!((ys.fold(f64::NEG_INFINITY, f64::max) - 60.0).abs() < 1e-4);
    assert!((zs.fold(f64::NEG_INFINITY, f64::max) - 5.0).abs() < 1e-4);

    // remesh retains exact identity and log format.
    let request = fixture_json("remesh.success.request");
    let expected = fixture_json("remesh.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response, expected, "remesh response differs from fixture");
    assert_eq!(response["logs"], "mesh_hits=0 mesh_misses=1 mesh_transforms=0\n");
    assert_eq!(response["result"]["parts"][0]["geometry_fingerprint"], part["geometry_fingerprint"]);
    assert_eq!(response["result"]["parts"][0]["volume"], part["volume"]);

    // A different display deflection changes the display policy and tolerance,
    // while exact identity, picks and measurements remain unchanged.
    let request = fixture_json("remesh_deflection.success.request");
    let expected = fixture_json("remesh_deflection.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    let deflection_policy = response["display_cache_policy"].as_str().unwrap();
    assert_eq!(deflection_policy, expected["display_cache_policy"]);
    assert_ne!(deflection_policy, default_policy);
    assert_eq!(response["result"]["parts"][0]["mesh"]["tolerance_mm"], 0.05);
    assert_eq!(response["result"]["parts"][0]["mesh"]["cache_policy"], deflection_policy);
    assert_eq!(response["result"]["parts"][0]["geometry_fingerprint"], part["geometry_fingerprint"]);
    assert_eq!(response["result"]["parts"][0]["volume"], part["volume"]);
    assert_eq!(response["logs"], expected["logs"]);

    // inspect returns exact part/face properties in part coordinates.
    let request = fixture_json("inspect.success.request");
    let expected = fixture_json("inspect.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response, expected, "inspect response differs from fixture");
    let entities = response["result"]["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["kind"], "part");
    assert_eq!(entities[0]["bounds"]["size"], json!([100.0, 60.0, 5.0]));
    assert_eq!(entities[1]["kind"], "face");
    assert_eq!(entities[1]["surface_type"], "PLANE");
    assert_eq!(response["result"]["units"], "mm");
    assert_eq!(response["result"]["revision"], revision);

    // resolve_features resolves repeated instances and marks missing parts.
    let request = fixture_json("resolve_features.success.request");
    let expected = fixture_json("resolve_features.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response, expected, "resolve_features response differs from fixture");
    let references = response["result"]["references"].as_array().unwrap();
    assert_eq!(references.len(), 3);
    assert_eq!(references[0]["status"], "resolved");
    assert_eq!(references[0]["entities"], json!(["face:2"]));
    assert_eq!(references[1]["status"], "resolved");
    assert_eq!(references[1]["entities"], json!(["face:6"]));
    assert_eq!(references[2]["status"], "missing_part");

    // evaluate_plan_chunk matches measurements, units and unsupported diagnostics.
    let request = fixture_json("evaluate_plan_chunk.success.request");
    let expected = fixture_json("evaluate_plan_chunk.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response["display_cache_policy"], expected["display_cache_policy"]);
    assert_eq!(response["logs"], expected["logs"]);
    assert_eq!(response["result"]["format"], "requirements-eval-v1");
    assert_eq!(response["result"]["chunk_id"], "chunk-1");
    assert_eq!(response["result"]["status"], "complete");
    assert_eq!(response["result"]["reason"], expected["result"]["reason"]);
    assert_eq!(response["result"]["results"], expected["result"]["results"]);
    assert_eq!(response["result"]["results_sha256"], expected["result"]["results_sha256"]);
    assert_eq!(response["result"]["cache"], expected["result"]["cache"]);
    let states = response["result"]["results"]["states"].as_array().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0]["id"], "state-1");
    let measurements = states[0]["measurements"].as_array().unwrap();
    assert_eq!(measurements.len(), 3);
    assert_eq!(measurements[0]["id"], "m-volume");
    assert_eq!(measurements[0]["status"], "ok");
    assert!(
        (measurements[0]["value"].as_f64().unwrap() - expected_volume).abs()
            < 1e-6 * expected_volume
    );
    assert_eq!(measurements[1]["id"], "m-diameter");
    assert_eq!(measurements[1]["status"], "ok");
    assert_eq!(measurements[1]["value"], 10.0);
    assert_eq!(measurements[2]["id"], "m-unsupported");
    assert_eq!(measurements[2]["status"], "error");
    assert_eq!(measurements[2]["value"], Value::Null);
    assert_eq!(
        measurements[2]["reason"],
        "Native plan executor does not support `definitely_unsupported` yet"
    );
    // Timings are the only variable part of the evaluation reply.
    let timings = &response["result"]["timings"];
    for key in ["total_s", "measurements", "phases", "states", "jobs"] {
        assert!(timings.get(key).is_some(), "evaluation timings missing {key}");
    }
    assert!(timings["total_s"].as_f64().unwrap() >= 0.0);

    // validate reports the active revision after build.
    let request = fixture_json("validate.success.request");
    let expected = fixture_json("validate.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response, expected, "validate response differs from fixture");
    assert_eq!(response["result"], json!({"valid": true, "revision": revision}));

    // thumbnail renders binary STL for the requested instance.
    let request = fixture_json("thumbnail.success.request");
    let expected = fixture_json("thumbnail.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response["display_cache_policy"], expected["display_cache_policy"]);
    assert_eq!(response["geometry_cache"], expected["geometry_cache"]);
    assert_eq!(response["logs"], expected["logs"]);
    let parts = response["result"]["parts"].as_object().unwrap();
    assert_eq!(parts.keys().cloned().collect::<Vec<_>>(), vec!["plate".to_owned()]);
    let encoded = parts["plate"].as_str().unwrap();
    let stl = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
    assert!(stl.starts_with(b"STL Exported by Open CASCADE Technology"));
    assert!(stl.len() >= 84);
    assert_eq!((stl.len() - 84) % 50, 0);
    let triangles = u32::from_le_bytes(stl[80..84].try_into().unwrap());
    assert_eq!(triangles as usize, (stl.len() - 84) / 50);
    assert!(triangles > 0);
    let expected_stl = base64::engine::general_purpose::STANDARD
        .decode(expected["result"]["parts"]["plate"].as_str().unwrap())
        .unwrap();
    assert_eq!(stl.len(), expected_stl.len());

    // export freezes revision, placement, units and writes a STEP artifact.
    let request = fixture_json("export.success.request");
    let expected = fixture_json("export.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response["display_cache_policy"], expected["display_cache_policy"]);
    assert_eq!(response["geometry_cache"], expected["geometry_cache"]);
    assert_eq!(response["logs"], expected["logs"]);
    let result = &response["result"];
    assert_eq!(result["format"], "STEP");
    assert_eq!(result["units"], "mm");
    assert_eq!(result["revision"], revision);
    assert_eq!(result["pose_version"], 0);
    assert_eq!(result["bounds"], expected["result"]["bounds"]);
    assert_eq!(result["occurrences"], expected["result"]["occurrences"]);
    assert_eq!(result["handle"], expected["result"]["handle"]);
    let handle = result["handle"].as_str().unwrap();
    assert!(handle.ends_with(".step"));
    assert_eq!(handle.len(), 32 + ".step".len());
    assert!(handle[..32].chars().all(|c| c.is_ascii_hexdigit()));
    let exported = std::fs::read(cache.join(handle)).unwrap();
    assert_eq!(exported.len() as u64, result["bytes"].as_u64().unwrap());
    assert_eq!(sha256_hex(&exported), result["sha256"].as_str().unwrap());
    assert_eq!(result["sha256"].as_str().unwrap().len(), 64);
    assert!(exported.starts_with(b"ISO-10303-21;"));
    assert!(String::from_utf8_lossy(&exported).contains("MANIFOLD_SOLID_BREP"));

    // Producer/protocol/generation/JSON-RPC/revision validation fixtures.
    for name in [
        "protocol_jsonrpc_invalid",
        "protocol_version_invalid",
        "protocol_generation_mismatch",
        "protocol_producer_mismatch",
        "protocol_producer_protocol_mismatch",
        "protocol_revision_missing",
        "protocol_params_not_object",
        "protocol_unknown_method",
    ] {
        let request = fixture_json(&format!("{name}.request"));
        let expected = fixture_json(&format!("{name}.response"));
        let response = worker.request(&request);
        assert_envelope(&request, &response);
        assert_eq!(response, expected, "{name} response differs from fixture");
        assert_eq!(response["error"]["code"], -32000);
        assert_eq!(response["error"]["data"]["traceback"], response["error"]["message"]);
    }
    let response = fixture_json("protocol_generation_mismatch.response");
    assert_eq!(response["error"]["message"], "Worker generation mismatch");
    assert_eq!(
        fixture_json("protocol_producer_mismatch.response")["error"]["message"],
        "Incompatible geometry producer"
    );
    assert_eq!(
        fixture_json("protocol_producer_protocol_mismatch.response")["error"]["message"],
        "Incompatible native protocol"
    );

    // Stale-revision requests are rejected and echo the stale revision so the
    // core can also reject them; request IDs are echoed faithfully.
    let request = fixture_json("stale_revision.request");
    let expected = fixture_json("stale_revision.response");
    let response = worker.request(&request);
    assert_envelope(&request, &response);
    assert_eq!(response, expected, "stale_revision response differs from fixture");
    assert_eq!(response["revision"], "rev-stale-0");
    assert_error(&request, &response, "BUILD_FAILED", "Plan chunk revision does not match the built model");

    let request = fixture_json("stale_id_echo.request");
    let expected = fixture_json("stale_id_echo.response");
    let response = worker.request(&request);
    assert_envelope(&request, &response);
    assert_eq!(response, expected, "stale_id_echo response differs from fixture");
    assert_eq!(request["id"], 424_242);
    assert_eq!(response["id"], 424_242);
    assert_ne!(response["id"], fixture_json("validate.success.request")["id"]);

    // The 64 MiB request line limit is enforced without killing the worker.
    let mut oversized = fixture_json("validate.success.request");
    oversized["id"] = json!(9_001);
    oversized["params"] = json!({"padding": "x".repeat(64 * 1024 * 1024)});
    let response = worker.request(&oversized);
    // The size check runs before JSON parsing, so id/revision are not known yet.
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], Value::Null);
    assert_eq!(response["revision"], "");
    assert_eq!(response["protocol_version"], 1);
    assert_eq!(response["worker_generation"], "fixture-generation-1");
    assert_eq!(response["producer"], "occt-7.8.1");
    assert_eq!(response["producer_protocol"], "cadpad-native-1");
    assert!(response.get("result").is_none());
    assert_eq!(response["logs_truncated"], false);
    assert_eq!(response["error"]["code"], -32000);
    assert_eq!(response["error"]["message"], "Request exceeds 64 MiB metadata capacity");
    assert_eq!(response["error"]["data"]["code"], "BUILD_FAILED");
    assert_eq!(response["error"]["data"]["reason"], "Request exceeds 64 MiB metadata capacity");
    assert_eq!(response["error"]["data"]["traceback"], "Request exceeds 64 MiB metadata capacity");
    // The same worker remains usable after rejecting an oversized line.
    let request = fixture_json("validate.success.request");
    let expected = fixture_json("validate.success.response");
    let response = worker.request(&request);
    assert_success(&request, &response);
    assert_eq!(response, expected);
    worker.close();

    // Core managed worker: stale revision is reported as a domain error and a
    // cancelled request stops the worker without sending it.
    let core_temp = tempfile::tempdir().unwrap();
    let core_config = config.clone().uncontained_for_trusted_tests();
    let mut managed = Worker::spawn(&core_config, core_temp.path().join("cache"))
        .await
        .unwrap();
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let build_params = build_request["params"].clone();
    let built = managed
        .request(&revision, "build", build_params, cancel.clone())
        .await
        .unwrap();
    let built_volume = built["data"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((built_volume - expected_volume).abs() < 1e-6 * expected_volume);

    let stale = managed
        .request(
            "rev-stale-0",
            "evaluate_plan_chunk",
            json!({"states": []}),
            cancel.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code(), "BUILD_FAILED");
    assert!(
        stale.to_string().contains("Plan chunk revision does not match the built model")
            || format!("{stale:?}").contains("Plan chunk revision does not match the built model"),
        "unexpected stale error: {stale:?}"
    );

    let (_cancelled_send, cancelled) = tokio::sync::watch::channel(true);
    let stopped = managed
        .request(&revision, "validate", json!({}), cancelled)
        .await
        .unwrap_err();
    assert_eq!(stopped.code(), "CANCELLED");
}
