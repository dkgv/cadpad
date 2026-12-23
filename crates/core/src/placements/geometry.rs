//! Derived geometry of a part file: mesh, fitted features and their
//! signatures, found by content fingerprint.
//!
//! Derived data is NOT stored in `.cadpad`. [`FeatureSource`] is the seam
//! the app plugs a cache into; [`FileFeatureSource`] reads files and keeps an
//! in-memory cache keyed by fingerprint (a fingerprint names exact bytes, so
//! an entry never goes stale and a moved file reuses it). The crate's disk
//! cache is owned by `Core` and collected by `cache.rs`; wiring this into it
//! is left to the step that wires placements into the app.
use super::signature::{FeatureSignature, PartFrame, signature};
use crate::mates::fit::{FitOptions, fit_features};
use crate::mates::types::{Feature, Mesh};
use crate::{Result, portable};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A part's mesh in its own file frame, with fitted features and their
/// signatures (`signatures[i]` belongs to `features[i]`).
#[derive(Clone, Debug)]
pub struct PartGeometry {
    pub mesh: Mesh,
    pub features: Vec<Feature>,
    pub signatures: Vec<FeatureSignature>,
    /// Optional stable anchor names per fitted feature (`face_names[i]` belongs
    /// to `features[i]`), e.g. `explicit:<part>:<name>` or `history:<part>:<name>`
    /// for code models. Empty for STL/STEP files.
    pub face_names: Vec<Vec<String>>,
}

impl PartGeometry {
    pub fn new(mesh: Mesh, features: Vec<Feature>) -> Self {
        let frame = PartFrame::of(&mesh);
        let signatures = features
            .iter()
            .map(|f| signature(&mesh, f, &frame))
            .collect();
        let face_names = vec![Vec::new(); features.len()];
        Self {
            mesh,
            features,
            signatures,
            face_names,
        }
    }

    pub fn with_face_names(mut self, face_names: Vec<Vec<String>>) -> Self {
        self.face_names = face_names;
        self.face_names.resize_with(self.features.len(), Vec::new);
        self
    }

    pub fn fit(mesh: Mesh, options: &FitOptions) -> Self {
        let features = fit_features(&mesh, options);
        Self::new(mesh, features)
    }

    pub fn index_of(&self, feature_id: &str) -> Option<usize> {
        self.features.iter().position(|f| f.id == feature_id)
    }
}

/// Finds the geometry of the part whose bytes have `fingerprint`. `path` is
/// only a hint of where to read it from. `None` when it cannot be produced
/// (unreadable, not a mesh, bytes no longer match the fingerprint).
pub trait FeatureSource {
    fn geometry(&self, path: &str, fingerprint: &str) -> Option<Arc<PartGeometry>>;

    /// Mesh size for deciding which part stays fixed, without fitting faces.
    fn diagonal_mm(&self, path: &str, fingerprint: &str) -> Option<f64> {
        self.geometry(path, fingerprint)
            .map(|geometry| PartFrame::of(&geometry.mesh).diagonal)
    }

    /// Placeable models that are not files: code models (see [`code_key`])
    /// with the fingerprint of their latest tessellation. Merged into the
    /// project's files wherever placements are reconciled.
    fn derived_files(&self) -> super::CurrentFiles {
        super::CurrentFiles::new()
    }
}

/// The placement path of a code model: its entry file and builder
/// (`parts/frame.py#slab5`). A code model is placed like a STEP file,
/// through a tessellation of everything its builder publishes, in the
/// builder's own frame; its fingerprint is the hash of that tessellation,
/// so it changes exactly when the built geometry does.
pub fn code_key(entry: &str, builder: &str) -> String {
    format!("{entry}#{builder}")
}

/// `(entry, builder)` of a code model's placement path.
pub fn split_code_key(path: &str) -> Option<(&str, &str)> {
    let (entry, builder) = path.rsplit_once('#')?;
    (entry.to_ascii_lowercase().ends_with(".py") && !builder.is_empty() && builder != "$file")
        .then_some((entry, builder))
}

/// The tessellation of a code model as last built: the fingerprint of the
/// project's inputs on disk it was built from (sources, parameters, assets)
/// and the fingerprint of its STL.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DerivedModel {
    pub sources: String,
    pub fingerprint: String,
}

