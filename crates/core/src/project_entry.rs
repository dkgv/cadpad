//! Desktop-authorized entry adapters. Analysis parses source without running it.
use crate::{Core, Error, Inputs, Result, native::doc::Plan, portable, thumbnail_store};
use futures_util::FutureExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;

const MODEL_FILE_BUILDER: &str = "$file";
const MODEL_FILE_COMMENT: &str = "# Project model file: ";

// A cell shares one in-flight render across windows and model views. Successful
// renders stay in a bounded LRU. A failed initialization can be retried.
type ThumbnailCell = std::sync::Arc<tokio::sync::OnceCell<Value>>;
pub(crate) type ThumbnailCache = std::collections::VecDeque<(String, ThumbnailCell)>;

/// Binary STL of each occurrence, by name.
type Meshes = BTreeMap<String, Arc<Vec<u8>>>;
type MeshFuture =
    futures_util::future::BoxFuture<'static, std::result::Result<Arc<Meshes>, Arc<Error>>>;
/// Fallback for older workers and dropped preview notifications.
const PREVIEW_POLL: Duration = Duration::from_millis(50);
/// Shortest time between two partial previews of a model.
const PARTIAL_INTERVAL: Duration = Duration::from_millis(80);
/// How long a build goes on without a waiting preview. The next row of a list
/// asks just after an earlier one is drawn, and a picker is often reopened.
const BUILD_LINGER: Duration = Duration::from_secs(5);
/// Larger part meshes wait for the whole build.
const MAX_PREVIEW_BYTES: u64 = 128 * 1024 * 1024;
/// Built models whose meshes stay in memory, so rows that appear one after
/// another do not each build. Drawn previews are small and kept separately.
const RECENT_MESHES: usize = 4;
const RECENT_PLANS: usize = 32;

/// One waiting preview's hold on a build.
struct MeshBuild {
    build: futures_util::future::Shared<MeshFuture>,
    /// The parts finished so far. The build owns the sender.
    progress: watch::Receiver<Arc<Meshes>>,
}

impl Drop for MeshBuild {
    fn drop(&mut self) {
        // A handle that already returned the result must not be polled again.
        if !futures_util::future::FusedFuture::is_terminated(&self.build)
            && self.build.peek().is_none()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(tokio::time::timeout(BUILD_LINGER, self.build.clone()));
        }
    }
}

#[derive(Default)]
pub(crate) struct ThumbnailBuilds {
    recent: VecDeque<(String, Arc<Meshes>)>,
    /// Every waiting preview keeps its build alive. It stops soon after the last
    /// one is gone, not when the one that happened to start it is.
    running: HashMap<
        String,
        (
            futures_util::future::WeakShared<MeshFuture>,
            watch::Receiver<Arc<Meshes>>,
        ),
    >,
    plans: VecDeque<(String, Arc<tokio::sync::OnceCell<Arc<Plan>>>)>,
}

type ScanCell = tokio::sync::OnceCell<portable::Loaded>;
pub(crate) type ThumbnailScans = std::collections::HashMap<PathBuf, std::sync::Weak<ScanCell>>;

fn thumbnail_reply(path: &str, thumb: &crate::mesh_thumbnail::Thumbnail) -> Value {
    use base64::Engine;
    json!({
        "path": path,
        "size": thumb.size,
        "pixels": base64::engine::general_purpose::STANDARD.encode(&thumb.pixels),
    })
}

fn shared_error(error: Arc<Error>) -> Error {
    match &*error {
        Error::Domain {
            code,
            message,
            details,
        } => Error::domain(code, message.clone()).with_details(details.clone()),
        other => Error::domain("IO_ERROR", other.to_string()),
    }
}

/// Concatenate the facet records of binary STL meshes into one mesh.
fn combined_stl(meshes: &Meshes) -> Vec<u8> {
    let mut combined = vec![0u8; 84];
    for mesh in meshes.values() {
        combined.extend_from_slice(&mesh[84..]);
    }
    let count = ((combined.len() - 84) / 50) as u32;
    combined[80..84].copy_from_slice(&count.to_le_bytes());
    combined
}

/// The meshes in a worker's `thumbnail` reply.
fn decode_meshes(data: &Value) -> Result<Meshes> {
    use base64::Engine;
    data["parts"]
        .as_object()
        .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "Missing preview mesh"))?
        .iter()
        .map(|(name, encoded)| {
            encoded
                .as_str()
                .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
                .filter(|bytes| bytes.len() >= 84)
                .map(|bytes| (name.clone(), Arc::new(bytes)))
                .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "Invalid preview mesh"))
        })
        .collect()
}

/// A part's mesh a worker finished while its build still runs.
fn read_preview_mesh(path: &Path) -> Option<Vec<u8>> {
    let file = crate::part_cache::open_worker_file(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PREVIEW_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, MAX_PREVIEW_BYTES),
        &mut bytes,
    )
    .ok()?;
    let count = u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?);
    (bytes.len() as u64 == 84 + 50 * u64::from(count)).then_some(bytes)
}

/// One part's mesh, as soon as it is finished. A part that finished keeps its
/// preview when another part fails.
async fn part_mesh(mut waiting: MeshBuild, name: &str) -> Result<Arc<Vec<u8>>> {
    let missing = || Error::domain("NOT_FOUND", "No published geometry for this preview");
    let mut open = true;
    loop {
        let found = waiting.progress.borrow_and_update().get(name).cloned();
        if let Some(mesh) = found {
            return Ok(mesh);
        }
        tokio::select! {
            built = &mut waiting.build => {
                let found = waiting.progress.borrow().get(name).cloned();
                return match found {
                    Some(mesh) => Ok(mesh),
                    None => built.map_err(shared_error)?.get(name).cloned().ok_or_else(missing),
                };
            }
            changed = waiting.progress.changed(), if open => open = changed.is_ok(),
        }
    }
}

