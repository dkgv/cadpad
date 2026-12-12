//! Fixes the user chooses in the app, applied by the app itself.
//!
//! * [`Core::apply_requirement_fix`]: the user picked one placed copy for an
//!   `E_INSTANCE_AMBIGUOUS` reference. The option's [`IrEdit`] is applied to
//!   the saved draft here, compiled again and saved. Nothing the client sends
//!   is trusted: the edit must be one the engine offers for this requirement
//!   right now. Saving never changes an approved version: the edit goes into
//!   the draft, which is then `edited_since_approval` and needs review.
//! * [`Core::placement_choices_for_requirement`]: the `choose_placement`
//!   payload compile produces for a requirement's unplaced claims, for
//!   requirements whose stored diagnostics do not carry it.
use crate::requirements::compile::compile;
use crate::requirements::diagnostics::{Diagnostic, Fix, IrEdit};
use crate::requirements::ir::Requirement;
use crate::requirements::storage::{Approval, settings_in};
use crate::requirements::tool::snapshot_for;
use crate::{Core, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_FIX", message)
}

/// What applying a fix left behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AppliedFix {
    pub id: String,
    /// The new draft has no error diagnostics.
    pub ok: bool,
    /// The draft's diagnostics after the edit.
    pub diagnostics: Vec<Diagnostic>,
    /// The requirement was approved before: the approved version is unchanged
    /// and the edit is a new draft that needs review.
    pub was_approved: bool,
    pub approval: Approval,
}

enum Step {
    Key(String),
    Index(usize),
}

fn steps_of(path: &str) -> Result<Vec<Step>> {
    let mut out = Vec::new();
    for part in path.split('.') {
        let (name, mut rest) = match part.find('[') {
            Some(at) => (&part[..at], &part[at..]),
            None => (part, ""),
        };
        if !name.is_empty() {
            out.push(Step::Key(name.to_string()));
        } else if rest.is_empty() {
            return Err(invalid(format!(
                "`{path}` is not a path into the requirement"
            )));
        }
        while let Some(tail) = rest.strip_prefix('[') {
            let Some(close) = tail.find(']') else {
                return Err(invalid(format!(
                    "`{path}` is not a path into the requirement"
                )));
            };
            let index = tail[..close]
                .parse::<usize>()
                .map_err(|_| invalid(format!("`{path}` has a bad index")))?;
            out.push(Step::Index(index));
            rest = &tail[close + 1..];
        }
        if !rest.is_empty() {
            return Err(invalid(format!(
                "`{path}` is not a path into the requirement"
            )));
        }
    }
    Ok(out)
}

/// The requirement with one edit applied, checked against the IR schema.
/// `value: None` removes the node.
pub fn apply_ir_edit(requirement: &Requirement, edit: &IrEdit) -> Result<Requirement> {
    let mut root = serde_json::to_value(requirement).map_err(|e| invalid(e.to_string()))?;
    let steps = steps_of(&edit.at)?;
    let Some((last, parents)) = steps.split_last() else {
        return Err(invalid("an edit needs a path"));
    };
    let mut node = &mut root;
    for step in parents {
        node = match step {
            Step::Key(key) => node.get_mut(key.as_str()),
            Step::Index(index) => node.get_mut(*index),
        }
        .ok_or_else(|| invalid(format!("`{}` does not exist in the requirement", edit.at)))?;
    }
    match (last, &edit.value) {
        (Step::Key(key), Some(value)) => match node {
            Value::Object(map) => {
                map.insert(key.clone(), value.clone());
            }
            _ => {
                return Err(invalid(format!(
                    "`{}` does not exist in the requirement",
                    edit.at
                )));
            }
        },
        (Step::Key(key), None) => match node {
            Value::Object(map) => {
                if map.remove(key.as_str()).is_none() {
                    return Err(invalid(format!(
                        "`{}` does not exist in the requirement",
                        edit.at
                    )));
                }
            }
            _ => {
                return Err(invalid(format!(
                    "`{}` does not exist in the requirement",
                    edit.at
                )));
            }
        },
        (Step::Index(index), Some(value)) => match node.get_mut(*index) {
            Some(slot) => *slot = value.clone(),
            None => {
                return Err(invalid(format!(
                    "`{}` does not exist in the requirement",
                    edit.at
                )));
            }
        },
        (Step::Index(index), None) => match node {
            Value::Array(items) if *index < items.len() => {
                items.remove(*index);
            }
            _ => {
                return Err(invalid(format!(
                    "`{}` does not exist in the requirement",
                    edit.at
                )));
            }
        },
    }
    serde_json::from_value(root)
        .map_err(|e| invalid(format!("the edit does not leave a valid requirement: {e}")))
}

/// Every `choose_placement` fix of a compile, once per moving/fixed pair.
fn placement_fixes(diagnostics: &[Diagnostic]) -> Vec<Fix> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for diagnostic in diagnostics {
        let Some(
            fix @ Fix::ChoosePlacement {
                moving,
                fixed,
                intent,
                faces,
                replace,
                ..
            },
        ) = &diagnostic.fix
        else {
            continue;
        };
        let key = serde_json::json!([moving, fixed, intent, faces, replace]).to_string();
        if !seen.contains(&key) {
            seen.push(key);
            out.push(fix.clone());
        }
    }
    out
}

