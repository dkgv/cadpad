//! Keep linked models current while a workspace is open.
//!
//! A workspace holds its own copy of every project file, and the app's reload of
//! changed files waits while the assistant works. Without this, an edit would
//! build against an old part. Before an edit, the files it links to are read
//! again from the project folder; unsaved local changes are never replaced.
use crate::native::{Document, Edit, Preview, generator::GeneratorSource, project::is_native_path};
use crate::{Error, Inputs, Result, SourceFiles, StoredWorkspace, portable};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const CONFLICT: &str = "Has unsaved changes here and also changed on disk; review the file changes to choose a version";

/// What an edit did with linked files that differ from the project folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LinkedFileSync {
    /// Files replaced with the version on disk before the edit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updated: Vec<String>,
    /// Files where the copy already open was used instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptLinkedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeptLinkedFile {
    pub path: String,
    pub reason: String,
}

/// What tells an unsaved local change apart from an out-of-date copy.
pub(crate) struct LocalState {
    dirty: bool,
    /// `None` when the saved revision cannot be loaded.
    saved: Option<SourceFiles>,
    binding: Option<portable::Binding>,
}

impl LocalState {
    pub(crate) async fn of(stored: &StoredWorkspace) -> Self {
        let binding = stored.project.clone();
        let dirty = binding
            .as_ref()
            .is_some_and(|binding| binding.saved_revision != stored.current);
        let saved = match &binding {
            Some(binding) if dirty => stored
                .revisions
                .load(&binding.saved_revision)
                .await
                .ok()
                .map(|revision| revision.inputs.files.clone()),
            _ => None,
        };
        Self {
            dirty,
            saved,
            binding,
        }
    }

    fn is_local(&self, path: &str, current: &String) -> bool {
        self.dirty
            && !self
                .binding
                .as_ref()
                .is_some_and(|binding| binding.adopted_from_disk(path, Some(current)))
            && self
                .saved
                .as_ref()
                .is_none_or(|saved| saved.get(path) != Some(current))
    }
}

/// The inputs an edit starts from, plus what is needed to go back to the old
/// copies if the versions on disk do not work.
pub(crate) struct Refreshed {
    inputs: Inputs,
    /// Old text of every file replaced with its version on disk.
    replaced: BTreeMap<String, String>,
    added: Vec<String>,
    kept: Vec<KeptLinkedFile>,
}

/// Read the files the entry point and `edit` link to. Missing ones are added.
/// Existing ones are only updated when `local` is given, which is when the edit
/// starts from the current revision: a staged draft must not shift between steps.
pub(crate) async fn refresh(
    mut inputs: Inputs,
    directory: Option<PathBuf>,
    local: Option<LocalState>,
    edit: &Edit,
) -> Result<Refreshed> {
    let mut replaced = BTreeMap::new();
    let mut added = Vec::new();
    let mut kept = Vec::new();
    let mut queue = Vec::new();
    native_paths_in(&serde_json::to_value(edit)?, &mut queue);
    if local.is_some() {
        queue.push(inputs.entry_point.clone());
    }
    if directory.is_none() {
        queue.clear();
    }
    let directory = directory.unwrap_or_default();
    let mut seen = BTreeSet::new();
    // New text can bring new links, so go on until nothing new turns up.
    while !queue.is_empty() {
        let batch: Vec<String> = queue
            .drain(..)
            .filter(|path| seen.insert(path.clone()))
            .collect();
        let wanted: Vec<String> = batch
            .iter()
            .filter(|path| {
                let managed = crate::cadpack::is_managed_generator_path(path);
                if **path == inputs.entry_point {
                    false
                } else if inputs.files.contains_key(*path) {
                    // Managed sources are named by their content, so they
                    // never change.
                    local.is_some() && !managed
                } else {
                    managed || !path.split('/').any(|part| part.starts_with('.'))
                }
            })
            .cloned()
            .collect();
        let root = directory.clone();
        let mut disk = crate::projects::blocking(move || Ok(read_files(&root, wanted))).await?;
        for path in batch {
            let current = inputs.files.get(&path).cloned();
            if let Some(text) = &current {
                linked_paths(text, &mut queue);
            }
            let Some(read) = disk.remove(&path) else {
                continue;
            };
            let Some(current) = current else {
                // A file that cannot be read stays missing, so the edit reports
                // the missing link as usual.
                if let Ok(text) = read
                    && crate::cadpack::managed_generator_digest(&path)
                        .is_none_or(|digest| portable::bytes_hash(text.as_bytes()) == digest)
                {
                    linked_paths(&text, &mut queue);
                    inputs.files.insert(path.clone(), text);
                    added.push(path);
                }
                continue;
            };
            let Some(local) = &local else { continue };
            if read.as_ref() == Ok(&current) {
                continue;
            }
            let is_local = local.is_local(&path, &current);
            match read {
                Ok(text) if !is_local => {
                    linked_paths(&text, &mut queue);
                    inputs.files.insert(path.clone(), text);
                    replaced.insert(path, current);
                }
                read => {
                    // Only this workspace changed it: nothing to tell.
                    let disk_as_saved = is_local
                        && local
                            .saved
                            .as_ref()
                            .is_some_and(|saved| saved.get(&path) == read.as_ref().ok());
                    if !disk_as_saved {
                        kept.push(KeptLinkedFile {
                            path,
                            reason: read.err().unwrap_or_else(|| CONFLICT.into()),
                        });
                    }
                }
            }
        }
    }
    Ok(Refreshed {
        inputs,
        replaced,
        added,
        kept,
    })
}

