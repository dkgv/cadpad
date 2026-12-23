//! One-shot model evaluation for the Hub, built for `wasm32-wasip1` by
//! `scripts/build_web_model.sh` and run in a Web Worker.
//!
//! `cadpad-web-model MODEL WORKDIR` reads parameter overrides from stdin as
//! `{"width": 120}` and writes one JSON reply to stdout. WORKDIR must exist.
//! Meshes are binary STL in world space, millimetres.
use cadpad_candidate_worker::Worker;
use cadpad_core::{
    Error, Inputs, Result,
    cadpack::{self, UnpackOptions},
    native::{self, project},
    portable,
};
use serde_json::{Value, json};
use std::{io::Read, path::Path};

const GENERATION: &str = "web";
const REVISION: &str = "published";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let reply = match args.as_slice() {
        [_, model, workdir] => std::io::read_to_string(std::io::stdin().take(1 << 20))
            .map_err(Error::from)
            .and_then(|overrides| evaluate(Path::new(model), Path::new(workdir), &overrides))
            .unwrap_or_else(|error| {
                let message = error.to_string();
                let code = error.code();
                let message = message.strip_prefix(&format!("{code}: ")).unwrap_or(&message);
                json!({"error": {"code": code, "message": message}})
            }),
        _ => {
            eprintln!("usage: cadpad-web-model MODEL WORKDIR < overrides.json");
            std::process::exit(2);
        }
    };
    println!("{reply}");
}

fn evaluate(model: &Path, workdir: &Path, overrides: &str) -> Result<Value> {
    let source = workdir.join("source");
    let mut inputs = load(&std::fs::read(model)?, &source)?;
    let document = project::document_from_inputs(&inputs)?
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "This file is not a Cadpad model"))?;

    let overrides: Value = serde_json::from_str(overrides)?;
    let mut values = serde_json::Map::new();
    for (name, value) in overrides.as_object().into_iter().flatten() {
        let parameter = document.parameters.get(name).ok_or_else(|| {
            Error::domain("INVALID_PARAMETER", format!("Unknown parameter `{name}`"))
        })?;
        let number = value.as_f64().unwrap_or(f64::NAN);
        if parameter.minimum.is_some_and(|minimum| number < minimum)
            || parameter.maximum.is_some_and(|maximum| number > maximum)
        {
            return Err(Error::domain(
                "PARAMETER_OUT_OF_RANGE",
                format!("`{name}` is outside its allowed range"),
            ));
        }
        values.insert(name.clone(), json!({"value": value, "unit": parameter.unit}));
    }
    inputs.parameters = Value::Object(values);

    let mut params = json!({
        "source_root": source,
        "entry_point": inputs.entry_point,
        "generate_mesh": false,
    });
    native::augment_build_params(&mut params, &inputs)?;

    let cache = workdir.join("cache");
    std::fs::create_dir_all(&cache)?;
    let mut worker = Worker::new(cache, GENERATION.into());
    request(&mut worker, "build", &params)?;

    let mut parts = Vec::new();
    for occurrence in params["plan"]["occurrences"].as_array().into_iter().flatten() {
        if occurrence["visible"] == json!(false) {
            continue;
        }
        let mut meshes = request(
            &mut worker,
            "thumbnail",
            &json!({"instance_id": occurrence["id"]}),
        )?;
        for (name, stl) in meshes["parts"].as_object_mut().into_iter().flatten() {
            parts.push(json!({"name": name, "stl": stl.take()}));
        }
    }

    // A parameter computed from others follows them, so only plain values are
    // editable. The compiler reports the resolved value of every parameter.
    let resolved = &params["parameters"];
    let parameters: Vec<Value> = document
        .parameters
        .iter()
        .map(|(name, parameter)| {
            json!({
                "name": name,
                "value": resolved[name.as_str()]["value"],
                "unit": parameter.unit,
                "minimum": parameter.minimum,
                "maximum": parameter.maximum,
                "description": parameter.description,
                "computed": parameter.source().is_none_or(|source| {
                    !matches!(source, native::expr::ExprValue::Number(_))
                }),
            })
        })
        .collect();
    Ok(json!({"name": document.name, "parameters": parameters, "parts": parts}))
}

/// Write the published file to `source` as a project folder and read its inputs.
fn load(bytes: &[u8], source: &Path) -> Result<Inputs> {
    let (entry_point, paths) = if bytes.starts_with(b"PK\x03\x04") {
        let archive = cadpack::unpack_archive_bytes(bytes, source, &UnpackOptions::fail())?;
        (archive.root_entry, archive.files)
    } else {
        std::fs::create_dir_all(source)?;
        std::fs::write(source.join("model.cadpad"), bytes)?;
        ("model.cadpad".to_owned(), vec!["model.cadpad".to_owned()])
    };
    let mut inputs = Inputs::default();
    inputs.entry_point = entry_point;
    // The default seeds a Python starter.
    inputs.files.clear();
    for path in paths {
        let bytes = std::fs::read(source.join(&path))?;
        if let Some(asset) = path.strip_prefix("assets/") {
            inputs.assets.insert(asset.to_owned(), portable::bytes_hash(&bytes));
        } else if let Ok(text) = String::from_utf8(bytes) {
            inputs.files.insert(path, text);
        }
    }
    Ok(inputs)
}

fn request(worker: &mut Worker, method: &str, params: &Value) -> Result<Value> {
    let mut reply = worker.handle_request(&json!({
        "jsonrpc": "2.0", "id": 1, "protocol_version": 1,
        "worker_generation": GENERATION, "revision": REVISION,
        "method": method, "params": params,
    }));
    if let Some(error) = reply.get("error") {
        return Err(Error::domain(
            error["data"]["code"].as_str().unwrap_or("BUILD_FAILED"),
            error["message"].as_str().unwrap_or("The model could not be built"),
        ));
    }
    Ok(reply["result"].take())
}