/// Whether `diagnostics` offer exactly this edit as the choice of one copy.
fn offers_instance_edit(diagnostics: &[Diagnostic], edit: &IrEdit) -> bool {
    diagnostics.iter().any(|d| match &d.fix {
        Some(Fix::ChooseInstance { options, .. }) => options.iter().any(|o| &o.edit == edit),
        _ => false,
    })
}

impl Core {
    /// Apply the user's choice of a placed copy to the saved draft of
    /// `requirement_id`: edit, compile again, save the draft. An approved
    /// requirement keeps its approved version; the draft then needs review.
    pub async fn apply_requirement_fix(
        &self,
        actor: &str,
        workspace_id: &str,
        requirement_id: &str,
        edit: IrEdit,
    ) -> Result<AppliedFix> {
        self.ensure_actor_active(actor)?;
        let (_, catalog) = self.requirement_catalog(actor, workspace_id).await?;
        let entry = catalog
            .get(requirement_id)
            .and_then(crate::requirements::catalog::Saved::requirement)
            .ok_or_else(|| invalid("Unknown requirement"))?;
        let was_approved = entry.approved.is_some();
        let draft = entry.draft.clone();
        let settings = settings_in(&catalog);
        let snapshot = snapshot_for(self, workspace_id, actor, &draft).await?;
        let before = compile(&draft, &snapshot, &settings);
        if !offers_instance_edit(&before.diagnostics, &edit) {
            return Err(invalid(
                "this is not a choice offered for the requirement as it is now; open it again to see the current options",
            ));
        }
        let edited = apply_ir_edit(&draft, &edit)?;
        let snapshot = snapshot_for(self, workspace_id, actor, &edited).await?;
        let compiled = compile(&edited, &snapshot, &settings);
        let expected = crate::requirements::catalog::fingerprint(&catalog)?;
        let stored = self
            .store_requirement_draft(actor, workspace_id, Some(&expected), &compiled)
            .await?;
        let approval = stored
            .requirements
            .iter()
            .find(|r| r.id == requirement_id)
            .map(|r| r.approval)
            .unwrap_or(Approval::Draft);
        Ok(AppliedFix {
            id: requirement_id.to_string(),
            ok: !compiled.has_errors(),
            diagnostics: compiled.diagnostics,
            was_approved,
            approval,
        })
    }

    /// The `choose_placement` fixes compile produces for the claims of
    /// `requirement_id` across separate models that are not placed together
    /// (empty when there are none). Same payload as in the diagnostics: the
    /// moving and fixed refs, the placement intent and the selected faces. Saves nothing.
    pub async fn placement_choices_for_requirement(
        &self,
        actor: &str,
        workspace_id: &str,
        requirement_id: &str,
    ) -> Result<Vec<Fix>> {
        self.ensure_actor_active(actor)?;
        let (_, catalog) = self.requirement_catalog(actor, workspace_id).await?;
        let entry = catalog
            .get(requirement_id)
            .and_then(crate::requirements::catalog::Saved::requirement)
            .ok_or_else(|| invalid("Unknown requirement"))?;
        let draft = entry.draft.clone();
        let settings = settings_in(&catalog);
        let snapshot = snapshot_for(self, workspace_id, actor, &draft).await?;
        let compiled = compile(&draft, &snapshot, &settings);
        Ok(placement_fixes(&compiled.diagnostics))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn requirement() -> Requirement {
        serde_json::from_str(include_str!("../../../tests/fixtures/requirements/R1.json")).unwrap()
    }

    #[test]
    fn edits_set_and_remove_by_path() {
        let base = requirement();
        let name = IrEdit {
            at: "claims[0].rule".into(),
            value: Some(json!("no_overlap")),
        };
        let edited = apply_ir_edit(&base, &name).unwrap();
        assert_eq!(edited.claims[0].rule, "no_overlap");
        let removed = apply_ir_edit(
            &base,
            &IrEdit {
                at: "claims[0]".into(),
                value: None,
            },
        )
        .unwrap();
        assert_eq!(removed.claims.len(), base.claims.len() - 1);
    }

    #[test]
    fn bad_paths_and_invalid_results_are_refused() {
        let base = requirement();
        for at in [
            "",
            "claims[99].rule",
            "claims[x]",
            "nope.deeper",
            "claims[0",
        ] {
            let edit = IrEdit {
                at: at.into(),
                value: Some(json!(1)),
            };
            assert!(apply_ir_edit(&base, &edit).is_err(), "{at}");
        }
        let broken = IrEdit {
            at: "claims".into(),
            value: Some(json!("nothing")),
        };
        assert!(apply_ir_edit(&base, &broken).is_err());
    }

    #[test]
    fn only_offered_instance_edits_pass() {
        let edit = IrEdit {
            at: "claims[0].args.a.part.instance".into(),
            value: Some(json!("inst_1")),
        };
        let diagnostic = Diagnostic::new(
            crate::requirements::diagnostics::DiagnosticCode::EInstanceAmbiguous,
            "claims[0].args.a",
            "m",
        )
        .with_fix(Fix::ChooseInstance {
            question: "q".into(),
            options: vec![crate::requirements::diagnostics::InstanceChoice {
                instance: "inst_1".into(),
                distinguishing: vec![],
                edit: edit.clone(),
            }],
        });
        assert!(offers_instance_edit(
            std::slice::from_ref(&diagnostic),
            &edit
        ));
        let other = IrEdit {
            value: Some(json!("inst_2")),
            ..edit
        };
        assert!(!offers_instance_edit(&[diagnostic], &other));
    }
}
