//! Where a linked part of an assembly is defined, so an edit goes to the
//! component's own file. Computed beside the plan: the document, the plan and
//! their digests and cache keys are untouched. Anything not known is left out.
use super::doc::{Document, PartLink};
use crate::{Core, Error, Inputs, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The file and part that define a linked part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComponentSource {
    /// Project-relative path of the `.cadpad` file that defines the part.
    pub path: String,
    /// Part ID inside that file.
    pub part: String,
    /// Feature in that file that made the selected face or edge, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature: Option<String>,
}

/// Same nesting bound as the assembly compiler.
const MAX_FILES: usize = 16;

/// Linked documents, parsed once however many parts come from them.
#[derive(Default)]
struct Documents(BTreeMap<String, Option<Document>>);

impl Documents {
    fn get(&mut self, path: &str, files: &BTreeMap<String, String>) -> Option<&Document> {
        self.0
            .entry(path.to_owned())
            .or_insert_with(|| {
                files
                    .get(path)
                    .and_then(|text| Document::parse(text.as_bytes()).ok())
            })
            .as_ref()
    }

    /// `visited` collects every file on the link chain to the definition.
    fn definition(
        &mut self,
        document: &Document,
        entry: &str,
        files: &BTreeMap<String, String>,
        plan_part: &str,
        visited: &mut BTreeSet<String>,
    ) -> Option<(String, String)> {
        visited.insert(entry.to_owned());
        let mut path = entry.to_owned();
        let mut id = plan_part.to_owned();
        loop {
            let current = if path == entry {
                document
            } else {
                self.get(&path, files)?
            };
            let (next_path, next_id) = match current.parts.iter().find(|part| part.id == id) {
                Some(part) => match &part.link {
                    None => return Some((path, id)),
                    Some(PartLink {
                        path: next,
                        part: Some(selected),
                        ..
                    }) => (next.clone(), selected.clone()),
                    // A whole-file link is a group of parts, not a part.
                    Some(_) => return None,
                },
                // Parts of a whole-file link are planned as `<link part>/<part>`;
                // document IDs cannot contain `/`.
                None => {
                    let (alias, rest) = id.split_once('/')?;
                    let link = current
                        .parts
                        .iter()
                        .find(|part| part.id == alias)?
                        .link
                        .as_ref()?;
                    if link.part.is_some() {
                        return None;
                    }
                    (link.path.clone(), rest.to_owned())
                }
            };
            if !visited.insert(next_path.clone()) || visited.len() > MAX_FILES {
                return None;
            }
            path = next_path;
            id = next_id;
        }
    }
}

/// The file and part ID that define `plan_part` of the plan compiled from
/// `document` at `entry`. `None` for a missing file, a cycle or an unknown ID.
pub fn part_definition(
    document: &Document,
    entry: &str,
    inputs: &Inputs,
    plan_part: &str,
) -> Option<(String, String)> {
    Documents::default().definition(
        document,
        entry,
        &inputs.files,
        plan_part,
        &mut BTreeSet::new(),
    )
}

/// Every one of `plan_parts` that is defined in a file other than `entry`.
pub fn component_sources<'a>(
    document: &Document,
    entry: &str,
    inputs: &Inputs,
    plan_parts: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, ComponentSource> {
    let mut documents = Documents::default();
    plan_parts
        .into_iter()
        .filter_map(|id| {
            let (path, part) =
                documents.definition(document, entry, &inputs.files, id, &mut BTreeSet::new())?;
            (path != entry).then(|| {
                (
                    id.to_owned(),
                    ComponentSource {
                        path,
                        part,
                        feature: None,
                    },
                )
            })
        })
        .collect()
}

/// Most files a `used_by` reply names.
pub const MAX_USERS: usize = 20;

/// Another `.cadpad` file that depends on an edited one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsedByFile {
    /// Project-relative path of the dependent file.
    pub path: String,
    /// It links the edited file itself, not only through another file.
    pub direct: bool,
    /// A digest or revision pin on the way to the edited file means a change to
    /// that file stops this one building until relinked.
    pub pinned: bool,
    /// Such a pin does not match the edited content now.
    pub pin_breaks: bool,
}

