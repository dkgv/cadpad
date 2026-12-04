//! Undo what a set of actors changed while keeping everyone else's edits.
//!
//! Every revision records the actor that made it. Reverting walks the current
//! revision's history, and for each revision by one of the actors applies the
//! inverse of its change (`after → before`) onto the current inputs with a
//! three-way merge. Edits by other actors, before or after, are kept. When both
//! touched the same lines or values the revert reports a conflict instead of
//! guessing; the caller asks the user what to do.
use crate::{Core, Error, Inputs, Job, Result};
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
        |path, base, ours, theirs| diffy::merge(base, ours, theirs).map_err(|_| path.to_string()),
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

/// Three-way merge of JSON: objects merge per key, anything else is atomic.
fn merge_value(base: &Value, ours: &Value, theirs: &Value) -> Option<Value> {
    if let Some(value) = merge_scalar(base, ours, theirs) {
        return Some(value.clone());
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

impl Core {
    /// Undo every change the given actors made to `workspace`, keeping other
    /// actors' changes. Returns `None` when they changed nothing that is still
    /// there. Fails with `REVERT_CONFLICT` when another actor edited the same
    /// lines or values afterwards.
    pub async fn revert_actors(
        &self,
        workspace: &str,
        expected: &str,
        actors: &HashSet<String>,
    ) -> Result<Option<Job>> {
        let _memory = self.pin_workspace(workspace).await?;
        let draft = {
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
            let draft = Self::input_draft(inputs, expected, "local-user");
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(workspace, expected, &draft.id, "local-user")
            .await
            .map(Some)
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
