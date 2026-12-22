//! Builds a native project cold, then again in a fresh worker with the parts
//! the first build finished, and checks that the results are identical.
//! Usage: part_reuse_check <project directory>
use cadpad_core::{
    native::project,
    portable,
    worker::{Worker, WorkerConfig},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, time::Instant};

fn load(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            load(root, &path, files);
        } else if path.extension().is_some_and(|e| e == "cadpad") {
            files.insert(
                path.strip_prefix(root).unwrap().to_string_lossy().into(),
                std::fs::read_to_string(path).unwrap(),
            );
        }
    }
}

async fn run(params: &Value, cache: &Path, parts: &Path) -> (Value, f64) {
    std::fs::create_dir_all(cache).unwrap();
    let directory = cache.join(".parts");
    std::fs::create_dir_all(&directory).unwrap();
    for entry in std::fs::read_dir(parts).unwrap().flatten() {
        std::fs::copy(entry.path(), directory.join(entry.file_name())).unwrap();
    }
    let mut params = params.clone();
    let mut keys = serde_json::Map::new();
    for part in params["plan"]["parts"].as_array().unwrap() {
        let key = portable::bytes_hash(part["features"].to_string().as_bytes());
        keys.insert(part["id"].as_str().unwrap().into(), json!(key));
    }
    params["part_cache"] = json!({"directory": directory, "keys": keys});
    // Contained, as in the app.
    let mut worker = Worker::spawn(&WorkerConfig::native().unwrap(), cache.to_path_buf())
        .await
        .unwrap();
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let started = Instant::now();
    let mut built = worker
        .request("check", "build", params, cancel.clone())
        .await
        .unwrap();
    let build = started.elapsed().as_secs_f64();
    let meshed = worker
        .request("check", "remesh", json!({}), cancel)
        .await
        .unwrap();
    println!(
        "build {build:.1}s, build+mesh {:.1}s, {}",
        started.elapsed().as_secs_f64(),
        built["data"]["cache"]
    );
    built["data"]["cache"] = Value::Null;
    let mut mesh = meshed["data"].clone();
    mesh["cache"] = Value::Null;
    for entry in std::fs::read_dir(&directory).unwrap().flatten() {
        std::fs::copy(entry.path(), parts.join(entry.file_name())).unwrap();
    }
    worker.stop().await.unwrap();
    (
        json!([built["data"], mesh]),
        started.elapsed().as_secs_f64(),
    )
}

#[tokio::main]
async fn main() {
    let root = std::env::args().nth(1).expect("project directory");
    let root = Path::new(&root);
    let mut inputs = project::starter_inputs("check").unwrap();
    inputs.files.clear();
    inputs.parameters = json!({});
    load(root, root, &mut inputs.files);
    let mut params = project::build_params(&inputs).unwrap().unwrap();
    params["generate_mesh"] = false.into();
    let temp = tempfile::tempdir().unwrap();
    let parts = temp.path().join("parts");
    std::fs::create_dir(&parts).unwrap();
    let (cold, _) = run(&params, &temp.path().join("cold"), &parts).await;
    let sizes: Vec<u64> = std::fs::read_dir(&parts)
        .unwrap()
        .flatten()
        .map(|entry| entry.metadata().unwrap().len())
        .collect();
    println!(
        "{} of {} parts stored, {:.1} MB, largest {:.1} MB",
        sizes.len(),
        params["plan"]["parts"].as_array().unwrap().len(),
        sizes.iter().sum::<u64>() as f64 / 1e6,
        sizes.iter().max().copied().unwrap_or(0) as f64 / 1e6
    );
    let (warm, _) = run(&params, &temp.path().join("warm"), &parts).await;
    assert!(cold == warm, "reused parts changed the result");
    println!("identical results");
}
