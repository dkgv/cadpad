//! Finished parts shared between builds.
//!
//! Workers are sandboxed to their own revision folder, so they cannot use a
//! shared cache themselves. The host names a key for each part of the plan,
//! copies matching entries into that folder before a build, and afterwards
//! takes back only entries for keys it named. A key covers the part's compiled
//! features and the worker executable, so an entry never outlives a kernel
//! change. Entries live in `shape-cache` under its size limit.
use crate::{Core, portable, worker::WorkerBinary};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Larger parts are rebuilt rather than filling the shared cache.
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) struct Offer {
    directory: PathBuf,
    shared: PathBuf,
    keys: BTreeSet<String>,
}

impl Drop for Offer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Content digest of the worker executable, read again only when it changes.
pub(crate) fn worker_digest(executable: &Path) -> Option<String> {
    static LAST: Mutex<Option<(WorkerBinary, String)>> = Mutex::new(None);
    let binary = WorkerBinary::capture(executable)?;
    let mut last = LAST.lock().unwrap();
    if let Some((known, digest)) = &*last
        && *known == binary
    {
        return Some(digest.clone());
    }
    let digest = portable::bytes_hash(&fs::read(executable).ok()?);
    *last = Some((binary, digest.clone()));
    Some(digest)
}

/// Keys by part ID. Imported STEP parts also depend on asset files, so they
/// are always rebuilt.
fn part_keys(plan: &Value, worker: &str) -> serde_json::Map<String, Value> {
    let mut keys = serde_json::Map::new();
    for part in plan["parts"].as_array().into_iter().flatten() {
        let (Some(id), Some(features)) = (part["id"].as_str(), part["features"].as_array()) else {
            continue;
        };
        if features.iter().any(|item| item["kind"] == "step_import") {
            continue;
        }
        let key = portable::bytes_hash(
            json!(["cadpad-part-v1", worker, features])
                .to_string()
                .as_bytes(),
        );
        keys.insert(id.to_owned(), json!(key));
    }
    keys
}

fn copy_in(shared: &Path, directory: &Path, key: &str) -> io::Result<()> {
    let entry = shared.join(format!("{key}.brep"));
    if !fs::symlink_metadata(&entry)?.is_file() {
        return Ok(());
    }
    fs::copy(&entry, directory.join(format!("{key}.part")))?;
    // The collector removes the least recently used entries first.
    let now = fs::FileTimes::new().set_modified(std::time::SystemTime::now());
    for path in [entry, shared.join(format!("{key}.json"))] {
        fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_times(now)?;
    }
    Ok(())
}

/// Open a file in a folder the sandboxed worker owns: never follow a link it
/// may have placed. Check the metadata of the result before reading.
pub(crate) fn open_worker_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    #[cfg(not(windows))]
    return options.open(path);
    #[cfg(windows)]
    return crate::windows_fs::open_no_follow(path, &options);
}

fn copy_out(shared: &Path, directory: &Path, key: &str) -> io::Result<()> {
    let entry = shared.join(format!("{key}.brep"));
    if entry.exists() {
        return Ok(());
    }
    let mut source = open_worker_file(&directory.join(format!("{key}.part")))?;
    let metadata = source.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_ENTRY_BYTES {
        return Ok(());
    }
    let temporary = shared.join(format!(".part-{}.tmp", crate::id()));
    let copied = (|| {
        let mut target = fs::File::create_new(&temporary)?;
        io::copy(
            &mut io::Read::take(&mut source, MAX_ENTRY_BYTES),
            &mut target,
        )?;
        // The collector only keeps entries that have both files.
        fs::write(
            shared.join(format!("{key}.json")),
            r#"{"format":"cadpad-part-v1"}"#,
        )?;
        crate::platform::rename(&temporary, &entry)
    })();
    if copied.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    copied
}

pub(crate) fn offer(
    shared: PathBuf,
    cache: &Path,
    executable: &Path,
    plan: &Value,
) -> Option<(Offer, Value)> {
    let keys = part_keys(plan, &worker_digest(executable)?);
    if keys.is_empty() {
        return None;
    }
    let offer = Offer {
        directory: cache.join(format!(".parts-{}", crate::id())),
        shared,
        keys: keys
            .values()
            .filter_map(|key| key.as_str().map(str::to_owned))
            .collect(),
    };
    fs::create_dir_all(&offer.shared).ok()?;
    fs::create_dir(&offer.directory).ok()?;
    for key in &offer.keys {
        let _ = copy_in(&offer.shared, &offer.directory, key);
    }
    let params = json!({"directory": offer.directory.to_str()?, "keys": keys});
    Some((offer, params))
}

impl Offer {
    pub(crate) fn collect(&self) {
        for key in &self.keys {
            let _ = copy_out(&self.shared, &self.directory, key);
        }
    }
}

impl Core {
    /// Offer finished parts to a worker that writes to `cache`. Reuse is
    /// optional: without an offer the worker builds every part.
    pub(crate) async fn offer_parts(&self, cache: &Path, params: &mut Value) -> Option<Offer> {
        let executable = crate::native::worker_config(&self.config)?.executable;
        let (shared, cache) = (self.root.join("shape-cache"), cache.to_path_buf());
        let plan = json!({"parts": params["plan"]["parts"].clone()});
        let (offer, value) =
            tokio::task::spawn_blocking(move || offer(shared, &cache, &executable, &plan))
                .await
                .ok()??;
        params["part_cache"] = value;
        Some(offer)
    }

    /// Keep the parts a build finished, also when a later part failed.
    pub(crate) async fn collect_parts(&self, offer: Option<Offer>) {
        if let Some(offer) = offer {
            let _ = tokio::task::spawn_blocking(move || offer.collect()).await;
        }
    }
}
