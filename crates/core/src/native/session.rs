//! Revision-checked edit transactions. Every commit keeps the last valid model
//! and its compiled plan available while an invalid draft is marked stale.
use super::doc::{Compiled, Document, Feature, Occurrence, Part, Reference, ResolvedParameter};
use super::generator::Generator;
use super::expr::ExprValue;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    SetParameter {
        name: String,
        value: ExprValue,
    },
    /// Declare a new named parameter: a number (`value`) or an expression
    /// over other parameters (`expression`), with its unit and optional bounds.
    AddParameter {
        name: String,
        parameter: crate::native::expr::Parameter,
    },
    /// Delete a parameter. Fails while features or other parameters still use it.
    RemoveParameter {
        name: String,
    },
    AddFeature {
        part: String,
        feature: Feature,
        #[serde(default)]
        index: Option<usize>,
    },
    /// Change the given parameters of a feature. Parameters left out keep their
    /// value; null removes one.
    UpdateFeature {
        part: String,
        feature: String,
        params: BTreeMap<String, Value>,
    },
    RemoveFeature {
        part: String,
        feature: String,
    },
    SuppressFeature {
        part: String,
        feature: String,
        suppressed: bool,
    },
    ReorderFeature {
        part: String,
        feature: String,
        index: usize,
    },
    RenamePart {
        part: String,
        name: String,
    },
    /// Add or replace a named material. Null removes one that no part uses.
    SetMaterial {
        name: String,
        material: Option<super::doc::Material>,
    },
    /// Make a part of one of the document's materials. Null clears it.
    SetPartMaterial {
        part: String,
        material: Option<String>,
    },
    /// Replace the document description: what the model is for. Empty clears it.
    SetDescription {
        description: String,
    },
    /// Record the STL or STEP file the model was remade from. Null or omitted clears it.
    SetBasedOn {
        #[serde(default)]
        path: Option<String>,
    },
    SetReference {
        part: String,
        reference: Reference,
    },
    AddOccurrence {
        occurrence: Occurrence,
    },
    UpdateOccurrence {
        occurrence: Occurrence,
    },
    RemoveOccurrence {
        occurrence: String,
    },
    DuplicateOccurrence {
        occurrence: String,
        id: String,
        name: String,
    },
    AddPart {
        part: Part,
        occurrence: Occurrence,
    },
    RemovePart {
        part: String,
    },
    DuplicatePart {
        part: String,
        id: String,
        name: String,
        occurrence: String,
        occurrence_name: String,
    },
    SetAnnotations {
        annotations: Vec<super::doc::Annotation>,
    },
    SetMates {
        mates: Vec<super::doc::MateRecord>,
    },
    SetJoints {
        joints: Vec<super::doc::JointRecord>,
    },
    SetConstraints {
        constraints: Vec<super::doc::ConstraintRecord>,
    },
    SetMounts {
        mounts: Vec<super::doc::MountInterfaceRecord>,
    },
    /// One atomic, undoable transaction made of ordinary edits. Stops and
    /// rolls back the whole batch when any inner edit fails.
    Batch {
        edits: Vec<Edit>,
    },
    /// Convert one generator feature into ordinary native features with frozen
    /// literal values and remapped references. The conversion is undoable.
    DetachGenerator {
        part: String,
        feature: String,
    },
    /// Declare or replace an authored generator definition (source, input
    /// bindings and output contract). Generated geometry is never stored.
    SetGenerator {
        name: String,
        generator: Generator,
    },
    /// Delete an unused generator definition.
    RemoveGenerator {
        name: String,
    },
    /// Set or clear one explicit per-part parameter override (variant). Shared
    /// occurrences keep the base part; independent copies get their own key.
    SetPartParameter {
        part: String,
        parameter: String,
        value: Option<Value>,
    },
    /// Give one occurrence its own local copy of a shared definition, with its
    /// own parameter values, so later edits to either do not change the other.
    MakeIndependent {
        occurrence: String,
        new_part: String,
        new_name: String,
    },
}

#[derive(Clone, Debug)]
pub struct Preview {
    pub revision: u64,
    pub digest: String,
    pub compiled: Compiled,
    pub changes: Vec<String>,
    /// Set when a project edit found linked files that differ from disk.
    pub linked_files: Option<crate::linked_files::LinkedFileSync>,
}

#[derive(Clone, Debug)]
struct Undo {
    edit: Edit,
    before: Document,
    #[allow(dead_code)]
    before_revision: u64,
    /// Exact result for transactions that cannot be expressed as re-applying
    /// `edit` (a rollback-point edit that replayed later features).
    after: Option<Box<Document>>,
}

/// What the visible geometry is: the committed revision, an invalid draft that
/// shows the last valid geometry, or a rollback view kept for inspection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewState {
    Committed,
    InvalidDraft,
    RollbackInspection,
}

/// Plain-language label for a view that is not the committed revision. Never
/// names code, paths or stack traces.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StaleView {
    pub label: String,
    pub state: ViewState,
    pub committed_revision: u64,
    pub committed_digest: String,
}

/// Export is blocked while the visible geometry is not the committed revision:
/// stale drafts and rollback inspection are never exported by accident.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExportBlock {
    pub reason: String,
    pub message: String,
    pub committed_revision: u64,
    pub committed_digest: String,
}

/// History rollback kept for inspection only. It hides later features of one
/// part without touching the committed document, the revision or the undo
/// stack, so inspecting never becomes an undo and undo never moves the view.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RollbackView {
    pub part: String,
    /// Number of leading features of the part that are shown.
    pub features: usize,
    pub hidden: Vec<String>,
    pub revision: u64,
    pub digest: String,
    pub plan: crate::native::doc::Plan,
}

pub struct Session {
    document: Document,
    revision: u64,
    compiled: Compiled,
    last_valid: Document,
    last_valid_compiled: Compiled,
    stale: bool,
    undo: Vec<Undo>,
    redo: Vec<Undo>,
    sources: BTreeMap<String, String>,
    rollback: Option<RollbackView>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_EDIT", message)
}

impl Session {
    pub fn new(document: Document) -> Result<Self> {
        Self::new_with_sources(document, BTreeMap::new())
    }

    /// Create a session that can resolve project-relative generator sources.
    pub fn new_with_sources(
        document: Document,
        sources: BTreeMap<String, String>,
    ) -> Result<Self> {
        let compiled = document.compile_with_sources(&sources)?;
        Ok(Self {
            last_valid: document.clone(),
            last_valid_compiled: compiled.clone(),
            document,
            revision: 0,
            compiled,
            stale: false,
            undo: Vec::new(),
            redo: Vec::new(),
            sources,
            rollback: None,
        })
    }

    pub fn sources(&self) -> &BTreeMap<String, String> {
        &self.sources
    }

    /// Register managed source bytes for a digest in this session so a
    /// generator definition can reference newly authored logic before the
    /// project store is published. Returns the canonical managed path.
    pub fn register_source(&mut self, code: &str) -> String {
        let digest = crate::portable::bytes_hash(code.as_bytes());
        let path = super::generator::managed_path(&digest);
        self.sources.insert(path.clone(), code.to_owned());
        path
    }

    /// Build a managed generator definition for authored source registered in
    /// this session. Nothing is written to disk.
    pub fn managed_generator(
        &mut self,
        code: &str,
        inputs: BTreeMap<String, super::generator::GeneratorBinding>,
        outputs: Vec<String>,
        description: Option<String>,
    ) -> Result<Generator> {
        if code.trim().is_empty() || code.len() > super::generator::MAX_SOURCE_BYTES {
            return Err(invalid("Generator source is empty or too large"));
        }
        self.register_source(code);
        let digest = crate::portable::bytes_hash(code.as_bytes());
        Ok(Generator {
            api: super::generator::GENERATOR_API_VERSION,
            source: super::generator::GeneratorSource::managed(digest),
            inputs,
            outputs,
            description,
        })
    }

    /// Stage a detach edit that remaps generated keys to native feature IDs
    /// and freezes resolved values. Preview through `preview` before commit.
    pub fn detach_generator(&self, part: &str, feature: &str) -> Edit {
        Edit::DetachGenerator {
            part: part.to_owned(),
            feature: feature.to_owned(),
        }
    }

