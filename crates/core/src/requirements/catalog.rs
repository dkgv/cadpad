//! The project requirement catalog: compiled requirements and the project
//! settings record, stored once per project on the workspace model views
//! branch from (standalone workspaces store their own). One compare-and-swap
//! fingerprint covers the whole catalog, and Save/Open write it as a single
//! `.cadpad/requirements.json`.
use crate::{Core, Error, Result, portable};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// File name of the catalog. Saves write it under `.cadpad`, next to the
/// other Cadpad files, not beside the user's models.
pub const FILE: &str = "requirements.json";
pub(crate) type Catalog = BTreeMap<String, Saved>;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUIREMENT", message)
}

/// One entry of the project catalog.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum Saved {
    Requirement(Box<crate::requirements::storage::RequirementEntry>),
    ProjectSettings(crate::requirements::settings::ProjectSettingsRecord),
}
/// Error code of a run result refused because a measured model was rebuilt
/// during the run.
pub(crate) const MODEL_CHANGED: &str = "MODEL_CHANGED";

impl Saved {
    pub fn requirement(&self) -> Option<&crate::requirements::storage::RequirementEntry> {
        match self {
            Saved::Requirement(entry) => Some(entry),
            Saved::ProjectSettings(_) => None,
        }
    }
}

/// Reads a catalog, dropping entries of the retired motion-test feature
/// (a `definition` without `kind`) instead of failing the whole catalog.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Catalog, D::Error> {
    let raw = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    let mut catalog = Catalog::new();
    for (id, value) in raw {
        if value.get("definition").is_some() && value.get("kind").is_none() {
            continue;
        }
        let saved = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        catalog.insert(id, saved);
    }
    Ok(catalog)
}
fn decode(bytes: &[u8]) -> Result<Catalog> {
    Ok(deserialize(&mut serde_json::Deserializer::from_slice(
        bytes,
    ))?)
}

pub(crate) fn fingerprint<T: Serialize>(value: &T) -> Result<String> {
    Ok(portable::bytes_hash(&serde_json::to_vec(value)?))
}
/// Digest a project manifest records for this catalog; None when empty.
pub(crate) fn catalog_fingerprint(catalog: &Catalog) -> Result<Option<String>> {
    if catalog.is_empty() {
        Ok(None)
    } else {
        Ok(Some(fingerprint(catalog)?))
    }
}
pub(crate) fn encode(catalog: &Catalog) -> Result<Vec<u8>> {
    crate::requirements::storage::check_count(catalog)?;
    if catalog
        .values()
        .filter(|saved| matches!(saved, Saved::ProjectSettings(_)))
        .count()
        > 1
    {
        return Err(invalid("At most one project settings record"));
    }
    for (id, saved) in catalog {
        match saved {
            Saved::Requirement(entry) => entry.validate(id)?,
            Saved::ProjectSettings(settings) => {
                if !id.starts_with(crate::requirements::settings::CATALOG_SETTINGS_PREFIX) {
                    return Err(invalid("Invalid project settings catalog key"));
                }
                settings
                    .project_settings
                    .validate()
                    .into_iter()
                    .next()
                    .map_or(Ok(()), |d| {
                        Err(invalid(format!("Invalid project settings: {}", d.message)))
                    })?
            }
        }
    }
    let bytes = serde_json::to_vec(catalog)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid(
            "Requirements exceed 8 MiB; delete one or shorten traces",
        ));
    }
    Ok(bytes)
}

