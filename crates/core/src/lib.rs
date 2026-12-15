#![recursion_limit = "256"]
//! Shared application domain: immutable drafts, supervised candidate workers, and
//! serialized revision commits. UI and agent transports call this same core.
pub mod actors;
pub mod annotations;
pub mod artifacts;
pub mod attachments;
pub mod cache;
pub mod cadpack;
pub mod collision;
pub mod constraints;
mod construction;
mod containment;
mod display_probe;
mod display_reuse;
pub mod dynamics;
pub mod events;
mod exports;
pub mod geometry;
mod geometry_cache;
pub mod kinematics;
pub mod mates;
pub mod mesh_canonical;
pub mod mesh_delta;
mod mesh_edit;
mod mesh_edit_store;
mod mesh_extend;
mod mesh_flush;
mod mesh_move_edge;
pub mod mesh_ops;
mod mesh_reading;
pub mod mesh_reconcile;
mod mesh_source;
mod mesh_step;
mod mesh_surface;
pub mod mesh_thumbnail;
pub mod migration;
pub mod motion;
pub mod native;
pub mod native_admission;
mod native_views;
pub mod origins;
pub mod paths;
pub mod placements;
pub mod playback;
pub mod portable;
mod portable_recordings;
pub mod printability;
pub mod project_entry;
mod project_files;
pub mod project_result;
pub mod projects;
pub mod recovery;
pub mod requirements;
pub mod revert;
pub mod run_queue;
pub mod runtime;
mod snapshots;
mod source_files;
mod source_store;
pub mod stl_model;
pub use stl_model::StlPreviewSink;
pub mod threemf;
pub mod tools;
pub mod views;
pub mod worker;
mod worker_cache;
mod workspace_memory;
use snapshots::Snapshots;
pub use source_files::SourceFiles;
pub mod worker_limits;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;
use worker::{Worker, WorkerConfig};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{code}: {message}")]
    Domain {
        code: String,
        message: String,
        details: Value,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
impl Error {
    pub fn domain(code: &str, message: impl Into<String>) -> Self {
        Self::Domain {
            code: code.into(),
            message: message.into(),
            details: Value::Null,
        }
    }
    pub fn with_details(self, details: Value) -> Self {
        match self {
            Self::Domain { code, message, .. } => Self::Domain {
                code,
                message,
                details,
            },
            other => other,
        }
    }
    pub fn code(&self) -> &str {
        match self {
            Self::Domain { code, .. } => code,
            Self::Io(_) => "IO_ERROR",
            Self::Json(_) => "INVALID_REQUEST",
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Inputs {
    pub files: SourceFiles,
    pub parameters: Value,
    pub annotations: Value,
    pub mechanism: Value,
    pub entry_point: String,
    #[serde(default)]
    pub assets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) mesh_edits: BTreeMap<String, portable::MeshEditRecord>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}
impl Default for Inputs {
    fn default() -> Self {
        Self {
            files: BTreeMap::from([("model.py".into(), portable::STARTER_SOURCE.into())]).into(),
            parameters: json!({}),
            annotations: json!([]),
            mechanism: json!({}),
            entry_point: "model.py".into(),
            assets: BTreeMap::new(),
            mesh_edits: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Revision {
    pub id: String,
    pub parent: Option<String>,
    pub inputs: Inputs,
    pub model: Value,
    pub actor: String,
    #[serde(default)]
    pub restored_from: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Draft {
    pub id: String,
    pub base_revision: String,
    pub source_hashes: BTreeMap<String, String>,
    pub inputs: Inputs,
    pub actor: String,
    #[serde(default)]
    pub external_fingerprint: Option<String>,
    #[serde(default)]
    pub python_origin: Option<origins::Origin>,
    #[serde(default)]
    pub restore_revision: Option<String>,
    #[serde(default)]
    pub fresh_build: bool,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    #[default]
    Build,
    RepairDisplay,
}
#[derive(Clone, Serialize, Deserialize, Debug, JsonSchema)]
pub struct Job {
    #[serde(default)]
    pub kind: JobKind,
    pub id: String,
    /// One id from Explorer open through build, publication and first pick.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    pub draft_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub actor: String,
    pub state: JobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resulting_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub diagnostics: Value,
    #[serde(default)]
    pub created_at: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct StoredWorkspace {
    #[serde(default)]
    ephemeral: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_source_revision: Option<String>,
    /// Set on a model view of a project `.cadpad` file: its project-relative path.
    /// Kept in archived stubs so a view can be found again without loading it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_entry: Option<String>,
    schema_version: u32,
    id: String,
    current: String,
    revisions: Snapshots<Revision>,
    drafts: Snapshots<Draft>,
    jobs: BTreeMap<String, Job>,
    #[serde(default)]
    job_snapshots: Snapshots<Draft>,
    #[serde(default)]
    project: Option<portable::Binding>,
    #[serde(default)]
    python_origin: Option<origins::Origin>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    recordings: BTreeMap<String, playback::Metadata>,
    #[serde(default)]
    recording_imports: BTreeMap<String, portable_recordings::Import>,
    /// Project requirement catalog (see `requirements::catalog`).
    #[serde(
        default,
        alias = "motion_tests",
        deserialize_with = "requirements::catalog::deserialize"
    )]
    requirements: requirements::catalog::Catalog,
    #[serde(default)]
    geometry_cache: Value,
}
impl StoredWorkspace {
    fn project_directory(&self) -> Option<&std::path::Path> {
        self.project
            .as_ref()
            .map(|binding| binding.directory.as_path())
            .or_else(|| self.python_origin.as_ref()?.entry.parent())
    }

    fn current_revision(&self) -> &Revision {
        self.revisions
            .resident(&self.current)
            .expect("current snapshot is loaded")
    }
    async fn retain_current(&mut self) -> Result<()> {
        self.revisions.retain_current(Some(&self.current)).await?;
        self.drafts.retain_current(None).await?;
        self.job_snapshots.retain_current(None).await?;
        Ok(())
    }
}
struct Workspace {
    // When archived, stored contains only catalog fields. Access full history
    // through Core::workspace while holding a WorkspaceUse operation lease.
    archived: Option<workspace_memory::Catalog>,
    memory: Arc<()>,
    saved_pose: Option<motion::IdlePose>,
    motion: Option<motion::State>,
    recovery: Arc<Mutex<()>>,
    // Ephemeral identity of the committed display publication, even when a
    // repair produces byte-identical descriptors within the same revision.
    display_epoch: Arc<String>,
    stored: StoredWorkspace,
    worker: Option<Arc<Mutex<Worker>>>,
    worker_last_used: u64,
    cancellation: HashMap<String, watch::Sender<bool>>,
    recovery_drifted: std::collections::HashSet<String>,
}
/// App-data ownership includes entered cache work after the final Core drops.
/// Explicit unlock is necessary because forked children can briefly retain a
/// duplicate open file description before CLOEXEC closes it. Native cache
/// leases have different lifetime semantics and do not use this wrapper.
struct ProcessLock(std::fs::File);
impl Drop for ProcessLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
#[derive(Clone)]
pub struct Core {
    root: PathBuf,
    config: WorkerConfig,
    disk_quota_bytes: u64,
    ram_quota_bytes: u64,
    reserved_ram_bytes: Arc<std::sync::atomic::AtomicU64>,
    workspaces: Arc<Mutex<HashMap<String, Workspace>>>,
    actor_tokens: Arc<std::sync::Mutex<HashMap<String, watch::Sender<bool>>>>,
    _process_lock: Arc<ProcessLock>,
    views: views::ViewService,
    activity: tokio::sync::broadcast::Sender<events::Activity>,
    motion_events: tokio::sync::broadcast::Sender<motion::Snapshot>,
    blob_publication: Arc<tokio::sync::RwLock<()>>,
    /// Held for a whole project Save. Tabs of one project share a folder, and
    /// two interleaved saves could leave the folder and the record disagreeing.
    project_saves: Arc<tokio::sync::Mutex<()>>,
    display_publication: Arc<tokio::sync::RwLock<()>>,
    cache_collection: Arc<Mutex<()>>,
    thumbnail_cache: Arc<Mutex<project_entry::ThumbnailCache>>,
    preview_standby: Arc<std::sync::Mutex<Option<project_entry::PreviewClaim>>>,
    thumbnail_scans: Arc<Mutex<project_entry::ThumbnailScans>>,
    display_use: Arc<cache::DisplayUse>,
    construction_slots: Arc<tokio::sync::Semaphore>,
    worker_cache: Arc<worker_cache::WorkerCache>,
    native_admission_gate: Arc<Mutex<()>>,
    /// Committed revisions whose last native recovery build timed out or
    /// crashed the worker, by (workspace, revision). Further recoveries fail
    /// fast with the same error instead of rebuilding in a loop; cleared by an
    /// explicit retry (`clear_recovery_failure`, a queued build) or a new revision.
    recovery_failures: Arc<std::sync::Mutex<HashMap<(String, String), (String, String, Value)>>>,
    requirement_runs: Arc<run_queue::Runs>,
    placement_searches: Arc<run_queue::Runs>,
    requirement_status_refreshes: Arc<requirements::run::StatusRefreshQueue>,
    /// Background re-compiles of saved drafts, per project, so a requirement
    /// list never waits for model builds.
    requirement_draft_refreshes: Arc<requirements::tool::DraftRefreshes>,
    /// Built model views per project for requirement runs, reused while current.
    requirement_views: Arc<requirements::run::ModelViewCache>,
    /// `index_sources` replies by the hash of the sources they index. The
    /// index is a pure function of the source text (AST only), so a repeated
    /// catalog read does not start a worker.
    source_indexes: Arc<project_entry::SourceIndexCache>,
    /// Images attached to chat messages, for CLI agents (`view_attachments`).
    attachments: Arc<attachments::AttachmentStore>,
    requirement_contexts: Arc<requirements::draft::DraftContexts>,
    /// Background merges of builder changes into edited STLs.
    builder_reconcile: Arc<mesh_reconcile::Book>,
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn hash(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}
fn validate_path(path: &str) -> Result<()> {
    portable::relative(path)?;
    if path.is_empty()
        || path.contains('\\')
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || !(path.ends_with(".py") || crate::native::project::is_native_path(path))
        || path
            .split('/')
            .any(|s| matches!(s, ".venv" | "revisions" | "assets") || s.starts_with('.'))
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Source paths must be relative .py or .cadpad files inside the workspace",
        ));
    }
    Ok(())
}
impl Core {
    /// Keep full history and idle native state only for visible desktop workspaces.
    /// In-flight operations retain their state until their leases finish.
    pub fn retain_workspace_memory(&self, workspaces: Vec<String>) {
        self.worker_cache.retain(workspaces);
    }
    pub async fn open(root: PathBuf, config: WorkerConfig) -> Result<Self> {
        Self::open_with_quotas(
            root,
            config,
            cache::DEFAULT_DISK_QUOTA_BYTES,
            cache::DEFAULT_RAM_QUOTA_BYTES,
        )
        .await
    }
    pub async fn open_with_disk_quota(
        root: PathBuf,
        config: WorkerConfig,
        disk_quota_bytes: u64,
    ) -> Result<Self> {
        Self::open_with_quotas(
            root,
            config,
            disk_quota_bytes,
            cache::DEFAULT_RAM_QUOTA_BYTES,
        )
        .await
    }
    pub async fn open_with_quotas(
        root: PathBuf,
        config: WorkerConfig,
        disk_quota_bytes: u64,
        ram_quota_bytes: u64,
    ) -> Result<Self> {
        if disk_quota_bytes == 0 {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Disk quota must be positive",
            ));
        }
        if ram_quota_bytes == 0 {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "RAM quota must be positive",
            ));
        }
        if config.limits.memory_bytes > ram_quota_bytes {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Per-worker memory budget cannot exceed the aggregate RAM quota",
            ));
        }
        tokio::fs::create_dir_all(root.join("workspaces")).await?;
        let root = tokio::fs::canonicalize(root).await?;
        let process_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("app.lock"))?;
        process_lock.try_lock().map_err(|_| {
            Error::domain(
                "APP_UNAVAILABLE",
                "Cadpad application data is already open in another core instance",
            )
        })?;
        let process_lock = Arc::new(ProcessLock(process_lock));
        let mut workspaces = HashMap::new();
        let mut entries = tokio::fs::read_dir(root.join("workspaces")).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path().join("workspace.json");
            if !path.exists() {
                continue;
            }
            let scan_lock = process_lock.clone();
            let workspace = tokio::task::spawn_blocking(move || {
                let _process_lock = scan_lock;
                workspace_memory::read_catalog(&path)
            })
            .await
            .map_err(|e| Error::domain("IO_ERROR", e.to_string()))??;
            if entry.file_name().to_str() != Some(workspace.stored.id.as_str()) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Workspace directory does not match its identity",
                ));
            }
            if workspace.stored.ephemeral {
                tokio::fs::remove_dir_all(entry.path()).await?;
                continue;
            }
            workspaces.insert(workspace.stored.id.clone(), workspace);
        }
        let workspaces = Arc::new(Mutex::new(workspaces));
        let worker_cache = Arc::new(worker_cache::WorkerCache::new(&workspaces));
        let core = Self {
            root,
            config,
            disk_quota_bytes,
            ram_quota_bytes,
            reserved_ram_bytes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            workspaces,
            worker_cache,
            native_admission_gate: Arc::new(Mutex::new(())),
            recovery_failures: Arc::default(),
            requirement_views: Arc::default(),
            source_indexes: Arc::default(),
            attachments: Arc::default(),
            requirement_contexts: Arc::default(),
            builder_reconcile: Arc::default(),
            requirement_status_refreshes: Arc::default(),
            requirement_draft_refreshes: Arc::default(),
            requirement_runs: Arc::new(run_queue::Runs::new(run_queue::Kind::REQUIREMENT)),
            placement_searches: Arc::new(run_queue::Runs::new(run_queue::Kind::PLACEMENT_SEARCH)),
            actor_tokens: Arc::new(std::sync::Mutex::new(HashMap::new())),
            _process_lock: process_lock,
            views: views::ViewService::default(),
            activity: tokio::sync::broadcast::channel(128).0,
            motion_events: tokio::sync::broadcast::channel(32).0,
            blob_publication: Arc::new(tokio::sync::RwLock::new(())),
            project_saves: Arc::default(),
            display_publication: Arc::new(tokio::sync::RwLock::new(())),
            cache_collection: Arc::new(Mutex::new(())),
            thumbnail_cache: Default::default(),
            preview_standby: Default::default(),
            thumbnail_scans: Default::default(),
            display_use: Arc::new(cache::DisplayUse::default()),
            construction_slots: Arc::new(tokio::sync::Semaphore::new(
                construction::MAX_CONSTRUCTIONS,
            )),
        };
        // Cache maintenance cannot invalidate authoritative recovery if a cache
        // directory is unreadable. Explicit maintenance still reports the error.
        let _ = core.collect_cache().await;
        Ok(core)
    }
    async fn persist(&self, stored: &StoredWorkspace) -> Result<()> {
        let directory = self.root.join("workspaces").join(&stored.id);
        persist_workspace(&directory, stored, self._process_lock.clone()).await
    }
    pub fn disk_usage(&self) -> Result<cache::DiskUsage> {
        cache::managed_disk_usage(&self.root, self.disk_quota_bytes)
    }
    async fn ensure_disk_quota(&self) -> Result<()> {
        let usage = self.disk_usage()?;
        if usage.within_quota {
            return Ok(());
        }
        let _ = self.collect_cache().await;
        let usage = self.disk_usage()?;
        if usage.within_quota {
            return Ok(());
        }
        Err(Error::domain(
            "DISK_QUOTA_EXCEEDED",
            format!(
                "Managed app data uses {} bytes; the hard quota is {} bytes. Free derived cache or raise the quota before starting another native job",
                usage.managed_bytes, usage.quota_bytes
            ),
        ))
    }
    pub async fn create_workspace(&self, actor: &str) -> Result<String> {
        self.create_workspace_with_lifetime(actor, false).await
    }

    async fn create_workspace_with_lifetime(&self, actor: &str, ephemeral: bool) -> Result<String> {
        let mut workspaces = self.workspaces.lock().await;
        let title = format!("Untitled {}", workspaces.len() + 1);
        let workspace_id = id();
        let revision_id = id();
        let inputs = if self.config.is_native_worker() {
            crate::native::project::starter_inputs(&title)?
        } else {
            Inputs::default()
        };
        let revision = Revision {
            id: revision_id.clone(),
            parent: None,
            inputs,
            model: json!({"parts":[]}),
            actor: actor.into(),
            restored_from: None,
        };
        let stored = StoredWorkspace {
            ephemeral,
            model_parent: None,
            model_source_revision: None,
            native_entry: None,
            geometry_cache: Value::Null,
            requirements: BTreeMap::new(),
            job_snapshots: Snapshots::default(),
            recordings: BTreeMap::new(),
            recording_imports: BTreeMap::new(),
            schema_version: 1,
            id: workspace_id.clone(),
            current: revision_id.clone(),
            revisions: BTreeMap::from([(revision_id, revision)]).into(),
            drafts: Snapshots::default(),
            jobs: BTreeMap::new(),
            project: None,
            python_origin: None,
            title: Some(title),
        };
        self.persist(&stored).await?;
        workspaces.insert(
            workspace_id.clone(),
            Workspace {
                archived: None,
                memory: Arc::new(()),
                saved_pose: None,
                recovery: Arc::new(Mutex::new(())),
                display_epoch: Arc::new(id()),
                motion: None,
                stored,
                worker: None,
                worker_last_used: 0,
                cancellation: HashMap::new(),
                recovery_drifted: std::collections::HashSet::new(),
            },
        );
        Ok(workspace_id)
    }
    pub async fn list_workspaces(&self) -> Vec<String> {
        self.workspaces.lock().await.keys().cloned().collect()
    }
    /// Admission checks must not hash display buffers or evaluate live motion.
    pub async fn has_workspace(&self, workspace_id: &str) -> bool {
        self.workspaces.lock().await.contains_key(workspace_id)
    }
    /// Whether legacy Python source tools and builds can run in this runtime.
    /// A native-only configuration without a configured, existing Python
    /// worker keeps Python out of the product even if the rollback switch is on.
    pub fn legacy_python_available(&self) -> bool {
        if !crate::tools::legacy_python_enabled() {
            return false;
        }
        if !self.config.is_native_worker() {
            return true;
        }
        self.config.python_worker().is_some_and(|config| {
            config.executable.is_file()
                || config
                    .module_path
                    .as_ref()
                    .is_some_and(|path| path.is_dir())
        })
    }
    pub async fn get_project(&self, workspace_id: &str) -> Result<Value> {
        let _memory = self.pin_workspace(workspace_id).await?;
        // Model views track the project's requirements, not their own copy.
        let project_tests = self.project_requirements(workspace_id).await?;
        for _ in 0..3 {
            let checked = self.ensure_display_cache(workspace_id).await?;
            let mut workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != checked.revision
                || !Arc::ptr_eq(&ws.display_epoch, &checked.epoch)
            {
                continue;
            }
            self.display_use.touch(workspace_id, &checked.revision);
            let display_error = checked.error;
            let motion = motion::snapshot(ws)?;
            let recording_fingerprint = playback::metadata_fingerprint(&ws.stored.recordings)?;
            let tests_fingerprint = requirements::catalog::catalog_fingerprint(
                project_tests
                    .as_ref()
                    .map_or(&ws.stored.requirements, |(catalog, _)| catalog),
            )?;
            let saved_tests = |binding: &portable::Binding| {
                project_tests
                    .as_ref()
                    .and_then(|(_, project)| project.as_ref())
                    .filter(|project| project.directory == binding.directory)
                    .unwrap_or(binding)
                    .requirements_fingerprint
                    .clone()
            };
            let revision = ws.stored.current_revision();
            let current_header = ws.stored.revisions.header(&ws.stored.current).unwrap();
            let unsaved_changes = ws.stored.project.as_ref().is_none_or(|binding| {
                ws.stored
                    .revisions
                    .header(&binding.saved_revision)
                    .is_none_or(|saved| !saved.same_content(current_header))
                    || binding.recording_fingerprint != recording_fingerprint
                    || saved_tests(binding) != tests_fingerprint
            });
            let mut activity = ws.stored.jobs.values().collect::<Vec<_>>();
            activity.sort_by_key(|job| (job.created_at, &job.id));
            if activity.len() > 50 {
                activity.drain(..activity.len() - 50);
            }
            let model_entry = project_entry::inputs_model_entry(&revision.inputs)
                .map(|(entry, builder)| json!({"entry": entry, "builder": builder}))
                .or_else(|| {
                    crate::native::is_native(&revision.inputs).then(
                        || json!({"entry": revision.inputs.entry_point, "builder": "$native"}),
                    )
                });
            let mut project = json!({"workspace_id":workspace_id,"revision":revision.id,"display_generation":ws.display_epoch.as_str(),"display_error":display_error,"files":revision.inputs.files.keys().collect::<Vec<_>>(),
            "parameters":revision.inputs.parameters,"entry_point":revision.inputs.entry_point,"model_entry":model_entry,"activity":activity,"total_jobs":ws.stored.jobs.len(),"protocol_version":1,
            "assets":revision.inputs.assets,"dependencies":revision.inputs.dependencies,"annotations":revision.inputs.annotations,"mechanism":revision.inputs.mechanism,"motion":motion,"external_tracking":ws.stored.project.is_some()||ws.stored.python_origin.is_some(),"recordings":ws.stored.recordings.values().collect::<Vec<_>>(),
            "name":ws.stored.project.as_ref().and_then(|binding|binding.directory.file_name()).map(|name|name.to_string_lossy().to_string()).or_else(||ws.stored.title.clone()),
            "project_directory":ws.stored.project_directory().map(|directory|directory.to_string_lossy()),
            "saved_revision":ws.stored.project.as_ref().map(|binding|&binding.saved_revision),
            "unsaved_changes":unsaved_changes,
            "dirty":ws.stored.project.as_ref().is_none_or(|binding|binding.saved_revision!=revision.id||binding.recording_fingerprint!=recording_fingerprint||saved_tests(binding)!=tests_fingerprint)});
            project["model"] = revision.model.clone();
            if let Some(status) = self.builder_status_of(
                workspace_id,
                &revision.inputs,
                ws.stored.project_directory(),
            ) {
                project["builder_status"] = json!(status);
            }
            return Ok(project);
        }
        Err(Error::domain(
            "REVISION_CONFLICT",
            "Project changed while checking display data; retry the context read",
        ))
    }
    pub async fn read_source(
        &self,
        workspace_id: &str,
        version: &str,
        path: &str,
    ) -> Result<Value> {
        Ok(json!(
            self.source_content(workspace_id, version, path).await?
        ))
    }
    async fn source_content(
        &self,
        workspace_id: &str,
        version: &str,
        path: &str,
    ) -> Result<tools::SourceContent> {
        validate_path(path)?;
        let files = self.source_files_at(workspace_id, version).await?;
        let source = files
            .get(path)
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown source file"))?;
        Ok(tools::SourceContent {
            path: path.into(),
            source: source.clone(),
            hash: hash(source),
        })
    }
    async fn source_files_at(&self, workspace_id: &str, version: &str) -> Result<SourceFiles> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let workspaces = self.workspace_metadata(workspace_id).await?;
        let ws = workspaces
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let inputs = if ws.stored.drafts.contains_key(version) {
            ws.stored.drafts.load(version).await?.inputs.clone()
        } else if ws.stored.job_snapshots.contains_key(version) {
            ws.stored.job_snapshots.load(version).await?.inputs.clone()
        } else {
            ws.stored.revisions.load(version).await?.inputs.clone()
        };
        Ok(inputs.files)
    }
    pub async fn update_source(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: Option<&str>,
        changes: BTreeMap<String, String>,
        actor: &str,
    ) -> Result<Draft> {
        let _memory = self.pin_workspace(workspace_id).await?;
        for (path, source) in &changes {
            validate_path(path)?;
            if path.ends_with(".cadpad") {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Native .cadpad documents must be edited via `edit_native`, not `update_source`",
                ));
            }
            if source.len() > 1024 * 1024 {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Source file exceeds 1 MiB",
                ));
            }
        }
        let mut workspaces = self.workspace(workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let ws = workspaces
            .get_mut(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        if ws.stored.current != base {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Expected base is no longer current",
            ));
        }
        let mut draft = if let Some(draft_id) = draft_id {
            let draft = ws.stored.drafts.load(draft_id).await?;
            if draft.actor != actor || draft.base_revision != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Draft ownership or base mismatch",
                ));
            }
            draft.as_ref().clone()
        } else {
            let inputs = ws.stored.current_revision().inputs.clone();
            Draft {
                id: id(),
                base_revision: base.into(),
                source_hashes: inputs
                    .files
                    .iter()
                    .map(|(p, s)| (p.clone(), hash(s)))
                    .collect(),
                inputs,
                actor: actor.into(),
                external_fingerprint: None,
                python_origin: None,
                restore_revision: None,
                fresh_build: false,
            }
        };
        // Running builds own clones, so later edits never mutate running inputs.
        if !changes.is_empty() {
            draft.restore_revision = None;
        }
        draft.inputs.files.extend(changes);
        portable::validate_inputs(&draft.inputs)?;
        let mut next = ws.stored.clone();
        next.drafts.insert(draft.id.clone(), draft.clone());
        self.persist(&next).await?;
        ws.stored = next;
        Ok(draft)
    }
    pub async fn build(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: &str,
        actor: &str,
    ) -> Result<Job> {
        self.queue_job(workspace_id, base, draft_id, actor, JobKind::Build, true)
            .await
    }
    /// Force a fresh native rebuild of the current revision's inputs, bypassing
    /// skip-source authoritative reuse so recovery drift can be accepted.
    pub async fn rebuild(&self, workspace_id: &str, base: &str, actor: &str) -> Result<Job> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let draft = {
            let mut workspaces = self.workspace(workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let inputs = ws.stored.current_revision().inputs.clone();
            let draft = Draft {
                id: id(),
                base_revision: base.into(),
                source_hashes: inputs
                    .files
                    .iter()
                    .map(|(p, s)| (p.clone(), hash(s)))
                    .collect(),
                inputs,
                actor: actor.into(),
                external_fingerprint: None,
                python_origin: None,
                restore_revision: None,
                fresh_build: true,
            };
            portable::validate_inputs(&draft.inputs)?;
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(workspace_id, base, &draft.id, actor).await
    }
    pub(crate) async fn queue_job(
        &self,
        workspace_id: &str,
        base: &str,
        draft_id: &str,
        actor: &str,
        kind: JobKind,
        check_requirements: bool,
    ) -> Result<Job> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let (job, snapshot, receive) = {
            let mut workspaces = self.workspace(workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let ws = workspaces
                .get(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let draft = ws.stored.drafts.load(draft_id).await?;
            if draft.base_revision != base || draft.actor != actor {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Draft ownership or base mismatch",
                ));
            }
            let approval_directory = crate::projects::approval_directory(
                &self.root,
                ws.stored.project_directory(),
                workspace_id,
            );
            crate::projects::require_native_generator_approval(
                &draft.inputs,
                &approval_directory,
            )?;
            // An identical build (same base, inputs and actor) already queued or
            // running is shared: a second worker would repeat the same work.
            if kind == JobKind::Build {
                let fingerprint = portable::fingerprint(&draft.inputs)?;
                for existing in ws.stored.jobs.values() {
                    if existing.kind != JobKind::Build
                        || !matches!(existing.state, JobState::Queued | JobState::Running)
                        || existing.actor != actor
                        || !ws.cancellation.contains_key(&existing.id)
                    {
                        continue;
                    }
                    let Some(snapshot_id) = existing.snapshot_id.as_deref() else {
                        continue;
                    };
                    if ws
                        .stored
                        .job_snapshots
                        .header(snapshot_id)
                        .is_none_or(|header| header.input_fingerprint != fingerprint)
                    {
                        continue;
                    }
                    let snapshot = ws.stored.job_snapshots.load(snapshot_id).await?;
                    if snapshot.base_revision == base && snapshot.fresh_build == draft.fresh_build
                    {
                        return Ok(existing.clone());
                    }
                }
            }
            construction::check_job_capacity(&workspaces, workspace_id, actor)?;
            // An explicit new build is the user's retry of a failed recovery.
            self.clear_recovery_failure(workspace_id);
            let ws = workspaces.get_mut(workspace_id).unwrap();
            let mut next = ws.stored.clone();
            let (job, snapshot) = Self::register_job(&mut next, &draft, actor, kind);
            let (send, receive) = watch::channel(false);
            self.persist(&next).await?;
            ws.stored = next;
            ws.cancellation.insert(job.id.clone(), send);
            (job, snapshot, receive)
        };
        self.launch_job(workspace_id, &job, snapshot, receive, check_requirements);
        Ok(job)
    }

    fn register_job(
        next: &mut StoredWorkspace,
        draft: &Draft,
        actor: &str,
        kind: JobKind,
    ) -> (Job, Draft) {
        let mut snapshot = draft.clone();
        snapshot.id = id();
        let job = Self::job_for_snapshot(draft, actor, kind, snapshot.id.clone());
        let summary = next
            .drafts
            .header(&draft.id)
            .expect("draft was staged")
            .clone();
        next.job_snapshots
            .insert_job_copy(snapshot.clone(), summary);
        next.jobs.insert(job.id.clone(), job.clone());
        (job, snapshot)
    }

    fn job_for_snapshot(draft: &Draft, actor: &str, kind: JobKind, snapshot_id: String) -> Job {
        let id = id();
        Job {
            kind,
            snapshot_id: Some(snapshot_id),
            id: id.clone(),
            correlation_id: id,
            draft_id: draft.id.clone(),
            actor: actor.into(),
            state: JobState::Queued,
            resulting_revision: None,
            diagnostics: Value::Null,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        }
    }

    fn launch_job(
        &self,
        workspace_id: &str,
        job: &Job,
        snapshot: Draft,
        receive: watch::Receiver<bool>,
        check_requirements: bool,
    ) {
        self.job_activity(workspace_id, job);
        let kind = job.kind.clone();
        let job_id = job.id.clone();
        let core = self.clone();
        let workspace_id = workspace_id.to_string();
        tokio::spawn(async move {
            if kind == JobKind::Build {
                core.run_build(
                    &workspace_id,
                    &job_id,
                    snapshot,
                    receive,
                    check_requirements,
                )
                .await;
            } else {
                core.run_display_repair(&workspace_id, &job_id, snapshot, receive)
                    .await;
            }
        });
    }
    pub(crate) async fn materialize(
        &self,
        workspace_id: &str,
        build_id: &str,
        inputs: &Inputs,
    ) -> Result<cache::Run> {
        portable::validate_inputs(inputs)?;
        self.validate_asset_budget(inputs).await?;
        let root = self.root.join("runs").join(workspace_id).join(build_id);
        let mut run = {
            // Do not expose a newly created lease file to collection before
            // its first shared lock is held. The returned Run then pins it.
            let _publication = self.display_publication.read().await;
            cache::Run::new(root)?
        };
        run.native = crate::native::is_native(inputs);
        self.write_run_sources(&run.source, inputs).await?;
        Ok(run)
    }

    async fn write_run_sources(&self, root: &std::path::Path, inputs: &Inputs) -> Result<()> {
        for path in inputs.files.keys() {
            if !crate::cadpack::is_managed_generator_path(path) {
                validate_path(path)?;
            }
        }
        // One blocking pass: per-file async writes cost two thread hops each,
        // which dominates for projects with hundreds of modules.
        let files: Vec<(PathBuf, String)> = inputs
            .files
            .iter()
            .map(|(path, source)| (root.join(path), source.clone()))
            .collect();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let mut created = std::collections::HashSet::new();
            for (path, source) in files {
                let parent = path.parent().unwrap();
                if !created.contains(parent) {
                    std::fs::create_dir_all(parent)?;
                    created.insert(parent.to_path_buf());
                }
                std::fs::write(&path, source)?;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not write run sources"))??;
        for (name, digest) in &inputs.assets {
            portable::relative(name)?;
            if !portable::valid_hash(digest) {
                return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
            }
            let blob = tokio::fs::read(self.root.join("blobs").join(digest)).await?;
            if portable::bytes_hash(&blob) != *digest {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Managed asset digest mismatch",
                ));
            }
            let target = root.join("assets").join(name);
            tokio::fs::create_dir_all(target.parent().unwrap()).await?;
            tokio::fs::write(target, blob).await?;
        }
        Ok(())
    }
    async fn run_build(
        &self,
        workspace_id: &str,
        job_id: &str,
        draft: Draft,
        cancel: watch::Receiver<bool>,
        check_requirements: bool,
    ) {
        let Ok(_memory) = self.pin_workspace(workspace_id).await else {
            return;
        };
        let revision_id = id();
        let mut slot = None;
        let mut recording_publication = None;
        let mut stl_publication = None;
        let outcome: Result<(
            Option<Worker>,
            Value,
            motion::State,
            Vec<portable_recordings::Rebinding>,
        )> = async {
            {
                let workspaces = self.workspace(workspace_id).await?;
                let ws = workspaces.get(workspace_id).unwrap();
                if ws.stored.current != draft.base_revision {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Revision changed while waiting for geometry capacity",
                    ));
                }
                let approval_directory = crate::projects::approval_directory(
                    &self.root,
                    ws.stored.project_directory(),
                    workspace_id,
                );
                crate::projects::require_native_generator_approval(
                    &draft.inputs,
                    &approval_directory,
                )?;
            }
            let _ = self.collect_cache().await;
            self.ensure_disk_quota().await?;
            if *cancel.borrow() {
                return Err(Error::domain(
                    "CANCELLED",
                    "Cancelled before native execution",
                ));
            }
            {
                let mut workspaces = self.workspace(workspace_id).await?;
                let ws = workspaces.get_mut(workspace_id).unwrap();
                if ws.stored.current != draft.base_revision {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Revision changed while waiting for native capacity",
                    ));
                }
                if *cancel.borrow() {
                    return Err(Error::domain(
                        "CANCELLED",
                        "Cancelled before native execution",
                    ));
                }
                ws.stored.jobs.get_mut(job_id).unwrap().state = JobState::Running;
                self.job_activity(workspace_id, &ws.stored.jobs[job_id]);
            }
            if draft.inputs.mechanism == json!({}) && draft.inputs.parameters == json!({})
                && let Some((entry, digest)) = project_entry::stl_model_asset(&draft.inputs)
            {
                if draft.restore_revision.is_some() {
                    self.restore_replaced_mesh_source(workspace_id, &entry, &draft.inputs)
                        .await?;
                }
                slot = Some(self.construction_slot(cancel.clone()).await?);
                stl_publication = Some(self.display_publication.read().await);
                let model = self.publish_stl(workspace_id, &revision_id, draft.inputs.clone(),
                    entry, stl_model::Source::stored(digest), true, cancel.clone()).await?;
                project_result::validate_publication(&model)?;
                let motion = motion::State::new(&draft.inputs, &model)?;
                return Ok((None, json!({"data":model}), motion, Vec::new()));
            }
            if !crate::native::is_native(&draft.inputs) && !self.legacy_python_available() {
                return Err(Error::domain(
                    "PYTHON_WORKER_UNAVAILABLE",
                    "This runtime has no Python worker. Legacy Python models can be read, migrated or exported, but rebuilding them requires the Python worker.",
                ));
            }
            if !draft.fresh_build
                && let Some(reused) = self
                    .try_authoritative_rebuild(
                        workspace_id,
                        &draft.base_revision,
                        &revision_id,
                        &draft,
                        cancel.clone(),
                    )
                    .await?
            {
                recording_publication = Some(self.blob_publication.read().await);
                return Ok((None, reused.result, reused.motion, reused.rebound));
            }
            if !draft.fresh_build
                && let Some(reused) = self
                    .try_annotation_only_rebuild(
                        workspace_id,
                        &draft.base_revision,
                        &revision_id,
                        &draft,
                        cancel.clone(),
                    )
                    .await?
            {
                recording_publication = Some(self.blob_publication.read().await);
                return Ok((None, reused.result, reused.motion, reused.rebound));
            }
            // Acquire both capacities without retaining one while waiting for
            // the other, including warm repair's construction-only path.
            let (admission, construction) = self.native_construction(cancel.clone()).await?;
            slot = Some(construction);
            {
                let workspaces = self.workspace(workspace_id).await?;
                let ws = workspaces.get(workspace_id).unwrap();
                if ws.stored.current != draft.base_revision {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Revision changed while waiting for geometry capacity",
                    ));
                }
            }
            let run = self.materialize(workspace_id, job_id, &draft.inputs).await?;
            let source_root = run.source.clone();
            let cache = self
                .root
                .join("artifacts")
                .join(workspace_id)
                .join(&revision_id);
            let native_cache = cache.clone();
            let is_native = crate::native::is_native(&draft.inputs);
            let mut worker = self
                .spawn_managed_worker(cache, run, admission, cancel.clone())
                .await?;
            let mut build_params = json!({"source_root":source_root,"entry_point":draft.inputs.entry_point,"parameters":draft.inputs.parameters,"annotations":draft.inputs.annotations,"collision":draft.inputs.mechanism.get("collision"),"expected_dependencies":draft.inputs.dependencies,"allow_empty":draft.inputs.files.get(&draft.inputs.entry_point).is_some_and(|source| portable::is_starter_source(source)) && draft.inputs.parameters==json!({}),"input_digest":portable::fingerprint(&draft.inputs)?});
            if is_native {
                // Immutable BReps survive worker eviction and unrelated edits,
                // keyed by the compiled part key. Only exact verified entries
                // are reused; see the worker's read_solid_cache.
                let solid_cache = self.root.join("shape-cache").join(workspace_id);
                if let Err(error) = std::fs::create_dir_all(&solid_cache) {
                    return Err(Error::domain(
                        "IO_ERROR",
                        format!("Could not prepare the native shape cache: {error}"),
                    ));
                }
                build_params["solid_cache"] = json!(solid_cache.to_string_lossy());
            }
            crate::native::augment_build_params(&mut build_params, &draft.inputs)?;
            let result = self
                .build_display_candidate(
                    &mut worker,
                    workspace_id,
                    &draft.base_revision,
                    &revision_id,
                    build_params,
                    cancel.clone(),
                )
                .await;
            match result {
                Ok(mut result) => {
                    let exact_check = if is_native {
                        crate::native::publication::validate_exact(&result["data"])
                    } else {
                        Ok(())
                    };
                    if let Err(error) = exact_check
                        .and_then(|()| recovery::validate_publication(&result["data"]))
                        .and_then(|()| project_result::validate_publication(&result["data"]))
                    {
                        let _ = worker.stop().await;
                        return Err(error);
                    }
                    if is_native {
                        if let Err(mesh_err) = crate::native::publication::validate_display(
                            &native_cache,
                            &result["data"],
                        ) {
                            if mesh_err.code() != crate::native::publication::MESH_VALIDATION_FAILED
                            {
                                let _ = worker.stop().await;
                                return Err(mesh_err);
                            }
                            let mut display_ok = false;
                            for deflection in [0.01_f64, 0.002] {
                                let Ok(retried) = worker
                                    .request(
                                        &revision_id,
                                        "remesh",
                                        json!({"deflection": deflection}),
                                        cancel.clone(),
                                    )
                                    .await
                                else {
                                    continue;
                                };
                                if recovery::contract(&result["data"])
                                    != recovery::contract(&retried["data"])
                                {
                                    let _ = worker.stop().await;
                                    return Err(Error::domain(
                                        "RECOVERY_GEOMETRY_CHANGED",
                                        "Geometry/publication changed during high-precision remesh",
                                    ));
                                }
                                result["data"] = retried["data"].clone();
                                let combined_logs = format!(
                                    "{}{}",
                                    result["logs"].as_str().unwrap_or(""),
                                    retried["logs"].as_str().unwrap_or("")
                                );
                                result["logs_truncated"] = json!(
                                    result["logs_truncated"] == true
                                        || retried["logs_truncated"] == true
                                        || combined_logs.chars().count() > 32768
                                );
                                result["logs"] =
                                    json!(combined_logs.chars().take(32768).collect::<String>());
                                if crate::native::publication::validate_display(
                                    &native_cache,
                                    &result["data"],
                                )
                                .is_ok()
                                {
                                    display_ok = true;
                                    break;
                                }
                            }
                            if !display_ok {
                                let mut warnings = Vec::new();
                                if let Some(parts) = result["data"]["parts"].as_array_mut() {
                                    for part in parts {
                                        if let Err(err) =
                                            crate::native::publication::validate_part_display(
                                                &native_cache,
                                                part,
                                            )
                                        {
                                            let msg = err.to_string();
                                            warnings.push(json!({
                                                "instance_id": part["instance_id"],
                                                "code": err.code(),
                                                "message": msg,
                                            }));
                                            if let Some(obj) = part.as_object_mut() {
                                                obj.insert("mesh".to_owned(), Value::Null);
                                                obj.insert("mesh_warning".to_owned(), json!(msg));
                                            }
                                        }
                                    }
                                }
                                if !warnings.is_empty() {
                                    result["mesh_warnings"] = json!(warnings);
                                }
                            }
                        }
                    }
                    if let Err(error) = recovery::validate_display_publication(&result["data"]) {
                        let _ = worker.stop().await;
                        return Err(error);
                    }
                    let inputs = draft.inputs.clone();
                    let model = result["data"].clone();
                    let validation = tokio::task::spawn_blocking(move || {
                        motion::State::new(&inputs, &model)
                    })
                    .await
                    .map_err(|_| Error::domain("INVALID_MECHANISM", "Motion validation failed"))
                    .and_then(|result| result);
                    match validation {
                        Ok(motion) => {
                            recording_publication = Some(self.blob_publication.read().await);
                            let (recordings, imports) = {
                                let workspaces = self.workspace(workspace_id).await?;
                                let ws = &workspaces[workspace_id];
                                (
                                    ws.stored.recordings.clone(),
                                    ws.stored.recording_imports.clone(),
                                )
                            };
                            let mut inputs = draft.inputs.clone();
                            inputs.parameters = result["data"]["parameters"].clone();
                            inputs.dependencies = serde_json::from_value(
                                result["data"]["dependencies"].clone(),
                            )
                            .unwrap_or_default();
                            let model = result["data"].clone();
                            let blobs = self.root.join("blobs");
                            let base = draft.base_revision.clone();
                            let target = revision_id.clone();
                            let prepared = tokio::task::spawn_blocking(move || {
                                let rebound = portable_recordings::rebind(
                                    &blobs,
                                    portable_recordings::Rebuild {
                                        base: &base,
                                        revision: &target,
                                        inputs: &inputs,
                                        model: &model,
                                        mechanism: &motion.mechanism,
                                    },
                                    &recordings,
                                    &imports,
                                )?;
                                Ok::<_, Error>((motion, rebound))
                            })
                            .await
                            .map_err(|_| {
                                Error::domain(
                                    "INVALID_RECORDING",
                                    "Recording import validation task failed",
                                )
                            })
                            .and_then(|r| r);
                            match prepared {
                                Ok((motion, rebound)) => {
                                    Ok((Some(worker), result, motion, rebound))
                                }
                                Err(error) => {
                                    let _ = worker.stop().await;
                                    Err(error)
                                }
                            }
                        }
                        Err(error) => {
                            let _ = worker.stop().await;
                            Err(error)
                        }
                    }
                }
                Err(error) => {
                    let _ = worker.stop().await;
                    Err(error)
                }
            }
        }
        .await;
        let mut workspaces = self.workspaces.lock().await;
        let Some(ws) = workspaces.get_mut(workspace_id) else {
            return;
        };
        let mut next = ws.stored.clone();
        let mut candidate = None;
        let mut candidate_motion = None;
        // What this build was asked to produce, to tell a build overtaken by
        // another build of the same inputs from a real conflict.
        let draft_digest = portable::fingerprint(&draft.inputs).ok();
        // P2.23: the before/after geometry guard for the committed model, so a
        // client can tell a naming/metadata edit from a normal code change
        // (`requirements::auto_edits::classify_edit`).
        let edit_base = next.revisions.read(&draft.base_revision).ok();
        let final_result = match outcome {
            Ok((worker, result, motion, rebound))
                if !*cancel.borrow() && next.current == draft.base_revision =>
            {
                let snapshot_summary = next.job_snapshots.header(&draft.id).cloned();
                if result["authoritative_reuse"].is_null() || !result["geometry_cache"].is_null() {
                    let input_digest = snapshot_summary.as_ref().map_or_else(
                        || portable::fingerprint(&draft.inputs).unwrap_or_default(),
                        |summary| summary.input_fingerprint.clone(),
                    );
                    next.geometry_cache = geometry_cache::record(
                        &next.geometry_cache,
                        &revision_id,
                        &input_digest,
                        &result["geometry_cache"],
                    );
                }
                let parameters = result["data"]["parameters"].clone();
                let dependencies = serde_json::from_value(result["data"]["dependencies"].clone())
                    .unwrap_or_default();
                let unchanged_inputs = draft.inputs.parameters == parameters
                    && draft.inputs.dependencies == dependencies;
                let reusable_summary = snapshot_summary.filter(|_| unchanged_inputs);
                let mut inputs = draft.inputs;
                inputs.parameters = parameters;
                inputs.dependencies = dependencies;
                let revision = Revision {
                    id: revision_id.clone(),
                    parent: Some(draft.base_revision.clone()),
                    inputs,
                    model: result["data"].clone(),
                    actor: draft.actor,
                    restored_from: draft.restore_revision,
                };
                for item in rebound {
                    if next.recordings.get(&item.id).is_some_and(|m| {
                        m.digest == item.old_digest && m.revision == draft.base_revision
                    }) && next.recording_imports.get(&item.id).is_some_and(|i| {
                        i.pending_revision.as_deref() == Some(&draft.base_revision)
                    }) {
                        next.recordings.insert(item.id, item.metadata);
                    }
                }
                // A changed first build leaves imported recordings archived and
                // stale. Ordinary rebuilds/undo never silently retarget them.
                for import in next.recording_imports.values_mut() {
                    if import.pending_revision.as_deref() == Some(&draft.base_revision) {
                        import.pending_revision = None;
                    }
                }
                if let Some(summary) = reusable_summary {
                    next.revisions
                        .insert_with_unchanged_inputs(revision, summary);
                } else {
                    next.revisions.insert(revision_id.clone(), revision);
                }
                if let Some(binding) = &mut next.project {
                    if let Some(fingerprint) = draft.external_fingerprint {
                        binding.fingerprint = fingerprint;
                    }
                    if next
                        .revisions
                        .header(&revision_id)
                        .unwrap()
                        .input_fingerprint
                        == binding.fingerprint
                    {
                        binding.saved_revision = revision_id.clone();
                    }
                }
                if let Some(mut origin) = draft.python_origin {
                    origin.applied = true;
                    next.python_origin = Some(origin);
                } else if let Some(origin) = &mut next.python_origin {
                    origin.applied = true;
                }
                next.current = revision_id.clone();
                candidate = worker;
                candidate_motion = Some(motion);
                Ok(result)
            }
            Ok((worker, _, _, _)) => {
                let stopped = match worker {
                    Some(mut worker) => worker.stop().await,
                    None => Ok(()),
                };
                if let Err(error) = stopped {
                    Err(error)
                } else if *cancel.borrow() {
                    Err(Error::domain(
                        "CANCELLED",
                        "Cancelled before commit; worker reaped",
                    ))
                } else {
                    Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Another operation committed during build",
                    ))
                }
            }
            Err(error) => Err(error),
        };
        let job = next.jobs.get_mut(job_id).unwrap();
        match final_result {
            Ok(result) => {
                job.state = JobState::Succeeded;
                job.resulting_revision = Some(revision_id);
                // `classify_edit` reads the `get_project` reply shape.
                let auto_edit = edit_base.map(|base| {
                    crate::requirements::auto_edits::classify_edit(
                        &json!({"model": &base.model}),
                        &json!({"model": &result["data"]}),
                    )
                    .value()
                });
                let mut diagnostics = json!({
                    "logs": result["logs"],
                    "logs_truncated": result["logs_truncated"],
                    "auto_edit": auto_edit,
                });
                if let Some(warnings) = result.get("mesh_warnings").filter(|w| !w.is_null()) {
                    diagnostics["mesh_warnings"] = warnings.clone();
                }
                job.diagnostics = diagnostics;
            }
            // Another build of the same inputs committed first (two builds of
            // one model started together, as on a reload): the model it asked
            // for is the current revision, so it succeeded, with that one.
            // Anyone waiting on this job reads the current model.
            Err(error)
                if error.code() == "REVISION_CONFLICT"
                    && draft_digest.as_ref().is_some_and(|digest| {
                        next.revisions
                            .header(&next.current)
                            .is_some_and(|current| &current.input_fingerprint == digest)
                    }) =>
            {
                job.state = JobState::Succeeded;
                job.resulting_revision = Some(next.current.clone());
                job.diagnostics = json!({
                    "superseded": "Another build of the same model finished first; this is its revision",
                });
            }
            Err(error) => {
                job.state = if error.code() == "CANCELLED" {
                    JobState::Cancelled
                } else {
                    JobState::Failed
                };
                job.diagnostics = error_value(&error);
            }
        }
        match self.persist(&next).await {
            Ok(()) => {
                ws.stored = next;
                if let Some(worker) = candidate {
                    ws.motion = candidate_motion;
                    ws.worker = Some(Arc::new(Mutex::new(worker)));
                    ws.worker_last_used = self.worker_cache.next_use();
                } else if stl_model::is_mesh(&ws.stored.current_revision().model) {
                    ws.motion = candidate_motion;
                    ws.worker = None;
                }
            }
            Err(error) => {
                let job = ws.stored.jobs.get_mut(job_id).unwrap();
                job.state = JobState::Failed;
                job.diagnostics = error_value(&error);
            }
        }
        self.display_use.touch(workspace_id, &ws.stored.current);
        ws.cancellation.remove(job_id);
        let job = &ws.stored.jobs[job_id];
        self.job_activity(workspace_id, job);
        let built_revision = if check_requirements && job.state == JobState::Succeeded {
            job.resulting_revision.clone()
        } else {
            None
        };
        let owner = ws.stored.model_parent.clone();
        let committed = job.state == JobState::Succeeded;
        drop(workspaces);
        if committed {
            // A merge of a builder change never delays or fails this build.
            self.schedule_project_reconcile(workspace_id);
        }
        // Publication and terminal job persistence finish before the next
        // queued constructor can inspect the newly committed base revision.
        drop(slot);
        self.worker_cache.schedule();
        if committed {
            // A native model view saves its own file on every committed build,
            // whether or not a canvas is showing it.
            self.save_native_view_after_build(workspace_id, job_id).await;
        }
        if let Some(revision) = built_revision {
            self.schedule_requirement_status_refresh(
                owner.as_deref().unwrap_or(workspace_id),
                workspace_id,
                &revision,
            );
        }
    }
    pub async fn get_job(&self, workspace_id: &str, job_id: &str) -> Result<Job> {
        let workspaces = self.workspaces.lock().await;
        workspaces
            .get(workspace_id)
            .and_then(|ws| ws.stored.jobs.get(job_id))
            .cloned()
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown workspace/job"))
    }
    pub async fn wait_job(
        &self,
        workspace_id: &str,
        job_id: &str,
        wait: std::time::Duration,
        actor: &str,
    ) -> Result<Job> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            self.ensure_actor_active(actor)?;
            let job = self.get_job(workspace_id, job_id).await?;
            if !matches!(job.state, JobState::Queued | JobState::Running) {
                return Ok(job);
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Ok(job);
            }
            tokio::time::sleep((deadline - now).min(std::time::Duration::from_millis(50))).await;
        }
    }
    pub async fn cancel_job(&self, workspace_id: &str, job_id: &str) -> Result<Job> {
        let workspaces = self.workspaces.lock().await;
        let ws = workspaces
            .get(workspace_id)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let job = ws
            .stored
            .jobs
            .get(job_id)
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown job"))?;
        if let Some(send) = ws.cancellation.get(job_id) {
            let _ = send.send(true);
        }
        // Report running until the supervisor has actually reaped the process.
        Ok(job.clone())
    }
    pub async fn query(
        &self,
        workspace_id: &str,
        revision: &str,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        let (_send, receive) = watch::channel(false);
        self.query_with_cancel(workspace_id, revision, method, args, receive)
            .await
    }
    pub async fn query_as_actor(
        &self,
        actor: &str,
        workspace_id: &str,
        revision: &str,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        self.ensure_actor_active(actor)?;
        self.query_with_cancel(
            workspace_id,
            revision,
            method,
            args,
            self.actor_signal(actor),
        )
        .await
    }
    async fn query_with_cancel(
        &self,
        workspace_id: &str,
        revision: &str,
        method: &str,
        args: Value,
        receive: watch::Receiver<bool>,
    ) -> Result<Value> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let mut args = args;
        let pose_version = self.query_pose(workspace_id, revision, &mut args).await?;
        if !matches!(
            method,
            "inspect"
                | "resolve_features"
                | "export"
                | "evaluate_plan_chunk"
                | "trace_mesh_edges"
                | "mesh_edge_segments"
                | "mesh_face_neighbors"
                | "trace_cad_edge"
                | "match_mesh_edge"
        ) {
            return Err(Error::domain(
                "UNSUPPORTED_OPERATION",
                "Unknown geometry query",
            ));
        }
        let mesh_revision = {
            let workspaces = self.workspace(workspace_id).await?;
            let current = workspaces[workspace_id].stored.current_revision();
            (current.id == revision && stl_model::is_mesh(&current.model))
                .then(|| (current.model.clone(), current.inputs.clone()))
        };
        let data = if let Some((model, inputs)) = mesh_revision {
            if matches!(method, "trace_cad_edge" | "match_mesh_edge") {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "This query requires native CAD geometry",
                ));
            }
            self.query_stl(workspace_id, revision, model, inputs, method, args, receive)
                .await?
        } else if matches!(
            method,
            "trace_mesh_edges" | "mesh_edge_segments" | "mesh_face_neighbors"
        ) {
            return Err(Error::domain(
                "UNSUPPORTED_OPERATION",
                "Edge adjacency tracing requires an STL mesh revision",
            ));
        } else {
            let worker = self
                .verified_worker(workspace_id, revision, receive.clone())
                .await?;
            let mut waiting = receive.clone();
            if *waiting.borrow() {
                return Err(Error::domain("CANCELLED", "Query cancelled"));
            }
            let mut native = tokio::select! {guard=worker.lock()=>guard,_=waiting.changed()=>return Err(Error::domain("CANCELLED","Cancelled while waiting for native geometry"))};
            let result = native.request(revision, method, args, receive).await;
            drop(native);
            if let Err(error) = &result
                && matches!(
                    error.code(),
                    "CANCELLED" | "WORKER_UNAVAILABLE" | "IO_ERROR" | "RESOURCE_LIMIT"
                )
            {
                let mut workspaces = self.workspace(workspace_id).await?;
                let ws = workspaces.get_mut(workspace_id).unwrap();
                if ws
                    .worker
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &worker))
                {
                    ws.worker = None;
                }
            }
            result?["data"].clone()
        };
        // Caller can still receive useful old data, but it must never be published as current.
        let workspaces = self.workspace(workspace_id).await?;
        if workspaces[workspace_id].stored.current != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Revision changed during query",
            ));
        }
        if let Some(pose_version) = pose_version {
            drop(workspaces);
            if self.get_motion(workspace_id, revision).await?.pose_version != pose_version {
                return Err(Error::domain(
                    "POSE_CONFLICT",
                    "Pose changed during exact operation; retry at the settled pose",
                ));
            }
        }
        Ok(data)
    }
    pub async fn artifact(
        &self,
        workspace_id: &str,
        revision: &str,
        handle: &str,
    ) -> Result<Vec<u8>> {
        self.read_artifact(workspace_id, revision, handle).await
    }

    pub async fn set_parameter(
        &self,
        workspace_id: &str,
        base: &str,
        parameter: &str,
        value: f64,
        unit: &str,
        actor: &str,
    ) -> Result<Job> {
        let _memory = self.pin_workspace(workspace_id).await?;
        if !value.is_finite() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Parameter must be finite",
            ));
        }
        let draft = {
            let mut workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != base {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision no longer current",
                ));
            }
            let mut inputs = ws.stored.current_revision().inputs.clone();
            let specification = inputs
                .parameters
                .get_mut(parameter)
                .ok_or_else(|| Error::domain("INVALID_PARAMETER", "Unknown published parameter"))?;
            if specification["unit"] != unit {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    "Unit must match the published parameter",
                ));
            }
            if specification["minimum"]
                .as_f64()
                .is_some_and(|bound| value < bound)
                || specification["maximum"]
                    .as_f64()
                    .is_some_and(|bound| value > bound)
            {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    "Parameter outside published bounds",
                ));
            }
            specification["value"] = json!(value);
            let draft = Draft {
                id: id(),
                base_revision: base.into(),
                source_hashes: inputs
                    .files
                    .iter()
                    .map(|(p, s)| (p.clone(), hash(s)))
                    .collect(),
                inputs,
                actor: actor.into(),
                external_fingerprint: None,
                python_origin: None,
                restore_revision: None,
                fresh_build: false,
            };
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(workspace_id, base, &draft.id, actor).await
    }
    pub async fn restore_checkpoint(
        &self,
        workspace: &str,
        expected: &str,
        target: &str,
    ) -> Result<Job> {
        let _memory = self.pin_workspace(workspace).await?;
        let draft = {
            let mut all = self.workspace(workspace).await?;
            let ws = all
                .get_mut(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The model changed. Try reverting again.",
                ));
            }
            let revision = ws.stored.revisions.load(target).await?;
            let mut draft = Self::input_draft(revision.inputs.clone(), expected, "local-user");
            draft.restore_revision = Some(target.into());
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(workspace, expected, &draft.id, "local-user")
            .await
    }
    pub async fn undo(&self, workspace_id: &str, expected: &str, actor: &str) -> Result<Job> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let draft = {
            let mut workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision no longer current",
                ));
            }
            let current = ws.stored.current_revision();
            let header = ws.stored.revisions.header(expected).unwrap();
            let cursor = header.restored_from.as_deref().unwrap_or(expected);
            let mut previous = ws
                .stored
                .revisions
                .header(cursor)
                .and_then(|h| h.parent.as_deref());
            while let Some(target) = previous {
                let prior = ws
                    .stored
                    .revisions
                    .header(target)
                    .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing undo history"))?;
                if prior.input_fingerprint != header.input_fingerprint {
                    break;
                }
                let cursor = prior.restored_from.as_deref().unwrap_or(target);
                previous = ws
                    .stored
                    .revisions
                    .header(cursor)
                    .and_then(|h| h.parent.as_deref());
            }
            let previous = previous
                .ok_or_else(|| Error::domain("UNSUPPORTED_OPERATION", "No previous revision"))?;
            let prior = ws.stored.revisions.load(previous).await?;
            let restore_revision = prior
                .restored_from
                .clone()
                .unwrap_or_else(|| previous.into());
            let inputs = prior.inputs.clone();
            let draft = Draft {
                id: id(),
                base_revision: expected.into(),
                source_hashes: current
                    .inputs
                    .files
                    .iter()
                    .map(|(p, s)| (p.clone(), hash(s)))
                    .collect(),
                inputs,
                actor: actor.into(),
                external_fingerprint: None,
                python_origin: None,
                restore_revision: Some(restore_revision),
                fresh_build: false,
            };
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        // Undo is another candidate build. The visible model survives failed recovery.
        self.build(workspace_id, expected, &draft.id, actor).await
    }

    /// Re-apply the revision that the latest undo replaced. The visible model
    /// survives failed recovery; this is deliberately one level so a stale
    /// history cannot silently jump across unrelated branches.
    pub async fn redo(&self, workspace_id: &str, expected: &str, actor: &str) -> Result<Job> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let draft = {
            let mut workspaces = self.workspace(workspace_id).await?;
            let ws = workspaces
                .get_mut(workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected revision no longer current",
                ));
            }
            let header = ws
                .stored
                .revisions
                .header(expected)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing redo history"))?;
            if header.restored_from.is_none() {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "No undone revision to redo",
                ));
            }
            let target = header.parent.as_deref().ok_or_else(|| {
                Error::domain("UNSUPPORTED_OPERATION", "No undone revision to redo")
            })?;
            let target_header = ws
                .stored
                .revisions
                .header(target)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing redo history"))?;
            if target_header.restored_from.is_some() {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "No undone revision to redo",
                ));
            }
            let prior = ws.stored.revisions.load(target).await?;
            let inputs = prior.inputs.clone();
            let current = ws.stored.current_revision();
            let draft = Draft {
                id: id(),
                base_revision: expected.into(),
                source_hashes: current
                    .inputs
                    .files
                    .iter()
                    .map(|(path, source)| (path.clone(), hash(source)))
                    .collect(),
                inputs,
                actor: actor.into(),
                external_fingerprint: None,
                python_origin: None,
                restore_revision: Some(target.into()),
                fresh_build: false,
            };
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(workspace_id, expected, &draft.id, actor).await
    }
}
pub fn error_value(error: &Error) -> Value {
    match error {
        Error::Domain {
            code,
            message,
            details,
        } => json!({"code":code,"message":message,"details":details}),
        _ => json!({"code":error.code(),"message":error.to_string()}),
    }
}