    pub fn document(&self) -> &Document {
        &self.document
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn digest(&self) -> &str {
        &self.compiled.digest
    }
    pub fn compiled(&self) -> &Compiled {
        &self.compiled
    }
    pub fn parameters(&self) -> &BTreeMap<String, ResolvedParameter> {
        &self.compiled.parameters
    }
    pub fn stale(&self) -> bool {
        self.stale
    }
    pub fn last_valid(&self) -> &Document {
        &self.last_valid
    }
    pub fn last_valid_compiled(&self) -> &Compiled {
        &self.last_valid_compiled
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Apply an edit to a copy and compile it without changing the session.
    pub fn preview(&self, expected: u64, edit: &Edit) -> Result<Preview> {
        self.check_revision(expected)?;
        let mut document = self.document.clone();
        let changes =
            apply(&mut document, edit, &self.sources).map_err(|error| with_edit_context(error, edit))?;
        let compiled = document
            .compile_with_sources(&self.sources)
            .map_err(|error| with_edit_context(error, edit))?;
        Ok(Preview {
            revision: self.revision + 1,
            digest: compiled.digest.clone(),
            compiled,
            changes,
            linked_files: None,
        })
    }

    /// Atomically commit a valid edit. An invalid edit leaves the draft and
    /// the stale flag set, so the caller can repair or undo it.
    pub fn commit(&mut self, expected: u64, edit: Edit) -> Result<Preview> {
        self.check_revision(expected)?;
        let before = self.document.clone();
        let before_revision = self.revision;
        let mut document = before.clone();
        let changes = apply(&mut document, &edit, &self.sources)
            .map_err(|error| with_edit_context(error, &edit))?;
        let compiled = match document.compile_with_sources(&self.sources) {
            Ok(compiled) => compiled,
            Err(error) => {
                self.document = document;
                self.stale = true;
                return Err(with_edit_context(error, &edit));
            }
        };
        self.document = document;
        self.revision += 1;
        self.compiled = compiled.clone();
        self.last_valid = self.document.clone();
        self.last_valid_compiled = compiled.clone();
        self.stale = false;
        // A committed change moves the model past any inspection point.
        self.rollback = None;
        self.undo.push(Undo {
            edit,
            before,
            before_revision,
            after: None,
        });
        self.redo.clear();
        Ok(Preview {
            revision: self.revision,
            digest: compiled.digest.clone(),
            compiled,
            changes,
            linked_files: None,
        })
    }

    pub fn undo(&mut self) -> Result<Preview> {
        let Some(undo) = self.undo.pop() else {
            return Err(invalid("Nothing to undo"));
        };
        let current = self.document.clone();
        let current_revision = self.revision;
        let compiled = match undo.before.compile_with_sources(&self.sources) {
            Ok(compiled) => compiled,
            Err(error) => {
                self.undo.push(undo);
                return Err(error);
            }
        };
        self.document = undo.before.clone();
        self.revision += 1;
        self.compiled = compiled.clone();
        self.last_valid = self.document.clone();
        self.last_valid_compiled = compiled.clone();
        self.stale = false;
        self.rollback = None;
        self.redo.push(Undo {
            edit: undo.edit,
            before: current,
            before_revision: current_revision,
            after: undo.after,
        });
        Ok(Preview {
            revision: self.revision,
            digest: compiled.digest.clone(),
            compiled,
            changes: vec!["undo".into()],
            linked_files: None,
        })
    }

    pub fn redo(&mut self) -> Result<Preview> {
        let Some(redo) = self.redo.pop() else {
            return Err(invalid("Nothing to redo"));
        };
        // A rollback-point transaction records its exact result; ordinary
        // edits re-apply their edit on the current document.
        let (document, changes) = match &redo.after {
            Some(after) => ((**after).clone(), vec!["redo".to_owned()]),
            None => {
                let mut document = self.document.clone();
                let changes = apply(&mut document, &redo.edit, &self.sources)?;
                (document, changes)
            }
        };
        let compiled = match document.compile_with_sources(&self.sources) {
            Ok(compiled) => compiled,
            Err(error) => {
                self.redo.push(redo);
                return Err(error);
            }
        };
        let before = self.document.clone();
        let before_revision = self.revision;
        self.document = document;
        self.revision += 1;
        self.compiled = compiled.clone();
        self.last_valid = self.document.clone();
        self.last_valid_compiled = compiled.clone();
        self.stale = false;
        self.rollback = None;
        self.undo.push(Undo {
            edit: redo.edit,
            before,
            before_revision,
            after: redo.after,
        });
        Ok(Preview {
            revision: self.revision,
            digest: compiled.digest.clone(),
            compiled,
            changes,
            linked_files: None,
        })
    }

    /// Drop every pending invalid edit and return to the last verified model.
    pub fn revert_invalid(&mut self) -> Result<Preview> {
        if !self.stale {
            return Err(invalid("The model is already valid"));
        }
        self.document = self.last_valid.clone();
        self.revision += 1;
        self.compiled = self.last_valid_compiled.clone();
        self.stale = false;
        self.rollback = None;
        Ok(Preview {
            revision: self.revision,
            digest: self.compiled.digest.clone(),
            compiled: self.compiled.clone(),
            changes: vec!["revert".into()],
            linked_files: None,
        })
    }

    // -----------------------------------------------------------------------
    // Rollback for inspection, stale views and late responses (C03/C04)
    // -----------------------------------------------------------------------

    /// Show the committed model only up to `features` leading features of one
    /// part. This is inspection state, not undo: the document, the revision,
    /// the digest and the undo/redo stacks stay exactly where they were.
    pub fn rollback_for_inspection(
        &mut self,
        part: &str,
        features: usize,
    ) -> Result<RollbackView> {
        let mut document = self.last_valid.clone();
        let part_ref = document.parts.iter_mut().find(|item| item.id == part).ok_or_else(|| {
            Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
                .with_details(json!({"part": part}))
        })?;
        if features > part_ref.features.len() {
            return Err(invalid(format!(
                "Part `{part}` has only {} features",
                part_ref.features.len()
            )));
        }
        let hidden: Vec<String> = part_ref.features[features..]
            .iter()
            .map(|feature| feature.id.clone())
            .collect();
        part_ref.features.truncate(features);
        // References into hidden features are hidden with them; they are never
        // silently rebound to a neighbour.
        part_ref.references.retain(|reference| {
            !hidden.contains(&reference.feature)
                && !hidden
                    .iter()
                    .any(|feature| reference.feature.starts_with(&format!("{feature}:")))
        });
        let compiled = document.compile_with_sources(&self.sources).map_err(|error| {
            error.with_details(json!({
                "part": part,
                "inspecting_features": features,
                "operation": "rollback_for_inspection"
            }))
        })?;
        let view = RollbackView {
            part: part.to_owned(),
            features,
            hidden,
            revision: self.revision,
            digest: compiled.digest.clone(),
            plan: compiled.plan,
        };
        self.rollback = Some(view.clone());
        Ok(view)
    }

    /// Leave inspection and show the committed revision again.
    pub fn resume_latest(&mut self) -> Option<RollbackView> {
        self.rollback.take()
    }

    pub fn rollback_view(&self) -> Option<&RollbackView> {
        self.rollback.as_ref()
    }

    pub fn view_state(&self) -> ViewState {
        if self.rollback.is_some() {
            ViewState::RollbackInspection
        } else if self.stale {
            ViewState::InvalidDraft
        } else {
            ViewState::Committed
        }
    }

    /// Plain-language label for any view that is not the committed revision.
    pub fn stale_view(&self) -> Option<StaleView> {
        let state = self.view_state();
        let label = match state {
            ViewState::Committed => return None,
            ViewState::InvalidDraft => {
                "Showing the last valid geometry. The current change is invalid and is not saved."
                    .to_owned()
            }
            ViewState::RollbackInspection => {
                let view = self.rollback.as_ref().expect("rollback inspection");
                format!(
                    "Inspecting history at step {}. {} later step{} hidden; the committed model is unchanged.",
                    view.features,
                    view.hidden.len(),
                    if view.hidden.len() == 1 { "" } else { "s" }
                )
            }
        };
        Some(StaleView {
            label,
            state,
            committed_revision: self.revision,
            committed_digest: self.compiled.digest.clone(),
        })
    }

    /// Export is blocked while an invalid draft or a rollback view is visible,
    /// so stale geometry is never exported by accident.
    pub fn export_block(&self) -> Option<ExportBlock> {
        let (reason, message) = match self.view_state() {
            ViewState::Committed => return None,
            ViewState::InvalidDraft => (
                "invalid_draft",
                "Export uses the last valid model. Repair or revert the invalid change first.",
            ),
            ViewState::RollbackInspection => (
                "rollback_inspection",
                "Export is unavailable while inspecting history. Resume the latest state first.",
            ),
        };
        Some(ExportBlock {
            reason: reason.to_owned(),
            message: message.to_owned(),
            committed_revision: self.revision,
            committed_digest: self.compiled.digest.clone(),
        })
    }

    /// A worker response is only accepted for the current committed revision;
    /// late responses from an older revision are dropped.
    pub fn accepts_response(&self, revision: u64) -> bool {
        revision == self.revision
    }

    /// Keep a worker result only when it belongs to the current revision.
    pub fn accept_response<T>(&self, revision: u64, value: T) -> Option<T> {
        self.accepts_response(revision).then_some(value)
    }

    /// Edit at a rollback point: apply `edit` to the model truncated at
    /// `features`, then replay the later features. If any descendant no longer
    /// compiles, the whole transaction is rejected and the invalid descendants
    /// are named. On success the replayed model is committed as one undoable
    /// transaction, and redo restores exactly that result.
    pub fn commit_at_rollback(
        &mut self,
        expected: u64,
        part: &str,
        features: usize,
        edit: Edit,
    ) -> Result<Preview> {
        self.check_revision(expected)?;
        let before = self.document.clone();
        let before_revision = self.revision;
        let mut base = self.last_valid.clone();
        let part_ref = base.parts.iter_mut().find(|item| item.id == part).ok_or_else(|| {
            Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
        })?;
        if features > part_ref.features.len() {
            return Err(invalid(format!(
                "Part `{part}` has only {} features",
                part_ref.features.len()
            )));
        }
        let descendants: Vec<Feature> = part_ref.features.split_off(features);
        part_ref.references.retain(|reference| {
            !descendants.iter().any(|feature| {
                feature.id == reference.feature
                    || reference.feature.starts_with(&format!("{}:", feature.id))
            })
        });
        apply(&mut base, &edit, &self.sources).map_err(|error| with_edit_context(error, &edit))?;
        // Replay the descendants that were after the edit point.
        if let Some(part_ref) = base.parts.iter_mut().find(|item| item.id == part) {
            part_ref.features.extend(descendants.iter().cloned());
        }
        let compiled = match base.compile_with_sources(&self.sources) {
            Ok(compiled) => compiled,
            Err(error) => {
                let invalid = invalid_descendants(&base, &self.sources, part, &descendants);
                return Err(Error::domain(
                    "ROLLBACK_DESCENDANTS_INVALID",
                    format!(
                        "Later steps no longer build after this change: {}",
                        if invalid.is_empty() {
                            "the model".to_owned()
                        } else {
                            invalid.join(", ")
                        }
                    ),
                )
                .with_details(json!({
                    "part": part,
                    "invalid_descendants": invalid,
                    "cause": error.to_string()
                })));
            }
        };
        self.document = base.clone();
        self.revision += 1;
        self.compiled = compiled.clone();
        self.last_valid = self.document.clone();
        self.last_valid_compiled = compiled.clone();
        self.stale = false;
        self.rollback = None;
        self.undo.push(Undo {
            edit,
            before,
            before_revision,
            after: Some(Box::new(base)),
        });
        self.redo.clear();
        let mut changes = vec![format!("rollback:edit:{part}@{features}")];
        for descendant in &descendants {
            changes.push(format!("feature:replayed:{}", descendant.id));
        }
        Ok(Preview {
            revision: self.revision,
            digest: compiled.digest.clone(),
            compiled,
            changes,
            linked_files: None,
        })
    }

    /// Preview detaching one generator feature without changing the session.
    pub fn preview_detach(&self, part: &str, feature: &str) -> Result<DetachReport> {
        detach_report(&self.document, part, feature, &self.sources)
    }

    fn check_revision(&self, expected: u64) -> Result<()> {
        if expected != self.revision {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                format!(
                    "The model changed since revision {expected}; refresh and retry at revision {}",
                    self.revision
                ),
            )
            .with_details(json!({"expected":expected,"current":self.revision})));
        }
        Ok(())
    }
}