/// Where a project manifest says its catalog is.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Stored<'a> {
    /// `.cadpad/requirements.json`, with this digest. Older saves left the
    /// same file beside `project.json`; that copy is still read.
    Current(&'a str),
    /// Projects saved before the catalog moved: `motion-tests/{digest}.json`.
    Legacy(&'a str),
}
impl<'a> Stored<'a> {
    pub(crate) fn of(manifest: &'a portable::Manifest) -> Option<Self> {
        manifest
            .requirements
            .as_deref()
            .map(Stored::Current)
            .or(manifest.legacy_motion_tests.as_deref().map(Stored::Legacy))
    }
}
/// `.cadpad/<relative>` when a save has already moved the catalog there,
/// otherwise the copy beside the manifest.
fn catalog_file(metadata: &Path, relative: &str) -> Result<PathBuf> {
    let hidden = portable::checked_path(metadata, &format!(".cadpad/{relative}"))?;
    if hidden.is_file() {
        Ok(hidden)
    } else {
        portable::checked_path(metadata, relative)
    }
}

/// Reads the catalog a manifest points to and checks its digest.
pub(crate) fn load(metadata: &Path, stored: Option<Stored<'_>>) -> Result<Catalog> {
    let Some(stored) = stored else {
        return Ok(BTreeMap::new());
    };
    let (digest, path) = match stored {
        Stored::Current(digest) => (digest, FILE.to_owned()),
        Stored::Legacy(digest) => (digest, format!("motion-tests/{digest}.json")),
    };
    if !portable::valid_hash(digest) {
        return Err(invalid("Invalid requirements digest"));
    }
    let bytes = portable::read_bounded(&catalog_file(metadata, &path)?, MAX_BYTES)?;
    if portable::bytes_hash(&bytes) != digest {
        return Err(invalid(
            "Requirements file does not match its recorded digest",
        ));
    }
    let mut catalog = decode(&bytes)?;
    // Imported outcomes remain historical. A fresh CAD build/run is necessary
    // before replay; do not trust imported poses or an asserted pass status.
    for saved in catalog.values_mut() {
        if let Saved::Requirement(entry) = saved {
            entry.mark_imported();
        }
    }
    encode(&catalog)?;
    Ok(catalog)
}

/// A design workspace as seen by the requirements catalog. Model views of a
/// project share the project's catalog; standalone workspaces own their own.
#[derive(Clone)]
pub(crate) struct View {
    pub(crate) id: String,
    /// Workspace that stores the requirement catalog.
    pub(crate) owner: String,
    /// Copy of the catalog left in a model view by earlier versions.
    legacy: Catalog,
}
impl Core {
    pub(crate) async fn requirement_revision(
        &self,
        workspace_id: &str,
        revision_id: &str,
    ) -> Result<crate::Revision> {
        let _memory = self.pin_workspace(workspace_id).await?;
        let all = self.workspace(workspace_id).await?;
        let ws = all
            .get(workspace_id)
            .ok_or_else(|| invalid("Unknown workspace"))?;
        Ok((*ws.stored.revisions.load(revision_id).await?).clone())
    }

    /// Requirements are stored once per project, on the workspace that model
    /// views branch from. Standalone workspaces store their own.
    pub(crate) async fn requirement_owner(&self, workspace_id: &str) -> Result<String> {
        let parent = {
            let all = self.workspace_metadata(workspace_id).await?;
            all[workspace_id].stored.model_parent.clone()
        };
        Ok(match parent {
            Some(parent) if self.has_workspace(&parent).await => parent,
            _ => workspace_id.to_owned(),
        })
    }
    pub(crate) async fn requirement_view(&self, workspace_id: &str) -> Result<View> {
        let owner = self.requirement_owner(workspace_id).await?;
        let all = self.workspace(workspace_id).await?;
        let ws = all
            .get(workspace_id)
            .ok_or_else(|| invalid("Unknown workspace"))?;
        Ok(View {
            id: workspace_id.to_owned(),
            owner,
            legacy: ws.stored.requirements.clone(),
        })
    }
    /// Earlier versions copied the project catalog into every model view and
    /// edited that copy. Fold such copies into the project once.
    async fn adopt_view_requirements(&self, view: &View, actor: &str) -> Result<()> {
        if view.owner == view.id || view.legacy.is_empty() {
            return Ok(());
        }
        {
            let mut all = self.workspace(&view.owner).await?;
            let ws = all
                .get_mut(&view.owner)
                .ok_or_else(|| invalid("Unknown project workspace"))?;
            let mut next = ws.stored.requirements.clone();
            for (id, saved) in &view.legacy {
                next.entry(id.clone()).or_insert_with(|| saved.clone());
            }
            if next.len() != ws.stored.requirements.len() {
                // Over capacity: keep the view copy so nothing is silently lost.
                if encode(&next).is_err() {
                    return Ok(());
                }
                let mut stored = ws.stored.clone();
                stored.requirements = next;
                self.persist(&stored).await?;
                ws.stored = stored;
                let _ = self.activity.send(crate::events::Activity {
                    workspace_id: view.owner.clone(),
                    kind: "requirements_changed".into(),
                    job: None,
                    actor: Some(actor.into()),
                    tool: Some("save_requirement_draft".into()),
                });
            }
        }
        let mut all = self.workspace(&view.id).await?;
        if let Some(ws) = all.get_mut(&view.id)
            && !ws.stored.requirements.is_empty()
        {
            let mut stored = ws.stored.clone();
            stored.requirements.clear();
            self.persist(&stored).await?;
            ws.stored = stored;
        }
        Ok(())
    }
    /// For a model view: the project's catalog and saved-folder binding, which
    /// saving and unsaved-change tracking use instead of the view's own.
    pub(crate) async fn project_requirements(
        &self,
        workspace_id: &str,
    ) -> Result<Option<(Catalog, Option<portable::Binding>)>> {
        let owner = self.requirement_owner(workspace_id).await?;
        if owner == workspace_id {
            return Ok(None);
        }
        let legacy = {
            let all = self.workspace(workspace_id).await?;
            all.get(workspace_id)
                .is_some_and(|ws| !ws.stored.requirements.is_empty())
        };
        if legacy {
            let view = self.requirement_view(workspace_id).await?;
            self.adopt_view_requirements(&view, "local-user").await?;
        }
        let all = self.workspace(&owner).await?;
        let ws = all
            .get(&owner)
            .ok_or_else(|| invalid("Unknown project workspace"))?;
        Ok(Some((
            ws.stored.requirements.clone(),
            ws.stored.project.clone(),
        )))
    }
    /// After a model view saved into the project folder, record the written
    /// catalog on the project's binding: the one record every view checks.
    pub(crate) async fn note_project_requirements_saved(
        &self,
        workspace_id: &str,
        saved: &portable::Binding,
    ) -> Result<()> {
        let owner = self.requirement_owner(workspace_id).await?;
        if owner == workspace_id {
            return Ok(());
        }
        let mut all = self.workspace(&owner).await?;
        let Some(ws) = all.get_mut(&owner) else {
            return Ok(());
        };
        let Some(binding) = ws.stored.project.as_ref() else {
            return Ok(());
        };
        if binding.directory != saved.directory
            || (binding.requirements == saved.requirements
                && binding.requirements_fingerprint == saved.requirements_fingerprint)
        {
            return Ok(());
        }
        let mut stored = ws.stored.clone();
        let binding = stored.project.as_mut().unwrap();
        binding.requirements = saved.requirements.clone();
        binding.requirements_fingerprint = saved.requirements_fingerprint.clone();
        self.persist(&stored).await?;
        ws.stored = stored;
        Ok(())
    }
    async fn catalog(&self, owner: &str) -> Result<Catalog> {
        let all = self.workspace(owner).await?;
        Ok(all
            .get(owner)
            .ok_or_else(|| invalid("Unknown workspace"))?
            .stored
            .requirements
            .clone())
    }

    /// Owner workspace and current catalog, for requirement operations
    /// (compiled requirements, `requirements::storage`).
    pub(crate) async fn requirement_catalog(
        &self,
        actor: &str,
        workspace_id: &str,
    ) -> Result<(String, Catalog)> {
        let addressed = self.requirement_view(workspace_id).await?;
        self.adopt_view_requirements(&addressed, actor).await?;
        let catalog = self.catalog(&addressed.owner).await?;
        Ok((addressed.owner, catalog))
    }
    /// Replace the owner's catalog if it still has the `expected` fingerprint.
    /// A run's result is refused with [`MODEL_CHANGED`] when a model it
    /// measured was rebuilt meanwhile: the run is then repeated on the
    /// current models (`run_requirement_inner`).
    pub(crate) async fn commit_requirement_catalog(
        &self,
        actor: &str,
        owner: &str,
        workspace_id: &str,
        expected: &str,
        next: &Catalog,
        run: Option<crate::requirements::run::ResultGuard<'_>>,
    ) -> Result<()> {
        encode(next)?;
        let mut workspaces = self.workspace(owner).await?;
        self.ensure_actor_active(actor)?;
        if let Some(run) = run {
            if *run.cancel.borrow() {
                return Err(Error::domain("CANCELLED", "Requirement run cancelled"));
            }
            if run.views.values().any(|view| {
                workspaces
                    .get(&view.workspace)
                    .is_none_or(|ws| ws.stored.current != view.revision)
            }) {
                return Err(Error::domain(
                    MODEL_CHANGED,
                    "The model changed before the result could be saved",
                ));
            }
        }
        let ws = workspaces
            .get_mut(owner)
            .ok_or_else(|| invalid("Unknown workspace"))?;
        if fingerprint(&ws.stored.requirements)? != expected {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Requirements changed; list and review before retrying",
            ));
        }
        let mut stored = ws.stored.clone();
        stored.requirements = next.clone();
        self.persist(&stored).await?;
        ws.stored = stored;
        drop(workspaces);
        for workspace_id in std::collections::BTreeSet::from([owner, workspace_id]) {
            let _ = self.activity.send(crate::events::Activity {
                workspace_id: workspace_id.to_owned(),
                kind: "requirements_changed".into(),
                job: None,
                actor: Some(actor.into()),
                tool: Some("save_requirement_draft".into()),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_motion_test_entries_are_dropped_on_read() {
        let bytes = br#"{"old":{"definition":{"name":"x"},"last_run":null}}"#;
        assert!(decode(bytes).unwrap().is_empty());
    }
}