/// The other files an edit to a component affects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsedBy {
    /// Sorted by path, at most 20.
    pub files: Vec<UsedByFile>,
    /// Number of dependent files, including any left out of `files`.
    pub total: usize,
    /// Present when a pin is involved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl UsedBy {
    /// Bound a full list for a reply. `None` when nothing uses the file.
    pub fn summarize(mut files: Vec<UsedByFile>) -> Option<Self> {
        if files.is_empty() {
            return None;
        }
        let total = files.len();
        let note = if files.iter().any(|file| file.pin_breaks) {
            Some("Assemblies with pin_breaks stop building until they are relinked.")
        } else if files.iter().any(|file| file.pinned) {
            Some(
                "Changing this file breaks the pins of assemblies marked pinned; they stop building until relinked.",
            )
        } else {
            None
        };
        // A broken or pinned assembly must not be the one left out.
        files.sort_by_key(|file| (!file.pin_breaks, !file.pinned));
        files.truncate(MAX_USERS);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Some(Self {
            files,
            total,
            note: note.map(str::to_owned),
        })
    }
}

/// Every other `.cadpad` file of `files` that depends on `path`, directly or
/// through other links, sorted by path. `files` holds the edited content of
/// `path`; pins are checked against it exactly as the compiler does. Missing
/// and invalid files and link cycles are tolerated.
pub fn used_by(path: &str, files: &BTreeMap<String, String>) -> Vec<UsedByFile> {
    let mut documents = Documents::default();
    let native: Vec<&String> = files
        .keys()
        .filter(|file| super::project::is_native_path(file))
        .collect();
    for file in &native {
        documents.get(file, files);
    }
    let content = files.get(path);
    let document_digest = content
        .and_then(|text| Document::parse(text.as_bytes()).ok())
        .and_then(|document| document.digest().ok())
        .unwrap_or_default();
    let mut users = BTreeMap::<String, UsedByFile>::new();
    // Users only appear and flags only turn on, so this reaches a fixed point
    // even with cycles.
    loop {
        let mut changed = false;
        for &user in native.iter().filter(|user| user.as_str() != path) {
            let Some(links) = documents.get(user, files).map(|document| {
                document
                    .parts
                    .iter()
                    .filter_map(|part| part.link.clone())
                    .collect::<Vec<_>>()
            }) else {
                continue;
            };
            for link in links {
                let (pinned, pin_breaks) = if link.path == path {
                    // Which part an edit touches is not known from the file, so
                    // a link to any one part of the edited file counts.
                    let breaks = content.is_some_and(|text| {
                        super::project::digest_pin_mismatch(&link, text.as_bytes()).is_some()
                            || super::project::revision_pin_mismatch(
                                &link,
                                &document_digest,
                                text.as_bytes(),
                            )
                            .is_some()
                    });
                    (link.digest.is_some() || link.revision.is_some(), breaks)
                } else if let Some(through) = users.get(&link.path) {
                    let (pinned, breaks) = (through.pinned, through.pin_breaks);
                    // A pin below stops the linked file compiling, whichever
                    // part is used. Otherwise one part depends only on the
                    // files on its own link chain.
                    if !pinned
                        && !breaks
                        && let Some(part) = &link.part
                        && !documents.part_may_use(&link.path, part, path, files)
                    {
                        continue;
                    }
                    (pinned, breaks)
                } else {
                    continue;
                };
                let entry = users.entry(user.clone()).or_insert_with(|| {
                    changed = true;
                    UsedByFile {
                        path: user.clone(),
                        direct: false,
                        pinned: false,
                        pin_breaks: false,
                    }
                });
                let direct = entry.direct || link.path == path;
                let pinned = entry.pinned || pinned;
                let pin_breaks = entry.pin_breaks || pin_breaks;
                if (direct, pinned, pin_breaks) != (entry.direct, entry.pinned, entry.pin_breaks) {
                    (entry.direct, entry.pinned, entry.pin_breaks) = (direct, pinned, pin_breaks);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    users.into_values().collect()
}

impl Documents {
    /// Whether `part` of `file` may be built from `target`. Only a link chain
    /// that resolves without passing through it rules that out.
    fn part_may_use(
        &mut self,
        file: &str,
        part: &str,
        target: &str,
        files: &BTreeMap<String, String>,
    ) -> bool {
        let Some(document) = self.get(file, files).cloned() else {
            return true;
        };
        let mut visited = BTreeSet::new();
        self.definition(&document, file, files, part, &mut visited)
            .is_none()
            || visited.contains(target)
    }
}

/// The one feature of the component's document that the build records for
/// every entity in `entity_ids`. `published` is the built part.
fn component_feature(
    inputs: &Inputs,
    source: &ComponentSource,
    published: &Value,
    entity_ids: &[&str],
) -> Option<String> {
    if entity_ids.is_empty() {
        return None;
    }
    let roles = published["features"].as_object()?;
    let text = inputs.files.get(&source.path)?;
    let document = Document::parse(text.as_bytes()).ok()?;
    let compiled = super::project::compile_entry(&document, &source.path, inputs).ok()?;
    let planned = &compiled
        .plan
        .parts
        .iter()
        .find(|part| part.id == source.part)?
        .features;
    let mut found = BTreeSet::new();
    for entity in entity_ids {
        let mut owners = BTreeSet::new();
        for (key, ids) in roles {
            // Keys are `<feature>/<role>`; bare role aliases name no feature.
            let Some((built, _)) = key.split_once('/') else {
                continue;
            };
            if !ids
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == entity))
            {
                continue;
            }
            // A generated feature is edited through the feature that owns it.
            // An ID the plan does not have is internal to the kernel.
            let feature = planned.iter().find(|feature| feature.id == built)?;
            owners.insert(
                feature
                    .generated
                    .as_ref()
                    .map_or(&feature.id, |generated| &generated.owner_feature),
            );
        }
        if owners.len() != 1 {
            return None;
        }
        found.extend(owners);
    }
    let feature = found.pop_first()?;
    if !found.is_empty() {
        return None;
    }
    document
        .parts
        .iter()
        .find(|part| part.id == source.part)?
        .features
        .iter()
        .any(|candidate| &candidate.id == feature)
        .then(|| feature.clone())
}

/// What one actor changed in a component model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentChange {
    /// The component's model workspace.
    pub workspace: String,
    /// Project-relative path of the `.cadpad` file.
    pub path: String,
    /// Revision before the actor's first change.
    pub before: String,
    /// Revision after the actor's last change.
    pub after: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_by: Option<UsedBy>,
    /// The parameters and features that differ between the two revisions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summary: Vec<String>,
}

/// Most differences listed for one file; the rest are counted.
const MAX_SUMMARY: usize = 24;

/// Differences between two texts of one `.cadpad` document, by name: parameter
/// values first, then parts and features. Empty when either cannot be read.
fn summarize_change(before: &str, after: &str) -> Vec<String> {
    let (Ok(before), Ok(after)) = (
        serde_json::from_str::<Value>(before),
        serde_json::from_str::<Value>(after),
    ) else {
        return vec![];
    };
    let mut lines = vec![];
    let parameters = |document: &Value| {
        document["parameters"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, parameter)| (name.clone(), parameter.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let (old, new) = (parameters(&before), parameters(&after));
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let unit = |parameter: &Value| {
            parameter["unit"]
                .as_str()
                .map(|unit| format!(" {unit}"))
                .unwrap_or_default()
        };
        match (old.get(name), new.get(name)) {
            (Some(a), Some(b)) if a["value"] != b["value"] => lines.push(format!(
                "parameter {name} {} -> {}{}",
                a["value"],
                b["value"],
                unit(b)
            )),
            (Some(a), Some(b)) if a != b => lines.push(format!("parameter {name} limits or text")),
            (None, Some(b)) => {
                lines.push(format!(
                    "added parameter {name} = {}{}",
                    b["value"],
                    unit(b)
                ));
            }
            (Some(_), None) => lines.push(format!("removed parameter {name}")),
            _ => {}
        }
    }
    if before["materials"] != after["materials"] {
        lines.push("changed the list of materials".into());
    }
    // Keyed by part and feature ID; the part itself is keyed without a feature.
    let items = |document: &Value| {
        let mut items = BTreeMap::new();
        for part in document["parts"].as_array().into_iter().flatten() {
            let id = part["id"].as_str().unwrap_or_default();
            items.insert(id.to_owned(), part["material"].clone());
            for feature in part["features"].as_array().into_iter().flatten() {
                let feature_id = feature["id"].as_str().unwrap_or_default();
                items.insert(format!("{id}/{feature_id}"), feature.clone());
            }
        }
        items
    };
    let (old, new) = (items(&before), items(&after));
    for id in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        match (old.get(id), new.get(id)) {
            // A part's own entry holds its material.
            (Some(a), Some(b)) if a != b && !id.contains('/') => lines.push(format!(
                "{id} material {} -> {}",
                a.as_str().unwrap_or("none"),
                b.as_str().unwrap_or("none")
            )),
            (Some(a), Some(b)) if a != b => lines.push(format!("changed {id}")),
            (None, Some(_)) => lines.push(format!("added {id}")),
            (Some(_), None) => lines.push(format!("removed {id}")),
            _ => {}
        }
    }
    if before["occurrences"] != after["occurrences"] {
        lines.push("changed occurrences (placement or count)".into());
    }
    if lines.len() > MAX_SUMMARY {
        let more = lines.len() - MAX_SUMMARY;
        lines.truncate(MAX_SUMMARY);
        lines.push(format!("and {more} more"));
    }
    lines
}

/// The project folder's `.cadpad` files as they are on disk now.
pub(crate) fn native_files(directory: &std::path::Path) -> Result<BTreeMap<String, String>> {
    let root = directory.canonicalize()?;
    let mut files = BTreeMap::new();
    let mut total = 0;
    for path in crate::portable::model_entry_points(&root)? {
        if !super::project::is_native_path(&path) {
            continue;
        }
        let Some(bytes) = crate::portable::read_if_present(
            &crate::portable::checked_path(&root, &path)?,
            crate::portable::SOURCE_LIMIT,
        )?
        else {
            continue;
        };
        total += bytes.len();
        if total > 8 * crate::portable::SOURCE_LIMIT {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Source files exceed 8 MiB",
            ));
        }
        // A file that is not text is not a readable model.
        if let Ok(text) = String::from_utf8(bytes) {
            files.insert(path, text);
        }
    }
    Ok(files)
}

