//! Builds every native model below a folder on its own and prints one JSON line
//! per model with the worker's full reply. Run it on two systems and compare the
//! outputs with scripts/compare_geometry.py.
//! Usage: platform_geometry <folder> [number of models to skip]
use cadpad_core::{
    native::project,
    worker::{Worker, WorkerConfig},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn models(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            models(&path, found);
        } else if path.extension().is_some_and(|e| e == "cadpad") {
            found.push(path);
        }
    }
}

async fn build(worker: &mut Worker, name: &str, source: String) -> Result<Value, String> {
    let mut inputs = project::starter_inputs("check").map_err(|error| error.to_string())?;
    inputs.files.clear();
    inputs.parameters = json!({});
    inputs.entry_point = name.into();
    inputs.files.insert(name.into(), source);
    let params = project::build_params(&inputs)
        .map_err(|error| error.to_string())?
        .ok_or("not a native model")?;
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let mut reply = worker
        .request("check", "build", params, cancel)
        .await
        .map_err(|error| error.to_string())?;
    // Timings and temporary names.
    reply["data"]["cache"] = Value::Null;
    Ok(reply["data"].take())
}

#[tokio::main]
async fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).expect("folder"));
    let mut found = Vec::new();
    models(&root, &mut found);
    found.sort();
    let skip = std::env::args().nth(2).map_or(0, |count| count.parse().unwrap());
    let temp = tempfile::tempdir().unwrap();
    let config = WorkerConfig::native()
        .expect("build the native worker first")
        .uncontained_for_trusted_tests();
    for (index, path) in found.iter().enumerate().skip(skip) {
        let shown = path.strip_prefix(&root).unwrap().to_string_lossy();
        let source = std::fs::read_to_string(path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        // A fresh worker each time, so that no model depends on another.
        let mut worker = Worker::spawn(&config, temp.path().join(index.to_string()))
            .await
            .unwrap();
        let result = build(&mut worker, &name, source).await;
        let _ = worker.stop().await;
        println!(
            "{}",
            json!({"model": shown.replace('\\', "/"), "ok": result.is_ok(),
                   "result": result.unwrap_or_else(Value::String)})
        );
    }
}
