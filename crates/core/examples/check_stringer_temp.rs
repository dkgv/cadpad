use cadpad_core::{
    native::project,
    worker::{Worker, WorkerConfig},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Arc,
};
use tokio::sync::Semaphore;

fn load(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            load(root, &p, files);
        } else if p.extension().is_some_and(|e| e == "cadpad") {
            files.insert(
                p.strip_prefix(root).unwrap().to_string_lossy().to_string(),
                std::fs::read_to_string(p).unwrap(),
            );
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = Path::new(&args[0]);
    let per_part = args.iter().any(|a| a == "--per-part");
    let only_occ = args.iter().any(|a| a == "--occ-only");
    let part_filter = args
        .iter()
        .position(|a| a == "--part")
        .and_then(|i| args.get(i + 1))
        .cloned();

    let mut inputs = project::starter_inputs("check").unwrap();
    inputs.files.clear();
    inputs.parameters = json!({});
    load(root, root, &mut inputs.files);
    let mut params = project::build_params(&inputs).unwrap().unwrap();
    params["generate_mesh"] = true.into();

    let cfg = WorkerConfig::native().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let parts = params["plan"]["parts"].as_array().unwrap().clone();
    let occurrences = params["plan"]["occurrences"].as_array().unwrap().clone();
    let used_parts: HashSet<String> = occurrences
        .iter()
        .filter_map(|o| o["part"].as_str().map(str::to_owned))
        .collect();
    eprintln!(
        "parts {} used_by_occ {} occurrences {} budget {} executable {:?}",
        parts.len(),
        used_parts.len(),
        occurrences.len(),
        cfg.limits.budget_ms("build"),
        cfg.executable
    );

    if !per_part && part_filter.is_none() {
        let mut w = Worker::spawn(&cfg, tmp.path().join("cache")).await.unwrap();
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let start = std::time::Instant::now();
        let r = w.request("check", "build", params, rx).await;
        eprintln!("elapsed {:?}", start.elapsed());
        let r = r.unwrap();
        let built_parts = r["data"]["parts"].as_array().map(|a| a.len()).unwrap_or(0);
        let mesh_warnings: Vec<_> = r["data"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| {
                !p["mesh_warning"].is_null()
                    || p.pointer("/mesh/buffers/vertices/handle").is_none()
                    || p.pointer("/topology/closed").and_then(Value::as_bool) != Some(true)
            })
            .map(|p| {
                (
                    p["instance_id"].as_str().unwrap_or("?").to_owned(),
                    p["mesh_warning"].clone(),
                    p.pointer("/topology/closed").cloned(),
                    p.pointer("/topology/loose_edges").cloned(),
                )
            })
            .collect();
        let volumes: BTreeMap<String, f64> = r["data"]["parts"].as_array().into_iter().flatten()
            .map(|p| (p["name"].as_str().or(p["id"].as_str()).unwrap_or("?").to_owned(), p["volume"].as_f64().unwrap_or(f64::NAN))).collect();
        eprintln!("nonpositive volumes {:?}", volumes.iter().filter(|(_, v)| !(**v > 0.0)).collect::<Vec<_>>());
        eprintln!("built ok parts={built_parts} issues={mesh_warnings:?}");
        return;
    }

    let sem = Arc::new(Semaphore::new(6));
    let cfg = Arc::new(cfg);
    let cache_root = Arc::new(tmp.path().to_path_buf());
    let mut handles = Vec::new();

    for (idx, part) in parts.into_iter().enumerate() {
        let pid = part["id"].as_str().unwrap_or("?").to_owned();
        let pname = part["name"].as_str().unwrap_or("?").to_owned();
        let in_occ = used_parts.contains(&pid);
        if only_occ && !in_occ {
            continue;
        }
        if let Some(ref f) = part_filter {
            if !pid.contains(f) && !pname.contains(f) {
                continue;
            }
        }
        let mut single = params.clone();
        single["plan"]["parts"] = json!([part]);
        let matching_occs: Vec<Value> = occurrences
            .iter()
            .filter(|o| o["part"].as_str() == Some(pid.as_str()))
            .take(1)
            .cloned()
            .collect();
        if matching_occs.is_empty() {
            single["plan"]["occurrences"] = json!([{
                "id": format!("occ:single:{idx}"),
                "part": pid,
                "name": pname,
                "pose": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0] }
            }]);
        } else {
            single["plan"]["occurrences"] = json!(matching_occs);
        }
        if let Some(outputs) = single["plan"].get_mut("outputs") {
            *outputs = json!([]);
        }

        let sem = sem.clone();
        let cfg = cfg.clone();
        let cache_root = cache_root.clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.unwrap();
            let mut w = Worker::spawn(&cfg, cache_root.join(format!("c{idx}")))
                .await
                .unwrap();
            let (_tx, rx) = tokio::sync::watch::channel(false);
            let start = std::time::Instant::now();
            let res = w.request("check", "build", single, rx).await;
            let elapsed = start.elapsed();
            let occ_tag = if in_occ { "OCC" } else { "UNUSED" };
            match res {
                Ok(val) => {
                    let mp = val["data"]["parts"].as_array().and_then(|a| a.first());
                    let mesh_warn = mp
                        .and_then(|p| p.get("mesh_warning"))
                        .filter(|v| !v.is_null());
                    let has_mesh = mp
                        .and_then(|p| p.pointer("/mesh/buffers/vertices/handle"))
                        .and_then(Value::as_str)
                        .is_some();
                    let closed = mp
                        .and_then(|p| p.pointer("/topology/closed"))
                        .and_then(Value::as_bool);
                    let loose = mp
                        .and_then(|p| p.pointer("/topology/loose_edges"))
                        .and_then(Value::as_u64);
                    if !has_mesh
                        || mesh_warn.is_some()
                        || closed != Some(true)
                        || loose.unwrap_or(0) > 0
                    {
                        println!(
                            "WARN [{idx:03}] [{occ_tag}] {pid} ({pname}) {:.2}s has_mesh={has_mesh} closed={closed:?} loose={loose:?} warn={mesh_warn:?}",
                            elapsed.as_secs_f64()
                        );
                        (0usize, 1usize, 0usize)
                    } else {
                        if elapsed.as_secs_f64() >= 5.0 {
                            println!(
                                "SLOW [{idx:03}] [{occ_tag}] {pid} ({pname}) {:.2}s",
                                elapsed.as_secs_f64()
                            );
                        }
                        (1, 0, 0)
                    }
                }
                Err(err) => {
                    println!(
                        "FAIL [{idx:03}] [{occ_tag}] {pid} ({pname}) {:.2}s :: {err:?}",
                        elapsed.as_secs_f64()
                    );
                    (0, 0, 1)
                }
            }
        }));
    }

    let (mut passed, mut warned, mut failed) = (0, 0, 0);
    for h in handles {
        let (p, w, f) = h.await.unwrap();
        passed += p;
        warned += w;
        failed += f;
    }
    println!("SUMMARY: passed={passed} warned={warned} failed={failed}");
}