/// Every part's mesh, reporting a preview of the finished ones meanwhile.
async fn model_meshes(
    mut waiting: MeshBuild,
    path: &str,
    size: u32,
    report: &(dyn Fn(Value) + Send + Sync),
) -> Result<Arc<Meshes>> {
    let progress = &mut waiting.progress;
    // Drawn beside the build, which must keep being polled, and dropped with
    // this wait, so no partial can follow the result.
    let partials = async move {
        while progress.changed().await.is_ok() {
            let meshes = progress.borrow_and_update().clone();
            let thumb = crate::mesh_thumbnail::background(move |check| {
                crate::mesh_thumbnail::render_stl_checked(&combined_stl(&meshes), size, check)
            })
            .await;
            if let Ok(thumb) = thumb {
                let mut reply = thumbnail_reply(path, &thumb);
                reply["partial"] = json!(true);
                report(reply);
                tokio::time::sleep(PARTIAL_INTERVAL).await;
            }
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    tokio::select! {
        biased;
        built = &mut waiting.build => built.map_err(shared_error),
        never = partials => match never {},
    }
}

pub(crate) fn model_file_asset(entry: &str) -> String {
    if let Some(asset) = entry.strip_prefix("assets/") {
        return asset.into();
    }
    let digest = crate::hash(entry);
    let extension = portable::model_file_format(entry).unwrap();
    format!("imports/project/{digest}.{extension}")
}

fn model_file_adapter(entry: &str, asset: &str, format: &str) -> Result<String> {
    if format != "stl" {
        return Err(Error::domain(
            "UNSUPPORTED_FORMAT",
            "Only STL files open directly; import STEP files into a native model instead",
        ));
    }
    let path = serde_json::to_string(entry)?;
    let name = serde_json::to_string(asset)?;
    let show = format!("show(import_stl({name}), name=\"model\", kind=\"surface\")");
    Ok(format!(
        "# Generated Cadpad entry point.\n{MODEL_FILE_COMMENT}{path}\n{show}\n"
    ))
}

fn set_builder_entry(inputs: &mut crate::Inputs, adapter: String) {
    let existing = &inputs.entry_point;
    let name = if inputs.files.get(existing).is_some_and(|source| {
        source.starts_with("# Generated Cadpad entry point.")
            || source == portable::PROJECT_BROWSER_SOURCE
    }) {
        existing.clone()
    } else {
        (0..=portable::SOURCE_FILE_LIMIT)
            .map(|index| format!("cadpad_view_{index}.py"))
            .find(|name| !inputs.files.contains_key(name))
            .unwrap()
    };
    inputs.files.insert(name.clone(), adapter);
    inputs.entry_point = name;
}

/// Path of the mesh inside an untitled model made by `create_mesh_workspace`.
pub const UNTITLED_MESH_ENTRY: &str = "assets/model.stl";

/// Inputs of a model that only shows the stored STL blob `digest`.
pub(crate) fn mesh_inputs(digest: String) -> Result<crate::Inputs> {
    let asset = model_file_asset(UNTITLED_MESH_ENTRY);
    let adapter = model_file_adapter(UNTITLED_MESH_ENTRY, &asset, "stl")?;
    let mut inputs = crate::Inputs::default();
    inputs.files.clear();
    inputs.assets.insert(asset, digest);
    set_builder_entry(&mut inputs, adapter);
    Ok(inputs)
}

pub(crate) fn model_entry_asset(inputs: &crate::Inputs) -> Option<(String, String, &'static str)> {
    let source = inputs.files.get(&inputs.entry_point)?;
    let (entry, builder) = generated_model_entry(source)?;
    let format = portable::model_file_format(&entry)?;
    if builder != MODEL_FILE_BUILDER {
        return None;
    }
    let asset = model_file_asset(&entry);
    if model_file_adapter(&entry, &asset, format).ok()?.as_str() != source {
        return None;
    }
    Some((entry, inputs.assets.get(&asset)?.clone(), format))
}

pub(crate) fn stl_model_asset(inputs: &crate::Inputs) -> Option<(String, String)> {
    let (entry, digest, format) = model_entry_asset(inputs)?;
    (format == "stl").then_some((entry, digest))
}

pub(crate) async fn read_project_model_file(directory: PathBuf, entry: &str) -> Result<Vec<u8>> {
    read_project_model_bytes(directory, entry, false).await
}

/// Catalog entries for legacy Python sources: listed and flagged for
/// migration, never analyzed or built.
fn legacy_catalog_entries(legacy: &std::collections::BTreeMap<String, String>) -> Vec<Value> {
    let diagnostic = crate::legacy_python_error().to_string();
    legacy
        .keys()
        .map(|path| {
            json!({
                "path": path,
                "description": "",
                "builders": [],
                "recommended": null,
                "diagnostic": diagnostic,
                "legacy": true,
            })
        })
        .collect()
}
/// Native entries are indexed in Rust. Legacy sources are only listed and
/// flagged for migration.
fn catalog_files(sources: &std::collections::BTreeMap<String, String>) -> Vec<Value> {
    let (native, legacy): (
        std::collections::BTreeMap<_, _>,
        std::collections::BTreeMap<_, _>,
    ) = sources
        .iter()
        // Generator sources back the models that use them; they are not rows.
        .filter(|(path, _)| !crate::cadpack::is_managed_generator_path(path))
        .map(|(path, source)| (path.clone(), source.clone()))
        .partition(|(path, _)| crate::native::project::is_native_path(path));
    let mut files = legacy_catalog_entries(&legacy);
    files.extend(native_catalog_files(&native, sources));
    files.sort_by(|a, b| {
        a["path"]
            .as_str()
            .unwrap_or("")
            .cmp(b["path"].as_str().unwrap_or(""))
    });
    files
}
pub(crate) fn native_catalog_label(id: &str) -> String {
    let stem = id.rsplit([':', '/']).next().unwrap_or(id);
    let words = stem.replace(['_', '-'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => id.to_owned(),
    }
}

fn native_catalog_file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// Native metadata shared by the live Explorer catalog and the saved-revision
/// index. Parsing and local validation only: no worker, Python or generator runs.
fn native_catalog_metadata(
    path: &str,
    document: Option<&crate::native::Document>,
    available: bool,
    diagnostic: Option<&str>,
    legacy: bool,
    read_only: bool,
) -> Value {
    let file_name = native_catalog_file_name(path);
    let stem = file_name
        .rsplit_once('.')
        .map(|(name, _)| name)
        .unwrap_or(&file_name);
    let Some(document) = document else {
        return json!({
            "title": native_catalog_label(stem),
            "name": native_catalog_label(stem),
            "file_name": file_name,
            "available": false,
            "diagnostic": diagnostic,
            "legacy": legacy,
            "read_only": read_only,
            "parts": 0,
            "part_list": [],
            "outputs": [],
            "occurrences": [],
            "generators": [],
            "features": 0,
            "parameters": 0,
            "based_on": null,
        });
    };
    let outputs: Vec<Value> = document
        .outputs
        .iter()
        .map(|output| {
            json!({
                "id": output.id,
                "name": native_catalog_label(&output.id),
                "occurrences": output.occurrences,
                "formats": output.formats,
            })
        })
        .collect();
    let part_list: Vec<Value> = document
        .parts
        .iter()
        .map(|part| {
            json!({
                "id": part.id,
                "name": part.name,
                "features": part.features.len(),
                "link": part.link.as_ref().map(|link| json!({
                    "path": link.path,
                    "part": link.part,
                })),
            })
        })
        .collect();
    let occurrences: Vec<Value> = document
        .occurrences
        .iter()
        .map(|occurrence| {
            json!({
                "id": occurrence.id,
                "name": occurrence.name,
                "part": occurrence.part,
                "parent": occurrence.parent,
            })
        })
        .collect();
    let generators: Vec<Value> = document
        .generators
        .iter()
        .map(|(id, generator)| {
            json!({
                "id": id,
                "outputs": generator.outputs,
                "description": generator.description,
            })
        })
        .collect();
    json!({
        "title": document.name,
        "name": document.name,
        "file_name": file_name,
        "available": available,
        "diagnostic": diagnostic,
        "legacy": legacy,
        "read_only": read_only,
        "based_on": document.based_on,
        "parts": document.parts.len(),
        "part_list": part_list,
        "outputs": outputs,
        "occurrences": occurrences,
        "generators": generators,
        "features": document.parts.iter().map(|part| part.features.len()).sum::<usize>(),
        "parameters": document.parameters.len(),
    })
}

/// `sources` also carries the generator sources the `native` models compile with.
fn native_catalog_files(
    native: &std::collections::BTreeMap<String, String>,
    sources: &std::collections::BTreeMap<String, String>,
) -> Vec<Value> {
    let mut files = Vec::new();
    for (path, source) in native {
        let entry = match crate::native::Document::parse(source.as_bytes()) {
            Ok(document) => {
                let compile_error = document.compile_with_sources(sources).err();
                let available = compile_error.is_none();
                let diagnostic = compile_error.as_ref().map(|error| error.to_string());
                let metadata = native_catalog_metadata(
                    path,
                    Some(&document),
                    available,
                    diagnostic.as_deref(),
                    false,
                    false,
                );
                json!({
                    "path": path,
                    "description": "Native CAD model",
                    "diagnostic": diagnostic,
                    "builders": [{
                        "id": "$native",
                        "kind": "model_file",
                        "label": document.name,
                        "available": available,
                        "reason": if available { String::new() } else { "The native model does not compile".into() },
                        "line": 1
                    }],
                    "recommended": "$native",
                    "native": metadata,
                })
            }
            Err(error) => {
                let legacy = error.code() == "LEGACY_PYTHON_MODEL";
                let read_only = error.code() == "UNSUPPORTED_DOCUMENT_VERSION";
                let diagnostic = error.to_string();
                let metadata = native_catalog_metadata(
                    path,
                    None,
                    false,
                    Some(&diagnostic),
                    legacy,
                    read_only,
                );
                json!({
                    "path": path,
                    "description": "Native CAD model",
                    "diagnostic": diagnostic,
                    "builders": [],
                    "legacy": legacy,
                    "native": metadata,
                })
            }
        };
        files.push(entry);
    }
    files
}

async fn read_project_model_bytes(
    directory: PathBuf,
    entry: &str,
    edited: bool,
) -> Result<Vec<u8>> {
    let relative = entry.to_owned();
    tokio::task::spawn_blocking(move || {
        let root = match directory.canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::domain(
                    "NOT_FOUND",
                    "This file is no longer in the project",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        if edited && portable::model_file_format(&relative) == Some("stl") {
            if let Some(bytes) = portable::read_edited_project_mesh(&root, &relative)? {
                return Ok(bytes);
            }
        }
        let path = portable::checked_path(&root, &relative)?;
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::domain(
                    "NOT_FOUND",
                    "This file is no longer in the project",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        if !path.starts_with(&root) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Choose a file inside this project",
            ));
        }
        match portable::read_bounded(&path, portable::ASSET_LIMIT) {
            Err(error) if portable::is_missing(&error) => Err(Error::domain(
                "NOT_FOUND",
                "This file is no longer in the project",
            )),
            other => other,
        }
    })
    .await
    .map_err(|_| Error::domain("IO_ERROR", "Could not read project model"))?
}

/// Recover the source file + builder a generated Cadpad adapter wraps.
/// Used so Explorer can select the real entry even when the canvas is the project root.
pub fn generated_model_entry(source: &str) -> Option<(String, String)> {
    if !source.starts_with("# Generated Cadpad entry point.") {
        return None;
    }
    if let Some(path) = source
        .lines()
        .nth(1)
        .and_then(|line| line.strip_prefix(MODEL_FILE_COMMENT))
    {
        let entry: String = serde_json::from_str(path).ok()?;
        portable::model_file_format(&entry)?;
        return Some((entry, MODEL_FILE_BUILDER.into()));
    }
    let entry = source.lines().find_map(|line| {
        let literal = line
            .trim()
            .strip_prefix("path = Path(__file__).parent / ")?;
        serde_json::from_str::<String>(literal).ok()
    })?;
    // Prefer the primary builder call; group adapters synthesize a dict and stay anonymous.
    let builder = source.lines().find_map(|line| {
        let line = line.trim();
        let rest = line.strip_prefix("result = getattr(module, \"")?;
        let name = rest.split('"').next()?.to_string();
        (!name.is_empty()).then_some(name)
    })?;
    crate::validate_path(&entry).ok()?;
    Some((entry, builder))
}

pub(crate) fn inputs_model_entry(inputs: &crate::Inputs) -> Option<(String, String)> {
    inputs
        .files
        .get(&inputs.entry_point)
        .and_then(|source| generated_model_entry(source))
}

/// When a model view targets an edited STL or a project mesh outside `assets/`, return
/// `(project_relative_entry, managed_asset_key)` so external reloads re-read it.
pub(crate) fn model_file_view_entry(inputs: &crate::Inputs) -> Option<(String, String)> {
    let (entry, builder) = inputs_model_entry(inputs)?;
    let asset = (builder == MODEL_FILE_BUILDER).then(|| model_file_asset(&entry))?;
    if !entry.starts_with("assets/") || inputs.mesh_edits.contains_key(&asset) {
        Some((entry, asset))
    } else {
        None
    }
}

/// A model tab shares the project folder, but its entry is a generated adapter
/// that is not the folder's entry point. Reloading external edits must keep
/// that adapter, or the tab would rebuild the project's own entry instead.
pub(crate) fn keep_model_view_entry(current: &crate::Inputs, loaded: &mut crate::Inputs) {
    let Some(source) = current.files.get(&current.entry_point) else {
        return;
    };
    // A native model view's entry is a real project file: keep pointing at it,
    // with whatever content the folder now holds.
    if crate::native::project::is_native_path(&current.entry_point) {
        if loaded.files.contains_key(&current.entry_point) {
            loaded.entry_point = current.entry_point.clone();
        }
        return;
    }
    if !portable::is_generated_entry(source) {
        return;
    }
    loaded
        .files
        .insert(current.entry_point.clone(), source.clone());
    loaded.entry_point = current.entry_point.clone();
    // Project model files are imported as managed assets that the folder does not hold.
    if let Some((entry, builder)) = generated_model_entry(source)
        && builder == MODEL_FILE_BUILDER
    {
        let asset = model_file_asset(&entry);
        if let Some(digest) = current.assets.get(&asset)
            && !loaded.assets.contains_key(&asset)
        {
            loaded.assets.insert(asset, digest.clone());
        }
    }
}

/// Point a model view's adapter at `destination` when it currently displays `source`.
/// STL and STEP views also move the managed asset key, keeping the stored digest.
/// Returns false when this snapshot is not that model, or the destination cannot
/// keep the same adapter.
pub(crate) fn retarget_moved_entry(
    inputs: &mut crate::Inputs,
    source: &str,
    destination: &str,
) -> Result<bool> {
    let Some((entry, builder)) = inputs_model_entry(inputs) else {
        return Ok(false);
    };
    if entry != source {
        return Ok(false);
    }
    if builder == MODEL_FILE_BUILDER {
        let Some(format) = portable::model_file_format(&entry) else {
            return Ok(false);
        };
        if portable::model_file_format(destination) != Some(format) {
            return Ok(false);
        }
        let old_asset = model_file_asset(&entry);
        let new_asset = model_file_asset(destination);
        if old_asset != new_asset {
            if let Some(digest) = inputs.assets.get(&old_asset).cloned() {
                inputs.assets.entry(new_asset.clone()).or_insert(digest);
                inputs.assets.remove(&old_asset);
            }
            if let Some(record) = inputs.mesh_edits.remove(&old_asset) {
                inputs.mesh_edits.insert(new_asset.clone(), record);
            }
        }
        let adapter = model_file_adapter(destination, &new_asset, format)?;
        let entry_point = inputs.entry_point.clone();
        inputs.files.insert(entry_point, adapter);
        return Ok(true);
    }
    let entry_point = inputs.entry_point.clone();
    let Some(current) = inputs.files.get(&entry_point).cloned() else {
        return Ok(false);
    };
    let Some(rewritten) = rewrite_adapter_path(&current, source, destination) else {
        return Ok(false);
    };
    inputs.files.insert(entry_point, rewritten);
    if let Some(body) = inputs.files.remove(source) {
        inputs.files.insert(destination.to_owned(), body);
    }
    Ok(true)
}

/// Move a copied project file or mesh digest inside a snapshot that does not
/// itself display `source`, so a model view's older revisions stay aligned.
pub(crate) fn relocate_moved_path(
    inputs: &mut crate::Inputs,
    source: &str,
    destination: &str,
) -> bool {
    let mut changed = false;
    if let Some(body) = inputs.files.remove(source) {
        inputs.files.insert(destination.to_owned(), body);
        changed = true;
    }
    if portable::model_file_format(source).is_some()
        && portable::model_file_format(destination) == portable::model_file_format(source)
    {
        let from = model_file_asset(source);
        let to = model_file_asset(destination);
        if from != to
            && let Some(digest) = inputs.assets.remove(&from)
        {
            inputs.assets.entry(to.clone()).or_insert(digest);
            if let Some(record) = inputs.mesh_edits.remove(&from) {
                inputs.mesh_edits.insert(to, record);
            }
            changed = true;
        }
    }
    changed
}

/// A model view matches the project folder when user files agree and every
/// on-disk asset digest is already in the view. Generated adapters and extra
/// imported mesh keys belong only to the view.
pub(crate) fn sources_match_disk(view: &crate::Inputs, disk: &crate::Inputs) -> bool {
    fn user_files(inputs: &crate::Inputs) -> std::collections::BTreeMap<&str, &str> {
        inputs
            .files
            .iter()
            .filter(|(_, source)| !portable::is_generated_entry(source))
            .map(|(path, source)| (path.as_str(), source.as_str()))
            .collect()
    }
    user_files(view) == user_files(disk)
        && view.parameters == disk.parameters
        && view.annotations == disk.annotations
        && view.mechanism == disk.mechanism
        && view.dependencies == disk.dependencies
        && disk
            .assets
            .iter()
            .all(|(key, digest)| view.assets.get(key) == Some(digest))
}

fn rewrite_adapter_path(source: &str, from: &str, to: &str) -> Option<String> {
    let encoded = serde_json::to_string(to).ok()?;
    let mut changed = false;
    let mut rewritten = String::with_capacity(source.len() + encoded.len());
    for line in source.split_inclusive('\n') {
        let (body, newline) = line
            .strip_suffix('\n')
            .map(|body| (body, "\n"))
            .unwrap_or((line, ""));
        let trimmed = body.trim_start();
        let indent = &body[..body.len() - trimmed.len()];
        if let Some(literal) = trimmed.strip_prefix("path = Path(__file__).parent / ")
            && serde_json::from_str::<String>(literal.trim_end())
                .ok()
                .as_deref()
                == Some(from)
        {
            rewritten.push_str(indent);
            rewritten.push_str("path = Path(__file__).parent / ");
            rewritten.push_str(&encoded);
            rewritten.push_str(newline);
            changed = true;
            continue;
        }
        if let Some(literal) = trimmed.strip_prefix(MODEL_FILE_COMMENT)
            && serde_json::from_str::<String>(literal.trim())
                .ok()
                .as_deref()
                == Some(from)
        {
            rewritten.push_str(indent);
            rewritten.push_str(MODEL_FILE_COMMENT);
            rewritten.push_str(&encoded);
            rewritten.push_str(newline);
            changed = true;
            continue;
        }
        rewritten.push_str(line);
    }
    changed.then_some(rewritten)
}

/// A generated entry can outlive its source after a project is reorganized on disk.
/// Keep the imported files browsable instead of executing a dangling adapter.
pub(crate) fn reset_missing_model_entry(inputs: &mut crate::Inputs) {
    if let Some((entry, builder)) = inputs_model_entry(inputs) {
        let present = if builder == MODEL_FILE_BUILDER {
            inputs.assets.contains_key(&model_file_asset(&entry))
        } else {
            inputs.files.contains_key(&entry)
        };
        if !present {
            inputs.files.insert(
                inputs.entry_point.clone(),
                portable::PROJECT_BROWSER_SOURCE.into(),
            );
        }
    }
}

impl Core {
    pub async fn project_directory(&self, workspace: &str) -> Result<PathBuf> {
        let all = self.workspaces.lock().await;
        let ws = all
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        ws.stored
            .project_directory()
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                Error::domain(
                    "INVALID_REQUEST",
                    "Save this model to a project folder first",
                )
            })
    }
    /// Write a readable copy of an assistant plan to `.cadpad/plans/<name>-<id>.md`.
    /// A plan keeps its first file name when it is renamed. Without `create`, only
    /// a file that already exists is updated.
    pub async fn write_plan_file(
        &self,
        workspace: &str,
        name: &str,
        id: &str,
        text: String,
        create: bool,
    ) -> Result<()> {
        const FOLDER: &str = ".cadpad/plans";
        let directory = self.project_directory(workspace).await?;
        let ending = format!("-{id}.md");
        let new = format!("{name}{ending}");
        tokio::task::spawn_blocking(move || -> Result<()> {
            let root = directory.canonicalize()?;
            let folder = portable::checked_path(&root, FOLDER)?;
            let existing = std::fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .find(|file| file.ends_with(&ending));
            if existing.is_none() && !create {
                return Ok(());
            }
            let path = format!("{FOLDER}/{}", existing.unwrap_or(new));
            if std::fs::read(portable::checked_path(&root, &path)?).is_ok_and(|old| old == text.as_bytes()) {
                return Ok(());
            }
            portable::atomic_write(&root, &path, text.as_bytes())
        })
        .await
        .map_err(|error| Error::domain("INTERNAL", error.to_string()))?
    }
    pub async fn analyze_project_entry(&self, directory: PathBuf, entry: String) -> Result<Value> {
        if crate::native::project::is_native_path(&entry) {
            let relative = entry.clone();
            let root = directory.clone();
            let (document, compiled, digest) = tokio::task::spawn_blocking(move || -> Result<_> {
                crate::validate_path(&relative)?;
                let root = root.canonicalize()?;
                let path = portable::checked_path(&root, &relative)?;
                let metadata = std::fs::symlink_metadata(&path)?;
                if !metadata.file_type().is_file() || metadata.len() > 8 * 1024 * 1024 {
                    return Err(Error::domain(
                        "INVALID_DOCUMENT",
                        "Native models are regular files under 8 MiB",
                    ));
                }
                let bytes = std::fs::read(&path)?;
                let digest = portable::bytes_hash(&bytes);
                let document = crate::native::Document::parse(&bytes)?;
                let mut sources = std::collections::BTreeMap::new();
                crate::native::project::collect_generator_sources(
                    std::slice::from_ref(&document),
                    &root,
                    &mut sources,
                )?;
                let compiled = document.compile_with_sources(&sources)?;
                Ok((document, compiled, digest))
            })
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not read native model"))??;
            let option = json!({
                "id": "$native",
                "label": document.name,
                "available": true,
                "reason": "",
                "line": 1,
                "kind": "model_file",
                "inference": "native",
                "source": null,
            });
            return Ok(json!({
                "options": [option],
                "recommended": "$native",
                "has_main": false,
                "direct": true,
                "diagnostic": null,
                "source_hash": digest,
                "native": {
                    "title": document.name,
                    "parts": document.parts.len(),
                    "features": document.parts.iter().map(|part| part.features.len()).sum::<usize>(),
                    "parameters": compiled.parameters,
                    "digest": compiled.digest,
                }
            }));
        }
        Err(crate::legacy_python_error())
    }
    pub async fn index_project_sources(&self, workspace: &str, revision: &str) -> Result<Value> {
        self.index_project_sources_with_overrides(
            workspace,
            revision,
            &std::collections::BTreeMap::new(),
        )
        .await
    }
    async fn index_project_sources_with_overrides(
        &self,
        workspace: &str,
        revision: &str,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> Result<Value> {
        let _memory = self.pin_workspace(workspace).await?;
        let mut sources = {
            let all = self.workspace(workspace).await?;
            let ws = all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            ws.stored
                .revisions
                .load(revision)
                .await?
                .inputs
                .files
                .iter()
                // Build adapters belong to the runtime, not the source catalog.
                // Check their content so similarly named user files stay visible.
                .filter(|(_, source)| {
                    !source.starts_with("# Generated Cadpad entry point.")
                        && source.as_str() != portable::PROJECT_BROWSER_SOURCE
                })
                .map(|(path, source)| (path.clone(), source.clone()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        sources.extend(overrides.iter().map(|(k, v)| (k.clone(), v.clone())));
        let native = sources
            .iter()
            .filter(|(path, _)| crate::native::project::is_native_path(path))
            .map(|(path, source)| (path.clone(), source.clone()))
            .collect::<Vec<_>>();
        let legacy = sources
            .iter()
            .filter(|(path, _)| {
                !crate::native::project::is_native_path(path)
                    && !crate::cadpack::is_managed_generator_path(path)
            })
            .map(|(path, source)| (path.clone(), source.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut files = Vec::new();
        for (path, source) in &native {
            match crate::native::Document::parse(source.as_bytes()) {
                Ok(document) => {
                    let compile_error = document.compile_with_sources(&sources).err();
                    let available = compile_error.is_none();
                    let diagnostic = compile_error.as_ref().map(|error| error.to_string());
                    let metadata = native_catalog_metadata(
                        path,
                        Some(&document),
                        available,
                        diagnostic.as_deref(),
                        false,
                        false,
                    );
                    files.push(json!({
                        "path": path,
                        "description": document.description.chars().take(240).collect::<String>(),
                        "builders": [{
                            "id": "$native",
                            "label": document.name,
                            "available": available,
                            "reason": if available { String::new() } else { "The native model does not compile".into() },
                            "line": 1,
                            "kind": "model_file",
                            "inference": "native",
                        }],
                        "recommended": "$native",
                        "diagnostic": diagnostic,
                        "native": metadata,
                    }))
                }
                Err(error) => {
                    let legacy = error.code() == "LEGACY_PYTHON_MODEL";
                    let read_only = error.code() == "UNSUPPORTED_DOCUMENT_VERSION";
                    let diagnostic = error.to_string();
                    let metadata = native_catalog_metadata(
                        path,
                        None,
                        false,
                        Some(&diagnostic),
                        legacy,
                        read_only,
                    );
                    files.push(json!({
                        "path": path,
                        "description": "",
                        "builders": [],
                        "recommended": null,
                        "diagnostic": diagnostic,
                        "legacy": legacy,
                        "native": metadata,
                    }))
                }
            }
        }
        files.extend(legacy_catalog_entries(&legacy));
        files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
        Ok(json!({"files": files}))
    }
    /// STL files already stored in the project folder. Scratchpads have none.
    pub async fn project_meshes(&self, workspace: &str) -> Result<Value> {
        let directory = match self.project_directory(workspace).await {
            Ok(directory) => directory,
            Err(error) if error.code() == "INVALID_REQUEST" => return Ok(json!({"files": []})),
            Err(error) => return Err(error),
        };
        let files = tokio::task::spawn_blocking(move || portable::list_mesh_files(&directory))
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not list project STL files"))??;
        Ok(json!({"files": files}))
    }
    /// Read one STL inside the project folder, refusing paths that escape it.
    async fn read_project_mesh(
        &self,
        workspace: &str,
        path: &str,
        action: &str,
    ) -> Result<Vec<u8>> {
        portable::mesh_path(path)?;
        let directory = self.project_directory(workspace).await?;
        let relative = path.to_owned();
        let action = action.to_owned();
        tokio::task::spawn_blocking(move || -> Result<_> {
            let root = match directory.canonicalize() {
                Ok(root) => root,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(Error::domain(
                        "NOT_FOUND",
                        "This file is no longer in the project",
                    ));
                }
                Err(error) => return Err(error.into()),
            };
            let file = portable::checked_path(&root, &relative)?;
            let canonical = match file.canonicalize() {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(Error::domain(
                        "NOT_FOUND",
                        "This file is no longer in the project",
                    ));
                }
                Err(error) => return Err(error.into()),
            };
            if !canonical.starts_with(&root) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Choose an STL file inside this project",
                ));
            }
            match portable::read_bounded(&canonical, portable::ASSET_LIMIT) {
                Err(error) if portable::is_missing(&error) => Err(Error::domain(
                    "NOT_FOUND",
                    "This file is no longer in the project",
                )),
                other => other,
            }
        })
        .await
        .map_err(move |_| Error::domain("IO_ERROR", format!("Could not {action} the STL file")))?
    }
    /// Triangle count and bounds for one project STL. The file is not imported.
    pub async fn inspect_project_mesh(&self, workspace: &str, path: &str) -> Result<Value> {
        let bytes = self.read_project_mesh(workspace, path, "inspect").await?;
        let (bytes, summary) = tokio::task::spawn_blocking(move || -> Result<_> {
            Ok((bytes.len(), portable::summarize_stl(&bytes)?))
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not inspect the STL file"))??;
        Ok(json!({
            "path": path,
            "bytes": bytes,
            "format": summary.format,
            "triangles": summary.triangles,
            "min": summary.min,
            "max": summary.max,
            "size": summary.size,
        }))
    }
    /// Small shaded preview of one project STL or built CAD model/part, as base64 (shade, alpha) pairs.
    pub async fn project_mesh_thumbnail(
        &self,
        workspace: &str,
        path: &str,
        size: u32,
    ) -> Result<Value> {
        self.project_mesh_thumbnail_with_progress(workspace, path, size, |_| {})
            .await
    }

    /// Like `project_mesh_thumbnail`, but while an unbuilt model builds, also
    /// reports finished parts and a small first image marked `"partial": true`.
    pub async fn project_mesh_thumbnail_with_progress(
        &self,
        workspace: &str,
        path: &str,
        size: u32,
        progress: impl Fn(Value) + Send + Sync,
    ) -> Result<Value> {
        let root = self.requirement_owner(workspace).await?;
        let entry = path.split('#').next().unwrap_or(path);
        // Nothing is on disk yet for an unsaved model: draw what it built.
        if self.workspace_metadata(&root).await?[&root]
            .stored
            .project
            .is_none()
        {
            return self
                .render_project_thumbnail(workspace, path, size, None, None)
                .await;
        }
        if entry.to_ascii_lowercase().ends_with(".stl") {
            let bytes = self.read_project_mesh(&root, entry, "preview").await?;
            let key = format!("stl:{}:{size}", portable::bytes_hash(&bytes));
            let cell = self.thumbnail_cell(key).await;
            let result = cell.get_or_try_init(|| async move {
                use base64::Engine;
                let thumb = crate::mesh_thumbnail::background(move |check|
                    crate::mesh_thumbnail::render_stl_checked(&bytes, size, check)
                ).await?;
                Ok::<_, Error>(json!({"size":thumb.size, "pixels":base64::engine::general_purpose::STANDARD.encode(thumb.pixels)}))
            }).await?;
            let mut reply = result.clone();
            reply["path"] = json!(path);
            return Ok(reply);
        }
        let directory = self.project_directory(&root).await?;
        let scan = {
            let mut scans = self.thumbnail_scans.lock().await;
            scans.retain(|_, cell| cell.strong_count() > 0);
            let cell = scans
                .get(&directory)
                .and_then(|cell| cell.upgrade())
                .filter(|cell| cell.get().is_none())
                .unwrap_or_default();
            scans.insert(directory.clone(), std::sync::Arc::downgrade(&cell));
            cell
        };
        let disk = scan
            .get_or_try_init(|| async {
                let directory = directory.clone();
                tokio::task::spawn_blocking(move || portable::read_project_metadata(&directory))
                    .await
                    .map_err(|_| {
                        Error::domain("IO_ERROR", "Could not fingerprint preview inputs")
                    })?
            })
            .await?;
        let asset = if portable::model_file_format(entry).is_some() && !entry.starts_with("assets/")
        {
            Some(portable::bytes_hash(
                &read_project_model_file(directory.clone(), entry).await?,
            ))
        } else {
            None
        };
        let overrides = self.unsaved_source_overrides(workspace).await?;
        let edited = if overrides.is_empty() {
            None
        } else {
            let mut inputs = disk.inputs.clone();
            inputs.files.extend(overrides.clone());
            Some(inputs)
        };
        let inputs = edited.as_ref().unwrap_or(&disk.inputs);
        let fingerprint = if edited.is_some() {
            portable::fingerprint(inputs)?
        } else {
            disk.fingerprint.clone()
        };
        let key = portable::bytes_hash(&serde_json::to_vec(&(&fingerprint, &asset, path, size))?);
        let cell = self.thumbnail_cell(key).await;
        cell.get_or_try_init(|| {
            self.build_thumbnail(
                workspace,
                path,
                size,
                &fingerprint,
                asset.as_deref(),
                &overrides,
                inputs,
                directory,
                &progress,
            )
        })
        .await
        .cloned()
    }

    async fn thumbnail_cell(&self, key: String) -> ThumbnailCell {
        let mut cache = self.thumbnail_cache.lock().await;
        let cell = cache
            .iter()
            .position(|(existing, _)| existing == &key)
            .and_then(|index| cache.remove(index))
            .map(|(_, cell)| cell)
            .unwrap_or_default();
        cache.push_back((key, cell.clone()));
        if cache.len() > 200 {
            cache.pop_front();
        }
        cell
    }

    async fn build_thumbnail(
        &self,
        workspace: &str,
        path: &str,
        size: u32,
        fingerprint: &str,
        asset: Option<&str>,
        overrides: &std::collections::BTreeMap<String, String>,
        inputs: &Inputs,
        directory: PathBuf,
        progress: &(dyn Fn(Value) + Send + Sync),
    ) -> Result<Value> {
        let cached = if overrides.is_empty() {
            self.render_project_thumbnail(workspace, path, size, Some(fingerprint), asset)
                .await
        } else {
            Err(Error::domain(
                "NO_BUILT_MESH",
                "Preview uses edited sources",
            ))
        };
        if !matches!(&cached, Err(error) if error.code() == "NO_BUILT_MESH") {
            return cached;
        }
        let Some((entry, target)) = path.split_once('#') else {
            return cached;
        };
        let (builder, part) = target
            .split_once('/')
            .map_or((target, None), |(b, p)| (b, Some(p)));
        if !crate::native::project::is_native_path(entry) {
            return Err(crate::legacy_python_error());
        }
        let plan = self
            .thumbnail_plan(fingerprint, asset, entry, inputs)
            .await?;
        let config = crate::native::worker_config(&self.config).ok_or_else(|| {
            Error::domain(
                "WORKER_UNAVAILABLE",
                "Native previews require the native worker",
            )
        })?;
        let size = size.clamp(8, crate::mesh_thumbnail::MAX_THUMBNAIL_SIZE);
        let store = self.root.join("thumbnails");
        let (model_key, plan_key, stored, row) = {
            let (store, part) = (store.clone(), part.map(str::to_owned));
            let plan = plan.clone();
            let executable = config.executable.clone();
            tokio::task::spawn_blocking(move || {
                let model = thumbnail_store::plan_key(&plan, None, &executable);
                let key = match &part {
                    Some(_) => thumbnail_store::plan_key(&plan, part.as_deref(), &executable),
                    None => model.clone(),
                };
                let stored = key
                    .as_deref()
                    .and_then(|key| thumbnail_store::load(&store, key, part.as_deref(), size));
                let row = key.as_deref().and_then(|key| {
                    if stored.is_none() && size > thumbnail_store::ROW_SIZE {
                        thumbnail_store::load(&store, key, part.as_deref(), thumbnail_store::ROW_SIZE)
                    } else {
                        None
                    }
                });
                (model, key, stored, row)
            })
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not read stored previews"))?
        };
        if let Some(thumb) = stored {
            return Ok(thumbnail_reply(path, &thumb));
        }
        let show_row = |thumb: &crate::mesh_thumbnail::Thumbnail| {
            let mut reply = thumbnail_reply(path, thumb);
            reply["partial"] = json!(true);
            progress(reply);
        };
        if let Some(row) = &row {
            show_row(row);
        }
        // One build publishes every part of a builder, so the model row and each
        // of its part rows share a single worker and build.
        let key = portable::bytes_hash(&serde_json::to_vec(&(
            model_key.as_deref().unwrap_or(fingerprint),
            asset,
            entry,
            builder,
            "meshes",
        ))?);
        let waiting = self
            .thumbnail_mesh_build(key, config, plan, directory)
            .await;
        let bytes = match part {
            Some(name) => part_mesh(waiting, name).await?,
            None => {
                let meshes = if row.is_some() {
                    let mut waiting = waiting;
                    (&mut waiting.build).await.map_err(shared_error)?
                } else {
                    model_meshes(waiting, path, size.min(thumbnail_store::ROW_SIZE), progress).await?
                };
                Arc::new(combined_stl(&meshes))
            }
        };
        let part = part.map(str::to_owned);
        // A row releases its queue slot as soon as its own image is ready.
        // Only a large preview pays for the high-resolution rasterization.
        let render = |edge| {
            let bytes = bytes.clone();
            let store = store.clone();
            let plan_key = plan_key.clone();
            let part = part.clone();
            crate::mesh_thumbnail::background(move |check| {
                let thumb = crate::mesh_thumbnail::render_stl_checked(&bytes, edge, check)?;
                if let Some(key) = plan_key {
                    thumbnail_store::store(&store, &key, part.as_deref(), &thumb);
                }
                Ok(thumb)
            })
        };
        if row.is_none() && size > thumbnail_store::ROW_SIZE {
            let edge = thumbnail_store::ROW_SIZE;
            let small = render(edge).await?;
            show_row(&small);
            let key = portable::bytes_hash(&serde_json::to_vec(&(&fingerprint, &asset, path, edge))?);
            let _ = self.thumbnail_cell(key).await.set(thumbnail_reply(path, &small));
        }
        let thumb = render(size).await?;
        Ok(thumbnail_reply(path, &thumb))
    }

    /// The compiled model, shared by the rows of all its parts.
    async fn thumbnail_plan(
        &self,
        fingerprint: &str,
        asset: Option<&str>,
        entry: &str,
        inputs: &Inputs,
    ) -> Result<Arc<Plan>> {
        let key = serde_json::to_string(&(fingerprint, asset, entry))?;
        let cell = {
            let plans = &mut self.thumbnail_builds.lock().await.plans;
            let cell = plans
                .iter()
                .position(|(existing, _)| existing == &key)
                .and_then(|index| plans.remove(index))
                .map(|(_, cell)| cell)
                .unwrap_or_default();
            plans.push_back((key, cell.clone()));
            if plans.len() > RECENT_PLANS {
                plans.pop_front();
            }
            cell
        };
        let entry = entry.to_owned();
        cell.get_or_try_init(|| async move {
            let inputs = inputs.clone();
            tokio::task::spawn_blocking(move || {
                let source = inputs.files.get(&entry).ok_or_else(|| {
                    Error::domain(
                        "NOT_FOUND",
                        "The native model is no longer in this revision",
                    )
                })?;
                let document = crate::native::Document::parse(source.as_bytes())?;
                let compiled = crate::native::project::compile_entry(&document, &entry, &inputs)?;
                Ok(Arc::new(compiled.plan))
            })
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not compile the preview"))?
        })
        .await
        .cloned()
    }

    /// Meshes of a whole model, from one build shared by all waiting previews.
    async fn thumbnail_mesh_build(
        &self,
        key: String,
        config: crate::WorkerConfig,
        plan: Arc<Plan>,
        directory: PathBuf,
    ) -> MeshBuild {
        let mut builds = self.thumbnail_builds.lock().await;
        if let Some((_, meshes)) = builds.recent.iter().find(|(known, _)| known == &key) {
            return MeshBuild {
                build: futures_util::future::ready(Ok(meshes.clone()))
                    .boxed()
                    .shared(),
                progress: watch::channel(meshes.clone()).1,
            };
        }
        builds
            .running
            .retain(|_, (build, _)| build.upgrade().is_some());
        if let Some((build, progress)) = builds.running.get(&key)
            && let Some(build) = build.upgrade()
        {
            return MeshBuild {
                build,
                progress: progress.clone(),
            };
        }
        let (finished, progress) = watch::channel(Arc::default());
        let (core, name) = (self.clone(), key.clone());
        let build = async move {
            let meshes = core
                .build_native_thumbnail_meshes(&config, &plan, directory, &finished)
                .await
                .map(Arc::new)
                .map_err(Arc::new)?;
            let recent = &mut core.thumbnail_builds.lock().await.recent;
            recent.push_back((name, meshes.clone()));
            if recent.len() > RECENT_MESHES {
                recent.pop_front();
            }
            Ok(meshes)
        }
        .boxed()
        .shared();
        if let Some(weak) = build.downgrade() {
            builds.running.insert(key, (weak, progress.clone()));
        }
        MeshBuild { build, progress }
    }

    /// Native preview through the pure-Rust native worker. No Python interpretation.
    /// Parts are published to `progress` as the worker finishes them.
    async fn build_native_thumbnail_meshes(
        &self,
        config: &crate::WorkerConfig,
        plan: &crate::native::doc::Plan,
        directory: PathBuf,
        progress: &watch::Sender<Arc<Meshes>>,
    ) -> Result<Meshes> {
        let (_send, cancel) = watch::channel(false);
        let (admission, slot) = self.native_construction(cancel.clone()).await?;
        let scratch = tempfile::tempdir()?;
        let cache = scratch.path().join("cache");
        let mut worker =
            crate::Worker::spawn_admitted(config, cache.clone(), None, admission).await?;
        let mut params = json!({"plan":plan,"generate_mesh":false,"source_root":directory});
        let parts = self.offer_parts(&cache, &mut params).await.map(Arc::new);
        // The sandbox only lets the worker write below its cache folder.
        let previews = cache.join(format!(".previews-{}", crate::id()));
        if std::fs::create_dir(&previews).is_ok()
            && let Some(previews) = previews.to_str()
        {
            params["preview_directory"] = json!(previews);
        }
        let mut meshes = Meshes::new();
        let mut unfinished: BTreeSet<usize> = (0..plan.occurrences.len()).collect();
        let built = {
            let mut ready = worker.preview_events();
            let request = worker.request("native-thumbnail", "build", params, cancel.clone());
            tokio::pin!(request);
            loop {
                let built = tokio::select! {
                    built = &mut request => Some(built),
                    Some(index) = ready.recv() => {
                        if !unfinished.contains(&index) {
                            continue;
                        }
                        let path = previews.join(format!("{index}.stl"));
                        if let Ok(Some(mesh)) = tokio::task::spawn_blocking(move || read_preview_mesh(&path)).await {
                            unfinished.remove(&index);
                            let name = plan.occurrences[index].name.clone();
                            let mesh = Arc::new(mesh);
                            meshes.insert(name.clone(), mesh.clone());
                            progress.send_modify(|current| {
                                Arc::make_mut(current).insert(name, mesh);
                            });
                        }
                        continue;
                    }
                    () = tokio::time::sleep(PREVIEW_POLL) => None,
                };
                let (directory, waiting) = (previews.clone(), unfinished.clone());
                // The final collection runs below after the worker replies.
                let offer = if built.is_none() { parts.clone() } else { None };
                let found = tokio::task::spawn_blocking(move || {
                    let found: Vec<_> = waiting
                        .into_iter()
                        .filter_map(|index| {
                            let path = directory.join(format!("{index}.stl"));
                            Some((index, read_preview_mesh(&path)?))
                        })
                        .collect();
                    // Keep finished parts even if this build is dismissed.
                    if !found.is_empty()
                        && let Some(offer) = offer
                    {
                        offer.collect();
                    }
                    found
                })
                .await
                .unwrap_or_default();
                if !found.is_empty() {
                    for (index, mesh) in found {
                        unfinished.remove(&index);
                        meshes.insert(plan.occurrences[index].name.clone(), Arc::new(mesh));
                    }
                    // A successful final batch is returned directly. Publishing it
                    // as progress too starts a redundant full-model rasterization.
                    if !matches!(&built, Some(Ok(_))) || !unfinished.is_empty() {
                        progress.send_replace(Arc::new(meshes.clone()));
                    }
                }
                if let Some(built) = built {
                    break built;
                }
            }
        };
        self.collect_parts(parts.and_then(Arc::into_inner)).await;
        let result = match built {
            Ok(_) if unfinished.is_empty() => Ok(meshes),
            Ok(_) => worker
                .request("native-thumbnail", "thumbnail", json!({}), cancel)
                .await
                .and_then(|reply| decode_meshes(&reply["data"])),
            Err(error) => Err(error),
        };
        let _ = worker.stop().await;
        drop(slot);
        result
    }

    async fn render_project_thumbnail(
        &self,
        workspace: &str,
        path: &str,
        size: u32,
        fingerprint: Option<&str>,
        asset: Option<&str>,
    ) -> Result<Value> {
        use base64::Engine;
        let (entry, rest) = path.split_once('#').unwrap_or((path, ""));
        let root_ws = {
            let all = self.workspaces.lock().await;
            all.get(workspace)
                .and_then(|ws| ws.stored.model_parent.clone())
                .unwrap_or_else(|| workspace.to_owned())
        };
        let thumb = {
            let (builder, part_name) = rest
                .split_once('/')
                .map(|(b, p)| {
                    (
                        Some(b).filter(|s| !s.is_empty()),
                        Some(p).filter(|s| !s.is_empty()),
                    )
                })
                .unwrap_or((Some(rest).filter(|s| !s.is_empty()), None));
            let candidate_ids = {
                let all = self.workspaces.lock().await;
                let base_dir = all
                    .get(&root_ws)
                    .and_then(|ws| ws.stored.project.as_ref().map(|p| p.directory.clone()));
                let mut ids: Vec<String> = all
                    .iter()
                    .filter(|(ws_id, ws)| {
                        ws_id.as_str() == workspace
                            || ws_id.as_str() == root_ws
                            || ws.stored.model_parent.as_deref() == Some(root_ws.as_str())
                            || base_dir.as_ref().is_some_and(|dir| {
                                ws.stored
                                    .project
                                    .as_ref()
                                    .is_some_and(|p| &p.directory == dir)
                            })
                    })
                    .map(|(ws_id, _)| ws_id.clone())
                    .collect();
                ids.sort_by_key(|id| if id == workspace { 0 } else { 1 });
                ids
            };
            let mut handles: Vec<(String, String, String, String)> = Vec::new();
            for ws_id in candidate_ids {
                let Ok(_pin) = self.pin_workspace(&ws_id).await else {
                    continue;
                };
                let Ok(all) = self.workspace(&ws_id).await else {
                    continue;
                };
                let Some(ws) = all.get(&ws_id) else {
                    continue;
                };
                let rev = ws.stored.current_revision();
                if let Some(expected) = fingerprint {
                    let Some(binding) = ws.stored.project.as_ref() else {
                        continue;
                    };
                    if binding.fingerprint != expected
                        || !(rev.id == binding.saved_revision
                            || rev.parent.as_ref() == Some(&binding.saved_revision))
                        || asset.is_some_and(|hash| {
                            rev.inputs
                                .assets
                                .get(&model_file_asset(entry))
                                .map(String::as_str)
                                != Some(hash)
                        })
                    {
                        continue;
                    }
                }
                let Some(parts) = rev.model["parts"].as_array() else {
                    continue;
                };
                let generated = generated_model_entry(
                    rev.inputs
                        .files
                        .get(&rev.inputs.entry_point)
                        .map(String::as_str)
                        .unwrap_or(""),
                );
                let adapter_match = generated.as_ref().is_some_and(|(e, gb)| {
                    e == entry && builder.is_none_or(|b| b == "$file" || gb == b)
                });
                // Native occurrences have no Python builder_function. Their buffers
                // include rotation but omit translation, which is fine for a
                // centered part preview. Assemblies still need world placement.
                let native_part = builder == Some("$native")
                    && part_name.is_some()
                    && rev.inputs.entry_point == entry
                    && crate::native::project::is_native_path(entry);
                for part in parts {
                    let file_match = adapter_match
                        || part["source"]["file"].as_str() == Some(entry)
                        || rev.inputs.entry_point == entry;
                    let builder_match = native_part
                        || adapter_match
                        || builder.is_none_or(|b| {
                            b == "$file" || part["builder_function"].as_str() == Some(b)
                        });
                    let name_match = part_name.is_none_or(|n| {
                        part["name"].as_str() == Some(n)
                            || part["instance_id"].as_str() == Some(n)
                    });
                    if file_match && builder_match && name_match {
                        let buffers = &part["mesh"]["buffers"];
                        let handle = |name: &str| {
                            buffers[name]["handle"]
                                .as_str()
                                .or_else(|| buffers[name].as_str())
                        };
                        if let (Some(v), Some(t)) = (handle("vertices"), handle("triangles")) {
                            handles.push((
                                ws_id.clone(),
                                rev.id.clone(),
                                v.to_owned(),
                                t.to_owned(),
                            ));
                        }
                    }
                }
                if !handles.is_empty() {
                    break;
                }
            }
            if handles.is_empty() {
                return Err(Error::domain("NO_BUILT_MESH", "No built mesh for preview"));
            }
            let mut buffers = Vec::with_capacity(handles.len());
            for (ws_id, rev_id, v_handle, t_handle) in handles {
                let verts = self.read_artifact(&ws_id, &rev_id, &v_handle).await?;
                let tris = self.read_artifact(&ws_id, &rev_id, &t_handle).await?;
                buffers.push((verts, tris));
            }
            crate::mesh_thumbnail::background(move |check| {
                let refs: Vec<(&[u8], &[u8])> = buffers
                    .iter()
                    .map(|(v, t)| (v.as_slice(), t.as_slice()))
                    .collect();
                crate::mesh_thumbnail::render_indexed_checked(&refs, size, check)
            })
            .await?
        };
        Ok(json!({
            "path": path,
            "size": thumb.size,
            "pixels": base64::engine::general_purpose::STANDARD.encode(&thumb.pixels),
        }))
    }
    pub(crate) async fn unsaved_source_overrides(
        &self,
        workspace: &str,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        let _memory = self.pin_workspace(workspace).await?;
        let all = self.workspace(workspace).await?;
        let ws = all
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let baseline_id = if let Some(binding) = ws.stored.project.as_ref() {
            binding.saved_revision.clone()
        } else if ws.stored.model_parent.is_some() {
            let Some(root) = ws
                .stored
                .revisions
                .headers()
                .find(|(_, header)| header.parent.is_none())
                .map(|(id, _)| id.clone())
            else {
                return Ok(Default::default());
            };
            root
        } else {
            return Ok(Default::default());
        };
        if ws.stored.current == baseline_id {
            return Ok(Default::default());
        }
        let baseline = ws.stored.revisions.load(&baseline_id).await?;
        let current = ws.stored.current_revision();
        Ok(current
            .inputs
            .files
            .iter()
            .filter(|(_, source)| {
                !source.starts_with("# Generated Cadpad entry point.")
                    && source.as_str() != portable::PROJECT_BROWSER_SOURCE
            })
            .filter(|(path, source)| baseline.inputs.files.get(*path) != Some(*source))
            .map(|(path, source)| (path.clone(), source.clone()))
            .collect())
    }
    pub async fn model_parent(&self, workspace: &str) -> Option<String> {
        self.workspaces
            .lock()
            .await
            .get(workspace)
            .and_then(|ws| ws.stored.model_parent.clone())
    }
    pub async fn model_source_dirty(&self, workspace: &str) -> bool {
        let Ok(_memory) = self.pin_workspace(workspace).await else {
            return false;
        };
        let Ok(all) = self.workspace(workspace).await else {
            return false;
        };
        let Some(ws) = all.get(workspace) else {
            return false;
        };
        if ws.stored.model_parent.is_none() {
            return false;
        }
        let Some(binding) = ws.stored.project.as_ref() else {
            return false;
        };
        let Some(saved) = ws.stored.revisions.header(&binding.saved_revision) else {
            return false;
        };
        let current = ws.stored.revisions.header(&ws.stored.current).unwrap();
        !current.same_content(saved)
    }
    pub async fn open_project_model(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
    ) -> Result<(String, crate::Job)> {
        self.open_project_model_reusing(workspace, revision, entry, builder, actor, None)
            .await
    }
    pub async fn open_project_model_reusing(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
        cached_view: Option<&str>,
    ) -> Result<(String, crate::Job)> {
        self.open_project_model_streaming(
            workspace,
            revision,
            entry,
            builder,
            actor,
            cached_view,
            None,
        )
        .await
    }

    pub async fn open_project_model_streaming(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
        cached_view: Option<&str>,
        preview: Option<crate::StlPreviewSink>,
    ) -> Result<(String, crate::Job)> {
        self.open_project_model_view(
            workspace,
            revision,
            entry,
            builder,
            actor,
            cached_view,
            preview,
            true,
            &Default::default(),
        )
        .await
    }

    pub(crate) async fn open_requirement_model(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
        cached_view: Option<&str>,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> Result<(String, crate::Job)> {
        self.open_project_model_view(
            workspace,
            revision,
            entry,
            builder,
            actor,
            cached_view,
            None,
            false,
            overrides,
        )
        .await
    }

    async fn open_project_model_view(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
        cached_view: Option<&str>,
        preview: Option<crate::StlPreviewSink>,
        check_requirements: bool,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> Result<(String, crate::Job)> {
        let _memory = self.pin_workspace(workspace).await?;
        // A project `.cadpad` opens as a model view of its project, like a Python
        // model: it shares the folder binding (so edits are saved back to the file)
        // and every project file (so `part.link` resolves). One view per file is
        // reused while it is in step with disk or still holds unsaved edits.
        let native = crate::native::project::is_native_path(entry);
        if native {
            if !matches!(builder, "$native" | "$file" | "") {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Native models do not have Python builders",
                ));
            }
            if check_requirements
                && overrides.is_empty()
                && let Some(reused) = self.reusable_native_view(workspace, entry, actor).await?
            {
                return Ok(reused);
            }
        }
        let builder = if native { "$native" } else { builder };
        let standalone_stl =
            builder == MODEL_FILE_BUILDER && portable::model_file_format(entry) == Some("stl");
        // Opening a model executes the selected disk sources in a private view.
        // Keep the project's saved checkpoints independent of that live layout.
        let (directory, mesh_base) = {
            let all = self.workspace(workspace).await?;
            let parent = all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if parent.stored.current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Project changed while opening a model",
                ));
            }
            let current = parent.stored.current_revision();
            let binding = parent.stored.project.as_ref();
            let mesh_base = if standalone_stl
                && current.inputs.mechanism == json!({})
                && current.inputs.parameters == json!({})
            {
                binding.map(|binding| (current.inputs.clone(), binding.fingerprint.clone()))
            } else {
                None
            };
            (binding.map(|binding| binding.directory.clone()), mesh_base)
        };
        let mut publication = if mesh_base.is_none() {
            Some(self.blob_publication.read().await)
        } else {
            None
        };
        let mut mesh_file = None;
        let disk = if let Some(directory) = directory {
            let disk = if mesh_base.is_some() {
                let bytes = read_project_model_bytes(directory.clone(), entry, true).await?;
                mesh_file = Some((portable::bytes_hash(&bytes), bytes));
                None
            } else {
                let root = directory.clone();
                Some(
                    tokio::task::spawn_blocking(move || portable::read_project(&root))
                        .await
                        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))??,
                )
            };
            let fingerprint = mesh_base
                .as_ref()
                .map(|(_, fingerprint)| fingerprint)
                .or_else(|| disk.as_ref().map(|loaded| &loaded.fingerprint))
                .unwrap();
            if let Some(view) =
                cached_view.filter(|view| overrides.is_empty() && *view != workspace)
            {
                let out_of_tree_asset =
                    builder == MODEL_FILE_BUILDER && !entry.starts_with("assets/");
                let asset_hash = if let Some((hash, _)) = &mesh_file {
                    Some(hash.clone())
                } else if out_of_tree_asset && portable::model_file_format(entry).is_some() {
                    Some(portable::bytes_hash(
                        &read_project_model_bytes(directory.clone(), entry, true).await?,
                    ))
                } else {
                    None
                };
                if let Ok(all) = self.workspace(view).await {
                    let candidate = &all[view].stored;
                    let current = candidate.current_revision();
                    let matches_asset = (mesh_file.is_none() && !out_of_tree_asset)
                        || asset_hash.as_ref().is_some_and(|hash| {
                            current.inputs.assets.get(&model_file_asset(entry)) == Some(hash)
                        });
                    let original_branch_build = candidate.model_source_revision.as_deref()
                        == Some(revision)
                        && current.parent.as_deref().is_some_and(|base| {
                            candidate
                                .revisions
                                .header(base)
                                .is_some_and(|header| header.parent.is_none())
                        });
                    if all
                        .get(workspace)
                        .is_some_and(|parent| parent.stored.current == revision)
                        && candidate.model_parent.as_deref() == Some(workspace)
                        && (!standalone_stl || candidate.model_source_revision.is_some())
                        && current.model["parts"][0]["geometry_fingerprint"]["format"]
                            != crate::stl_model::LEGACY_FORMAT
                        && candidate.project.as_ref().is_some_and(|binding| {
                            binding.directory == directory
                                && &binding.fingerprint == fingerprint
                                && (original_branch_build
                                    || (current.parent.as_deref()
                                        == Some(binding.saved_revision.as_str())
                                        && candidate
                                            .revisions
                                            .header(&binding.saved_revision)
                                            .is_some_and(|base| {
                                                base.parent.as_deref() == Some(revision)
                                            })))
                        })
                        && inputs_model_entry(&current.inputs)
                            .as_ref()
                            .is_some_and(|(path, id)| path == entry && id == builder)
                        && matches_asset
                        && let Some(job) = candidate.jobs.values().find(|job| {
                            matches!(job.kind, crate::JobKind::Build)
                                && job.state == crate::JobState::Succeeded
                                && job.resulting_revision.as_deref() == Some(current.id.as_str())
                        })
                    {
                        self.ensure_actor_active(actor)?;
                        return Ok((view.into(), job.clone()));
                    }
                }
            }
            if let Some(mut loaded) = disk {
                self.publish_portable_assets(&mut loaded).await?;
                Some(loaded)
            } else {
                None
            }
        } else {
            None
        };
        let workspace_id = crate::id();
        let base = crate::id();
        let mut display_publication = None;
        let mut construction = None;
        let mesh = if let (Some((inputs, _)), Some((digest, bytes))) = (mesh_base, mesh_file) {
            {
                let all = self.workspaces.lock().await;
                self.ensure_actor_active(actor)?;
                crate::construction::check_job_capacity(&all, &workspace_id, actor)?;
            }
            self.ensure_disk_quota().await?;
            let (cancel, receive) = tokio::sync::watch::channel(false);
            construction = Some(self.construction_slot(receive.clone()).await?);
            publication = Some(self.blob_publication.read().await);
            display_publication = Some(self.display_publication.read().await);
            // Reuse the selected file's bytes to build the display buffers
            // after storing the source blob.
            let bytes = self.publish_asset_blob(digest.clone(), bytes).await?;
            let mut draft = Self::input_draft(inputs, &base, actor);
            let asset = model_file_asset(entry);
            let adapter = model_file_adapter(entry, &asset, "stl")?;
            draft.inputs.assets.insert(asset, digest.clone());
            set_builder_entry(&mut draft.inputs, adapter);
            self.validate_asset_budget(&draft.inputs).await?;
            portable::validate_inputs(&draft.inputs)?;
            let model_revision = crate::id();
            let model = self
                .publish_stl(
                    &workspace_id,
                    &model_revision,
                    draft.inputs.clone(),
                    entry.into(),
                    crate::stl_model::Source {
                        digest,
                        bytes: Some(bytes),
                        preview,
                    },
                    true,
                    receive,
                )
                .await?;
            drop(cancel);
            crate::project_result::validate_publication(&model)?;
            let motion = crate::motion::State::new(&draft.inputs, &model)?;
            Some((draft, model_revision, model, motion))
        } else {
            None
        };
        let completed = {
            let mut all = self.workspace(workspace).await?;
            self.ensure_actor_active(actor)?;
            let parent = all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if parent.stored.current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Project changed while opening a model",
                ));
            }
            // A model tab owns its checkpoints from this branch point onward.
            // The source revision identifies the parent project snapshot for reuse.
            let source = &parent.stored;
            let mut stored = crate::StoredWorkspace {
                ephemeral: !check_requirements,
                model_parent: Some(
                    source
                        .model_parent
                        .clone()
                        .unwrap_or_else(|| workspace.into()),
                ),
                model_source_revision: Some(revision.into()),
                native_entry: crate::native::project::is_native_path(entry)
                    .then(|| entry.to_owned()),
                schema_version: source.schema_version,
                id: workspace_id.clone(),
                current: base.clone(),
                revisions: Default::default(),
                drafts: Default::default(),
                jobs: Default::default(),
                job_snapshots: Default::default(),
                project: source.project.clone(),
                title: source.title.clone(),
                recordings: Default::default(),
                recording_imports: Default::default(),
                // Requirements stay on the project; model views read them there.
                requirements: Default::default(),
                geometry_cache: serde_json::Value::Null,
            };
            let (mut inputs, disk_fingerprint) = match disk {
                Some(disk) => (disk.inputs, Some(disk.fingerprint)),
                None => (source.current_revision().inputs.clone(), None),
            };
            inputs
                .files
                .extend(overrides.iter().map(|(k, v)| (k.clone(), v.clone())));
            // A native view is its file from the first revision on, so its
            // document can be read and edited before the first build finishes.
            if native && inputs.files.contains_key(entry) {
                let entry_changed = inputs.entry_point != entry;
                inputs.entry_point = entry.to_owned();
                if entry_changed {
                    inputs.parameters = inputs
                        .files
                        .get(entry)
                        .and_then(|source| crate::native::Document::parse(source.as_bytes()).ok())
                        .and_then(|document| document.compile_with_sources(&inputs.files).ok())
                        .and_then(|compiled| serde_json::to_value(compiled.parameters).ok())
                        .unwrap_or_else(|| json!({}));
                }
            }
            let initial = crate::Revision {
                id: base.clone(),
                parent: None,
                inputs,
                model: json!({"parts":[]}),
                actor: source.current_revision().actor.clone(),
                restored_from: None,
            };
            if let Some(binding) = &mut stored.project {
                binding.saved_revision = base.clone();
                if !overrides.is_empty() {
                    binding.fingerprint.clear();
                } else if let Some(fingerprint) = disk_fingerprint {
                    binding.fingerprint = fingerprint;
                }
            }
            if mesh.is_some() {
                let summary = parent.stored.revisions.header(revision).unwrap().clone();
                stored
                    .revisions
                    .insert_with_unchanged_inputs(initial, summary);
            } else {
                stored.revisions.insert(base.clone(), initial);
            }
            let (completed, motion) = if let Some((draft, model_revision, model, motion)) = mesh {
                crate::construction::check_job_capacity(&all, &workspace_id, actor)?;
                stored.drafts.insert(draft.id.clone(), draft.clone());
                // These inputs are already immutable in the committed revision.
                // read_source accepts that revision as the job snapshot.
                let mut job = Self::job_for_snapshot(
                    &draft,
                    actor,
                    crate::JobKind::Build,
                    model_revision.clone(),
                );
                let summary = stored.drafts.header(&draft.id).unwrap().clone();
                if let Some(binding) = &mut stored.project
                    && binding.fingerprint == summary.input_fingerprint
                {
                    binding.saved_revision = model_revision.clone();
                }
                stored.revisions.insert_with_unchanged_inputs(
                    crate::Revision {
                        id: model_revision.clone(),
                        parent: Some(base.clone()),
                        inputs: draft.inputs,
                        model,
                        actor: draft.actor,
                        restored_from: None,
                    },
                    summary,
                );
                stored.current = model_revision.clone();
                job.state = crate::JobState::Succeeded;
                job.resulting_revision = Some(model_revision);
                stored.jobs.insert(job.id.clone(), job.clone());
                (Some(job), Some(motion))
            } else {
                (None, None)
            };
            self.persist(&stored).await?;
            if completed.is_some() {
                self.display_use.touch(&workspace_id, &stored.current);
            }
            all.insert(
                workspace_id.clone(),
                crate::Workspace {
                    archived: None,
                    memory: std::sync::Arc::new(()),
                    saved_pose: None,
                    stored,
                    motion,
                    recovery: std::sync::Arc::new(tokio::sync::Mutex::new(())),
                    display_epoch: std::sync::Arc::new(crate::id()),
                    worker: None,
                    worker_binary: None,
                    worker_last_used: 0,
                    cancellation: std::collections::HashMap::new(),
                    recovery_drifted: std::collections::HashSet::new(),
                },
            );
            completed
        };
        drop(display_publication);
        drop(publication);
        drop(construction);
        if let Some(job) = completed {
            self.job_activity(&workspace_id, &job);
            if check_requirements && let Some(revision) = &job.resulting_revision {
                self.schedule_requirement_status_refresh(workspace, &workspace_id, revision);
            }
            return Ok((workspace_id, job));
        }
        match self
            .build_project_model(
                &workspace_id,
                &base,
                entry,
                builder,
                actor,
                check_requirements,
            )
            .await
        {
            Ok(job) => Ok((workspace_id, job)),
            Err(error) => {
                let _ = self.forget_workspace(&workspace_id).await;
                Err(error)
            }
        }
    }
    pub async fn work_on_project_builder(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
    ) -> Result<crate::Job> {
        self.build_project_model(workspace, revision, entry, builder, actor, true)
            .await
    }

    async fn build_project_model(
        &self,
        workspace: &str,
        revision: &str,
        entry: &str,
        builder: &str,
        actor: &str,
        check_requirements: bool,
    ) -> Result<crate::Job> {
        let _memory = self.pin_workspace(workspace).await?;
        let publication = if builder == MODEL_FILE_BUILDER {
            Some(self.blob_publication.read().await)
        } else {
            None
        };
        let (adapter, staged, raw_entry) = if builder == MODEL_FILE_BUILDER {
            let format = portable::model_file_format(entry)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Choose a STEP or STL file"))?;
            let asset = model_file_asset(entry);
            let edited = {
                let all = self.workspace(workspace).await?;
                all[workspace]
                    .stored
                    .current_revision()
                    .inputs
                    .mesh_edits
                    .get(&asset)
                    .map(|record| record.mesh_digest.clone())
            };
            let digest = if let Some(digest) = edited {
                digest
            } else {
                let directory = self.project_directory(workspace).await?;
                let bytes = read_project_model_bytes(directory, entry, true).await?;
                self.store_asset_blob(bytes).await?
            };
            let adapter = model_file_adapter(entry, &asset, format)?;
            (adapter, Some((asset, digest)), false)
        } else {
            let source = self.read_source(workspace, revision, entry).await?;
            let text = source["source"].as_str().unwrap_or_default().to_string();
            // A native document is always its own entry: it compiles against
            // the project's files.
            if !crate::native::project::is_native_path(entry) {
                return Err(crate::legacy_python_error());
            }
            (text, None, true)
        };
        let draft = {
            let mut all = self.workspace(workspace).await?;
            self.ensure_actor_active(actor)?;
            let ws = all
                .get_mut(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Project changed while selecting a builder",
                ));
            }
            let inputs = ws.stored.current_revision().inputs.clone();
            let mut draft = Self::input_draft(inputs, revision, actor);
            if let Some((asset, digest)) = staged {
                draft.inputs.assets.insert(asset, digest);
                self.validate_asset_budget(&draft.inputs).await?;
            }
            if raw_entry {
                draft.inputs.files.insert(entry.to_string(), adapter);
                draft.inputs.entry_point = entry.to_string();
            } else {
                set_builder_entry(&mut draft.inputs, adapter);
            }
            portable::validate_inputs(&draft.inputs)?;
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        drop(publication);
        self.queue_job(
            workspace,
            revision,
            &draft.id,
            actor,
            crate::JobKind::Build,
            check_requirements,
        )
        .await
    }
    /// The Explorer catalog describes disk, never the saved revision's layout.
    /// Fingerprints only avoid repeating the disk scan's indexing work.
    pub async fn project_source_catalog(
        &self,
        workspace: &str,
        revision: &str,
        fingerprint: Option<&str>,
    ) -> Result<Value> {
        self.project_source_catalog_with_overrides(
            workspace,
            revision,
            fingerprint,
            &Default::default(),
        )
        .await
    }
    pub(crate) async fn project_source_catalog_with_overrides(
        &self,
        workspace: &str,
        revision: &str,
        fingerprint: Option<&str>,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> Result<Value> {
        let directory = {
            let all = self.workspaces.lock().await;
            let ws = all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            // The archive keeps the current revision and folder binding.
            // A disk-backed catalog needs neither revision bodies nor native state.
            if ws.stored.current == revision {
                ws.stored
                    .project
                    .as_ref()
                    .map(|binding| binding.directory.clone())
            } else {
                drop(all);
                let all = self.workspace_metadata(workspace).await?;
                let ws = &all[workspace];
                if !ws.stored.revisions.contains_key(revision) {
                    return Err(Error::domain("REVISION_CONFLICT", "Unknown revision"));
                }
                ws.stored
                    .project
                    .as_ref()
                    .map(|binding| binding.directory.clone())
            }
        };
        if let Some(directory) = directory {
            let export_root = directory.clone();
            let (mut sources, (models, directories)) =
                tokio::try_join!(Self::catalog_sources(directory.clone()), async move {
                    tokio::task::spawn_blocking(move || {
                        portable::list_project_model_tree(&directory)
                    })
                    .await
                    .map_err(|_| Error::domain("IO_ERROR", "Could not list project models"))?
                })?;
            sources.extend(overrides.iter().map(|(k, v)| (k.clone(), v.clone())));
            // STLs exported from a listed source nest under it in the Explorer.
            let export_links = {
                let (models, sources) = (models.clone(), sources.clone());
                tokio::task::spawn_blocking(move || {
                    crate::exports::links(&export_root, &models, &sources)
                })
                .await
                .unwrap_or_default()
            };
            let link_key: Vec<_> = export_links
                .iter()
                .map(|(path, link)| (path, &link.source, &link.builder, link.stale))
                .collect();
            // Without export links the fingerprint keeps its original shape.
            let observed = if link_key.is_empty() {
                crate::hash(&serde_json::to_string(&(&sources, &models, &directories))?)
            } else {
                crate::hash(&serde_json::to_string(&(
                    &sources,
                    &models,
                    &directories,
                    link_key,
                ))?)
            };
            if fingerprint == Some(observed.as_str()) {
                return Ok(json!({"unchanged":true,"fingerprint":observed}));
            }
            let indexed = sources.clone();
            let files = tokio::task::spawn_blocking(move || catalog_files(&indexed))
                .await
                .map_err(|_| Error::domain("IO_ERROR", "Could not index project source"))?;
            let mut index = json!({"files": files});
            // Preview the exact disk text that was indexed, including new files.
            if let Some(files) = index["files"].as_array_mut() {
                for file in files {
                    if let Some(source) = file["path"].as_str().and_then(|path| sources.get(path)) {
                        file["source"] = json!(source);
                    }
                }
            }
            if let Some(files) = index["files"].as_array_mut() {
                files.extend(models.into_iter().map(|path| {
                    let name = path.rsplit('/').next().unwrap();
                    let mut file = json!({
                        "path": path, "description": "CAD file", "diagnostic": null,
                        "builders": [{
                            "id": MODEL_FILE_BUILDER, "kind": "model_file", "label": name,
                            "available": true, "reason": "", "line": 0
                        }]
                    });
                    if let Some(link) = export_links.get(&path) {
                        file["exported_from"] =
                            json!({"source": link.source, "builder": link.builder});
                        file["stale"] = json!(link.stale);
                    }
                    file
                }));
            }
            index["directories"] = json!(directories);
            index["fingerprint"] = json!(observed);
            return Ok(index);
        }
        self.index_project_sources_with_overrides(workspace, revision, overrides)
            .await
    }
    pub async fn index_project_folder(&self, directory: PathBuf) -> Result<Value> {
        let sources = Self::catalog_sources(directory).await?;
        let files = tokio::task::spawn_blocking(move || catalog_files(&sources))
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not index project source"))?;
        Ok(json!({"files": files}))
    }
    async fn catalog_sources(
        directory: PathBuf,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        tokio::task::spawn_blocking(move || -> Result<_> {
            let root = directory.canonicalize()?;
            let mut sources = std::collections::BTreeMap::new();
            let mut total = 0;
            for path in portable::model_entry_points(&root)? {
                let Some(bytes) = portable::read_if_present(
                    &portable::checked_path(&root, &path)?,
                    portable::SOURCE_LIMIT,
                )?
                else {
                    continue;
                };
                total += bytes.len();
                if total > 8 * portable::SOURCE_LIMIT {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "Source files exceed 8 MiB",
                    ));
                }
                sources.insert(
                    path,
                    String::from_utf8(bytes)
                        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
                );
            }
            sources.retain(|_, source| {
                !source.starts_with("# Generated Cadpad entry point.")
                    && source.as_str() != portable::PROJECT_BROWSER_SOURCE
            });
            // The store is hidden from the scan above. A damaged store must not
            // hide the catalog: the affected models report their own source.
            let documents: Vec<_> = sources
                .iter()
                .filter(|(path, _)| crate::native::project::is_native_path(path))
                .filter_map(|(_, source)| crate::native::Document::parse(source.as_bytes()).ok())
                .collect();
            for document in &documents {
                let _ = crate::native::project::collect_generator_sources(
                    std::slice::from_ref(document),
                    &root,
                    &mut sources,
                );
            }
            Ok(sources)
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not index project source"))?
    }
}

