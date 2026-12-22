use cadpad_core::{native::project, worker::{Worker, WorkerConfig}};
use serde_json::json;
#[tokio::main]
async fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let mut inputs = project::starter_inputs("check").unwrap();
    inputs.files.clear();
    inputs.parameters = json!({});
    inputs.files.insert(inputs.entry_point.clone(), text);
    let mut params = project::build_params(&inputs).unwrap().unwrap();
    params["generate_mesh"] = false.into();
    let temp = tempfile::tempdir().unwrap();
    let mut worker = Worker::spawn(&WorkerConfig::native().unwrap(), temp.path().to_path_buf()).await.unwrap();
    let (_s, cancel) = tokio::sync::watch::channel(false);
    let built = worker.request("check", "build", params, cancel).await.unwrap();
    for p in built["data"]["parts"].as_array().unwrap() {
        println!("{} {} vol={} solids={} valid={}", p["name"], p["bounds"], p["volume"], p["solid_count"], p["valid"]);
    }
    worker.stop().await.unwrap();
}