impl Core {
    /// The files that depend on the `.cadpad` file `workspace` edits, read from
    /// the project folder with `content` (by default the workspace's current
    /// text) in place of that file. `None` when nothing uses it or the answer
    /// cannot be computed; this is a warning and never fails an edit.
    pub async fn component_used_by(
        &self,
        workspace: &str,
        content: Option<String>,
    ) -> Option<UsedBy> {
        let (directory, path, current) = {
            let _memory = self.pin_workspace(workspace).await.ok()?;
            let all = self.workspace(workspace).await.ok()?;
            let stored = &all.get(workspace)?.stored;
            let inputs = &stored.current_revision().inputs;
            let path = stored
                .native_entry
                .clone()
                .unwrap_or_else(|| inputs.entry_point.clone());
            let current = inputs.files.get(&path).cloned();
            (stored.project.as_ref()?.directory.clone(), path, current)
        };
        if !super::project::is_native_path(&path) {
            return None;
        }
        let content = content.or(current)?;
        tokio::task::spawn_blocking(move || {
            let mut files = native_files(&directory).ok()?;
            files.insert(path.clone(), content);
            UsedBy::summarize(used_by(&path, &files))
        })
        .await
        .ok()?
    }

    /// What `actor` changed in the component model `workspace` after the
    /// revision `since`. `None` when it changed nothing: revisions that leave
    /// the inputs alone, such as the build that opened the model, do not count.
    pub async fn component_change(
        &self,
        workspace: &str,
        actor: &str,
        since: &str,
    ) -> Option<ComponentChange> {
        let (path, before, after, previous, content) = {
            let _memory = self.pin_workspace(workspace).await.ok()?;
            let all = self.workspace(workspace).await.ok()?;
            let stored = &all.get(workspace)?.stored;
            let path = stored.native_entry.clone()?;
            let mut span: Option<(String, String)> = None;
            let mut cursor = Some(stored.current.clone());
            while let Some(id) = cursor.filter(|id| id != since) {
                let header = stored.revisions.header(&id)?;
                if header.actor == actor
                    && let Some(parent) = &header.parent
                    && stored.revisions.header(parent)?.input_fingerprint
                        != header.input_fingerprint
                {
                    match &mut span {
                        Some((before, _)) => before.clone_from(parent),
                        None => span = Some((parent.clone(), id.clone())),
                    }
                }
                cursor = header.parent.clone();
            }
            let (before, after) = span?;
            let revisions = &stored.revisions;
            if revisions.header(&before)?.input_fingerprint
                == revisions.header(&after)?.input_fingerprint
            {
                return None;
            }
            let content = revisions
                .load(&after)
                .await
                .ok()
                .and_then(|revision| revision.inputs.files.get(&path).cloned());
            let previous = revisions
                .load(&before)
                .await
                .ok()
                .and_then(|revision| revision.inputs.files.get(&path).cloned());
            (path, before, after, previous, content)
        };
        Some(ComponentChange {
            summary: previous
                .as_deref()
                .zip(content.as_deref())
                .map(|(previous, content)| summarize_change(previous, content))
                .unwrap_or_default(),
            used_by: self.component_used_by(workspace, content).await,
            workspace: workspace.to_owned(),
            path,
            before,
            after,
        })
    }