fn part_mut<'a>(document: &'a mut Document, id: &str) -> Result<&'a mut Part> {
    document
        .parts
        .iter_mut()
        .find(|part| part.id == id)
        .ok_or_else(|| {
            Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{id}`"))
                .with_details(json!({"part": id}))
        })
}

/// Prefix a copied part's feature and reference IDs with `new_part`, including
/// the edge queries that name those features. Returns each old and new feature ID.
fn rename_copied_features(copy: &mut Part, new_part: &str) -> Vec<(String, String)> {
    // Longest old IDs first, so a generated `<old>__<key>` never matches a shorter prefix.
    let mut olds = copy
        .features
        .iter()
        .map(|feature| feature.id.clone())
        .collect::<Vec<_>>();
    olds.sort_by_key(|old| std::cmp::Reverse(old.len()));
    let mut renamed = Vec::new();
    for feature in &mut copy.features {
        let old = feature.id.clone();
        let new = format!("{new_part}:{old}");
        feature.id = new.clone();
        for value in feature.params.values_mut() {
            rewrite_edge_refs(value, new_part, &olds);
        }
        renamed.push((old, new));
    }
    for reference in &mut copy.references {
        reference.id = format!("{new_part}:{}", reference.id);
        reference.feature = format!("{new_part}:{}", reference.feature);
    }
    renamed
}

/// Rewrite the feature part of an edge reference `<old>/<role>` or
/// `<old>__<key>/<role>` to use `new_part`. Returns None for any other text.
fn rewrite_feature_ref(text: &str, new_part: &str, olds: &[String]) -> Option<String> {
    let (head, role) = text.rsplit_once('/')?;
    for old in olds {
        let matches = head == old.as_str()
            || head
                .strip_prefix(old.as_str())
                .is_some_and(|rest| rest.starts_with("__"));
        if matches {
            return Some(format!("{new_part}:{old}{}/{role}", &head[old.len()..]));
        }
    }
    None
}

fn rewrite_edge_string(value: &mut Value, new_part: &str, olds: &[String]) {
    let next = value
        .as_str()
        .and_then(|text| rewrite_feature_ref(text, new_part, olds));
    if let Some(next) = next {
        *value = Value::String(next);
    }
}

/// Walk a feature's params and rewrite only the edge references under a
/// `between` array or an `of` string. Every other string is left alone.
fn rewrite_edge_refs(value: &mut Value, new_part: &str, olds: &[String]) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| rewrite_edge_refs(item, new_part, olds)),
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if key.as_str() == "between"
                    && let Some(refs) = item.as_array_mut()
                {
                    refs.iter_mut()
                        .for_each(|reference| rewrite_edge_string(reference, new_part, olds));
                } else if key.as_str() == "of" && item.is_string() {
                    rewrite_edge_string(item, new_part, olds);
                } else {
                    rewrite_edge_refs(item, new_part, olds);
                }
            }
        }
        _ => {}
    }
}

fn feature_index(part: &Part, id: &str) -> Result<usize> {
    if let Some(index) = part.features.iter().position(|feature| feature.id == id) {
        return Ok(index);
    }
    // Accept a name without the `feat:` that IDs start with (`hole`).
    let full = (!id.contains(':')).then(|| format!("feat:{id}"));
    if let Some(full) = &full
        && let Some(index) = part.features.iter().position(|feature| feature.id == *full)
    {
        return Ok(index);
    }
    let id = full.as_deref().unwrap_or(id);
    // Accept the pre-copy ID (`feat:hole`) for a copied feature `<part>:feat:hole`,
    // but only when exactly one feature matches.
    let prefix = format!("{}:", part.id);
    let suffix = format!(":{id}");
    let matches = part
        .features
        .iter()
        .enumerate()
        .filter(|(_, feature)| feature.id.starts_with(&prefix) && feature.id.ends_with(&suffix))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if let [index] = matches.as_slice() {
        return Ok(*index);
    }
    let available = part
        .features
        .iter()
        .take(20)
        .map(|feature| feature.id.clone())
        .collect::<Vec<_>>();
    Err(Error::domain(
        "UNKNOWN_REFERENCE",
        format!(
            "Part `{}` has no feature `{id}`. Its features: {}",
            part.id,
            available.join(", ")
        ),
    )
    .with_details(json!({
        "part": part.id,
        "feature": id,
        "available_features": available
    })))
}

/// The ID of the feature `feature` resolves to in `part`, or `feature` unchanged
/// when the part or feature is not found.
fn canonical_feature_id(document: &Document, part: &str, feature: &str) -> String {
    document
        .parts
        .iter()
        .find(|item| item.id == part)
        .and_then(|item| {
            feature_index(item, feature)
                .ok()
                .map(|index| item.features[index].id.clone())
        })
        .unwrap_or_else(|| feature.to_owned())
}

fn edit_subjects(edit: &Edit) -> Value {
    match edit {
        Edit::SetParameter { name, .. }
        | Edit::AddParameter { name, .. }
        | Edit::RemoveParameter { name } => json!({"parameter": name}),
        Edit::AddFeature { part, feature, .. } => json!({
            "part": part,
            "feature": feature.id,
            "operation": feature.kind
        }),
        Edit::UpdateFeature { part, feature, .. }
        | Edit::RemoveFeature { part, feature }
        | Edit::SuppressFeature { part, feature, .. }
        | Edit::ReorderFeature { part, feature, .. } => {
            json!({"part": part, "feature": feature})
        }
        Edit::RenamePart { part, .. }
        | Edit::RemovePart { part }
        | Edit::SetPartMaterial { part, .. } => json!({"part": part}),
        Edit::SetMaterial { name, .. } => json!({"material": name}),
        Edit::SetReference { part, reference } => json!({
            "part": part,
            "feature": reference.feature,
            "reference": reference.id
        }),
        Edit::AddOccurrence { occurrence } => json!({"occurrence": occurrence.id}),
        Edit::UpdateOccurrence { occurrence } => json!({"occurrence": occurrence.id}),
        Edit::RemoveOccurrence { occurrence } => json!({"occurrence": occurrence}),
        Edit::DuplicateOccurrence { occurrence, id, .. } => {
            json!({"occurrence": occurrence, "id": id})
        }
        Edit::AddPart { part, occurrence } => json!({
            "part": part.id,
            "occurrence": occurrence.id
        }),
        Edit::DuplicatePart {
            part,
            id,
            occurrence,
            ..
        } => json!({"part": part, "id": id, "occurrence": occurrence}),
        Edit::SetDescription { .. }
        | Edit::SetBasedOn { .. }
        | Edit::SetAnnotations { .. }
        | Edit::SetMates { .. }
        | Edit::SetJoints { .. }
        | Edit::SetConstraints { .. }
        | Edit::SetMounts { .. } => json!({}),
        Edit::Batch { edits } => json!({"edits": edits.len()}),
        Edit::DetachGenerator { part, feature } => {
            json!({"part": part, "feature": feature, "operation": "detach_generator"})
        }
        Edit::SetGenerator { name, .. } => json!({"generator": name}),
        Edit::RemoveGenerator { name } => json!({"generator": name}),
        Edit::MakeIndependent {
            occurrence,
            new_part,
            ..
        } => json!({"occurrence": occurrence, "part": new_part, "operation": "make_independent"}),
        Edit::SetPartParameter {
            part, parameter, ..
        } => json!({"part": part, "parameter": parameter, "operation": "set_part_parameter"}),
    }
}

fn unknown_material(document: &Document, name: &str) -> Error {
    let known = document
        .materials
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    Error::domain(
        "UNKNOWN_REFERENCE",
        format!(
            "Unknown material `{name}`. The document has {}. Add one with set_material first",
            if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            }
        ),
    )
}

fn with_edit_context(error: Error, edit: &Edit) -> Error {
    let mut details = match &error {
        Error::Domain { details, .. } if !details.is_null() => details.clone(),
        _ => json!({}),
    };
    if let Some(object) = details.as_object_mut() {
        if let Some(subjects) = edit_subjects(edit).as_object() {
            for (key, value) in subjects {
                object.entry(key.clone()).or_insert(value.clone());
            }
        }
        object.entry("repair".to_string()).or_insert(json!([
            "get_native_document",
            "native_schema",
            "native_graph"
        ]));
    }
    error.with_details(details)
}

/// Give `part` its own value for every parameter its features read, so changing
/// the model value later no longer changes this part. Values it already
/// overrides are kept.
fn pin_part_parameters(document: &Document, part: &mut Part) -> Result<()> {
    fn collect(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::String(text) => out.extend(ExprValue::Text(text.clone()).references()),
            Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
            Value::Object(map) => map.values().for_each(|item| collect(item, out)),
            _ => {}
        }
    }
    let mut names = BTreeSet::new();
    for feature in &part.features {
        for value in feature.params.values() {
            collect(value, &mut names);
        }
        if let Some(generator) = feature
            .params
            .get("generator")
            .and_then(Value::as_str)
            .and_then(|id| document.generators.get(id))
        {
            collect(&serde_json::to_value(&generator.inputs)?, &mut names);
        }
    }
    let values = document.public_parameters(&document.resolve_parameters()?);
    for name in names {
        if let Some(parameter) = values.get(&name) {
            part.parameter_overrides
                .entry(name)
                .or_insert_with(|| json!(parameter.value));
        }
    }
    Ok(())
}

fn apply(
    document: &mut Document,
    edit: &Edit,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let changes = match edit {
        Edit::SetParameter { name, value } => {
            let parameter = document.parameters.get_mut(name).ok_or_else(|| {
                Error::domain("UNKNOWN_REFERENCE", format!("Unknown parameter `{name}`"))
                    .with_details(json!({"parameter": name}))
            })?;
            match value {
                ExprValue::Text(_) => {
                    parameter.expression = Some(value.clone());
                    parameter.value = None;
                }
                ExprValue::Number(_) => {
                    parameter.value = Some(value.clone());
                    parameter.expression = None;
                }
            }
            vec![format!("parameter:{name}")]
        }
        Edit::AddParameter { name, parameter } => {
            if document.parameters.contains_key(name) {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Parameter `{name}` already exists; use set_parameter to change it"),
                )
                .with_details(json!({"parameter": name})));
            }
            if parameter.value.is_none() && parameter.expression.is_none() {
                return Err(Error::domain(
                    "INVALID_EDIT",
                    format!("Parameter `{name}` needs a value or an expression"),
                )
                .with_details(json!({"parameter": name})));
            }
            document.parameters.insert(name.clone(), parameter.clone());
            vec![format!("parameter:{name}")]
        }
        Edit::RemoveParameter { name } => {
            if document.parameters.remove(name).is_none() {
                return Err(Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Unknown parameter `{name}`"),
                )
                .with_details(json!({"parameter": name})));
            }
            vec![format!("parameter:{name}")]
        }
        Edit::AddFeature {
            part,
            feature,
            index,
        } => {
            let part = part_mut(document, part)?;
            if part.features.iter().any(|item| item.id == feature.id) {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Feature `{}` already exists", feature.id),
                ));
            }
            let at = index.unwrap_or(part.features.len());
            if at > part.features.len() {
                return Err(invalid("Feature insertion index is out of range"));
            }
            part.features.insert(at, feature.clone());
            vec![format!("feature:add:{}", feature.id)]
        }
        Edit::UpdateFeature {
            part,
            feature,
            params,
        } => {
            let feature = canonical_feature_id(document, part, feature);
            let part = part_mut(document, part)?;
            let index = feature_index(part, &feature)?;
            let target = &mut part.features[index];
            // Without `generator` in the edit, the tool-level switch cannot see
            // that this re-evaluates a script.
            if target.kind == "generator" && !crate::tools::generation_enabled() {
                return Err(Error::domain(
                    "CAPABILITY_DISABLED",
                    "Script generation is disabled. Ordinary typed edits still work.",
                ));
            }
            for (name, value) in params {
                if value.is_null() {
                    target.params.remove(name);
                } else {
                    target.params.insert(name.clone(), value.clone());
                }
            }
            vec![format!("feature:update:{feature}")]
        }
        Edit::RemoveFeature { part, feature } => {
            let feature = canonical_feature_id(document, part, feature);
            let part = part_mut(document, part)?;
            let index = feature_index(part, &feature)?;
            part.features.remove(index);
            part.references
                .retain(|reference| reference.feature != *feature);
            vec![format!("feature:remove:{feature}")]
        }
        Edit::SuppressFeature {
            part,
            feature,
            suppressed,
        } => {
            let feature = canonical_feature_id(document, part, feature);
            let part = part_mut(document, part)?;
            let index = feature_index(part, &feature)?;
            part.features[index].suppressed = *suppressed;
            vec![format!(
                "feature:{}:{feature}",
                if *suppressed {
                    "suppress"
                } else {
                    "unsuppress"
                }
            )]
        }
        Edit::ReorderFeature {
            part,
            feature,
            index,
        } => {
            let feature = canonical_feature_id(document, part, feature);
            let part = part_mut(document, part)?;
            let at = feature_index(part, &feature)?;
            if *index >= part.features.len() {
                return Err(invalid("Feature order index is out of range"));
            }
            let feature = part.features.remove(at);
            let id = feature.id.clone();
            part.features.insert(*index, feature);
            vec![format!("feature:reorder:{id}")]
        }
        Edit::SetReference { part, reference } => {
            let part = part_mut(document, part)?;
            if let Some(existing) = part
                .references
                .iter_mut()
                .find(|existing| existing.id == reference.id)
            {
                *existing = reference.clone();
            } else {
                part.references.push(reference.clone());
            }
            vec![format!("reference:{}", reference.id)]
        }
        Edit::RenamePart { part, name } => {
            if name.trim().is_empty() || name.chars().count() > 128 {
                return Err(invalid("Part names must be 1 to 128 characters"));
            }
            let part = part_mut(document, part)?;
            part.name = name.clone();
            vec![format!("part:rename:{part}", part = part.id)]
        }
        Edit::SetMaterial { name, material } => {
            if name.trim().is_empty() || name.chars().count() > 128 {
                return Err(invalid("Material names must be 1 to 128 characters"));
            }
            match material {
                Some(material) => {
                    document.materials.insert(name.clone(), material.clone());
                }
                None => {
                    let users = document
                        .parts
                        .iter()
                        .filter(|part| part.material.as_ref() == Some(name))
                        .map(|part| part.id.as_str())
                        .collect::<Vec<_>>();
                    if !users.is_empty() {
                        return Err(invalid(&format!(
                            "Material `{name}` is still used by {}",
                            users.join(", ")
                        )));
                    }
                    if document.materials.remove(name).is_none() {
                        return Err(unknown_material(document, name));
                    }
                }
            }
            vec![format!("material:{name}")]
        }
        Edit::SetPartMaterial { part, material } => {
            if let Some(name) = material
                && !document.materials.contains_key(name)
            {
                return Err(unknown_material(document, name));
            }
            let part = part_mut(document, part)?;
            part.material = material.clone();
            vec![format!("part:material:{}", part.id)]
        }
        Edit::SetDescription { description } => {
            document.description = description.trim().to_owned();
            vec!["document:description".into()]
        }
        Edit::SetBasedOn { path } => {
            document.based_on = path.clone();
            vec!["document:based_on".into()]
        }
        Edit::AddOccurrence { occurrence } => {
            if document
                .occurrences
                .iter()
                .any(|item| item.id == occurrence.id || item.name == occurrence.name)
            {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Occurrence `{}` or its name already exists", occurrence.id),
                ));
            }
            document.occurrences.push(occurrence.clone());
            vec![format!("occurrence:add:{}", occurrence.id)]
        }
        Edit::UpdateOccurrence { occurrence } => {
            let index = document
                .occurrences
                .iter()
                .position(|item| item.id == occurrence.id)
                .ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("Unknown occurrence `{}`", occurrence.id),
                    )
                })?;
            document.occurrences[index] = occurrence.clone();
            vec![format!("occurrence:update:{}", occurrence.id)]
        }
        Edit::RemoveOccurrence { occurrence } => {
            let index = document
                .occurrences
                .iter()
                .position(|item| item.id == *occurrence)
                .ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("Unknown occurrence `{occurrence}`"),
                    )
                })?;
            if document
                .occurrences
                .iter()
                .any(|item| item.parent.as_deref() == Some(occurrence.as_str()))
            {
                return Err(Error::domain(
                    "INVALID_EDIT",
                    format!("Occurrence `{occurrence}` still has nested instances"),
                )
                .with_details(json!({"occurrence": occurrence})));
            }
            document.occurrences.remove(index);
            for output in &mut document.outputs {
                output.occurrences.retain(|id| id != occurrence);
            }
            document
                .outputs
                .retain(|output| !output.occurrences.is_empty());
            vec![format!("occurrence:remove:{occurrence}")]
        }
        Edit::DuplicateOccurrence {
            occurrence,
            id,
            name,
        } => {
            let source = document
                .occurrences
                .iter()
                .find(|item| item.id == *occurrence)
                .cloned()
                .ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("Unknown occurrence `{occurrence}`"),
                    )
                })?;
            if document
                .occurrences
                .iter()
                .any(|item| item.id == *id || item.name == *name)
            {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Occurrence `{id}` or its name already exists"),
                ));
            }
            let mut copy = source;
            copy.id = id.clone();
            copy.name = name.clone();
            document.occurrences.push(copy);
            vec![format!("occurrence:duplicate:{occurrence}->{id}")]
        }
        Edit::AddPart { part, occurrence } => {
            if document.parts.iter().any(|item| item.id == part.id) {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Part `{}` already exists", part.id),
                ));
            }
            if occurrence.part != part.id {
                return Err(invalid("Occurrence must reference the added part"));
            }
            if part.link.is_some() && document.outputs.len() == 1 {
                document.outputs[0].occurrences.push(occurrence.id.clone());
            }
            document.parts.push(part.clone());
            document.occurrences.push(occurrence.clone());
            vec![format!("part:add:{}", part.id)]
        }
        Edit::DuplicatePart {
            part,
            id,
            name,
            occurrence,
            occurrence_name,
        } => {
            let source = document
                .parts
                .iter()
                .find(|item| &item.id == part)
                .cloned()
                .ok_or_else(|| {
                    Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
                })?;
            if document.parts.iter().any(|item| &item.id == id)
                || document
                    .occurrences
                    .iter()
                    .any(|item| &item.id == occurrence)
                || document
                    .occurrences
                    .iter()
                    .any(|item| item.name == *occurrence_name)
            {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Part `{id}` or occurrence `{occurrence}` already exists"),
                ));
            }
            let mut copy = source;
            copy.id = id.clone();
            copy.name = name.clone();
            rename_copied_features(&mut copy, id);
            let source_occurrence = document
                .occurrences
                .iter()
                .find(|item| &item.part == part)
                .cloned();
            let mut new_occurrence = source_occurrence.unwrap_or(Occurrence {
                placements: Default::default(),
                id: occurrence.clone(),
                name: occurrence_name.clone(),
                part: id.clone(),
                parent: None,
                frame: None,
                pattern: None,
                mirror: None,
                position: vec![],
                rotation: vec![],
                visible: true,
                color: None,
                fastener: None,
            });
            new_occurrence.id = occurrence.clone();
            new_occurrence.name = occurrence_name.clone();
            new_occurrence.part = id.clone();
            document.parts.push(copy);
            document.occurrences.push(new_occurrence);
            vec![format!("part:duplicate:{part}->{id}")]
        }
        Edit::RemovePart { part } => {
            let index = document
                .parts
                .iter()
                .position(|item| &item.id == part)
                .ok_or_else(|| {
                    Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
                })?;
            document.parts.remove(index);
            document.occurrences.retain(|item| &item.part != part);
            let live = document
                .occurrences
                .iter()
                .map(|item| item.id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            for output in &mut document.outputs {
                output.occurrences.retain(|id| live.contains(id.as_str()));
            }
            document
                .outputs
                .retain(|output| !output.occurrences.is_empty());
            vec![format!("part:remove:{part}")]
        }
        Edit::SetAnnotations { annotations } => {
            document.annotations = annotations.clone();
            vec!["annotations".into()]
        }
        Edit::SetMates { mates } => {
            document.mates = mates.clone();
            mates
                .iter()
                .map(|mate| format!("mate:{}", mate.id))
                .collect()
        }
        Edit::SetJoints { joints } => {
            document.joints = joints.clone();
            joints
                .iter()
                .map(|joint| format!("joint:{}", joint.id))
                .collect()
        }
        Edit::SetConstraints { constraints } => {
            document.constraints = constraints.clone();
            constraints
                .iter()
                .map(|constraint| format!("constraint:{}", constraint.id))
                .collect()
        }
        Edit::SetMounts { mounts } => {
            document.mounts = mounts.clone();
            mounts
                .iter()
                .map(|mount| format!("mount:{}", mount.id))
                .collect()
        }
        Edit::Batch { edits } => {
            let snapshot = document.clone();
            let mut changes = Vec::new();
            for inner in edits {
                match apply(document, inner, sources) {
                    Ok(inner_changes) => changes.extend(inner_changes),
                    Err(error) => {
                        *document = snapshot;
                        return Err(error);
                    }
                }
            }
            changes
        }
        Edit::SetPartParameter {
            part,
            parameter,
            value,
        } => {
            if !document.parameters.contains_key(parameter) {
                return Err(Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Unknown parameter `{parameter}`"),
                )
                .with_details(json!({"part": part, "parameter": parameter})));
            }
            let part_ref = part_mut(document, part)?;
            if part_ref.link.is_some() {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Part `{part}` is linked; make the occurrence independent before overriding parameters"
                    ),
                )
                .with_details(json!({"part": part, "parameter": parameter})));
            }
            match value {
                Some(value) => {
                    part_ref
                        .parameter_overrides
                        .insert(parameter.clone(), value.clone());
                    vec![format!("part:override:{part}:{parameter}")]
                }
                None => {
                    part_ref.parameter_overrides.remove(parameter);
                    vec![format!("part:override:clear:{part}:{parameter}")]
                }
            }
        }
        Edit::MakeIndependent {
            occurrence,
            new_part,
            new_name,
        } => {
            let occurrence_ref = document
                .occurrences
                .iter()
                .find(|item| item.id == *occurrence)
                .cloned()
                .ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("Unknown occurrence `{occurrence}`"),
                    )
                })?;
            if document.parts.iter().any(|part| part.id == *new_part) {
                return Err(Error::domain(
                    "DUPLICATE_ID",
                    format!("Part `{new_part}` already exists"),
                ));
            }
            let source_index = document
                .parts
                .iter()
                .position(|part| part.id == occurrence_ref.part)
                .ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("Occurrence `{occurrence}` points at a missing part"),
                    )
                })?;
            let source = document.parts[source_index].clone();
            if source.link.is_some() {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Occurrence `{occurrence}` uses linked definition `{}`; open the source file to edit it, or copy the part into this file first",
                        source.id
                    ),
                )
                .with_details(json!({
                    "occurrence": occurrence,
                    "part": source.id,
                    "operation": "make_independent"
                })));
            }
            let sibling_count = document
                .occurrences
                .iter()
                .filter(|item| item.part == source.id)
                .count();
            if sibling_count <= 1 {
                return Ok(vec![format!(
                    "occurrence:already_independent:{occurrence}"
                )]);
            }
            let mut copy = source;
            pin_part_parameters(document, &mut copy)?;
            copy.id = new_part.clone();
            copy.name = new_name.clone();
            let renamed = rename_copied_features(&mut copy, new_part);
            document.parts.push(copy);
            if let Some(target) = document
                .occurrences
                .iter_mut()
                .find(|item| item.id == *occurrence)
            {
                target.part = new_part.clone();
            }
            let mut made = vec![
                format!("occurrence:make_independent:{occurrence}"),
                format!("part:add:{new_part}"),
            ];
            made.extend(
                renamed
                    .into_iter()
                    .map(|(old, new)| format!("feature:renamed:{old}->{new}")),
            );
            made
        }
        Edit::SetGenerator { name, generator } => {
            if !super::doc::valid_id(name) || name.len() > 128 {
                return Err(invalid(format!("Generator name `{name}` is invalid")));
            }
            document.generators.insert(name.clone(), generator.clone());
            vec![format!("generator:set:{name}")]
        }
        Edit::RemoveGenerator { name } => {
            let used = document.parts.iter().any(|part| {
                part.features.iter().any(|feature| {
                    feature.kind == "generator"
                        && feature.params.get("generator").and_then(Value::as_str) == Some(name.as_str())
                })
            });
            if used {
                return Err(Error::domain(
                    "INVALID_EDIT",
                    format!("Generator `{name}` is still used by a feature; detach or remove the feature first"),
                )
                .with_details(json!({"generator": name})));
            }
            if document.generators.remove(name).is_none() {
                return Err(Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Unknown generator `{name}`"),
                )
                .with_details(json!({"generator": name})));
            }
            vec![format!("generator:remove:{name}")]
        }
        Edit::DetachGenerator { part, feature } => {
            let feature = canonical_feature_id(document, part, feature);
            let report = detach_report(document, part, &feature, sources).map_err(|error| {
                error.with_details(json!({
                    "part": part,
                    "feature": feature,
                    "operation": "detach_generator"
                }))
            })?;
            if !report.rejected.is_empty() {
                return Err(Error::domain(
                    "DETACH_UNSUPPORTED",
                    format!(
                        "Feature `{feature}` cannot be converted to editable steps: {}",
                        report.rejected.join("; ")
                    ),
                )
                .with_details(json!({
                    "part": part,
                    "feature": feature,
                    "rejected": report.rejected,
                    "loss": report.loss
                })));
            }
            let (part_index, feature_index_value) = {
                let part_ref = document
                    .parts
                    .iter()
                    .position(|item| &item.id == part)
                    .ok_or_else(|| {
                        Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
                    })?;
                let feature_index_value = feature_index(&document.parts[part_ref], &feature)?;
                (part_ref, feature_index_value)
            };
            // References to the generator feature's declared outputs resolve to
            // the emitted native feature IDs and a concrete role those native
            // features publish; references to generated IDs stay.
            for reference in &mut document.parts[part_index].references {
                if reference.feature == *feature {
                    let generated = report.outputs.get(&reference.role).ok_or_else(|| {
                        invalid(format!(
                            "Generator output `{}` is missing; detach would lose the reference",
                            reference.role
                        ))
                        .with_details(json!({
                            "part": part,
                            "feature": feature,
                            "output": reference.role
                        }))
                    })?;
                    let kind = report
                        .features
                        .iter()
                        .find(|item| &item.id == generated)
                        .map(|item| item.kind.as_str())
                        .ok_or_else(|| {
                            invalid(format!(
                                "Generator output `{}` did not produce a native feature for reference `{}`",
                                reference.role, reference.id
                            ))
                        })?;
                    let role = detached_output_role(kind, &reference.role).ok_or_else(|| {
                        Error::domain(
                            "DETACH_UNSUPPORTED",
                            format!(
                                "Reference `{}` targets output `{}` of kind `{kind}`, which publishes no native role",
                                reference.id, reference.role
                            ),
                        )
                        .with_details(json!({
                            "part": part,
                            "feature": feature,
                            "reference": reference.id,
                            "output": reference.role,
                            "kind": kind
                        }))
                    })?;
                    reference.feature = generated.clone();
                    reference.role = role.clone();
                    if reference.slot.is_some() {
                        reference.slot = Some(super::doc::ReferenceSlot::of_role(&role));
                    }
                }
            }
            let part_ref = &mut document.parts[part_index];
            part_ref.features.splice(
                feature_index_value..=feature_index_value,
                report.features.iter().cloned(),
            );
            let mut changes = vec![format!("feature:detach:{feature}")];
            for (key, params) in &report.frozen {
                changes.push(format!(
                    "feature:frozen:{key}={}",
                    serde_json::to_string(params).unwrap_or_default()
                ));
            }
            for binding in &report.bindings {
                changes.push(format!("binding:frozen:{binding}"));
            }
            if let Some(loss) = &report.loss {
                changes.push(format!("detach:loss:{loss}"));
            }
            changes
        }
    };
    Ok(changes)
}

/// Result of previewing a generator detach: the typed features that replace the
/// generator, the frozen values, the bindings that stop being live, and any
/// conversion that is unsupported instead of losing meaning silently.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DetachReport {
    pub features: Vec<Feature>,
    /// Emitted key -> frozen literal parameters.
    pub frozen: BTreeMap<String, Value>,
    /// Declared output -> native feature ID the reference is remapped to.
    pub outputs: BTreeMap<String, String>,
    /// Input binding names whose live value becomes a fixed number.
    pub bindings: Vec<String>,
    /// Conversions that would lose meaning; a non-empty list rejects the detach.
    pub rejected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss: Option<String>,
}

/// Choose the native role a generator output reference binds to after detach.
/// An output alias names a whole emitted feature; once detached, the reference
/// is preserved against the first published native role of that feature kind.
/// Operations that publish no roles cannot represent the reference.
fn detached_output_role(kind: &str, output: &str) -> Option<String> {
    let spec = super::registry::operation(kind)?;
    if spec.roles.contains(&output) {
        return Some(output.to_owned());
    }
    spec.roles.first().map(|role| (*role).to_owned())
}

/// Inspect a generator feature for detach without changing anything: remap keys
/// to native feature IDs, preserve what is expressible, preview frozen values
/// and reject conversions whose result would be ambiguous.
pub fn detach_report(
    document: &Document,
    part: &str,
    feature: &str,
    sources: &BTreeMap<String, String>,
) -> Result<DetachReport> {
    let resolved = document.resolve_parameters()?;
    let part_ref = document.parts.iter().find(|item| item.id == part).ok_or_else(|| {
        Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part}`"))
            .with_details(json!({"part": part}))
    })?;
    let index = feature_index(part_ref, feature)?;
    let generator_feature = &part_ref.features[index];
    if generator_feature.kind != "generator" {
        return Err(invalid(format!(
            "Feature `{feature}` is not a generator and cannot be detached"
        ))
        .with_details(json!({"part": part, "feature": feature})));
    }
    if generator_feature.suppressed {
        return Err(invalid(format!(
            "Generator feature `{feature}` is suppressed; unsuppress it before detaching"
        ))
        .with_details(json!({"part": part, "feature": feature})));
    }
    let generator_id = generator_feature
        .params
        .get("generator")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Generator feature is missing its generator"))?
        .to_owned();
    let generator = document.generators.get(&generator_id).cloned().ok_or_else(|| {
        Error::domain(
            "UNKNOWN_REFERENCE",
            format!("Generator `{generator_id}` is missing"),
        )
    })?;
    let inputs = super::generator::resolve_inputs(&generator, document, &resolved)?;
    let expansion = super::generator::expand(
        &generator_id,
        &generator,
        &inputs,
        sources,
        &format!("detach:{part}:{feature}"),
    )?;
    let mut features = Vec::new();
    let mut frozen = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    for emitted in &expansion.features {
        let feature_id = super::generator::generated_feature_id(&generator_feature.id, &emitted.key);
        let params: BTreeMap<String, Value> = emitted
            .params
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        frozen.insert(emitted.key.clone(), emitted.params.clone());
        features.push(Feature {
            id: feature_id,
            kind: emitted.kind.clone(),
            operation: Some(emitted.operation.clone()),
            suppressed: false,
            params,
        });
    }
    for (output, key) in &expansion.outputs {
        outputs.insert(
            output.clone(),
            super::generator::generated_feature_id(&generator_feature.id, key),
        );
    }
    let mut rejected = Vec::new();
    // Two declared outputs that resolve to the same emitted feature cannot be
    // told apart after conversion, so a reference would become ambiguous.
    let mut targets = BTreeSet::new();
    for (output, target) in &outputs {
        if !targets.insert(target.clone()) {
            rejected.push(format!(
                "output `{output}` aliases another output's feature and cannot be remapped unambiguously"
            ));
        }
    }
    // A reference that targets a generator output alias must bind to a native
    // role the emitted feature actually publishes after conversion.
    let mut remapped_references = Vec::new();
    for reference in &part_ref.references {
        if reference.feature != generator_feature.id {
            continue;
        }
        let Some(target) = outputs.get(&reference.role) else {
            rejected.push(format!(
                "reference `{}` names output `{}` which the generator does not declare",
                reference.id, reference.role
            ));
            continue;
        };
        let Some(kind) = features
            .iter()
            .find(|feature| &feature.id == target)
            .map(|feature| feature.kind.as_str())
        else {
            rejected.push(format!(
                "reference `{}` names output `{}` which emitted no native feature",
                reference.id, reference.role
            ));
            continue;
        };
        match detached_output_role(kind, &reference.role) {
            Some(role) => {
                if role != reference.role {
                    remapped_references.push(format!("{} -> {role}", reference.role));
                }
            }
            None => rejected.push(format!(
                "reference `{}` targets output `{}` of kind `{kind}`, which publishes no native role",
                reference.id, reference.role
            )),
        }
    }
    let bindings: Vec<String> = generator
        .inputs
        .iter()
        .filter(|(_, binding)| {
            matches!(
                binding,
                super::generator::GeneratorBinding::Parameter { .. }
                    | super::generator::GeneratorBinding::Measurement { .. }
            )
        })
        .map(|(name, _)| name.clone())
        .collect();
    let mut losses = Vec::new();
    if !bindings.is_empty() {
        losses.push(format!(
            "Bound values ({}) become fixed numbers; later edits to the bound parameters no longer change this feature.",
            bindings.join(", ")
        ));
    }
    if !remapped_references.is_empty() {
        losses.push(format!(
            "Output references ({}) bind to the emitted feature's native role instead of the generator output alias.",
            remapped_references.join(", ")
        ));
    }
    let loss = if losses.is_empty() {
        None
    } else {
        Some(losses.join(" "))
    };
    Ok(DetachReport {
        features,
        frozen,
        outputs,
        bindings,
        rejected,
        loss,
    })
}

