//! Keeping requirements in step with placements when files change on disk.
//!
//! Staleness itself is automatic: the plan of a requirement carries the
//! digest of every placement record it depends on (`Requires::placements`),
//! so a stored result whose placements changed no longer matches the plan
//! hash and shows as stale. What this module adds is the write side: after a
//! model file changed outside the app, [`placements_changed`] carries the
//! stored placements over the change (`reconcile_project`, which writes only
//! the records that changed) and says which requirements depend on them.
use super::resolve::instances_of_requirement;
use super::world::{PlacementWorld, shared_source};
use crate::Result;
use crate::placements::{Change, reconcile_project};
use crate::requirements::ir::Requirement;
use std::collections::BTreeSet;
use std::path::Path;

/// What a reconcile of the project changed.
#[derive(Clone, Debug, Default)]
pub struct PlacementSync {
    pub changes: Vec<Change>,
    /// Instances whose records changed or whose assembly contains one.
    pub instances: BTreeSet<String>,
    /// Ids of the requirements that depend on those instances.
    pub requirements: Vec<String>,
}

/// Reconcile the project's placements with its files now, write the records
/// that changed, and return the requirements affected. `requirements` is the
/// project's catalog as `(id, requirement)` (drafts and approved IRs alike);
/// pass an empty slice when only the write is wanted.
///
/// Call it from `Core::scan_external_changes` after the files were read, and
/// whenever a model file was saved or replaced.
pub fn placements_changed(
    directory: &Path,
    requirements: &[(String, Requirement)],
) -> Result<PlacementSync> {
    // Core points this shared source at the STEP tessellations first.
    let source = shared_source(directory);
    let reconciled = reconcile_project(directory, source.as_ref())?;
    if reconciled.changes.is_empty() {
        return Ok(PlacementSync::default());
    }
    let world = PlacementWorld::load_with(directory, source)?;
    let mut instances = BTreeSet::new();
    for change in &reconciled.changes {
        instances.extend(world.component_of(&change.instance));
    }
    let mut affected = Vec::new();
    for (id, req) in requirements {
        let used = instances_of_requirement(req, &world);
        if used.iter().any(|i| instances.contains(i)) {
            affected.push(id.clone());
        }
    }
    // A requirement that names an instance that no longer resolves is
    // affected too: it has to show the placement's reason.
    Ok(PlacementSync {
        changes: reconciled.changes,
        instances,
        requirements: affected,
    })
}