/// Whether a project path is a STEP file (placed through its tessellation).
pub fn is_step_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".step") || lower.ends_with(".stp")
}

/// Where the tessellation of the STEP file with `fingerprint` is kept: a
/// binary STL of the whole file in its own frame, millimetres. Derived data,
/// keyed by the STEP file's content, so it never goes stale.
pub fn tessellation_path(directory: &Path, fingerprint: &str) -> PathBuf {
    directory.join(format!("{fingerprint}.stl"))
}

/// Optional sidecar file next to a code model's tessellation that records
/// explicit (`features=`) and history names mapped by geometric probe.
pub fn tessellation_names_path(directory: &Path, fingerprint: &str) -> PathBuf {
    directory.join(format!("{fingerprint}.names.json"))
}

/// One named BRep face recorded when tessellating a code model, matched back
/// to fitted faces when [`PartGeometry`] is loaded.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct NamedFaceAnchor {
    pub names: Vec<String>,
    pub point: [f64; 3],
    pub normal: Option<[f64; 3]>,
    pub radius: Option<f64>,
    pub planar: bool,
}

/// Reads STL files below a project directory, fits them, caches by
/// fingerprint. A STEP file is read through its tessellation (see
/// [`tessellation_path`]) once one is available in the directory set by
/// [`FileFeatureSource::use_tessellations`]; until then it has no geometry.
pub struct FileFeatureSource {
    root: PathBuf,
    options: FitOptions,
    cache: Mutex<HashMap<String, Option<Arc<PartGeometry>>>>,
    tessellations: Mutex<Option<PathBuf>>,
    /// Code models' latest tessellations, by placement path; kept next to
    /// the tessellations (one index per project folder) so a restart finds
    /// them.
    derived: Mutex<Option<BTreeMap<String, DerivedModel>>>,
}

