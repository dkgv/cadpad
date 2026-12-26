//! Undo what a set of actors changed while keeping everyone else's edits.
//!
//! Every revision records the actor that made it. Reverting walks the current
//! revision's history, and for each revision by one of the actors applies the
//! inverse of its change (`after → before`) onto the current inputs with a
//! three-way merge. Edits by other actors, before or after, are kept. When both
//! touched the same lines or values the revert reports a conflict instead of
//! guessing; the caller asks the user what to do.
use crate::{
    Core, Error, Inputs, Job, Result, model_timeline::ModelVersion, native::Document, portable,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Applies the inverse of `after → before` onto `current`.
/// Returns the merged inputs, or the names of what could not be merged.
pub fn unapply(
    after: &Inputs,
    before: &Inputs,
    current: &Inputs,
) -> std::result::Result<Inputs, Vec<String>> {
    let mut conflicts = Vec::new();
    let mut merged = current.clone();
    let files = merge_map(
        &after.files,
        &current.files,
        &before.files,
        |path, base, ours, theirs| {
            diffy::merge(base, ours, theirs)
                .ok()
                .or_else(|| merge_document(path, base, ours, theirs))
                .ok_or_else(|| path.to_string())
        },
    );
    match files {
        Ok(files) => merged.files = files.into(),
        Err(paths) => conflicts.extend(paths),
    }
    for (name, base, ours, theirs, slot) in [
        (
            "parameters",
            &after.parameters,
            &current.parameters,
            &before.parameters,
            &mut merged.parameters,
        ),
        (
            "annotations",
            &after.annotations,
            &current.annotations,
            &before.annotations,
            &mut merged.annotations,
        ),
        (
            "mechanism",
            &after.mechanism,
            &current.mechanism,
            &before.mechanism,
            &mut merged.mechanism,
        ),
    ] {
        match merge_value(base, ours, theirs) {
            Some(value) => *slot = value,
            None => conflicts.push(name.into()),
        }
    }
    match merge_scalar(
        &after.entry_point,
        &current.entry_point,
        &before.entry_point,
    ) {
        Some(entry) => merged.entry_point = entry.clone(),
        None => conflicts.push("entry point".into()),
    }
    for (name, base, ours, theirs, slot) in [
        (
            "assets",
            &after.assets,
            &current.assets,
            &before.assets,
            &mut merged.assets,
        ),
        (
            "dependencies",
            &after.dependencies,
            &current.dependencies,
            &before.dependencies,
            &mut merged.dependencies,
        ),
    ] {
        match merge_map(base, ours, theirs, |key, _, _, _| {
            Err(format!("{name}: {key}"))
        }) {
            Ok(map) => *slot = map,
            Err(keys) => conflicts.extend(keys),
        }
    }
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

fn merge_scalar<'a, T: PartialEq>(base: &'a T, ours: &'a T, theirs: &'a T) -> Option<&'a T> {
    if ours == theirs || theirs == base {
        Some(ours)
    } else if ours == base {
        Some(theirs)
    } else {
        None
    }
}