/// Which replayed descendants no longer compile on their own. Each candidate
/// is removed in turn; a model that compiles without a feature names it as the
/// invalid descendant.
fn invalid_descendants(
    document: &Document,
    sources: &BTreeMap<String, String>,
    part: &str,
    descendants: &[Feature],
) -> Vec<String> {
    let mut invalid = Vec::new();
    for descendant in descendants {
        let mut probe = document.clone();
        if let Some(part_ref) = probe.parts.iter_mut().find(|item| item.id == part) {
            part_ref.features.retain(|feature| feature.id != descendant.id);
            part_ref.references.retain(|reference| {
                reference.feature != descendant.id
                    && !reference
                        .feature
                        .starts_with(&format!("{}:", descendant.id))
            });
        }
        match probe.compile_with_sources(sources) {
            Ok(_) => invalid.push(descendant.id.clone()),
            Err(_) => {}
        }
    }
    invalid
}

/// Result of one-shot internal authoring: typed native features ready to add
/// through an ordinary transaction. The authoring source is never saved and no
/// generator definition enters the document.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AuthorOnce {
    pub features: Vec<Feature>,
    /// Declared output name -> typed feature ID.
    pub outputs: BTreeMap<String, String>,
    pub source_digest: String,
    /// Always false: one-shot authoring persists no source and no definition.
    pub persisted: bool,
    pub loss: String,
}