#[cfg(test)]
mod missing_entry_tests {
    use super::*;

    #[test]
    fn generated_stl_entry_stays_surface_reference_and_step_is_refused() {
        let step = model_file_adapter("assets/device.step", "device.step", "step").unwrap_err();
        assert_eq!(step.code(), "UNSUPPORTED_FORMAT");
        let stl = model_file_adapter("assets/device.stl", "device.stl", "stl").unwrap();
        assert!(stl.contains("show(import_stl(\"device.stl\"), name=\"model\", kind=\"surface\")"));
    }

    #[test]
    fn deleted_generated_target_returns_to_browser_without_restoring_deleted_files() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        let adapter = "# Generated Cadpad entry point.\ndef build(context):\n    path = Path(__file__).parent / \"old/model.py\"\n    result = getattr(module, \"chassis\")()\n";
        inputs
            .files
            .insert(inputs.entry_point.clone(), adapter.into());
        inputs
            .files
            .insert("new/model.py".into(), "# moved source".into());
        reset_missing_model_entry(&mut inputs);
        assert_eq!(
            inputs.files[&inputs.entry_point],
            portable::PROJECT_BROWSER_SOURCE
        );
        assert!(inputs.files.contains_key("new/model.py"));
        assert!(!inputs.files.contains_key("old/model.py"));
    }

    #[test]
    fn existing_generated_target_and_user_entry_are_preserved() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        let adapter = "# Generated Cadpad entry point.\ndef build(context):\n    path = Path(__file__).parent / \"model.py\"\n    result = getattr(module, \"chassis\")()\n";
        inputs
            .files
            .insert(inputs.entry_point.clone(), adapter.into());
        inputs.files.insert("model.py".into(), "# source".into());
        reset_missing_model_entry(&mut inputs);
        assert_eq!(inputs.files[&inputs.entry_point], adapter);
        inputs
            .files
            .insert(inputs.entry_point.clone(), "# user code".into());
        reset_missing_model_entry(&mut inputs);
        assert_eq!(inputs.files[&inputs.entry_point], "# user code");
    }

    #[test]
    fn moved_python_adapter_follows_the_new_path_and_keeps_the_source() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        let adapter = "# Generated Cadpad entry point.\ndef build(context):\n    path = Path(__file__).parent / \"old/model.py\"\n    result = getattr(module, \"chassis\")()\n";
        inputs
            .files
            .insert(inputs.entry_point.clone(), adapter.into());
        inputs.files.insert(
            "old/model.py".into(),
            "def chassis():\n    return 1\n".into(),
        );
        assert!(retarget_moved_entry(&mut inputs, "old/model.py", "parts/chassis.py").unwrap());
        let updated = &inputs.files[&inputs.entry_point];
        assert!(updated.contains("path = Path(__file__).parent / \"parts/chassis.py\""));
        assert!(!updated.contains("old/model.py"));
        assert_eq!(
            inputs.files["parts/chassis.py"],
            "def chassis():\n    return 1\n"
        );
        assert!(!inputs.files.contains_key("old/model.py"));
        assert_eq!(inputs_model_entry(&inputs).unwrap().0, "parts/chassis.py");
    }

    #[test]
    fn moved_python_adapter_accepts_an_escaped_json_path() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        let adapter = "# Generated Cadpad entry point.\ndef build(context):\n    path = Path(__file__).parent / \"caf\\u00e9.py\"\n    result = getattr(module, \"chassis\")()\n";
        inputs
            .files
            .insert(inputs.entry_point.clone(), adapter.into());
        inputs.files.insert("café.py".into(), "# source".into());
        assert!(retarget_moved_entry(&mut inputs, "café.py", "parts/cafe.py").unwrap());
        assert!(inputs.files[&inputs.entry_point].contains("\"parts/cafe.py\""));
        assert_eq!(inputs.files["parts/cafe.py"], "# source");
        assert!(!inputs.files.contains_key("café.py"));
    }

    #[test]
    fn moved_stl_adapter_follows_asset_keys_inside_and_outside_assets() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        inputs.files.insert(
            inputs.entry_point.clone(),
            model_file_adapter("assets/a.stl", "a.stl", "stl").unwrap(),
        );
        inputs.assets.insert("a.stl".into(), "digest".into());
        assert!(retarget_moved_entry(&mut inputs, "assets/a.stl", "assets/b.stl").unwrap());
        assert_eq!(
            inputs.assets.get("b.stl").map(String::as_str),
            Some("digest")
        );
        assert!(!inputs.assets.contains_key("a.stl"));
        assert!(inputs.files[&inputs.entry_point].contains("\"assets/b.stl\""));
        assert!(inputs.files[&inputs.entry_point].contains("import_stl(\"b.stl\")"));

        let mut outside = crate::Inputs::default();
        outside.entry_point = "cadpad_view_0.py".into();
        let old_asset = model_file_asset("parts/a.stl");
        outside.files.insert(
            outside.entry_point.clone(),
            model_file_adapter("parts/a.stl", &old_asset, "stl").unwrap(),
        );
        outside.assets.insert(old_asset.clone(), "digest".into());
        assert!(retarget_moved_entry(&mut outside, "parts/a.stl", "parts/b.stl").unwrap());
        let new_asset = model_file_asset("parts/b.stl");
        assert_ne!(old_asset, new_asset);
        assert_eq!(
            outside.assets.get(&new_asset).map(String::as_str),
            Some("digest")
        );
        assert!(!outside.assets.contains_key(&old_asset));
        assert!(outside.files[&outside.entry_point].contains("\"parts/b.stl\""));
        assert!(outside.files[&outside.entry_point].contains(&new_asset));
    }

    #[test]
    fn moved_entry_ignores_a_different_model_and_a_format_change() {
        let mut inputs = crate::Inputs::default();
        inputs.entry_point = "cadpad_view_0.py".into();
        let adapter = "# Generated Cadpad entry point.\ndef build(context):\n    path = Path(__file__).parent / \"old/model.py\"\n    result = getattr(module, \"chassis\")()\n";
        inputs
            .files
            .insert(inputs.entry_point.clone(), adapter.into());
        inputs
            .files
            .insert("old/model.py".into(), "# source".into());
        assert!(!retarget_moved_entry(&mut inputs, "other.py", "new.py").unwrap());
        assert!(inputs.files.contains_key("old/model.py"));

        let mut stl = crate::Inputs::default();
        stl.entry_point = "cadpad_view_0.py".into();
        stl.files.insert(
            stl.entry_point.clone(),
            model_file_adapter("assets/a.stl", "a.stl", "stl").unwrap(),
        );
        stl.assets.insert("a.stl".into(), "digest".into());
        assert!(!retarget_moved_entry(&mut stl, "assets/a.stl", "assets/a.step").unwrap());
        assert!(stl.assets.contains_key("a.stl"));
    }

    #[test]
    fn disk_match_ignores_generated_entries_and_extra_view_assets() {
        let mut view = crate::Inputs::default();
        view.files.insert("model.py".into(), "print(1)\n".into());
        view.files.insert(
            "cadpad_view_0.py".into(),
            "# Generated Cadpad entry point.\n".into(),
        );
        view.assets.insert("a.stl".into(), "h".into());
        view.assets
            .insert("imports/project/extra.stl".into(), "e".into());
        let mut disk = crate::Inputs::default();
        disk.files.insert("model.py".into(), "print(1)\n".into());
        disk.files.insert(
            "cadpad_view_0.py".into(),
            portable::PROJECT_BROWSER_SOURCE.into(),
        );
        disk.assets.insert("a.stl".into(), "h".into());
        assert!(sources_match_disk(&view, &disk));
        disk.assets.insert("b.stl".into(), "h".into());
        assert!(!sources_match_disk(&view, &disk));
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ExportedFromRef {
    pub source: String,
    pub builder: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ProjectModelPart {
    /// Published instance ID accepted by `open_export_dialog` and `export_stl`.
    pub instance_id: String,
    pub name: String,
    /// Defining `.cadpad` file when this part is linked from another model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_entry: Option<String>,
    /// Assigned material name when declared on the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// True when the occurrence is explicitly tagged as a fastener.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ProjectModelEntry {
    pub entry: String,
    pub builder: String,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_from: Option<ExportedFromRef>,
    /// Visible parts of a `.cadpad` model, compiled in-process without a geometry worker.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ProjectModelPart>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ProjectModelsReply {
    pub workspace_id: String,
    pub models: Vec<ProjectModelEntry>,
}

fn export_model_caption(builder: &Value) -> String {
    let kind = builder["kind"].as_str().unwrap_or("");
    let id = builder["id"].as_str().unwrap_or("");
    if kind == "model_file" || id == "$native" {
        return builder["label"].as_str().unwrap_or(id).to_owned();
    }
    let stem = id.split(':').next().unwrap_or(id).replace('_', " ");
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => id.to_owned(),
    }
}

fn resolve_linked_part_material(
    document: &crate::native::Document,
    part_id: &str,
    native_sources: &std::collections::BTreeMap<String, String>,
    depth: usize,
) -> Option<String> {
    if depth > 16 {
        return None;
    }
    let part = document.parts.iter().find(|p| p.id == part_id)?;
    if let Some(material) = part.material.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        return Some(material.to_owned());
    }
    let link = part.link.as_ref()?;
    let target_part_id = link.part.as_deref()?;
    let source_text = native_sources.get(&link.path)?;
    let source_doc = crate::native::Document::parse(source_text.as_bytes()).ok()?;
    resolve_linked_part_material(&source_doc, target_part_id, native_sources, depth + 1)
}