/// An edit applied to refreshed inputs.
pub(crate) struct Applied {
    pub(crate) inputs: Inputs,
    pub(crate) preview: Preview,
    /// Content hashes of the text these inputs took from disk.
    adopted: BTreeMap<String, String>,
}

impl Applied {
    /// Remember what came from disk, so it is not taken for a local change.
    /// Earlier hashes stay: a draft that never builds must not make the current
    /// copy look hand edited.
    pub(crate) fn record(&self, stored: &mut StoredWorkspace) {
        if let Some(binding) = stored.project.as_mut() {
            for (path, digest) in &self.adopted {
                binding
                    .adopted
                    .entry(path.clone())
                    .or_default()
                    .insert(digest.clone());
            }
        }
    }
}

impl Refreshed {
    /// Apply `edit` with the versions from disk. If that does not work but the
    /// old copies do, use those and say why.
    pub(crate) fn apply(mut self, document: &Document, edit: Edit) -> Result<Applied> {
        let (inputs, mut preview) = match attempt(document, self.inputs.clone(), edit.clone()) {
            Ok(done) => done,
            Err(error) => {
                if self.replaced.is_empty() {
                    return Err(error);
                }
                for (path, old) in &self.replaced {
                    self.inputs.files.insert(path.clone(), old.clone());
                }
                let Ok(done) = attempt(document, self.inputs.clone(), edit) else {
                    return Err(error);
                };
                let message = match &error {
                    Error::Domain { message, .. } => message.clone(),
                    other => other.to_string(),
                };
                for (path, _) in std::mem::take(&mut self.replaced) {
                    self.kept.push(KeptLinkedFile {
                        path,
                        reason: format!(
                            "The version on disk could not be used, so the copy already open was used: {message}"
                        ),
                    });
                }
                done
            }
        };
        let adopted = self
            .added
            .iter()
            .chain(self.replaced.keys())
            .filter_map(|path| Some((path.clone(), crate::hash(inputs.files.get(path)?))))
            .collect();
        let sync = LinkedFileSync {
            updated: self.replaced.into_keys().collect(),
            kept: self.kept,
        };
        preview.linked_files = (sync != LinkedFileSync::default()).then_some(sync);
        Ok(Applied {
            inputs,
            preview,
            adopted,
        })
    }
}

fn attempt(document: &Document, mut inputs: Inputs, edit: Edit) -> Result<(Inputs, Preview)> {
    let mut session =
        crate::native::Session::new_with_sources(document.clone(), (*inputs.files).clone())?;
    let mut preview = session.commit(0, edit)?;
    preview.compiled = crate::native::project::compile_entry(
        session.document(),
        &inputs.entry_point,
        &inputs,
    )?;
    let source =
        String::from_utf8(session.document().to_bytes()?).expect("native document is UTF-8");
    inputs.files.insert(inputs.entry_point.clone(), source);
    inputs.parameters = serde_json::to_value(&preview.compiled.parameters)?;
    portable::validate_inputs(&inputs)?;
    Ok((inputs, preview))
}

/// Project `.cadpad` paths named anywhere in a serialized edit.
fn native_paths_in(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(path) if is_native_path(path) => out.push(path.clone()),
        Value::Array(items) => items.iter().for_each(|item| native_paths_in(item, out)),
        Value::Object(fields) => fields.values().for_each(|item| native_paths_in(item, out)),
        _ => {}
    }
}

/// The project files a `.cadpad` text refers to directly.
fn linked_paths(text: &str, out: &mut Vec<String>) {
    let Ok(document) = Document::parse(text.as_bytes()) else {
        return;
    };
    for part in &document.parts {
        out.extend(part.link.iter().map(|link| link.path.clone()));
        for feature in &part.features {
            let source_path = feature.params.get("source_path").or_else(|| {
                feature
                    .params
                    .get("generator")
                    .and_then(|generator| generator.get("source_path"))
            });
            out.extend(source_path.and_then(Value::as_str).map(str::to_owned));
        }
    }
    for generator in document.generators.values() {
        let GeneratorSource::Managed { path, .. } = &generator.source;
        out.push(path.clone());
    }
}

/// Each file's text on disk, or a plain reason it cannot be used.
fn read_files(
    directory: &Path,
    paths: Vec<String>,
) -> BTreeMap<String, std::result::Result<String, String>> {
    // Without the folder there is nothing to compare with.
    let Ok(root) = directory.canonicalize() else {
        return BTreeMap::new();
    };
    paths
        .into_iter()
        .map(|path| {
            let read = read_file(&root, &path);
            (path, read)
        })
        .collect()
}

fn read_file(root: &Path, path: &str) -> std::result::Result<String, String> {
    let bytes = portable::checked_path(root, path)
        .and_then(|path| portable::read_if_present(&path, portable::SOURCE_LIMIT))
        .map_err(|error| {
            let message = match error {
                Error::Domain { message, .. } => message,
                other => other.to_string(),
            };
            format!("It could not be read from the project folder: {message}")
        })?
        .ok_or("It is no longer in the project folder")?;
    String::from_utf8(bytes).map_err(|_| "The file on disk is not readable text".into())
}
