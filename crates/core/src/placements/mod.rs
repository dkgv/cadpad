//! Project-level placements: which copy of which part is mated to which
//! other placed copies, stored one file per placement under
//! `.cadpad/placements/` and kept current automatically as model files are
//! edited, renamed, moved or deleted. See [`reconcile`] for the rules and
//! [`signature`] for how features are found again after a re-export.
//!
//! Nothing here is identified by a name: instances have random ids, parts
//! are their files' fingerprints, features are content signatures.
pub mod assembly;
pub mod geometry;
pub mod hint;
pub mod identity;
pub mod reconcile;
pub mod signature;
pub mod store;
#[cfg(test)]
mod tests;
pub mod types;

pub use geometry::{
    DerivedModel, FeatureSource, FileFeatureSource, NamedFaceAnchor, PartGeometry, code_key,
    is_step_path, split_code_key, tessellation_names_path, tessellation_path,
};
pub use hint::{PoseHint, context_of};
pub use reconcile::{Change, ChangeKind, CurrentFiles, Reconciled, reconcile, world_poses};
pub use store::{current_files, load_all, reconcile_project, remove, save};
pub use types::*;