fn resolve_plan_part_material(
    document: &crate::native::Document,
    plan_part_id: &str,
    comp_source: Option<&crate::native::component::ComponentSource>,
    native_sources: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    if let Some(material) = resolve_linked_part_material(document, plan_part_id, native_sources, 0) {
        return Some(material);
    }
    let source = comp_source?;
    let source_text = native_sources.get(&source.path)?;
    let source_doc = crate::native::Document::parse(source_text.as_bytes()).ok()?;
    resolve_linked_part_material(&source_doc, &source.part, native_sources, 0)
}

fn native_model_parts(
    entry: &str,
    source: &str,
    native_sources: &std::collections::BTreeMap<String, String>,
    project_root: Option<&Path>,
) -> Vec<ProjectModelPart> {
    let Ok(document) = crate::native::Document::parse(source.as_bytes()) else {
        return Vec::new();
    };
    let mut assets = std::collections::BTreeMap::new();
    for dep in crate::native::project::native_dependency_closure(entry, native_sources) {
        let Some(dep_text) = native_sources.get(&dep) else {
            continue;
        };
        if !crate::native::project::is_native_path(&dep) {
            continue;
        }
        let Ok(dep_doc) = crate::native::Document::parse(dep_text.as_bytes()) else {
            continue;
        };
        for (name, asset) in &dep_doc.assets {
            let hash = project_root
                .and_then(|root| portable::checked_path(root, &asset.path).ok())
                .and_then(|path| std::fs::read(path).ok())
                .map(|bytes| portable::bytes_hash(&bytes))
                .or_else(|| asset.sha256.clone());
            if let Some(hash) = hash {
                assets.entry(name.clone()).or_insert_with(|| hash.clone());
                assets.entry(asset.path.clone()).or_insert(hash);
            }
        }
    }
    let inputs = Inputs {
        entry_point: entry.to_owned(),
        files: native_sources.clone().into(),
        assets,
        ..Inputs::default()
    };
    if let Ok(compiled) = crate::native::project::compile_entry(&document, entry, &inputs) {
        let plan_parts: std::collections::BTreeMap<&str, &crate::native::doc::PlanPart> = compiled
            .plan
            .parts
            .iter()
            .map(|part| (part.id.as_str(), part))
            .collect();
        let comp_sources = crate::native::component::component_sources(
            &document,
            entry,
            &inputs,
            compiled.plan.parts.iter().map(|part| part.id.as_str()),
        );
        return compiled
            .plan
            .occurrences
            .iter()
            .filter(|occ| occ.visible)
            .map(|occ| {
                let part = plan_parts.get(occ.part.as_str()).copied();
                let instance_id = if occ.name.is_empty() {
                    part.map(|p| p.name.as_str()).unwrap_or(occ.id.as_str())
                } else {
                    occ.name.as_str()
                };
                let comp_source = comp_sources.get(&occ.part);
                ProjectModelPart {
                    instance_id: instance_id.to_owned(),
                    name: instance_id.to_owned(),
                    source_entry: comp_source.map(|source| source.path.clone()),
                    material: resolve_plan_part_material(
                        &document,
                        &occ.part,
                        comp_source,
                        native_sources,
                    ),
                    fastener: occ.fastener.is_some().then_some(true),
                }
            })
            .collect();
    }
    let doc_parts: std::collections::BTreeMap<&str, &crate::native::doc::Part> = document
        .parts
        .iter()
        .map(|part| (part.id.as_str(), part))
        .collect();
    document
        .occurrences
        .iter()
        .filter(|occ| occ.visible)
        .map(|occ| {
            let part = doc_parts.get(occ.part.as_str()).copied();
            let instance_id = if occ.name.is_empty() {
                part.map(|p| p.name.as_str()).unwrap_or(occ.id.as_str())
            } else {
                occ.name.as_str()
            };
            ProjectModelPart {
                instance_id: instance_id.to_owned(),
                name: instance_id.to_owned(),
                source_entry: part
                    .and_then(|p| p.link.as_ref())
                    .map(|link| link.path.clone()),
                material: resolve_linked_part_material(&document, &occ.part, native_sources, 0),
                fastener: occ.fastener.is_some().then_some(true),
            }
        })
        .collect()
}

