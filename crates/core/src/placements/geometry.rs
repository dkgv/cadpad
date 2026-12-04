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
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A part's mesh in its own file frame, with fitted features and their
/// signatures (`signatures[i]` belongs to `features[i]`).
#[derive(Clone, Debug)]
pub struct PartGeometry {
    pub mesh: Mesh,
    pub features: Vec<Feature>,
    pub signatures: Vec<FeatureSignature>,
}

impl PartGeometry {
    pub fn new(mesh: Mesh, features: Vec<Feature>) -> Self {
        let frame = PartFrame::of(&mesh);
        let signatures = features
            .iter()
            .map(|f| signature(&mesh, f, &frame))
            .collect();
        Self {
            mesh,
            features,
            signatures,
        }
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

/// Reads STL files below a project directory, fits them, caches by
/// fingerprint. A STEP file is read through its tessellation (see
/// [`tessellation_path`]) once one is available in the directory set by
/// [`FileFeatureSource::use_tessellations`]; until then it has no geometry.
pub struct FileFeatureSource {
    root: PathBuf,
    options: FitOptions,
    cache: Mutex<HashMap<String, Option<Arc<PartGeometry>>>>,
    tessellations: Mutex<Option<PathBuf>>,
}

impl FileFeatureSource {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            options: FitOptions::default(),
            cache: Mutex::new(HashMap::new()),
            tessellations: Mutex::new(None),
        }
    }

    /// The directory STEP tessellations are read from.
    pub fn use_tessellations(&self, directory: PathBuf) {
        *self
            .tessellations
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(directory);
    }

    /// The bytes of the STL that stands for the file: the file itself, or a
    /// STEP file's tessellation. `None` when the file no longer has
    /// `fingerprint` or a STEP file has not been tessellated yet.
    pub fn mesh_bytes(&self, path: &str, fingerprint: &str) -> Result<Option<Vec<u8>>> {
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
        Ok(Some(PartGeometry::fit(
            Mesh::from_soup(&soup),
            &self.options,
        )))
    }
}

impl FeatureSource for FileFeatureSource {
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