/// Author typed features once from a generator without saving its source.
///
/// Decision (F07): ordinary typed edits and parameter patches cover the whole
/// fixture set, so the product has no authoring API. Internal agent tools may
/// still evaluate logic once through this helper and commit the resulting
/// typed features; the model keeps live typed steps and reopening it needs no
/// authoring script.
///
pub fn author_once(
    document: &Document,
    generator_id: &str,
    generator: &Generator,
    sources: &BTreeMap<String, String>,
    upstream: &str,
) -> Result<AuthorOnce> {
    super::generator::check_runtime_pin(generator)?;
    let resolved = document.resolve_parameters()?;
    let inputs = super::generator::resolve_inputs(generator, document, &resolved)?;
    let expansion = super::generator::expand(generator_id, generator, &inputs, sources, upstream)?;
    let mut features = Vec::new();
    for emitted in &expansion.features {
        let params: BTreeMap<String, Value> = emitted
            .params
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        features.push(Feature {
            id: super::generator::generated_feature_id(generator_id, &emitted.key),
            kind: emitted.kind.clone(),
            operation: Some(emitted.operation.clone()),
            suppressed: false,
            params,
        });
    }
    let outputs = expansion
        .outputs
        .iter()
        .map(|(output, key)| {
            (
                output.clone(),
                super::generator::generated_feature_id(generator_id, key),
            )
        })
        .collect();
    Ok(AuthorOnce {
        features,
        outputs,
        source_digest: expansion.source_digest,
        persisted: false,
        loss: "Authored steps hold the values computed for this request; later changes are ordinary typed edits."
            .into(),
    })
}

/// Recorded F07 decision: one-shot authoring is an internal agent helper, not a
/// product API, and never saves source into the model.
pub fn authoring_decision() -> Value {
    json!({
        "feature": "one-shot authoring",
        "decision": "internal helper only",
        "alternatives": [
            {"option": "typed edits and parameter patches only", "outcome": "default product path; covers every fixture change"},
            {"option": "one-shot internal generator evaluation", "outcome": "implemented as `author_once`; returns typed features, saves no source"}
        ],
        "reason": "Saved bindings must remain live and literal results must stay fixed; a persisted authoring script would need reopening logic the model does not require."
    })
}

/// Build a cross-document copy with unique remapped part, feature and
/// reference IDs while retaining geometry, labels and the source pose.
pub fn copy_part(
    document: &Document,
    part_id: &str,
    new_part_id: &str,
    new_name: &str,
    occurrence_id: &str,
    occurrence_name: &str,
) -> Result<Edit> {
    let source = document
        .parts
        .iter()
        .find(|part| part.id == part_id)
        .cloned()
        .ok_or_else(|| Error::domain("UNKNOWN_REFERENCE", format!("Unknown part `{part_id}`")))?;
    let mut copy = source;
    copy.id = new_part_id.to_owned();
    copy.name = new_name.to_owned();
    rename_copied_features(&mut copy, new_part_id);
    let mut occurrence = document
        .occurrences
        .iter()
        .find(|item| item.part == part_id)
        .cloned()
        .unwrap_or(Occurrence {
            placements: Default::default(),
            id: occurrence_id.to_owned(),
            name: occurrence_name.to_owned(),
            part: new_part_id.to_owned(),
            parent: None,
            frame: None,
            pattern: None,
            mirror: None,
            position: vec![],
            rotation: vec![],
            visible: true,
            color: None,
            fastener: None,
        });
    occurrence.id = occurrence_id.to_owned();
    occurrence.name = occurrence_name.to_owned();
    occurrence.part = new_part_id.to_owned();
    let mut edits = Vec::new();
    for feature in &copy.features {
        if feature.kind != "generator" {
            continue;
        }
        if let Some(name) = feature.params.get("generator").and_then(Value::as_str)
            && let Some(generator) = document.generators.get(name)
        {
            edits.push(Edit::SetGenerator {
                name: name.to_owned(),
                generator: generator.clone(),
            });
        }
    }
    edits.push(Edit::AddPart {
        part: copy,
        occurrence,
    });
    if edits.len() == 1 {
        Ok(edits.remove(0))
    } else {
        Ok(Edit::Batch { edits })
    }
}