impl Core {
    /// List exportable models in the project and, for `.cadpad` files, their
    /// visible published parts. Compiles native documents in-process without
    /// launching a geometry worker or consulting git history.
    pub async fn list_project_models(&self, workspace_id: &str) -> Result<ProjectModelsReply> {
        let owner = self
            .model_parent(workspace_id)
            .await
            .unwrap_or_else(|| workspace_id.to_owned());
        let _memory = self.pin_workspace(&owner).await?;
        let project = self.get_project(&owner).await?;
        let revision = project["revision"].as_str().unwrap_or("").to_string();
        let catalog = self.project_source_catalog(&owner, &revision, None).await?;
        let project_root = self.project_directory(&owner).await.ok();
        let files = catalog["files"].as_array().cloned().unwrap_or_default();

        let mut native_sources = std::collections::BTreeMap::new();
        for file in &files {
            if let (Some(path), Some(source)) = (file["path"].as_str(), file["source"].as_str())
                && crate::native::project::is_native_path(path)
            {
                native_sources.insert(path.to_owned(), source.to_owned());
            }
        }
        if let Some(root) = &project_root
            && let Ok(generators) = portable::read_managed_generator_sources(root)
        {
            for (path, source) in generators {
                native_sources.entry(path).or_insert(source);
            }
        }

        let mut models = Vec::new();
        for file in &files {
            let Some(entry) = file["path"].as_str() else {
                continue;
            };
            let description = file["description"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty() && *text != "CAD file")
                .map(str::to_owned);
            let exported_from = file
                .get("exported_from")
                .and_then(|value| {
                    Some(ExportedFromRef {
                        source: value.get("source")?.as_str()?.to_owned(),
                        builder: value.get("builder")?.as_str()?.to_owned(),
                    })
                });
            let Some(builders) = file["builders"].as_array() else {
                continue;
            };
            let available_ids: Vec<&str> = builders
                .iter()
                .filter(|builder| builder["available"].as_bool() == Some(true))
                .filter_map(|builder| builder["id"].as_str())
                .collect();
            for builder in builders {
                if builder["available"].as_bool() != Some(true) {
                    continue;
                }
                let kind = builder["kind"].as_str().unwrap_or("");
                if !matches!(
                    kind,
                    "geometry_candidate" | "part" | "assembly" | "model_file"
                ) {
                    continue;
                }
                let Some(builder_id) = builder["id"].as_str() else {
                    continue;
                };
                let prefix = format!("{builder_id}:");
                if available_ids.iter().any(|other| other.starts_with(&prefix)) {
                    continue;
                }
                let parts = if builder_id == "$native" {
                    file["source"]
                        .as_str()
                        .or_else(|| native_sources.get(entry).map(String::as_str))
                        .map(|source| {
                            native_model_parts(
                                entry,
                                source,
                                &native_sources,
                                project_root.as_deref(),
                            )
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                models.push(ProjectModelEntry {
                    entry: entry.to_owned(),
                    builder: builder_id.to_owned(),
                    name: export_model_caption(builder),
                    kind: kind.to_owned(),
                    description: description.clone(),
                    exported_from: exported_from.clone(),
                    parts,
                });
            }
        }
        models.sort_by(|a, b| a.entry.cmp(&b.entry).then_with(|| a.builder.cmp(&b.builder)));
        Ok(ProjectModelsReply {
            workspace_id: owner,
            models,
        })
    }
}

#[cfg(test)]
mod native_catalog_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn catalog_lists_python_sources_as_legacy_without_analyzing_them() {
        let mut sources = BTreeMap::new();
        sources.insert("old/model.py".to_string(), "import cadquery\n".to_string());
        let files = catalog_files(&sources);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "old/model.py");
        assert_eq!(files[0]["legacy"], true);
        assert_eq!(files[0]["builders"], json!([]));
        assert!(files[0]["diagnostic"].as_str().unwrap().contains("migrat"));
    }

    #[test]
    fn native_catalog_publishes_named_outputs_parts_and_legacy_errors_without_executing() {
        let document = crate::native::project::starter("bracket");
        let mut sources = BTreeMap::new();
        sources.insert(
            "cad/bracket.cadpad".into(),
            String::from_utf8(document.to_bytes().unwrap()).unwrap(),
        );
        sources.insert(
            "legacy.cadpad".into(),
            "import cadquery as cq\ndef build(context):\n    pass\n".into(),
        );
        sources.insert("broken.cadpad".into(), "{not json".into());
        let files = native_catalog_files(&sources, &sources);
        let entry = files
            .iter()
            .find(|entry| entry["path"] == "cad/bracket.cadpad")
            .unwrap();
        assert_eq!(entry["builders"][0]["id"], "$native");
        assert_eq!(entry["builders"][0]["kind"], "model_file");
        assert_eq!(entry["builders"][0]["available"], true);
        assert_eq!(entry["native"]["file_name"], "bracket.cadpad");
        assert_eq!(entry["native"]["name"], entry["builders"][0]["label"]);
        assert_eq!(entry["native"]["available"], true);
        assert_eq!(entry["native"]["legacy"], false);
        assert_eq!(entry["native"]["parts"], 1);
        assert_eq!(entry["native"]["part_list"][0]["name"], "body");
        assert_eq!(entry["native"]["outputs"][0]["id"], "out:main");
        assert_eq!(entry["native"]["outputs"][0]["name"], "Main");
        assert_eq!(entry["native"]["occurrences"][0]["name"], "body");

        let legacy = files
            .iter()
            .find(|entry| entry["path"] == "legacy.cadpad")
            .unwrap();
        assert_eq!(legacy["legacy"], true);
        assert!(legacy["builders"].as_array().unwrap().is_empty());
        assert_eq!(legacy["native"]["legacy"], true);
        assert_eq!(legacy["native"]["available"], false);
        assert!(legacy["diagnostic"].as_str().unwrap().contains("Python"));

        let broken = files
            .iter()
            .find(|entry| entry["path"] == "broken.cadpad")
            .unwrap();
        assert_eq!(broken["native"]["available"], false);
        assert_eq!(broken["native"]["legacy"], false);
        assert!(broken["builders"].as_array().unwrap().is_empty());
        assert!(broken["diagnostic"].as_str().is_some());
    }
}