/// Per-key three-way merge. `both` resolves a key whose value changed on both sides.
fn merge_map(
    base: &BTreeMap<String, String>,
    ours: &BTreeMap<String, String>,
    theirs: &BTreeMap<String, String>,
    both: impl Fn(&str, &str, &str, &str) -> std::result::Result<String, String>,
) -> std::result::Result<BTreeMap<String, String>, Vec<String>> {
    let keys: BTreeSet<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    let mut merged = BTreeMap::new();
    let mut conflicts = Vec::new();
    for key in keys {
        let (b, o, t) = (base.get(key), ours.get(key), theirs.get(key));
        let value = match merge_scalar(&b, &o, &t) {
            Some(value) => Ok(value.cloned()),
            None => match (b, o, t) {
                (Some(b), Some(o), Some(t)) => both(key, b, o, t).map(Some),
                _ => Err(key.clone()),
            },
        };
        match value {
            Ok(Some(value)) => {
                merged.insert(key.clone(), value);
            }
            Ok(None) => {}
            Err(conflict) => conflicts.push(conflict),
        }
    }
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

/// Merge a native document by its structure when its lines overlap: two features
/// added one after the other are neighbours in the file but independent edits.
/// The build that follows still checks what depends on what was removed.
fn merge_document(path: &str, base: &str, ours: &str, theirs: &str) -> Option<String> {
    if !path.ends_with(".cadpad") {
        return None;
    }
    let parse = |text: &str| serde_json::from_str::<Value>(text).ok();
    let merged = merge_value(&parse(base)?, &parse(ours)?, &parse(theirs)?)?;
    let document = Document::parse(&serde_json::to_vec(&merged).ok()?).ok()?;
    String::from_utf8(document.to_bytes().ok()?).ok()
}

/// The entries of a list whose items are all objects with their own `id`.
fn by_id(list: &[Value]) -> Option<Vec<(&str, &Value)>> {
    let mut seen = HashSet::new();
    list.iter()
        .map(|item| {
            let id = item.get("id")?.as_str()?;
            seen.insert(id).then_some((id, item))
        })
        .collect()
}

/// Three-way merge of lists of items with an `id`. The current order is kept;
/// a list whose order the undone change altered is a conflict.
fn merge_list(base: &[Value], ours: &[Value], theirs: &[Value]) -> Option<Value> {
    let (base, ours, theirs) = (by_id(base)?, by_id(ours)?, by_id(theirs)?);
    let find = |list: &[(&str, &Value)], id: &str| {
        list.iter()
            .find(|(other, _)| *other == id)
            .map(|(_, item)| (*item).clone())
    };
    let shared = |list: &[(&str, &Value)], other: &[(&str, &Value)]| {
        list.iter()
            .map(|(id, _)| id.to_string())
            .filter(|id| other.iter().any(|(known, _)| known == id))
            .collect::<Vec<_>>()
    };
    if shared(&base, &theirs) != shared(&theirs, &base) {
        return None;
    }
    // Items the undone change removed come back after their former neighbour.
    let mut order = ours.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    for (at, (id, _)) in theirs.iter().enumerate() {
        if !order.contains(id) {
            let after = theirs[..at]
                .iter()
                .rev()
                .find_map(|(id, _)| order.iter().position(|other| other == id));
            order.insert(after.map_or(0, |at| at + 1), id);
        }
    }
    let mut merged = Vec::new();
    for id in order {
        let (b, o, t) = (find(&base, id), find(&ours, id), find(&theirs, id));
        let item = match (merge_scalar(&b, &o, &t), &b, &o, &t) {
            (Some(item), ..) => item.clone(),
            (None, Some(b), Some(o), Some(t)) => Some(merge_value(b, o, t)?),
            _ => return None,
        };
        merged.extend(item);
    }
    Some(Value::Array(merged))
}

/// Three-way merge of JSON: objects merge per key and lists of items with an
/// `id` per item; anything else is atomic.
fn merge_value(base: &Value, ours: &Value, theirs: &Value) -> Option<Value> {
    if let Some(value) = merge_scalar(base, ours, theirs) {
        return Some(value.clone());
    }
    if let (Value::Array(b), Value::Array(o), Value::Array(t)) = (base, ours, theirs) {
        return merge_list(b, o, t);
    }
    let (Value::Object(b), Value::Object(o), Value::Object(t)) = (base, ours, theirs) else {
        return None;
    };
    let keys: BTreeSet<&String> = b.keys().chain(o.keys()).chain(t.keys()).collect();
    let mut merged = Map::new();
    for key in keys {
        let missing = Value::Null;
        let present = |map: &Map<String, Value>| map.contains_key(key);
        let (pb, po, pt) = (present(b), present(o), present(t));
        let (vb, vo, vt) = (
            b.get(key).unwrap_or(&missing),
            o.get(key).unwrap_or(&missing),
            t.get(key).unwrap_or(&missing),
        );
        // Presence merges like a value, so a key one side removed stays removed.
        let keep = *merge_scalar(&pb, &po, &pt)?;
        if keep {
            let value = match (pb && po && pt, merge_scalar(vb, vo, vt)) {
                (_, Some(value)) => value.clone(),
                (true, None) => merge_value(vb, vo, vt)?,
                (false, None) => return None,
            };
            merged.insert(key.clone(), value);
        }
    }
    Some(Value::Object(merged))
}

/// A revert that has been checked for conflicts and not yet applied.
#[derive(Clone)]
pub struct RevertPlan {
    workspace: String,
    expected: String,
    inputs: Inputs,
}

impl Core {
    /// Work out how to undo every change the given actors made to `workspace`,
    /// keeping other actors' changes, without changing anything. Returns `None`
    /// when they changed nothing that is still there. Fails with
    /// `REVERT_CONFLICT` when another actor edited the same lines or values
    /// afterwards.
    pub async fn plan_revert(
        &self,
        workspace: &str,
        expected: &str,
        actors: &HashSet<String>,
    ) -> Result<Option<RevertPlan>> {
        let _memory = self.pin_workspace(workspace).await?;
        {
            let mut all = self.workspace(workspace).await?;
            let ws = all
                .get_mut(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The model changed. Try again.",
                ));
            }
            // Newest first, so each inverse applies to the state that followed it.
            let mut changes = Vec::new();
            let mut cursor = Some(ws.stored.current.clone());
            while let Some(id) = cursor {
                let header = ws
                    .stored
                    .revisions
                    .header(&id)
                    .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing model history"))?;
                if actors.contains(&header.actor)
                    && let Some(parent) = header.parent.clone()
                {
                    changes.push((id.clone(), parent));
                }
                cursor = header.parent.clone();
            }
            if changes.is_empty() {
                return Ok(None);
            }
            let current = ws.stored.current_revision().inputs.clone();
            let mut inputs = current.clone();
            let mut conflicts = BTreeSet::new();
            for (id, parent) in changes {
                let after = ws.stored.revisions.load(&id).await?;
                let before = ws.stored.revisions.load(&parent).await?;
                match unapply(&after.inputs, &before.inputs, &inputs) {
                    Ok(next) => inputs = next,
                    Err(names) => conflicts.extend(names),
                }
            }
            if !conflicts.is_empty() {
                let names: Vec<_> = conflicts.into_iter().collect();
                return Err(Error::Domain {
                    code: "REVERT_CONFLICT".into(),
                    message: format!(
                        "Later changes also edited {}, so this chat's changes cannot be undone on their own.",
                        names.join(", ")
                    ),
                    details: json!({ "conflicts": names }),
                });
            }
            if inputs == current {
                return Ok(None);
            }
            Ok(Some(RevertPlan {
                workspace: workspace.to_owned(),
                expected: expected.to_owned(),
                inputs,
            }))
        }
    }

    /// Whether `actor` committed a change to `workspace`, also one undone since.
    pub async fn changed_by(&self, workspace: &str, actor: &str) -> Result<bool> {
        let _memory = self.pin_workspace(workspace).await?;
        let all = self.workspace(workspace).await?;
        let stored = &all[workspace].stored;
        let mut cursor = Some(stored.current.as_str());
        while let Some(header) = cursor.and_then(|id| stored.revisions.header(id)) {
            let parent = header.parent.as_deref();
            if header.actor == actor
                && parent
                    .and_then(|id| stored.revisions.header(id))
                    .is_some_and(|parent| parent.input_fingerprint != header.input_fingerprint)
            {
                return Ok(true);
            }
            cursor = parent;
        }
        Ok(false)
    }

    /// The current model as it would be without `actor`'s changes, to compare
    /// against: everyone else's edits are in both. The model itself is not
    /// touched. `None` when nothing `actor` changed is still there.
    pub async fn open_model_without(
        &self,
        workspace: &str,
        revision: &str,
        actor: &str,
    ) -> Result<Option<ModelVersion>> {
        let _memory = self.pin_workspace(workspace).await?;
        let assets = self.blob_publication.read().await;
        let plan = self
            .plan_revert(workspace, revision, &HashSet::from([actor.to_owned()]))
            .await
            .map_err(|error| match error {
                Error::Domain { code, details, .. } if code == "REVERT_CONFLICT" => {
                    let names = details["conflicts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    Error::Domain {
                        code: "REVIEW_CONFLICT".into(),
                        message: format!(
                            "A later change also edited {names}, so this reply's changes cannot be shown on their own."
                        ),
                        details,
                    }
                }
                error => error,
            })?;
        let Some(RevertPlan { inputs, .. }) = plan else {
            return Ok(None);
        };
        // Usually nobody else edited the model, so this is an earlier revision.
        let fingerprint = portable::fingerprint(&inputs)?;
        let earlier = {
            let all = self.workspace(workspace).await?;
            let revisions = &all[workspace].stored.revisions;
            let mut cursor = Some(revision.to_owned());
            let mut found = None;
            while let Some(id) = cursor {
                let Some(header) = revisions.header(&id) else {
                    break;
                };
                if header.input_fingerprint == fingerprint {
                    found = Some(revisions.load(&id).await?);
                    break;
                }
                cursor = header.parent.clone();
            }
            found
        };
        if let Some(earlier) = earlier
            && self
                .mesh_buffers_valid(workspace, &earlier.id, &earlier.model)
                .await?
        {
            return Ok(Some(ModelVersion {
                workspace: workspace.to_owned(),
                revision: earlier.id.clone(),
                model: earlier.model.clone(),
                temporary: false,
            }));
        }
        self.build_model_version("local-user", inputs, assets)
            .await
            .map(Some)
    }

    /// Build a planned revert. Refused if the model moved on since planning.
    /// With `display_optional`, an earlier result of the same content is
    /// committed at once even when its display files were cleaned up.
    pub async fn apply_revert(&self, plan: RevertPlan, display_optional: bool) -> Result<Job> {
        let RevertPlan {
            workspace,
            expected,
            inputs,
        } = plan;
        let _memory = self.pin_workspace(&workspace).await?;
        let draft = {
            let mut all = self.workspace(&workspace).await?;
            let ws = all
                .get_mut(&workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != expected {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The model changed. Try again.",
                ));
            }
            let mut draft = Self::input_draft(inputs, &expected, "local-user");
            draft.display_optional = display_optional;
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(&workspace, &expected, &draft.id, "local-user")
            .await
    }

    /// Bring the model `workspace` in step with component files that were just
    /// put back in `components`, as one build however many files changed.
    /// Returns its job without waiting, or `None` when it uses none of them or
    /// holds conflicting unsaved edits, which stay for the user to resolve.
    pub async fn follow_components(
        &self,
        workspace: &str,
        components: &[String],
    ) -> Result<Option<Job>> {
        // A build reports success before its file is written.
        for component in components {
            self.save_native_view(component).await?;
        }
        if !self.is_native_view(workspace).await? {
            return Ok(None);
        }
        let scan = self.scan_external_changes(workspace).await?;
        if scan["changed"] != true
            || scan["conflicts"].as_array().is_some_and(|c| !c.is_empty())
        {
            return Ok(None);
        }
        let revision = scan["revision"].as_str().unwrap_or_default();
        let draft = self
            .stage_external_changes(
                workspace,
                revision,
                scan["fingerprint"].as_str().unwrap_or_default(),
                "local-user",
            )
            .await?;
        self.build(workspace, revision, &draft.id, "local-user")
            .await
            .map(Some)
    }

    /// Check that `workspace` can be restored to `target` without changing it.
    /// Returns the current revision, or `None` when it already holds the
    /// target's content.
    pub async fn check_restore(&self, workspace: &str, target: &str) -> Result<Option<String>> {
        let _memory = self.pin_workspace(workspace).await?;
        let all = self.workspace(workspace).await?;
        let ws = all
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        let revisions = &ws.stored.revisions;
        let target = revisions
            .header(target)
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing model history"))?;
        let current = revisions
            .header(&ws.stored.current)
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Missing model history"))?;
        Ok((current.input_fingerprint != target.input_fingerprint)
            .then(|| ws.stored.current.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inputs(source: &str) -> Inputs {
        let mut inputs = Inputs::default();
        inputs.files.insert("model.py".into(), source.into());
        inputs
    }
    #[test]
    fn keeps_later_edits_by_others() {
        let before = inputs("a = 1\nb = 2\nc = 3\n");
        let after = inputs("a = 10\nb = 2\nc = 3\n");
        let current = inputs("a = 10\nb = 2\nc = 30\n");
        let merged = unapply(&after, &before, &current).unwrap();
        assert_eq!(merged.files["model.py"], "a = 1\nb = 2\nc = 30\n");
    }
    #[test]
    fn reports_overlapping_edits() {
        let before = inputs("a = 1\n");
        let after = inputs("a = 10\n");
        let current = inputs("a = 20\n");
        assert_eq!(
            unapply(&after, &before, &current).unwrap_err(),
            vec!["model.py"]
        );
    }
    #[test]
    fn removes_added_files_and_restores_removed_ones() {
        let before = inputs("x\n");
        let mut after = before.clone();
        after.files.insert("part.py".into(), "p\n".into());
        after.files.remove("model.py");
        let mut current = after.clone();
        current.files.insert("other.py".into(), "o\n".into());
        let merged = unapply(&after, &before, &current).unwrap();
        assert_eq!(
            merged.files.keys().collect::<Vec<_>>(),
            vec!["model.py", "other.py"]
        );
    }
    #[test]
    fn neighbouring_features_are_undone_separately() {
        let list = |ids: &[(&str, i32)]| {
            Value::Array(ids.iter().map(|(id, r)| json!({"id": id, "r": r})).collect())
        };
        let (base, two, three) = (
            list(&[("a", 1)]),
            list(&[("a", 1), ("b", 1)]),
            list(&[("a", 1), ("b", 1), ("c", 1)]),
        );
        assert_eq!(merge_value(&two, &three, &base), Some(list(&[("a", 1), ("c", 1)])));
        // Undoing a removal puts the item back where it was.
        assert_eq!(
            merge_value(&list(&[("a", 1), ("c", 1)]), &list(&[("a", 2), ("c", 1)]), &three),
            Some(list(&[("a", 2), ("b", 1), ("c", 1)]))
        );
        // A later edit of the same item, and a reorder, are conflicts.
        assert_eq!(merge_value(&two, &list(&[("a", 1), ("b", 2)]), &base), None);
        assert_eq!(
            merge_value(&two, &three, &list(&[("b", 1), ("a", 1)])),
            None
        );
    }
    #[test]
    fn merges_parameters_per_key() {
        let mut before = inputs("");
        before.parameters = json!({"w": 1, "h": 2});
        let mut after = before.clone();
        after.parameters = json!({"w": 5, "h": 2});
        let mut current = after.clone();
        current.parameters = json!({"w": 5, "h": 9, "d": 3});
        let merged = unapply(&after, &before, &current).unwrap();
        assert_eq!(merged.parameters, json!({"w": 1, "h": 9, "d": 3}));
    }
}