#[cfg(test)]
mod tests {
    use super::super::doc::tests_support::plate;
    use super::*;

    #[test]
    fn commit_undo_redo_restore_identity() {
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        let preview = session
            .preview(
                revision,
                &Edit::SetParameter {
                    name: "hole".into(),
                    value: ExprValue::Number(8.0),
                },
            )
            .unwrap();
        assert_eq!(preview.revision, revision + 1);
        let edit = Edit::SetParameter {
            name: "hole".into(),
            value: ExprValue::Number(8.0),
        };
        let committed = session.commit(revision, edit).unwrap();
        assert_eq!(
            committed.compiled.plan.parts[0].features[1].params["diameter"],
            json!(8.0)
        );
        let undone = session.undo().unwrap();
        assert_eq!(
            session.document().parameters["hole"].expression,
            Some(ExprValue::Text("width / 10".into()))
        );
        assert_eq!(undone.digest, session.digest());
        session.redo().unwrap();
        assert_eq!(
            session.document().parameters["hole"].value,
            Some(ExprValue::Number(8.0))
        );
    }

    #[test]
    fn updating_a_feature_keeps_the_params_it_does_not_name() {
        let mut session = Session::new(plate()).unwrap();
        let mut update = |params: Value| {
            let revision = session.revision();
            let edit = serde_json::from_value(json!({
                "kind": "update_feature", "part": "part:plate", "feature": "feat:base",
                "params": params
            }))
            .unwrap();
            session.commit(revision, edit).unwrap();
            session.document().parts[0].features[0].params.clone()
        };
        update(json!({"at": [5.0, 6.0, 7.0], "anchor": "corner"}));
        let resized = update(json!({"size": ["width", "depth", 9.0]}));
        assert_eq!(resized["size"], json!(["width", "depth", 9.0]));
        assert_eq!(resized["at"], json!([5.0, 6.0, 7.0]));
        assert_eq!(resized["anchor"], json!("corner"));
        let cleared = update(json!({"at": null}));
        assert!(!cleared.contains_key("at"));
        assert_eq!(cleared["anchor"], json!("corner"));
    }

