//! Protocol smoke test for the pure-Rust candidate worker box slice.
//! Spawns the built binary over stdin/stdout and verifies the JSON-RPC
//! envelope, exact box publication, content-addressed mesh hashes, remesh,
//! inspect, resolve_features, validate, export and structured failures.
use cadpad_candidate_worker::MESH_FORMAT;
use cadpad_candidate_worker::mesh::stl_watertight_check;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn policy_for(deflection: &str) -> String {
    let policy = format!(
        "producer=cadpad-kernel-0.1;kernel=cadpad-kernel-0.1;fingerprint_format=cadpad-brep-v1-no-display-v1;mesh_format=cadpad-mesh-v2;deflection_mm={deflection}"
    );
    sha256_hex(policy.as_bytes())
}

struct RawWorker {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    generation: String,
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
        Self {
            child,
            input,
            output,
            generation: generation.to_owned(),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "protocol_version": 1,
            "worker_generation": self.generation,
            "producer": "cadpad-kernel-0.1",
            "producer_protocol": "cadpad-native-1",
            "revision": "rev-candidate-1",
            "method": method,
            "params": params,
        });
        let line = serde_json::to_string(&request).unwrap();
        self.input.write_all(line.as_bytes()).unwrap();
        self.input.write_all(b"\n").unwrap();
        self.input.flush().unwrap();
        let mut response = String::new();
        let read = self.output.read_line(&mut response).unwrap();
        assert!(read > 0, "worker closed stdout before replying to {method}");
        serde_json::from_str(response.trim_end_matches('\n')).unwrap()
    }

    fn close(mut self) {
        drop(self.input);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "worker exit status: {status:?}");
    }
}

fn assert_envelope(response: &Value) {
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 1);
    assert_eq!(response["protocol_version"], 1);
    assert_eq!(response["worker_generation"], "gen-candidate-smoke");
    assert_eq!(response["producer"], "cadpad-kernel-0.1");
    assert_eq!(response["producer_protocol"], "cadpad-native-1");
    assert_eq!(response["revision"], "rev-candidate-1");
    assert!(response.get("progress").is_some());
    assert_eq!(response["logs_truncated"], false);
    assert!(response["logs"].is_string());
    assert_eq!(
        response.get("result").is_some(),
        response.get("error").is_none()
    );
}

fn box_plan(size: [f64; 3], at: [f64; 3], anchor: &str, occurrence: Value) -> Value {
    let mut occurrence = occurrence;
    occurrence["id"] = json!("occ:body");
    occurrence["name"] = json!("body");
    occurrence["part"] = json!("part:body");
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "document_digest": "test",
        "parameters": {},
        "parts": [{
            "id": "part:body",
            "name": "body",
            "key": "body-key",
            "density_kg_m3": 2700.0,
            "color": null,
            "features": [{
                "id": "feat:box",
                "kind": "box",
                "operation": "add",
                "params": {"size": size, "at": at, "anchor": anchor},
                "suppressed": false,
                "version": 1,
            }],
            "references": [
                {"id": "ref:top", "feature": "feat:box", "role": "top", "expected": "one"}
            ],
        }],
        "occurrences": [occurrence],
        "outputs": [],
    })
}