    /// Where the built part `instance_id` is defined, when that is another file.
    /// `entity_ids` are faces or edges of it; `feature` is set only when the
    /// build records the same single feature for all of them.
    pub async fn component_source(
        &self,
        workspace: &str,
        revision: &str,
        instance_id: &str,
        entity_ids: &[&str],
    ) -> Result<Option<ComponentSource>> {
        let _memory = self.pin_workspace(workspace).await?;
        let stored = {
            let all = self.workspace(workspace).await?;
            let ws = all
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            ws.stored.revisions.load(revision).await?
        };
        let Some(document) = super::project::document_from_inputs(&stored.inputs)? else {
            return Ok(None);
        };
        // The worker publishes each occurrence under its name and records the
        // compiled plan occurrence's part as `native.part`.
        let Some(published) = stored.model["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|part| part["instance_id"] == instance_id)
        else {
            return Ok(None);
        };
        let Some(plan_part) = published["native"]["part"].as_str() else {
            return Ok(None);
        };
        let entry = &stored.inputs.entry_point;
        let Some(mut source) =
            component_sources(&document, entry, &stored.inputs, [plan_part]).remove(plan_part)
        else {
            return Ok(None);
        };
        source.feature = component_feature(&stored.inputs, &source, published, entity_ids);
        Ok(Some(source))
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_material_change_is_listed_with_its_part() {
        let before = json!({"materials": {"tpu": {"density_kg_m3": 1220.0}},
            "parts": [{"id": "part:skin", "material": "tpu", "features": [{"id": "feat:pad"}]}]});
        let mut after = before.clone();
        after["materials"]["petg_cf"] = json!({"density_kg_m3": 1290.0});
        after["parts"][0]["material"] = json!("petg_cf");
        assert_eq!(
            summarize_change(&before.to_string(), &after.to_string()),
            [
                "changed the list of materials",
                "part:skin material tpu -> petg_cf"
            ]
        );
    }
}
