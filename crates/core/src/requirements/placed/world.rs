//! The project's placements as the compiler and the evaluator see them:
//! records carried over file changes (`reconcile`, in memory), each
//! instance's world pose, and which instances belong to which model file.
use crate::Result;
use crate::mates::types::Pose;
use crate::placements::{
    Change, CurrentFiles, FeatureSource, FileFeatureSource, PartGeometry, Placement, Status,
    current_files, load_all, reconcile, world_poses,
};
use crate::portable;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Shared by every user of a project folder, so a part is fitted once.
pub fn shared_source(root: &Path) -> Arc<FileFeatureSource> {
    static SOURCES: OnceLock<Mutex<HashMap<PathBuf, Arc<FileFeatureSource>>>> = OnceLock::new();
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    SOURCES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.clone())
        .or_insert_with(|| Arc::new(FileFeatureSource::new(&key)))
        .clone()
}

/// Digest of one placement record (what a requirement's result depends on).
pub fn record_digest(placement: &Placement) -> String {
    portable::bytes_hash(&serde_json::to_vec(placement).unwrap_or_default())
}

pub struct PlacementWorld {
    pub root: PathBuf,
    /// Project model files and their fingerprints.
    pub files: CurrentFiles,
    /// The records carried over the current files (in memory; what is
    /// stored may be older until `placements_changed` writes it).
    pub placements: Vec<Placement>,
    pub changes: Vec<Change>,
    /// World pose of each instance, or why it has none.
    pub poses: BTreeMap<String, std::result::Result<Pose, String>>,
    source: Arc<dyn FeatureSource + Send + Sync>,
}

impl std::fmt::Debug for PlacementWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlacementWorld")
            .field("root", &self.root)
            .field("placements", &self.placements.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for PlacementWorld {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && self.files == other.files
            && self
                .placements
                .iter()
                .map(record_digest)
                .eq(other.placements.iter().map(record_digest))
    }
}

impl PlacementWorld {
    /// Read the project folder's placements and files.
    pub fn load(root: &Path) -> Result<Self> {
        Self::load_with(root, shared_source(root))
    }

    pub fn load_with(root: &Path, source: Arc<dyn FeatureSource + Send + Sync>) -> Result<Self> {
        let stored = load_all(root)?;
        let mut files = current_files(root)?;
        // Code models are placed through their tessellations.
        files.extend(source.derived_files());
        Ok(Self::from_parts(root, files, stored, source))
    }

    /// Reconcile `stored` with `files` and pose every instance. Pure apart
    /// from reading geometry through `source`.
    pub fn from_parts(
        root: &Path,
        files: CurrentFiles,
        stored: Vec<Placement>,
        source: Arc<dyn FeatureSource + Send + Sync>,
    ) -> Self {
        let reconciled = reconcile(&stored, &files, source.as_ref());
        let poses = world_poses(&reconciled.placements, &files, source.as_ref());
        Self {
            root: root.to_path_buf(),
            files,
            placements: reconciled.placements,
            changes: reconciled.changes,
            poses,
            source,
        }
    }

    pub fn source(&self) -> &dyn FeatureSource {
        self.source.as_ref()
    }

    /// The geometry source this world reads through, to read the project
    /// again the same way (STEP tessellations included).
    pub fn shared(&self) -> Arc<dyn FeatureSource + Send + Sync> {
        self.source.clone()
    }

    pub fn find(&self, instance: &str) -> Option<&Placement> {
        self.placements.iter().find(|p| p.instance == instance)
    }

    pub fn digest(&self, instance: &str) -> Option<String> {
        self.find(instance).map(record_digest)
    }

    /// The placed instances of a model file, in placement id order. A
    /// record belongs to the file at the path it last saw it at, which
    /// reconciliation keeps current across moves and renames (a record whose
    /// file was deleted keeps its old path and stays dormant there).
    pub fn instances_of(&self, entry: &str) -> Vec<&Placement> {
        self.placements
            .iter()
            .filter(|p| p.part.last_path == entry)
            .collect()
    }

    pub fn pose(&self, instance: &str) -> std::result::Result<Pose, String> {
        match self.poses.get(instance) {
            Some(r) => r.clone(),
            None => Err(format!("{instance} is not placed")),
        }
    }

    /// Why an instance cannot be used, from its status.
    pub fn problem(&self, placement: &Placement) -> Option<String> {
        match &placement.status {
            Status::Ok => None,
            Status::NeedsReview { reason } => Some(format!(
                "placement {} ({}) needs review: {reason}",
                placement.instance, placement.part.last_path
            )),
            Status::Dormant { reason } => Some(format!(
                "placement {} ({}) is dormant: {reason}",
                placement.instance, placement.part.last_path
            )),
        }
    }

    /// Every instance connected to `instance` through partners (either
    /// way): its assembly. Includes `instance` itself.
    pub fn component_of(&self, instance: &str) -> BTreeSet<String> {
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for p in &self.placements {
            for q in p.partners() {
                edges.entry(&p.instance).or_default().push(&q.instance);
                edges.entry(&q.instance).or_default().push(&p.instance);
            }
        }
        let mut seen = BTreeSet::new();
        let mut queue = vec![instance];
        while let Some(i) = queue.pop() {
            if !seen.insert(i.to_string()) {
                continue;
            }
            queue.extend(edges.get(i).into_iter().flatten().copied());
        }
        seen
    }

    /// Instances that name `instance` as a partner.
    pub fn dependents_of(&self, instance: &str) -> Vec<&Placement> {
        self.placements
            .iter()
            .filter(|p| p.partners().iter().any(|q| q.instance == instance))
            .collect()
    }

    pub fn geometry(&self, placement: &Placement) -> Option<Arc<PartGeometry>> {
        self.source
            .geometry(&placement.part.last_path, &placement.part.fingerprint)
    }
}