#[test]
fn candidate_box_protocol_smoke() {
    let executable = Path::new(env!("CARGO_BIN_EXE_cadpad-native-worker-candidate"));
    let unique = format!(
        "cadpad-candidate-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let cache = PathBuf::from(std::env::temp_dir()).join(unique);
    let mut worker = RawWorker::spawn(executable, &cache, "gen-candidate-smoke");

    let plan = box_plan(
        [4.0, 6.0, 10.0],
        [1.0, 2.0, 3.0],
        "corner",
        json!({"position": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0]}),
    );
    let response = worker.request("build", json!({"plan": plan, "generate_mesh": true}));
    assert_envelope(&response);
    assert!(response.get("error").is_none(), "{response}");
    assert!(
        response["logs"]
            .as_str()
            .unwrap()
            .contains("feature body/feat:box box ")
    );
    let default_policy = policy_for("0.1");
    assert_eq!(response["display_cache_policy"], default_policy);

    let part = &response["result"]["parts"][0];
    assert_eq!(part["instance_id"], "body");
    assert_eq!(part["name"], "body");
    assert_eq!(part["position"], json!([10.0, 0.0, 0.0]));
    assert_eq!(part["bounds"]["min"], json!([1.0, 2.0, 3.0]));
    assert_eq!(part["bounds"]["max"], json!([5.0, 8.0, 13.0]));
    assert_eq!(part["bounds"]["size"], json!([4.0, 6.0, 10.0]));
    assert_eq!(part["volume"], 240.0);
    assert_eq!(part["area"], 248.0);
    assert_eq!(part["face_count"], 6);
    assert_eq!(part["edge_count"], 12);
    assert_eq!(part["shape_kind"], "Solid");
    assert_eq!(part["accuracy"], "exact");
    assert_eq!(part["units"], "mm");
    assert_eq!(part["visible"], true);
    assert_eq!(
        part["topology"],
        json!({"faces": 6, "edges": 12, "loose_edges": 0, "closed": true})
    );
    assert_eq!(
        part["native"],
        json!({"part": "part:body", "occurrence": "occ:body"})
    );
    assert_eq!(
        part["face_areas"],
        json!([60.0, 60.0, 40.0, 40.0, 24.0, 24.0])
    );
    assert_eq!(
        part["face_perimeters"],
        json!([32.0, 32.0, 28.0, 28.0, 20.0, 20.0])
    );
    assert_eq!(
        part["face_curved_perimeters"],
        json!([0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
    );
    assert_eq!(part["dimensions"].as_array().unwrap().len(), 3);
    assert_eq!(part["dimensions"][2]["value"], 10.0);
    assert_eq!(part["features"]["feat:box/top"], json!(["face:5"]));
    assert_eq!(part["features"]["feat:box/bottom"], json!(["face:4"]));
    assert_eq!(part["features"]["feat:box/x_min"], json!(["face:0"]));
    assert_eq!(part["features"]["feat:box/x_max"], json!(["face:1"]));
    assert_eq!(part["features"]["feat:box/y_min"], json!(["face:2"]));
    assert_eq!(part["features"]["feat:box/y_max"], json!(["face:3"]));
    assert_eq!(part["features"]["top"], json!(["face:5"]));
    assert_eq!(part["features"]["bottom"], json!(["face:4"]));
    for (key, kind) in part["feature_kinds"].as_object().unwrap() {
        assert!(part["features"].get(key).is_some());
        assert_eq!(kind["entity"], "face");
        assert_eq!(kind["count"], 1);
        assert_eq!(kind["faces"], 1);
        assert_eq!(kind["edges"], 0);
        assert_eq!(kind["hash"].as_str().unwrap().len(), 64);
    }
    assert_eq!(part["resolved_references"]["ref:top"], json!(["face:5"]));

    let fingerprint = &part["geometry_fingerprint"];
    assert_eq!(fingerprint["format"], "cadpad-brep-v1-no-display-v1");
    assert_eq!(fingerprint["producer"], "cadpad-kernel-0.1");
    assert_eq!(fingerprint["kernel"], "cadpad-kernel-0.1");
    assert_eq!(fingerprint["sha256"].as_str().unwrap().len(), 64);

    let mesh = &part["mesh"];
    assert_eq!(mesh["format"], "cadpad-mesh-v2");
    assert_eq!(mesh["tolerance_mm"], 0.1);
    assert_eq!(mesh["cache_policy"], default_policy);
    assert_eq!(
        mesh["mesh_frame"],
        json!([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])
    );
    assert_eq!(
        mesh["face_ids"],
        json!(["face:0", "face:1", "face:2", "face:3", "face:4", "face:5"])
    );
    assert_eq!(mesh["edge_ids"].as_array().unwrap().len(), 12);
    assert_eq!(mesh["buffers"]["obj_vertices"], mesh["buffers"]["vertices"]);
    let buffers = mesh["buffers"].as_object().unwrap();
    assert_eq!(buffers.len(), 9);
    for (name, descriptor) in buffers {
        let digest = descriptor["sha256"].as_str().unwrap();
        let handle = descriptor["handle"].as_str().unwrap();
        assert_eq!(handle, format!("{digest}.bin"));
        let bytes = std::fs::read(cache.join(handle))
            .unwrap_or_else(|error| panic!("missing buffer {name}: {error}"));
        assert_eq!(bytes.len() as u64, descriptor["bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), digest);
    }
    let vertices =
        std::fs::read(cache.join(mesh["buffers"]["vertices"]["handle"].as_str().unwrap())).unwrap();
    let floats: Vec<f32> = vertices
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    assert_eq!(floats.len(), 24 * 3);
    let triangles_bytes =
        std::fs::read(cache.join(mesh["buffers"]["triangles"]["handle"].as_str().unwrap()))
            .unwrap();
    let indices: Vec<u32> = triangles_bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    assert_eq!(indices.len(), 12 * 3);
    assert!(indices.iter().all(|index| (*index as usize) < 24));
    let spans_bytes = std::fs::read(
        cache.join(
            mesh["buffers"]["triangles_per_face"]["handle"]
                .as_str()
                .unwrap(),
        ),
    )
    .unwrap();
    let spans: Vec<u32> = spans_bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    assert_eq!(spans, vec![2; 6]);
    let edges_bytes =
        std::fs::read(cache.join(mesh["buffers"]["edges"]["handle"].as_str().unwrap())).unwrap();
    assert_eq!(edges_bytes.len(), 12 * 6 * 4);

    // Outward winding and normals for every face.
    let edge_types =
        std::fs::read(cache.join(mesh["buffers"]["edge_types"]["handle"].as_str().unwrap()))
            .unwrap();
    assert_eq!(edge_types.len(), 12 * 4);
    assert!(
        edge_types
            .chunks_exact(4)
            .all(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()) == 0)
    );
    let expected_normals = [
        [-1.0f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, -1.0],
        [0.0, 0.0, 1.0],
    ];
    for face in 0..6 {
        for tri in 0..2 {
            let offset = (face * 2 + tri) * 3;
            let a = indices[offset] as usize * 3;
            let b = indices[offset + 1] as usize * 3;
            let c = indices[offset + 2] as usize * 3;
            let ab = [
                floats[b] - floats[a],
                floats[b + 1] - floats[a + 1],
                floats[b + 2] - floats[a + 2],
            ];
            let ac = [
                floats[c] - floats[a],
                floats[c + 1] - floats[a + 1],
                floats[c + 2] - floats[a + 2],
            ];
            let cross = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            let dot = cross[0] * expected_normals[face][0]
                + cross[1] * expected_normals[face][1]
                + cross[2] * expected_normals[face][2];
            assert!(dot > 0.0, "face {face} triangle {tri} is not outward");
        }
    }

    // Remesh updates tolerance and policy while preserving exact fields.
    let remeshed = worker.request("remesh", json!({"deflection": 0.05}));
    assert_envelope(&remeshed);
    assert_eq!(
        remeshed["logs"],
        "mesh_hits=0 mesh_misses=1 mesh_transforms=0\n"
    );
    let remeshed_policy = policy_for("0.05");
    assert_ne!(remeshed_policy, default_policy);
    assert_eq!(remeshed["display_cache_policy"], remeshed_policy);
    assert_eq!(remeshed["result"]["parts"][0]["mesh"]["tolerance_mm"], 0.05);
    assert_eq!(
        remeshed["result"]["parts"][0]["mesh"]["cache_policy"],
        remeshed_policy
    );
    assert_eq!(
        remeshed["result"]["parts"][0]["geometry_fingerprint"],
        fingerprint.clone()
    );
    assert_eq!(remeshed["result"]["parts"][0]["volume"], 240.0);

    // Inspect part, top face and an edge.
    let inspected = worker.request(
        "inspect",
        json!({"entities": [
            {"revision": "rev-candidate-1", "instance_id": "body", "entity_id": "part:0"},
            {"revision": "rev-candidate-1", "instance_id": "body", "entity_id": "face:5"},
            {"revision": "rev-candidate-1", "instance_id": "body", "entity_id": "edge:0"},
        ], "pose_version": 0}),
    );
    assert_envelope(&inspected);
    assert!(inspected.get("error").is_none(), "{inspected}");
    let entities = inspected["result"]["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 3);
    assert_eq!(entities[0]["kind"], "part");
    assert_eq!(entities[0]["volume"], 240.0);
    assert_eq!(entities[0]["area"], 248.0);
    assert_eq!(entities[0]["face_count"], 6);
    assert_eq!(entities[0]["reference"]["instance_id"], "body");
    assert_eq!(entities[1]["kind"], "face");
    assert_eq!(entities[1]["surface_type"], "PLANE");
    assert_eq!(entities[1]["area"], 24.0);
    assert_eq!(entities[1]["normal"], json!([0.0, 0.0, 1.0]));
    assert!(entities[1].get("radius").is_none());
    assert_eq!(
        entities[1]["semantic_labels"],
        json!(["feat:box/top", "top"])
    );
    assert_eq!(entities[2]["kind"], "edge");
    assert_eq!(entities[2]["curve_type"], "LINE");
    assert_eq!(entities[2]["length"], 4.0);
    assert!(entities[2].get("radius").is_none());
    assert_eq!(inspected["result"]["accuracy"], "exact");
    assert_eq!(inspected["result"]["units"], "mm");

    // Resolve roles against the built model feature map.
    let resolved = worker.request(
        "resolve_features",
        json!({"references": [
            {"kind": "role", "part": "body", "feature": "feat:box", "role": "top", "expected": "one"},
            {"kind": "role", "part": "body", "feature": "feat:box", "role": "missing", "expected": "one"},
            {"kind": "role", "part": "missing", "feature": "feat:box", "role": "top", "expected": "one"},
        ]}),
    );
    assert_envelope(&resolved);
    let references = resolved["result"]["references"].as_array().unwrap();
    assert_eq!(references[0]["status"], "resolved");
    assert_eq!(references[0]["key"], "feat:box/top");
    assert_eq!(references[0]["count"], 1);
    assert_eq!(references[0]["entities"], json!(["face:5"]));
    assert_eq!(references[0]["positional"], false);
    assert_eq!(references[1]["status"], "missing");
    assert_eq!(references[2]["status"], "missing_part");
    assert_eq!(resolved["result"]["producer"], "cadpad-kernel-0.1");
    assert_eq!(resolved["result"]["revision"], "rev-candidate-1");

    // Validate and export STL.
    let validated = worker.request("validate", json!({}));
    assert_envelope(&validated);
    assert_eq!(
        validated["result"],
        json!({"valid": true, "revision": "rev-candidate-1"})
    );

    let exported = worker.request("export", json!({"format": "STL", "pose_version": 0}));
    assert_envelope(&exported);
    assert!(exported.get("error").is_none(), "{exported}");
    let export = &exported["result"];
    assert_eq!(export["format"], "STL");
    assert_eq!(export["units"], "mm");
    let handle = export["handle"].as_str().unwrap();
    let stem = handle.strip_suffix(".stl").unwrap();
    assert_eq!(stem.len(), 32);
    assert!(stem.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let stl = std::fs::read(cache.join(handle)).unwrap();
    assert_eq!(stl.len() as u64, export["bytes"].as_u64().unwrap());
    assert_eq!(sha256_hex(&stl), export["sha256"].as_str().unwrap());
    assert_eq!(stl.len(), 84 + 12 * 50);
    assert_eq!(u32::from_le_bytes(stl[80..84].try_into().unwrap()), 12);
    assert_eq!(export["bounds"]["min"], json!([11.0, 2.0, 3.0]));
    assert_eq!(export["bounds"]["max"], json!([15.0, 8.0, 13.0]));
    assert_eq!(export["occurrences"][0]["name"], "body");

    // Exporting a single instance_id returns part-local STL without pose translation.
    let local_export = worker.request(
        "export",
        json!({"format": "STL", "pose_version": 0, "instance_id": "body"}),
    );
    assert_envelope(&local_export);
    assert!(local_export.get("error").is_none(), "{local_export}");
    assert_eq!(local_export["result"]["bounds"]["min"], json!([1.0, 2.0, 3.0]));
    assert_eq!(local_export["result"]["bounds"]["max"], json!([5.0, 8.0, 13.0]));
    let local_stl =
        std::fs::read(cache.join(local_export["result"]["handle"].as_str().unwrap())).unwrap();
    let mut local_min_x = f32::INFINITY;
    for index in 0..u32::from_le_bytes(local_stl[80..84].try_into().unwrap()) as usize {
        let base = 84 + index * 50;
        for corner in 0..3 {
            let offset = base + 12 + corner * 12;
            let x = f32::from_le_bytes(local_stl[offset..offset + 4].try_into().unwrap());
            local_min_x = local_min_x.min(x);
        }
    }
    assert!((local_min_x - 1.0).abs() < 1e-5, "expected part-local min x 1.0, got {local_min_x}");

    let step = worker.request("export", json!({"format": "STEP"}));
    assert_envelope(&step);
    assert!(step.get("error").is_none(), "{step}");
    let step_export = &step["result"];
    assert_eq!(step_export["format"], "STEP");
    assert_eq!(step_export["units"], "mm");
    let step_handle = step_export["handle"].as_str().unwrap();
    let step_stem = step_handle.strip_suffix(".step").unwrap();
    assert_eq!(step_stem.len(), 32);
    assert!(step_stem.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let step_bytes = std::fs::read(cache.join(step_handle)).unwrap();
    assert_eq!(
        step_bytes.len() as u64,
        step_export["bytes"].as_u64().unwrap()
    );
    assert_eq!(
        sha256_hex(&step_bytes),
        step_export["sha256"].as_str().unwrap()
    );
    let step_text = String::from_utf8(step_bytes).unwrap();
    assert!(step_text.starts_with("ISO-10303-21;"), "{step_text}");
    assert!(step_text.contains("MANIFOLD_SOLID_BREP"), "{step_text}");
    assert_eq!(step_export["occurrences"][0]["name"], "body");

    // Pose-only change keeps the geometry fingerprint; geometry change moves it.
    let posed_plan = box_plan(
        [4.0, 6.0, 10.0],
        [1.0, 2.0, 3.0],
        "corner",
        json!({"position": [20.0, 5.0, -3.0], "rotation": [0.0, 0.0, 90.0]}),
    );
    let posed = worker.request("build", json!({"plan": posed_plan}));
    assert_envelope(&posed);
    assert!(posed.get("error").is_none(), "{posed}");
    assert_eq!(
        posed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint["sha256"]
    );
    assert_eq!(
        posed["result"]["parts"][0]["bounds"]["size"],
        json!([6.0, 4.0, 10.0])
    );
    assert_eq!(
        posed["result"]["parts"][0]["position"],
        json!([20.0, 5.0, -3.0])
    );

    let changed_plan = box_plan(
        [5.0, 6.0, 10.0],
        [1.0, 2.0, 3.0],
        "corner",
        json!({"position": [20.0, 5.0, -3.0], "rotation": [0.0, 0.0, 90.0]}),
    );
    let changed = worker.request("build", json!({"plan": changed_plan}));
    assert_envelope(&changed);
    assert!(changed.get("error").is_none(), "{changed}");
    assert_ne!(
        changed["result"]["parts"][0]["geometry_fingerprint"]["sha256"],
        fingerprint["sha256"]
    );

    // Unsupported feature returns a structured error naming the feature id.
    let unsupported_plan = json!({
        "plan_version": 1,
        "units": "mm",
        "parameters": {},
        "parts": [{
            "id": "part:plate",
            "name": "plate",
            "features": [
                {"id": "feat:base", "kind": "box", "operation": "add", "params": {"size": [10, 10, 2]}},
                {"id": "feat:fillet", "kind": "fillet", "operation": "add", "params": {}},
            ],
            "references": [],
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate"}],
    });
    let unsupported = worker.request("build", json!({"plan": unsupported_plan}));
    assert_envelope(&unsupported);
    assert_eq!(unsupported["error"]["code"], -32000);
    assert_eq!(
        unsupported["error"]["data"]["code"],
        "UNSUPPORTED_OPERATION"
    );
    assert_eq!(unsupported["error"]["data"]["feature"], "feat:fillet");
    assert!(
        unsupported["error"]["message"]
            .as_str()
            .unwrap()
            .contains("feat:fillet")
    );

    // Producer mismatch is rejected with the protocol envelope.
    let mismatch = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "protocol_version": 1,
        "worker_generation": "gen-candidate-smoke",
        "producer": "occt-7.8.1",
        "producer_protocol": "cadpad-native-1",
        "revision": "rev-candidate-1",
        "method": "validate",
        "params": {},
    });
    let line = serde_json::to_string(&mismatch).unwrap();
    worker.input.write_all(line.as_bytes()).unwrap();
    worker.input.write_all(b"\n").unwrap();
    worker.input.flush().unwrap();
    let mut response_line = String::new();
    worker.output.read_line(&mut response_line).unwrap();
    let response: Value = serde_json::from_str(response_line.trim_end_matches('\n')).unwrap();
    assert_eq!(response["error"]["data"]["code"], "BUILD_FAILED");
    assert_eq!(
        response["error"]["message"],
        "Incompatible geometry producer"
    );
    assert_eq!(response["producer"], "cadpad-kernel-0.1");
    assert_eq!(response["id"], 9);

    worker.close();
    let _ = std::fs::remove_dir_all(cache);
}

fn two_box_plan() -> Value {
    json!({
        "plan_version": 1,
        "kernel": "cadpad-kernel-0.1",
        "units": "mm",
        "parameters": {},
        "parts": [
            {"id": "part:a", "name": "a", "features": [{
                "id": "feat:a", "kind": "box", "operation": "add",
                "params": {"size": [10, 10, 10], "anchor": "corner"},
                "suppressed": false, "version": 1
            }], "references": []},
            {"id": "part:b", "name": "b", "features": [{
                "id": "feat:b", "kind": "box", "operation": "add",
                "params": {"size": [10, 10, 10], "anchor": "corner"},
                "suppressed": false, "version": 1
            }], "references": []},
            {"id": "part:c", "name": "c", "features": [{
                "id": "feat:c", "kind": "box", "operation": "add",
                "params": {"size": [10, 10, 10], "anchor": "corner"},
                "suppressed": false, "version": 1
            }], "references": []}
        ],
        "occurrences": [
            {"id": "occ:a", "name": "a", "part": "part:a"},
            {"id": "occ:b", "name": "b", "part": "part:b", "position": [30.0, 0.0, 0.0]},
            {"id": "occ:c", "name": "c", "part": "part:c", "position": [5.0, 0.0, 0.0]}
        ],
        "outputs": [],
    })
}

#[test]
fn candidate_evaluate_plan_chunk_protocol() {
    let executable = Path::new(env!("CARGO_BIN_EXE_cadpad-native-worker-candidate"));
    let unique = format!(
        "cadpad-candidate-plan-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let cache = PathBuf::from(std::env::temp_dir()).join(unique);
    let mut worker = RawWorker::spawn(executable, &cache, "gen-candidate-smoke");
    let built = worker.request(
        "build",
        json!({"plan": two_box_plan(), "generate_mesh": false}),
    );
    assert_envelope(&built);
    assert!(built.get("error").is_none(), "{built}");

    let reply = worker.request(
        "evaluate_plan_chunk",
        json!({
            "chunk_id": "c1",
            "states": [{
                "id": "s0",
                "measurements": [
                    {"id": "m_clear", "primitive": "min_clearance", "a": ["a"], "b": ["b"]},
                    {"id": "m_hit", "primitive": "interference", "a": ["a"], "b": ["b"]},
                    {"id": "m_overlap", "primitive": "interference", "a": ["a"], "b": ["c"]},
                    {"id": "m_extent", "primitive": "extent", "a": ["a"], "axis": "x"},
                    {"id": "m_mount", "primitive": "mount_features", "a": ["a"]},
                    {"id": "m_unsupported", "primitive": "not_a_primitive", "a": ["a"]}
                ]
            }]
        }),
    );
    assert_envelope(&reply);
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["format"], "requirements-eval-v1", "{result}");
    assert_eq!(result["chunk_id"], "c1");
    assert_eq!(result["status"], "complete");
    assert!(result["reason"].is_null());
    assert_eq!(result["results_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(
        result["cache"],
        json!({"result_hits": 0, "result_misses": 0})
    );
    assert_eq!(
        result["timings"]["measurements"].as_array().unwrap().len(),
        6
    );
    assert!(result["timings"]["total_s"].as_f64().is_some());
    assert!(result["timings"]["phases"].is_object());
    assert!(result["timings"]["states"].is_array());
    assert!(result["timings"]["jobs"].is_array());
    let measurements = result["results"]["states"][0]["measurements"]
        .as_array()
        .unwrap();
    let item = |id: &str| measurements.iter().find(|item| item["id"] == id).unwrap();
    assert_eq!(item("m_clear")["status"], "ok");
    assert!((item("m_clear")["value"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    assert!(item("m_hit")["value"].as_f64().unwrap().abs() < 1e-6);
    assert!((item("m_overlap")["value"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    assert!((item("m_extent")["value"].as_f64().unwrap() - 10.0).abs() < 1e-6);
    assert_eq!(item("m_mount")["status"], "ok");
    assert_eq!(
        item("m_mount")["features"]["boxes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        item("m_mount")["features"]["faces"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(item("m_unsupported")["status"], "error");
    assert_eq!(item("m_unsupported")["reason"], "unsupported_primitive");

    worker.close();
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn candidate_mesh_golden_cube_and_stl_watertight() {
    assert_eq!(MESH_FORMAT, "cadpad-mesh-v2");
    let executable = Path::new(env!("CARGO_BIN_EXE_cadpad-native-worker-candidate"));
    let unique = format!(
        "cadpad-candidate-mesh-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let cache = PathBuf::from(std::env::temp_dir()).join(unique);
    let mut worker = RawWorker::spawn(executable, &cache, "gen-candidate-smoke");
    let plan = box_plan([10.0, 10.0, 10.0], [0.0, 0.0, 0.0], "corner", json!({}));
    let golden = [
        (
            "vertices",
            "0f2400aff6d4a992eeda3c96d4c9389d0fce7338e748ce7b8c96bd38880c1692",
        ),
        (
            "normals",
            "1d25335f006dfec1dd5deb082ea469d6f41b5f72d651220fa52367f3a28b3e72",
        ),
        (
            "triangles",
            "15e4544087ac886e83ea2c6f84406b56b09370208d305b0ed3c2a2cae4bdf76b",
        ),
        (
            "triangles_per_face",
            "56cb0d047180b47a14c5cbf73cd1f71ed3d8f672188f45ad24969ee29449b64e",
        ),
        (
            "face_types",
            "9d908ecfb6b256def8b49a7c504e6c889c4b0e41fe6ce3e01863dd7b61a20aa0",
        ),
        (
            "edges",
            "1f3c4c8ac42822347013a839e65d027db3fdc52e412c3317de89739df3554aa7",
        ),
        (
            "segments_per_edge",
            "7aa5c1c5c3c2cfe80fee1813b7630f46246156459d79d56e9e9c2648fc1c7db9",
        ),
        (
            "edge_types",
            "17b0761f87b081d5cf10757ccc89f12be355c70e2e29df288b65b30710dcbcd1",
        ),
        (
            "obj_vertices",
            "0f2400aff6d4a992eeda3c96d4c9389d0fce7338e748ce7b8c96bd38880c1692",
        ),
    ];
    let mut first_buffers = None;
    for _ in 0..2 {
        let response = worker.request(
            "build",
            json!({"plan": plan.clone(), "generate_mesh": true}),
        );
        assert_envelope(&response);
        assert!(response.get("error").is_none(), "{response}");
        let mesh = &response["result"]["parts"][0]["mesh"];
        assert_eq!(mesh["format"], "cadpad-mesh-v2");
        assert_eq!(mesh["format"], MESH_FORMAT);
        let buffers = mesh["buffers"].as_object().unwrap();
        for (name, digest) in golden {
            let descriptor = &buffers[name];
            assert_eq!(descriptor["sha256"], digest, "buffer {name}");
            let bytes = std::fs::read(cache.join(descriptor["handle"].as_str().unwrap())).unwrap();
            assert_eq!(sha256_hex(&bytes), digest, "buffer bytes {name}");
        }
        if let Some(previous) = &first_buffers {
            assert_eq!(buffers, previous);
        } else {
            first_buffers = Some(buffers.clone());
        }
    }
    let exported = worker.request("export", json!({"format": "STL", "pose_version": 0}));
    assert_envelope(&exported);
    assert!(exported.get("error").is_none(), "{exported}");
    let stl = std::fs::read(cache.join(exported["result"]["handle"].as_str().unwrap())).unwrap();
    assert_eq!(u32::from_le_bytes(stl[80..84].try_into().unwrap()), 12);
    let check = stl_watertight_check(&stl).expect("STL should parse");
    assert!(check.is_watertight(), "{check:?}");
    assert_eq!(check.boundary_edges, 0);
    assert_eq!(check.non_manifold_edges, 0);
    assert_eq!(check.inconsistent_edges, 0);

    worker.close();
    let _ = std::fs::remove_dir_all(cache);
}