impl FileFeatureSource {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            options: FitOptions::default(),
            cache: Mutex::new(HashMap::new()),
            tessellations: Mutex::new(None),
            derived: Mutex::new(None),
        }
    }

    fn tessellation_dir(&self) -> Option<PathBuf> {
        self.tessellations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Where this project folder's code-model index is kept.
    fn derived_index(&self) -> Option<PathBuf> {
        let directory = self.tessellation_dir()?;
        let key = portable::bytes_hash(self.root.to_string_lossy().as_bytes());
        Some(directory.join("code").join(format!("{}.json", &key[..32])))
    }

    fn with_derived<T>(&self, f: impl FnOnce(&mut BTreeMap<String, DerivedModel>) -> T) -> T {
        let Some(path) = self.derived_index() else {
            // No tessellation folder yet: nothing derived can be read.
            return f(&mut BTreeMap::new());
        };
        let mut derived = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let index = derived.get_or_insert_with(|| {
            std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        f(index)
    }

    /// The latest tessellation of a code model, if any.
    pub fn derived(&self, key: &str) -> Option<DerivedModel> {
        self.with_derived(|index| index.get(key).cloned())
    }

    /// Record a code model's new tessellation (already written under its
    /// fingerprint) and save the index.
    pub fn record_derived(&self, key: &str, model: DerivedModel) -> Result<()> {
        let snapshot = self.with_derived(|index| {
            index.insert(key.to_string(), model);
            index.clone()
        });
        let Some(path) = self.derived_index() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let partial = path.with_extension(format!("{}.partial", uuid::Uuid::new_v4().simple()));
        std::fs::write(&partial, serde_json::to_vec_pretty(&snapshot)?)?;
        crate::platform::rename(&partial, &path)?;
        Ok(())
    }

    /// The directory STEP tessellations are read from.
    pub fn use_tessellations(&self, directory: PathBuf) {
        *self.tessellations.lock().unwrap_or_else(|e| e.into_inner()) = Some(directory);
    }

    /// The bytes of the STL that stands for the file: the file itself, or a
    /// STEP file's tessellation. `None` when the file no longer has
    /// `fingerprint` or a STEP file has not been tessellated yet.
    pub fn mesh_bytes(&self, path: &str, fingerprint: &str) -> Result<Option<Vec<u8>>> {
        if split_code_key(path).is_some() {
            // A code model is its tessellation, found by content.
            let Some(directory) = self.tessellation_dir() else {
                return Ok(None);
            };
            return match std::fs::read(tessellation_path(&directory, fingerprint)) {
                Ok(stl) if portable::bytes_hash(&stl) == fingerprint => Ok(Some(stl)),
                Ok(_) => Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            };
        }
        let file = portable::checked_path(&self.root, path)?;
        let bytes = portable::read_bounded(&file, portable::ASSET_LIMIT)?;
        if portable::bytes_hash(&bytes) != fingerprint {
            return Ok(None);
        }
        if !is_step_path(path) {
            return Ok(Some(bytes));
        }
        let Some(directory) = self
            .tessellations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Ok(None);
        };
        match std::fs::read(tessellation_path(&directory, fingerprint)) {
            Ok(stl) => Ok(Some(stl)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn load(&self, path: &str, fingerprint: &str) -> Result<Option<PartGeometry>> {
        let Some(bytes) = self.mesh_bytes(path, fingerprint)? else {
            return Ok(None);
        };
        let mut corners: Vec<[f32; 3]> = Vec::new();
        if portable::visit_stl(&bytes, |v| {
            corners.push([v[0] as f32, v[1] as f32, v[2] as f32]);
            Ok(())
        })
        .is_err()
        {
            return Ok(None);
        }
        let soup: Vec<[[f32; 3]; 3]> = corners
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let mut geometry = PartGeometry::fit(Mesh::from_soup(&soup), &self.options);
        if split_code_key(path).is_some()
            && let Some(directory) = self.tessellation_dir()
            && let Ok(raw) = std::fs::read(tessellation_names_path(&directory, fingerprint))
            && let Ok(anchors) = serde_json::from_slice::<Vec<NamedFaceAnchor>>(&raw)
        {
            attach_named_anchors(&mut geometry, &anchors);
        }
        Ok(Some(geometry))
    }
}

/// Attach code-model `features=` and history names from sidecar probes to
/// matching fitted faces in `geometry`.
fn attach_named_anchors(geometry: &mut PartGeometry, anchors: &[NamedFaceAnchor]) {
    use crate::requirements::placed::faces::{FaceProbe, faces_at};
    use glam::DVec3;
    for anchor in anchors {
        if anchor.names.is_empty() {
            continue;
        }
        let probe = FaceProbe {
            point: DVec3::from_array(anchor.point),
            normal: anchor.normal.map(DVec3::from_array),
            radius: anchor.radius,
            planar: anchor.planar,
        };
        let (hits, _) = faces_at(geometry, &probe);
        if let [idx] = hits.as_slice()
            && let Some(slot) = geometry.face_names.get_mut(*idx)
        {
            for name in &anchor.names {
                if !slot.contains(name) {
                    slot.push(name.clone());
                }
            }
            slot.sort();
        }
    }
}

impl FeatureSource for FileFeatureSource {
    fn derived_files(&self) -> super::CurrentFiles {
        self.with_derived(|index| {
            index
                .iter()
                .map(|(key, model)| (key.clone(), model.fingerprint.clone()))
                .collect()
        })
    }

    fn diagonal_mm(&self, path: &str, fingerprint: &str) -> Option<f64> {
        let bytes = self.mesh_bytes(path, fingerprint).ok()??;
        let bounds = portable::summarize_stl(&bytes).ok()?;
        // The fitted mesh uses f32 STL coordinates even for ASCII files.
        let min = glam::DVec3::from_array(bounds.min.map(|n| f64::from(n as f32)));
        let max = glam::DVec3::from_array(bounds.max.map(|n| f64::from(n as f32)));
        Some((max - min).length())
    }

    fn geometry(&self, path: &str, fingerprint: &str) -> Option<Arc<PartGeometry>> {
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(fingerprint)
        {
            return hit.clone();
        }
        let loaded = self.load(path, fingerprint).ok().flatten().map(Arc::new);
        // Only successes are cached: a file that could not be read now may be
        // restored later.
        if loaded.is_some() {
            self.cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(fingerprint.to_string(), loaded.clone());
        }
        loaded
    }
}