#[cfg(test)]
mod process_lock_tests {
    use super::*;
    #[tokio::test]
    async fn reopening_defers_motion_and_preserves_recovered_job_status() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app");
        let config = WorkerConfig::bundled("unused".into());
        let core = Core::open(root.clone(), config.clone()).await.unwrap();
        let workspace = core.create_workspace("test").await.unwrap();
        {
            let mut all = core.workspaces.lock().await;
            let ws = all.get_mut(&workspace).unwrap();
            let job: Job = serde_json::from_value(json!({
                "id":"interrupted", "draft_id":"draft", "actor":"test",
                "state":"running", "resulting_revision":null, "diagnostics":null
            }))
            .unwrap();
            ws.stored.jobs.insert(job.id.clone(), job);
            core.persist(&ws.stored).await.unwrap();
        }
        drop(core);
        let reopened = Core::open(root.clone(), config).await.unwrap();
        assert_eq!(
            reopened
                .get_job(&workspace, "interrupted")
                .await
                .unwrap()
                .state,
            JobState::Failed
        );
        assert!(
            reopened.workspaces.lock().await[&workspace]
                .archived
                .is_some()
        );
        let mut all = reopened.workspace(&workspace).await.unwrap();
        let ws = all.get_mut(&workspace).unwrap();
        assert!(ws.motion.is_none());
        assert_eq!(ws.stored.jobs["interrupted"].state, JobState::Failed);
        assert!(motion::state(ws).is_ok());
        assert!(ws.motion.is_some());
        let persisted = crate::snapshots::open(
            &root
                .join("workspaces")
                .join(workspace)
                .join("workspace.json"),
        )
        .unwrap();
        assert_eq!(persisted.jobs["interrupted"].state, JobState::Failed);
    }
    #[tokio::test]
    async fn app_lock_releases_with_its_owner_even_when_a_duplicate_description_survives() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app");
        let config = WorkerConfig::bundled("unused".into());
        let core = Core::open(root.clone(), config.clone()).await.unwrap();
        let owner = core.clone();
        // dup shares the same lock description, as fork does before exec. No
        // subprocess scheduling or retry loop is needed to reproduce this race.
        let inherited = core._process_lock.0.try_clone().unwrap();
        drop(core);
        assert!(
            matches!(Core::open(root.clone(),config.clone()).await,Err(error) if error.code()=="APP_UNAVAILABLE")
        );
        drop(owner);
        let reopened = Core::open(root.clone(), config.clone()).await.unwrap();
        // Dropping the old descriptor must not unlock the new owner's lock.
        drop(inherited);
        assert!(
            matches!(Core::open(root,config).await,Err(error) if error.code()=="APP_UNAVAILABLE")
        );
        drop(reopened);
    }
}