    #[test]
    fn stale_revisions_are_rejected_and_invalid_edits_keep_last_valid() {
        let mut session = Session::new(plate()).unwrap();
        let error = session
            .commit(
                99,
                Edit::SetParameter {
                    name: "hole".into(),
                    value: ExprValue::Number(8.0),
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "REVISION_CONFLICT");
        let revision = session.revision();
        let error = session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "hole".into(),
                    value: ExprValue::Number(0.0),
                },
            )
            .unwrap_err();
        assert!(matches!(
            error.code(),
            "INVALID_PARAMETER" | "INVALID_EXPRESSION" | "PARAMETER_OUT_OF_RANGE"
        ));
        assert!(session.stale());
        assert!(session.document().parameters["hole"].value == Some(ExprValue::Number(0.0)));
        assert_eq!(
            session.last_valid().parameters["hole"].expression,
            Some(ExprValue::Text("width / 10".into()))
        );
        session.revert_invalid().unwrap();
        assert!(!session.stale());
        assert_eq!(session.document(), session.last_valid());
    }

    #[test]
    fn duplicate_and_copy_remap_ids_without_changing_geometry() {
        let mut session = Session::new(plate()).unwrap();
        let before = session.compiled().plan.parts[0].clone();
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::DuplicatePart {
                    part: "part:plate".into(),
                    id: "part:copy".into(),
                    name: "copied plate".into(),
                    occurrence: "occ:copy".into(),
                    occurrence_name: "copied plate".into(),
                },
            )
            .unwrap();
        assert_eq!(session.compiled().plan.parts.len(), 2);
        let copy = &session.compiled().plan.parts[1];
        assert_eq!(copy.id, "part:copy");
        assert_eq!(copy.features[0].id, "part:copy:feat:base");
        assert_eq!(copy.features[0].params, before.features[0].params);
        assert!(
            session
                .compiled()
                .plan
                .occurrences
                .iter()
                .any(|occ| occ.id == "occ:copy")
        );
        // Copy a part from another document into a fresh session model.
        let mut target = Session::new(plate()).unwrap();
        let edit = copy_part(
            session.document(),
            "part:copy",
            "part:imported",
            "imported plate",
            "occ:imported",
            "imported plate",
        )
        .unwrap();
        let revision = target.revision();
        target.commit(revision, edit).unwrap();
        assert!(
            target
                .compiled()
                .plan
                .parts
                .iter()
                .any(|part| part.id == "part:imported")
        );
        assert!(
            target
                .compiled()
                .plan
                .parts
                .iter()
                .find(|part| part.id == "part:imported")
                .unwrap()
                .features
                .iter()
                .all(|feature| feature.id.starts_with("part:imported:"))
        );
    }

    #[test]
    fn reorder_and_suppress_change_the_plan_and_restore_on_undo() {
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::SuppressFeature {
                    part: "part:plate".into(),
                    feature: "feat:hole".into(),
                    suppressed: true,
                },
            )
            .unwrap();
        assert!(session.compiled().plan.parts[0].features[1].suppressed);
        session.undo().unwrap();
        assert!(!session.compiled().plan.parts[0].features[1].suppressed);
    }

    const BOX_CODE: &str = "function generate(inputs) { const base = cad.box(\"base\", { size: [inputs.width, 4, 2] }); const bore = cad.cylinder(\"bore\", { diameter: 2, height: 10 }, \"cut\"); return { outputs: { main: base, hole: bore } }; }";
    const BOX_ALIAS_CODE: &str = "function generate(inputs) { const base = cad.box(\"base\", { size: [inputs.width, 4, 2] }); return { outputs: { main: base, hole: base } }; }";

    /// Managed store sources keyed by their canonical digest path.
    fn managed_sources(code: &str) -> BTreeMap<String, String> {
        let digest = crate::portable::bytes_hash(code.as_bytes());
        BTreeMap::from([(super::super::generator::managed_path(&digest), code.to_owned())])
    }

    fn managed_definition(
        code: &str,
        inputs: BTreeMap<String, super::super::generator::GeneratorBinding>,
        outputs: &[&str],
    ) -> Generator {
        Generator {
            api: super::super::generator::GENERATOR_API_VERSION,
            source: super::super::generator::GeneratorSource::managed(
                crate::portable::bytes_hash(code.as_bytes()),
            ),
            inputs,
            outputs: outputs.iter().map(|name| (*name).to_owned()).collect(),
            description: None,
        }
    }

    fn generator_box_document() -> Document {
        use super::super::generator::{GeneratorBinding, GENERATOR_API_VERSION};
        let mut document = Document::blank("Generated");
        document.parameters.insert(
            "width".into(),
            crate::native::Parameter {
                value: Some(ExprValue::Number(12.0)),
                expression: None,
                unit: "mm".into(),
                minimum: Some(1.0),
                maximum: Some(100.0),
                description: None,
            },
        );
        document.generators.insert(
            "gen:box".into(),
            crate::native::generator::Generator {
                api: GENERATOR_API_VERSION,
                source: super::super::generator::GeneratorSource::managed(
                    crate::portable::bytes_hash(BOX_CODE.as_bytes()),
                ),
                inputs: BTreeMap::from([
                    (
                        "width".into(),
                        GeneratorBinding::Parameter {
                            parameter: "width".into(),
                        },
                    ),
                    (
                        "fixed".into(),
                        GeneratorBinding::Value { value: json!(3.0) },
                    ),
                ]),
                outputs: vec!["main".into(), "hole".into()],
                description: None,
            },
        );
        document.parts.push(Part {
            link: None,
            id: "part:gen".into(),
            name: "generated".into(),
            material: None,
            color: None,
            features: vec![Feature {
                id: "feat:gen".into(),
                kind: "generator".into(),
                operation: None,
                suppressed: false,
                params: BTreeMap::from([("generator".into(), json!("gen:box"))]),
            }],
            references: vec![Reference {
                id: "ref:top".into(),
                feature: "feat:gen".into(),
                role: "main".into(),
                expected: super::super::doc::ExpectedCount::One,
                slot: Some(super::super::doc::ReferenceSlot::Output),
            }],
            parameter_overrides: BTreeMap::new(),
        });
        document.occurrences.push(Occurrence {
            placements: Default::default(),
            id: "occ:gen".into(),
            name: "generated".into(),
            part: "part:gen".into(),
            parent: None,
            frame: None,
            pattern: None,
            mirror: None,
            position: vec![],
            rotation: vec![],
            visible: true,
            color: None,
            fastener: None,
        });
        document.outputs.push(super::super::doc::Output {
            id: "out:main".into(),
            occurrences: vec!["occ:gen".into()],
            formats: vec!["step".into()],
        });
        document
    }

    #[test]
    fn generators_expand_with_live_bindings_and_references_or_fail_named() {
        let mut session = Session::new_with_sources(generator_box_document(), managed_sources(BOX_CODE)).unwrap();
        let part = &session.compiled().plan.parts[0];
        assert_eq!(part.features.len(), 2);
        assert_eq!(part.features[0].id, "feat:gen:base");
        assert_eq!(part.features[0].params["size"], json!([12.0, 4.0, 2.0]));
        assert_eq!(part.features[1].operation, "cut");
        assert_eq!(part.references[0].feature, "feat:gen:base");
        let info = part.features[0].generated.as_ref().unwrap();
        assert_eq!(info.owner_feature, "feat:gen");
        assert_eq!(info.key, "base");
        assert_eq!(info.output.as_deref(), Some("main"));
        assert!(info.line >= 1 && info.column >= 1);
        assert!(!info.document_revision.is_empty());
        // Parameter binding stays live across typed edits; literal stays fixed.
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "width".into(),
                    value: ExprValue::Number(24.0),
                },
            )
            .unwrap();
        assert_eq!(
            session.compiled().plan.parts[0].features[0].params["size"],
            json!([24.0, 4.0, 2.0])
        );
        // Removing an emitted key that a reference depends on fails visibly.
        let revision = session.revision();
        session.register_source(BOX_CODE);
        let edit = Edit::SetGenerator {
            name: "gen:box".into(),
            generator: managed_definition(
                BOX_CODE,
                BTreeMap::from([(
                    "width".into(),
                    super::super::generator::GeneratorBinding::Parameter {
                        parameter: "width".into(),
                    },
                )]),
                &["main", "hole"],
            ),
        };
        session.commit(revision, edit).unwrap();
        let revision = session.revision();
        session.register_source(BOX_ALIAS_CODE);
        let error = session
            .commit(
                revision,
                Edit::SetGenerator {
                    name: "gen:box".into(),
                    generator: managed_definition(
                        BOX_ALIAS_CODE,
                        BTreeMap::from([(
                            "width".into(),
                            super::super::generator::GeneratorBinding::Parameter {
                                parameter: "width".into(),
                            },
                        )]),
                        &["main", "hole"],
                    ),
                },
            )
            .unwrap_err();
        // hole aliasing base would be ambiguous for feature references; here
        // the output resolves to base and the two outputs share one feature,
        // which is rejected by reference role validation / output contract.
        assert!(matches!(
            error.code(),
            "GENERATOR_OUTPUT" | "GENERATOR_KEY_COLLISION" | "INVALID_EDIT"
        ));
    }

    #[test]
    fn detach_generator_freezes_values_remaps_references_and_is_undoable() {
        let mut session = Session::new_with_sources(generator_box_document(), managed_sources(BOX_CODE)).unwrap();
        let revision = session.revision();
        let preview = session
            .preview(
                revision,
                &Edit::DetachGenerator {
                    part: "part:gen".into(),
                    feature: "feat:gen".into(),
                },
            )
            .unwrap();
        assert!(preview.changes.iter().any(|change| change.starts_with("feature:frozen:")));
        assert!(preview.changes.iter().any(|change| change.starts_with("binding:frozen:")));
        let report = session.preview_detach("part:gen", "feat:gen").unwrap();
        assert_eq!(report.frozen["base"]["size"], json!([12.0, 4.0, 2.0]));
        assert_eq!(report.outputs["main"], "feat:gen:base");
        assert!(report.rejected.is_empty());
        assert!(report.loss.is_some());
        session
            .commit(
                revision,
                Edit::DetachGenerator {
                    part: "part:gen".into(),
                    feature: "feat:gen".into(),
                },
            )
            .unwrap();
        let part = &session.compiled().plan.parts[0];
        assert_eq!(part.features.len(), 2);
        assert!(part.features.iter().all(|feature| feature.generated.is_none()));
        assert_eq!(part.features[0].id, "feat:gen:base");
        assert_eq!(part.features[0].operation, "add");
        assert_eq!(part.features[0].params["size"], json!([12.0, 4.0, 2.0]));
        assert_eq!(part.references[0].feature, "feat:gen:base");
        // Detached literal values no longer change with the parameter.
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::DetachGenerator {
                    part: "part:gen".into(),
                    feature: "feat:gen".into(),
                },
            )
            .unwrap_err();
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "width".into(),
                    value: ExprValue::Number(30.0),
                },
            )
            .unwrap();
        assert_eq!(
            session.compiled().plan.parts[0].features[0].params["size"],
            json!([12.0, 4.0, 2.0])
        );
        session.undo().unwrap();
        session.undo().unwrap();
        assert!(
            session.compiled().plan.parts[0]
                .features
                .iter()
                .any(|feature| feature.generated.is_some())
        );
    }

    #[test]
    fn materials_can_be_added_assigned_and_removed() {
        let mut session = Session::new(plate()).unwrap();
        let before = session.document().clone();
        let part = before.parts[0].id.clone();
        let edit = |value: Value| serde_json::from_value::<Edit>(value).unwrap();
        let assign = json!({"kind": "set_part_material", "part": part, "material": "petg_cf"});
        let error = session
            .commit(session.revision(), edit(assign.clone()))
            .unwrap_err();
        assert!(error.to_string().contains("set_material first"), "{error}");
        session
            .commit(
                session.revision(),
                edit(json!({"kind": "batch", "edits": [
                    {"kind": "set_material", "name": "petg_cf", "material": {"density_kg_m3": 1290.0}},
                    assign,
                ]})),
            )
            .unwrap();
        assert_eq!(session.document().parts[0].material.as_deref(), Some("petg_cf"));
        assert_eq!(session.document().parts[0].features, before.parts[0].features);
        let remove = json!({"kind": "set_material", "name": "petg_cf", "material": null});
        let error = session
            .commit(session.revision(), edit(remove.clone()))
            .unwrap_err();
        assert!(error.to_string().contains("still used by"), "{error}");
        assert!(
            session
                .commit(
                    session.revision(),
                    edit(json!({"kind": "set_material", "name": "bad", "material": {"density_kg_m3": 0.0}})),
                )
                .is_err()
        );
        session.undo().unwrap();
        assert_eq!(session.document(), &before);
    }

    #[test]
    fn set_description_changes_only_the_document_description() {
        let mut session = Session::new(plate()).unwrap();
        let before = session.document().clone();
        let edit: Edit = serde_json::from_value(json!({
            "kind": "set_description",
            "description": " Motor mount for the feed axis "
        }))
        .unwrap();
        session.commit(session.revision(), edit).unwrap();
        let mut expected = before.clone();
        expected.description = "Motor mount for the feed axis".into();
        assert_eq!(session.document(), &expected);
        session.undo().unwrap();
        assert_eq!(session.document(), &before);
    }

    #[test]
    fn set_based_on_records_and_clears_the_source_file() {
        let mut session = Session::new(plate()).unwrap();
        let before = session.document().clone();
        let edit: Edit =
            serde_json::from_value(json!({"kind": "set_based_on", "path": "mesh/box.stl"}))
                .unwrap();
        session.commit(session.revision(), edit).unwrap();
        let mut expected = before.clone();
        expected.based_on = Some("mesh/box.stl".into());
        assert_eq!(session.document(), &expected);
        for clear in [
            json!({"kind": "set_based_on", "path": null}),
            json!({"kind": "set_based_on"}),
        ] {
            let edit: Edit = serde_json::from_value(clear).unwrap();
            session.commit(session.revision(), edit).unwrap();
            assert_eq!(session.document(), &before);
            session.undo().unwrap();
            assert_eq!(session.document(), &expected);
        }
    }

    #[test]
    fn batch_is_atomic_and_one_undo_step_and_make_independent_copies_a_part() {
        let mut session = Session::new_with_sources(generator_box_document(), managed_sources(BOX_CODE)).unwrap();
        let before = session.document().clone();
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::Batch {
                    edits: vec![
                        Edit::SetParameter {
                            name: "width".into(),
                            value: ExprValue::Number(20.0),
                        },
                        Edit::RenamePart {
                            part: "part:gen".into(),
                            name: "renamed".into(),
                        },
                    ],
                },
            )
            .unwrap();
        assert_eq!(session.document().parts[0].name, "renamed");
        assert_eq!(
            session.document().parameters["width"].value,
            Some(ExprValue::Number(20.0))
        );
        // A failing inner edit rolls the whole batch back.
        let revision = session.revision();
        let failing = Edit::Batch {
            edits: vec![
                Edit::RenamePart {
                    part: "part:gen".into(),
                    name: "partial".into(),
                },
                Edit::RemoveFeature {
                    part: "part:gen".into(),
                    feature: "feat:missing".into(),
                },
            ],
        };
        let error = session.preview(revision, &failing).unwrap_err();
        assert_eq!(error.code(), "UNKNOWN_REFERENCE");
        assert_eq!(session.document().parts[0].name, "renamed");
        // One undo rolls the whole successful batch back.
        session.undo().unwrap();
        assert_eq!(session.document(), &before);

        // Two occurrences share one part; MakeIndependent gives one its own copy.
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::AddOccurrence {
                    occurrence: Occurrence {
                        placements: Default::default(),
                        id: "occ:copy".into(),
                        name: "plate copy".into(),
                        part: "part:plate".into(),
                        parent: None,
                        frame: None,
                        pattern: None,
                        mirror: None,
                        position: vec![],
                        rotation: vec![],
                        visible: true,
                        color: None,
                        fastener: None,
                    },
                },
            )
            .unwrap();
        let revision = session.revision();
        let made = session
            .commit(
                revision,
                Edit::MakeIndependent {
                    occurrence: "occ:copy".into(),
                    new_part: "part:plate-copy".into(),
                    new_name: "plate copy".into(),
                },
            )
            .unwrap();
        assert!(
            made.changes
                .contains(&"feature:renamed:feat:hole->part:plate-copy:feat:hole".to_string())
        );
        // The pre-copy feature ID still resolves to the copy's feature, and only the copy changes.
        let revision = session.revision();
        let updated = session
            .commit(
                revision,
                Edit::UpdateFeature {
                    part: "part:plate-copy".into(),
                    feature: "feat:hole".into(),
                    params: std::collections::BTreeMap::from([(
                        "diameter".to_string(),
                        json!(6.0),
                    )]),
                },
            )
            .unwrap();
        assert!(
            updated
                .changes
                .contains(&"feature:update:part:plate-copy:feat:hole".to_string())
        );
        let hole_diameter = |part: &str| {
            session
                .document()
                .parts
                .iter()
                .find(|item| item.id == part)
                .unwrap()
                .features
                .iter()
                .find(|feature| feature.kind == "hole")
                .unwrap()
                .params["diameter"]
                .clone()
        };
        assert_eq!(hole_diameter("part:plate-copy"), json!(6.0));
        assert_eq!(hole_diameter("part:plate"), json!("hole"));
        assert_eq!(session.compiled().plan.parts.len(), 2);
        assert_eq!(
            session
                .document()
                .occurrences
                .iter()
                .find(|item| item.id == "occ:copy")
                .unwrap()
                .part,
            "part:plate-copy"
        );
        assert!(
            session.document().parts[1]
                .features
                .iter()
                .all(|feature| feature.id.starts_with("part:plate-copy:"))
        );
    }

    #[test]
    fn rename_copied_features_remaps_edge_roles_but_not_expressions() {
        let mut part = plate().parts[0].clone();
        part.features[1].params.insert(
            "edges".into(),
            json!([
                {"between": ["feat:base/top", "feat:hole/wall"]},
                {"of": "feat:base/top"},
                {"of": "width/2"}
            ]),
        );
        part.features[1]
            .params
            .insert("expression".into(), json!("width/2"));
        let renamed = rename_copied_features(&mut part, "part:plate-copy");
        assert_eq!(
            renamed,
            vec![
                (
                    "feat:base".to_string(),
                    "part:plate-copy:feat:base".to_string()
                ),
                (
                    "feat:hole".to_string(),
                    "part:plate-copy:feat:hole".to_string()
                ),
            ]
        );
        assert_eq!(part.features[0].id, "part:plate-copy:feat:base");
        assert_eq!(part.references[0].feature, "part:plate-copy:feat:base");
        let edges = &part.features[1].params["edges"];
        assert_eq!(
            edges[0]["between"],
            json!([
                "part:plate-copy:feat:base/top",
                "part:plate-copy:feat:hole/wall"
            ])
        );
        assert_eq!(edges[1]["of"], json!("part:plate-copy:feat:base/top"));
        assert_eq!(edges[2]["of"], json!("width/2"));
        assert_eq!(part.features[1].params["expression"], json!("width/2"));
    }

    #[test]
    fn rollback_inspection_is_separate_from_undo_and_labels_the_stale_view() {
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        let digest = session.digest().to_owned();
        let view = session.rollback_for_inspection("part:plate", 1).unwrap();
        assert_eq!(view.part, "part:plate");
        assert_eq!(view.features, 1);
        assert_eq!(view.hidden, vec!["feat:hole".to_owned()]);
        assert_eq!(view.plan.parts[0].features.len(), 1);
        // Inspection never moves the committed model, revision or undo stack.
        assert_eq!(session.revision(), revision);
        assert_eq!(session.digest(), digest);
        assert_eq!(session.document().parts[0].features.len(), 2);
        assert!(!session.can_undo());
        assert_eq!(session.view_state(), ViewState::RollbackInspection);
        let label = session.stale_view().unwrap();
        assert!(label.label.contains("Inspecting history at step 1"));
        assert_eq!(label.committed_digest, digest);
        let block = session.export_block().unwrap();
        assert_eq!(block.reason, "rollback_inspection");
        assert!(block.message.contains("Resume"));
        // Leaving inspection restores the committed view with no undo entry.
        assert!(session.resume_latest().is_some());
        assert_eq!(session.view_state(), ViewState::Committed);
        assert!(session.stale_view().is_none());
        assert!(session.export_block().is_none());
        assert!(!session.can_undo());

        // A committed edit is undoable and separate from inspection state.
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "width".into(),
                    value: ExprValue::Number(120.0),
                },
            )
            .unwrap();
        assert_eq!(session.revision(), 1);
        assert!(session.accepts_response(1));
        assert!(!session.accepts_response(0));
        assert_eq!(session.accept_response(1, "geometry"), Some("geometry"));
        assert_eq!(session.accept_response(0, "stale"), None);
        session.undo().unwrap();
        assert_eq!(session.document().parameters["width"].value, Some(ExprValue::Number(100.0)));
        assert_eq!(session.view_state(), ViewState::Committed);
    }

    #[test]
    fn invalid_drafts_keep_last_valid_geometry_and_block_export() {
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        let error = session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "hole".into(),
                    value: ExprValue::Number(0.0),
                },
            )
            .unwrap_err();
        assert!(error.code().starts_with("INVALID") || error.code() == "PARAMETER_OUT_OF_RANGE");
        assert_eq!(session.view_state(), ViewState::InvalidDraft);
        assert!(session.stale());
        let label = session.stale_view().unwrap();
        assert!(label.label.contains("last valid geometry"));
        assert_eq!(label.committed_revision, session.revision());
        let block = session.export_block().unwrap();
        assert_eq!(block.reason, "invalid_draft");
        // The draft is visible but the committed revision is untouched.
        assert_eq!(
            session.last_valid().parameters["hole"].expression,
            Some(ExprValue::Text("width / 10".into()))
        );
        session.revert_invalid().unwrap();
        assert_eq!(session.view_state(), ViewState::Committed);
        assert!(session.export_block().is_none());
    }

    #[test]
    fn editing_at_a_rollback_point_replays_descendants_or_names_invalid_ones() {
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        // Edit the base while feature 2 is hidden, then replay the hole.
        let preview = session
            .commit_at_rollback(
                revision,
                "part:plate",
                1,
                Edit::SetParameter {
                    name: "width".into(),
                    value: ExprValue::Number(120.0),
                },
            )
            .unwrap();
        assert!(preview.changes.iter().any(|change| change.starts_with("rollback:edit:")));
        assert!(preview.changes.iter().any(|change| change == "feature:replayed:feat:hole"));
        let part = &session.compiled().plan.parts[0];
        assert_eq!(part.features.len(), 2);
        assert_eq!(part.features[1].params["diameter"], json!(12.0));
        assert_eq!(session.view_state(), ViewState::Committed);
        // The transaction is one undo step and redo restores exactly it.
        let committed = session.digest().to_owned();
        session.undo().unwrap();
        assert_eq!(session.document().parameters["width"].value, Some(ExprValue::Number(100.0)));
        session.redo().unwrap();
        assert_eq!(session.digest(), committed);

        // A descendant that no longer builds fails visibly and commits nothing.
        let revision = session.revision();
        let before = session.document().clone();
        let error = session
            .commit_at_rollback(
                revision,
                "part:plate",
                1,
                Edit::RemoveParameter {
                    name: "hole".into(),
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "ROLLBACK_DESCENDANTS_INVALID");
        let details = error.to_string();
        assert!(details.contains("feat:hole"), "{details}");
        assert_eq!(session.document(), &before);
        assert_eq!(session.revision(), revision);
    }

    #[test]
    fn detach_rejects_ambiguous_output_aliasing_instead_of_losing_a_reference() {
        let mut document = generator_box_document();
        document.generators.insert(
            "gen:box".into(),
            managed_definition(
                BOX_ALIAS_CODE,
                BTreeMap::from([(
                    "width".into(),
                    super::super::generator::GeneratorBinding::Parameter {
                        parameter: "width".into(),
                    },
                )]),
                &["main", "hole"],
            ),
        );
        let source_before = document.clone();
        let mut sources = managed_sources(BOX_CODE);
        sources.extend(managed_sources(BOX_ALIAS_CODE));
        // Two outputs naming the same emitted feature are ambiguous: the output
        // contract rejects them before any session can publish the document, so
        // the reference is never silently dropped or rebound.
        let error = match Session::new_with_sources(document.clone(), sources.clone()) {
            Ok(_) => panic!("ambiguous output aliasing must not compile into a session"),
            Err(error) => error,
        };
        assert_eq!(error.code(), "GENERATOR_OUTPUT");
        assert!(
            error.to_string().contains("already used by another output"),
            "the alias must be named: {error}"
        );
        assert_eq!(document.parts[0].references, source_before.parts[0].references);
        let error = detach_report(&document, "part:gen", "feat:gen", &sources).unwrap_err();
        assert_eq!(error.code(), "GENERATOR_OUTPUT");
    }

    #[test]
    fn author_once_returns_typed_features_without_saving_source_or_definition() {
        let mut document = Document::blank("Authored");
        document.parameters.insert(
            "width".into(),
            crate::native::Parameter {
                value: Some(ExprValue::Number(12.0)),
                expression: None,
                unit: "mm".into(),
                minimum: None,
                maximum: None,
                description: None,
            },
        );
        let sources = managed_sources(BOX_CODE);
        let definition = managed_definition(
            BOX_CODE,
            BTreeMap::from([(
                "width".into(),
                super::super::generator::GeneratorBinding::Parameter {
                    parameter: "width".into(),
                },
            )]),
            &["main", "hole"],
        );
        let authored = author_once(&document, "gen:authored", &definition, &sources, "u").unwrap();
        assert!(!authored.persisted);
        assert_eq!(authored.features.len(), 2);
        assert_eq!(authored.features[0].id, "gen:authored:base");
        assert_eq!(authored.features[0].params["size"], json!([12.0, 4.0, 2.0]));
        assert_eq!(authored.features[1].operation.as_deref(), Some("cut"));
        assert_eq!(authored.outputs["main"], "gen:authored:base");
        assert!(authored.source_digest.len() == 64);
        // No generator definition or source enters the document.
        assert!(document.generators.is_empty());
        assert!(document.parts.is_empty());
        let decision = authoring_decision();
        assert_eq!(decision["decision"], json!("internal helper only"));
    }

    /// C09 differential helper: the incrementally maintained session must
    /// compile to exactly the cold plan of its own document after every edit,
    /// undo and redo.
    fn assert_incremental_matches_cold(session: &Session) {
        // A stale draft keeps the last valid geometry visible, so compare that.
        let document = if session.stale() {
            session.last_valid()
        } else {
            session.document()
        };
        let warm = if session.stale() {
            session.last_valid_compiled().plan.clone()
        } else {
            session.compiled().plan.clone()
        };
        let cold = document.compile_with_sources(session.sources()).unwrap().plan;
        assert_eq!(warm.parts.len(), cold.parts.len());
        for (warm_part, cold_part) in warm.parts.iter().zip(cold.parts.iter()) {
            assert_eq!(warm_part.key, cold_part.key, "part key drift");
            assert_eq!(
                warm_part
                    .features
                    .iter()
                    .map(|feature| feature.id.clone())
                    .collect::<Vec<_>>(),
                cold_part
                    .features
                    .iter()
                    .map(|feature| feature.id.clone())
                    .collect::<Vec<_>>(),
                "regenerated feature IDs must match"
            );
        }
        assert_eq!(warm.occurrences, cold.occurrences);
        assert_eq!(warm.outputs, cold.outputs);
    }

    #[test]
    fn differential_rebuilds_agree_after_randomized_edits_undo_redo_and_failures() {
        let mut session = Session::new(plate()).unwrap();
        let mut seed = 0x2545_f491_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for step in 0..12 {
            let revision = session.revision();
            let value = 20.0 + (next() % 60) as f64;
            let edit = match step % 4 {
                0 => Edit::SetParameter {
                    name: "depth".into(),
                    value: ExprValue::Number(value),
                },
                1 => Edit::SetParameter {
                    name: "width".into(),
                    value: ExprValue::Number(60.0 + value),
                },
                2 => Edit::SuppressFeature {
                    part: "part:plate".into(),
                    feature: "feat:hole".into(),
                    suppressed: step % 8 == 2,
                },
                _ => Edit::UpdateFeature {
                    part: "part:plate".into(),
                    feature: "feat:base".into(),
                    params: BTreeMap::from([(
                        "size".to_owned(),
                        json!(["width", "depth", "thickness"]),
                    )]),
                },
            };
            session.commit(revision, edit).unwrap();
            assert_incremental_matches_cold(&session);
        }
        // A failed draft keeps the last valid plan; cold and warm still agree.
        let revision = session.revision();
        assert!(
            session
                .commit(
                    revision,
                    Edit::SetParameter {
                        name: "hole".into(),
                        value: ExprValue::Number(0.0),
                    },
                )
                .is_err()
        );
        assert_incremental_matches_cold(&session);
        session.revert_invalid().unwrap();
        assert_incremental_matches_cold(&session);
        // Undo and redo every committed edit and compare again.
        while session.can_undo() {
            session.undo().unwrap();
            assert_incremental_matches_cold(&session);
        }
        while session.can_redo() {
            session.redo().unwrap();
            assert_incremental_matches_cold(&session);
        }
    }

    #[test]
    fn typed_reference_slots_and_declared_measurements_keep_edges_explicit() {
        use super::super::doc::{ExpectedCount, Reference, ReferenceSlot};
        let mut session = Session::new(plate()).unwrap();
        let revision = session.revision();
        let error = session
            .commit(
                revision,
                Edit::SetReference {
                    part: "part:plate".into(),
                    reference: Reference {
                        id: "ref:top".into(),
                        feature: "feat:base".into(),
                        role: "top".into(),
                        expected: ExpectedCount::One,
                        slot: Some(ReferenceSlot::Measurement),
                    },
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "INVALID_REFERENCE_SLOT");
        let revision = session.revision();
        session
            .commit(
                revision,
                Edit::SetReference {
                    part: "part:plate".into(),
                    reference: Reference {
                        id: "ref:top".into(),
                        feature: "feat:base".into(),
                        role: "top".into(),
                        expected: ExpectedCount::One,
                        slot: Some(ReferenceSlot::Body),
                    },
                },
            )
            .unwrap();
        assert_eq!(
            session.document().parts[0].references[0].slot,
            Some(ReferenceSlot::Body)
        );

        // A generator input binds a declared upstream measurement instead of
        // reading geometry implicitly.
        let definition = managed_definition(
            BOX_CODE,
            BTreeMap::from([(
                "width".into(),
                super::super::generator::GeneratorBinding::Measurement {
                    measurement: "plate.width".into(),
                },
            )]),
            &["main", "hole"],
        );
        let measured_document = |measurement: serde_json::Value| {
            json!({
                "schema": super::super::doc::SCHEMA, "version": 1, "name": "Measured", "units": "mm",
                "parameters": {"width": {"value": 24.0, "unit": "mm"}},
                "measurements": {"plate.width": measurement},
                "generators": {"gen:box": serde_json::to_value(&definition).unwrap()},
                "parts": [{
                    "id": "part:m", "name": "measured",
                    "features": [
                        {"id": "feat:base", "kind": "box", "params": {"size": [10, 10, 4]}},
                        {"id": "feat:gen", "kind": "generator", "params": {"generator": "gen:box"}}
                    ],
                    "references": [{
                        "id": "ref:main", "feature": "feat:gen", "role": "main",
                        "expected": "one", "slot": "output"
                    }]
                }],
                "occurrences": [{"id": "occ:m", "name": "measured", "part": "part:m"}],
                "outputs": [{"id": "out:main", "occurrences": ["occ:m"], "formats": ["step"]}]
            })
        };
        let declared = Document::from_value(measured_document(json!({
            "feature": "feat:base", "role": "top", "unit": "mm", "value": "width / 2"
        })))
        .unwrap();
        let session = Session::new_with_sources(declared, managed_sources(BOX_CODE)).unwrap();
        assert_eq!(
            session.compiled().plan.parts[0].features[1].params["size"],
            json!([12.0, 4.0, 2.0])
        );
        let nodes = &session.compiled().nodes;
        let measurement = nodes
            .iter()
            .find(|node| node.id == "measurement:plate.width")
            .unwrap();
        assert!(measurement.dependencies.iter().any(|dep| dep == "parameter:width"));
        let source_edge = nodes
            .iter()
            .find(|node| node.id == "measurement-source:plate.width")
            .unwrap();
        assert!(
            source_edge
                .dependencies
                .iter()
                .any(|dep| dep == "feature:part:m/feat:base")
        );
        // A missing upstream feature is a missing edge with its complete path.
        let error = Document::from_value(measured_document(json!({
            "feature": "feat:missing", "role": "top", "unit": "mm", "value": "width"
        })))
        .unwrap_err();
        assert_eq!(error.code(), "MISSING_DEPENDENCY");
        assert!(error.to_string().contains("feat:missing"), "{error}");
        // An undeclared measurement in a binding is rejected before any read.
        let mut undeclared = measured_document(json!({
            "feature": "feat:base", "role": "top", "unit": "mm", "value": "width"
        }));
        undeclared.as_object_mut().unwrap().remove("measurements");
        let error = Document::from_value(undeclared).unwrap_err();
        assert_eq!(error.code(), "UNDECLARED_MEASUREMENT");
    }
}