#[cfg(test)]
#[path = "../tests/unit/mod.rs"]
mod contract_tests;

async fn persist_workspace(
    directory: &std::path::Path,
    stored: &StoredWorkspace,
    process_lock: Arc<ProcessLock>,
) -> Result<()> {
    let directory = directory.to_path_buf();
    let destination = directory.join("workspace.json");
    let snapshot = stored.clone();
    let commit_stored = stored.clone();
    let catalog_lock = process_lock.clone();
    let (temporary, publication) = tokio::task::spawn_blocking(move || -> Result<_> {
        let _process_lock = process_lock;
        std::fs::create_dir_all(&directory)?;
        let temporary = directory.join(format!("{}.tmp", id()));
        let publication = snapshots::write(&temporary, &snapshot)?;
        Ok((temporary, publication))
    })
    .await
    .map_err(|e| Error::domain("IO_ERROR", e.to_string()))??;
    tokio::fs::rename(temporary, &destination).await?;
    let _ = tokio::task::spawn_blocking(move || -> Result<()> {
        let _process_lock = catalog_lock;
        let directory = destination.parent().unwrap();
        let stamp = publication.commit(directory, &commit_stored)?;
        workspace_memory::CatalogFile::new(stamp, &commit_stored).write(directory)
    })
    .await;
    Ok(())
}
