//! Translate an author's relationships and exact quotations into compiler IR.
use super::bind::{Chip, parse_chips};
use super::ir::{
    Arg, Claim, FaceRef, PartRef, Pin, PlacementIntent, Quantifier, Requirement, Source, Span,
    StateSpace, Unsupported, UnverifiedRelationship,
};
use crate::{Core, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftArgs {
    pub workspace_id: String,
    /// Host-provided submission context. The saved text and edit target come from it.
    pub context_id: Option<String>,
    /// Existing requirement ID for an edit. Omit to create a requirement.
    pub id: Option<String>,
    /// Catalog fingerprint previously reviewed, if available.
    pub expected_catalog: Option<String>,
    pub name: String,
    /// Exact user text including resolved canvas chips, when there is no context_id.
    pub text: Option<String>,
    /// The relationships in the user's text, including those we cannot verify.
    pub relationships: Vec<Relationship>,
}

#[derive(Clone)]
pub(super) struct DraftContext {
    workspace: String,
    pub(super) text: String,
    pub(super) edit_id: Option<String>,
    pub(super) new_id: String,
}

#[derive(Default)]
pub(crate) struct DraftContexts(Mutex<VecDeque<DraftContext>>);

impl Core {
    pub fn stash_requirement_context(
        &self,
        workspace: &str,
        text: String,
        edit_id: Option<String>,
    ) -> String {
        let new_id = format!("req_{}", uuid::Uuid::new_v4().simple());
        let mut contexts = self
            .requirement_contexts
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if contexts.len() >= 32 {
            contexts.pop_front();
        }
        contexts.push_back(DraftContext {
            workspace: workspace.into(),
            text,
            edit_id,
            new_id: new_id.clone(),
        });
        new_id
    }

    pub(super) fn requirement_context(&self, workspace: &str, id: &str) -> Result<DraftContext> {
        self.requirement_contexts
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|context| context.workspace == workspace && context.new_id == id)
            .cloned()
            .ok_or_else(|| invalid("This requirement submission is no longer available"))
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Relationship {
    /// A stable, descriptive ID for this relationship.
    pub id: String,
    /// An exact, unique quotation from text, including the chips for this clause.
    pub quote: String,
    /// Canvas face letters (for example A, B) belonging to this relationship.
    #[serde(default)]
    pub face_picks: Vec<String>,
    pub check: Check,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    /// Check interference over the placed parts' existing relative free motion.
    /// Use a separate unverified relationship for travel beyond that motion.
    SlideClearance { moving: PartRef, fixed: PartRef },
    /// Locate the moving part with its picks and check interference.
    Seat { moving: PartRef, fixed: PartRef },
    /// Preserve engagement at the same pose as the screw's other relationships.
    /// Mesh clearance and fitted thread geometry cannot establish engagement.
    ThreadEngagement {
        screw: PartRef,
        threaded_part: PartRef,
        /// IDs of the other relationships that must hold at the same pose.
        #[serde(default)]
        shared_pose_with: Vec<String>,
    },
    /// Another library rule with typed arguments.
    Rule {
        rule: String,
        args: BTreeMap<String, Arg>,
        #[serde(default)]
        quantifier: Quantifier,
        #[serde(default)]
        placement: PlacementIntent,
        #[serde(default)]
        pins: Vec<Pin>,
    },
    /// A user constraint for which no check is available.
    Unverified { reason: String },
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUIREMENT", message)
}

fn quote_span(text: &str, quote: &str) -> Result<Span> {
    let mut matches = text.match_indices(quote);
    if !quote.trim().is_empty()
        && let (Some((at, _)), None) = (matches.next(), matches.next())
    {
        let start = text[..at].chars().count();
        return Ok([start, start + quote.chars().count()]);
    }
    Err(invalid(format!(
        "Quote an exact, unique clause from the requirement: {quote:?}"
    )))
}

fn reanchor(previous: &str, text: &str, span: Span) -> Option<Span> {
    if previous == text {
        return Some(span);
    }
    let quote: String = previous
        .chars()
        .skip(span[0])
        .take(span[1].saturating_sub(span[0]))
        .collect();
    quote_span(text, &quote).ok()
}

fn picked_faces(chips: &[Chip], letters: &[String], claim: &Claim) -> Result<Vec<FaceRef>> {
    letters
        .iter()
        .map(|letter| {
            let chip = chips
                .iter()
                .find(|chip| chip.face_letter.as_ref() == Some(letter))
                .ok_or_else(|| {
                    invalid(format!("There is no face pick {letter} in the requirement"))
                })?;
            let id = chip.face.as_ref().ok_or_else(|| {
                invalid(format!(
                    "Face {letter} needs to be identified on the canvas"
                ))
            })?;
            let sides = super::placed::sides_of(claim)
                .filter(|_| super::placed::is_placed_claim(claim))
                .ok_or_else(|| invalid(format!("{} cannot use placement faces", claim.id)))?;
            if !sides
                .iter()
                .any(|side| super::placed::side_owns_chip(side, chip))
            {
                return Err(invalid(format!(
                    "Face {letter} was picked on a different part than either side of {}",
                    claim.id
                )));
            }
            let mut face = FaceRef::new(chip.model.clone(), id.clone());
            face.picked_fingerprint = chip.picked_fingerprint.clone();
            Ok(face)
        })
        .collect()
}

impl DraftArgs {
    pub fn into_ir(self, id: String, previous: Option<&Requirement>) -> Result<Requirement> {
        let text = self.text.unwrap_or_default();
        if self.relationships.is_empty() || text.trim().is_empty() {
            return Err(invalid(
                "Provide the original text and at least one relationship",
            ));
        }
        let chips = parse_chips(&text);
        let mut claims = Vec::new();
        let mut unsupported = Vec::new();
        let mut ids = BTreeSet::new();
        for relationship in self.relationships {
            let span = quote_span(&text, &relationship.quote)?;
            if relationship.id.trim().is_empty() || !ids.insert(relationship.id.clone()) {
                return Err(invalid("Each relationship needs a distinct ID"));
            }
            let mut claim = Claim {
                id: relationship.id,
                rule: String::new(),
                args: BTreeMap::new(),
                quantifier: Quantifier::default(),
                span: Some(span),
                source: Source::Text,
                note: None,
                pins: Vec::new(),
                placement: PlacementIntent::Any,
                placement_faces: Vec::new(),
            };
            let unverified = match relationship.check {
                Check::SlideClearance { moving, fixed } => {
                    claim.rule = "moves_freely".into();
                    claim.args = BTreeMap::from([
                        ("moving".into(), Arg::Part(moving)),
                        ("against".into(), Arg::Part(fixed)),
                        ("over".into(), Arg::States(Box::new(StateSpace::Rest {}))),
                    ]);
                    if !super::placed::is_placed_claim(&claim) {
                        return Err(invalid(
                            "Slide clearance requires a mesh in a placed relationship. Use a rule with explicit motion for a code assembly.",
                        ));
                    }
                    None
                }
                Check::Seat { moving, fixed } => {
                    claim.rule = "no_overlap".into();
                    claim.args = BTreeMap::from([
                        ("a".into(), Arg::Part(moving)),
                        ("b".into(), Arg::Part(fixed)),
                    ]);
                    if !super::placed::is_placed_claim(&claim) {
                        return Err(invalid(
                            "Seat requires a mesh in a placed relationship. Use an assembly rule for two code parts.",
                        ));
                    }
                    None
                }
                Check::ThreadEngagement {
                    screw,
                    threaded_part,
                    shared_pose_with,
                } => {
                    let reason = format!(
                        "Thread engagement of {} into {} at the shared pose is unverified. Fitted threads and interference checks alone cannot establish engagement.",
                        screw.model.entry, threaded_part.model.entry
                    );
                    Some((
                        reason,
                        Some(UnverifiedRelationship::ThreadEngagement {
                            screw,
                            threaded_part,
                            shared_pose_with,
                        }),
                    ))
                }
                Check::Rule {
                    rule,
                    args,
                    quantifier,
                    placement,
                    pins,
                } => {
                    claim.rule = rule;
                    claim.args = args;
                    claim.quantifier = quantifier;
                    claim.placement = placement;
                    claim.pins = pins;
                    None
                }
                Check::Unverified { reason } => Some((reason, None)),
            };
            if let Some((reason, context)) = unverified {
                if !relationship.face_picks.is_empty() {
                    return Err(invalid(
                        "Include picks for an unverified relationship in its quotation",
                    ));
                }
                unsupported.push(Unsupported {
                    span,
                    reason,
                    relationship: context,
                });
                continue;
            }

            claim.placement_faces = picked_faces(&chips, &relationship.face_picks, &claim)?;
            if let Some(old) = previous.and_then(|req| {
                let mut same = req
                    .claims
                    .iter()
                    .filter(|old| old.rule == claim.rule && old.args == claim.args);
                match (same.next(), same.next()) {
                    (Some(old), None) => Some(old),
                    _ => None,
                }
            }) {
                // Keep face history for the same relationship even if its drafting ID changed.
                for face in &mut claim.placement_faces {
                    if let Some(previous) = old.placement_faces.iter().find(|old| {
                        old.model == face.model
                            && old.face == face.face
                            && face.picked_fingerprint.as_ref().is_none_or(|fingerprint| {
                                old.picked_fingerprint.as_ref() == Some(fingerprint)
                            })
                    }) {
                        face.identity = previous.identity.clone();
                        face.picked_fingerprint = previous.picked_fingerprint.clone();
                    }
                }
            }
            claims.push(claim);
        }
        for item in &unsupported {
            let Some(UnverifiedRelationship::ThreadEngagement {
                screw,
                shared_pose_with,
                ..
            }) = &item.relationship
            else {
                continue;
            };
            for id in shared_pose_with {
                if !claims.iter().any(|claim| {
                    &claim.id == id
                        && super::placed::sides_of(claim)
                            .is_some_and(|sides| sides.contains(&screw))
                }) {
                    return Err(invalid(format!(
                        "The shared-pose relationship {id:?} must use the same screw part and instance"
                    )));
                }
            }
        }
        let mut sets = BTreeMap::new();
        let mut allow = Vec::new();
        let mut covers = Vec::new();
        if let Some(previous) = previous {
            for (name, set) in &previous.sets {
                let mut set = set.clone();
                if let Some(span) = set.span {
                    let Some(span) = reanchor(&previous.text, &text, span) else {
                        continue;
                    };
                    set.span = Some(span);
                }
                sets.insert(name.clone(), set);
            }
            for allowance in &previous.allow {
                let mut allowance = allowance.clone();
                if let Some(span) = allowance.span {
                    let Some(span) = reanchor(&previous.text, &text, span) else {
                        continue;
                    };
                    allowance.span = Some(span);
                } else if previous.text != text {
                    continue;
                }
                allow.push(allowance);
            }
            covers.extend(
                previous
                    .covers
                    .iter()
                    .filter(|cover| chips.iter().any(|chip| chip.model == cover.model))
                    .cloned(),
            );
        }
        Ok(Requirement {
            ir_version: super::IR_VERSION,
            id,
            name: self.name,
            answers: previous
                .into_iter()
                .flat_map(|req| &req.answers)
                .filter(|answer| text.contains(&answer.phrase))
                .cloned()
                .collect(),
            text,
            sets,
            covers,
            claims,
            allow,
            unsupported,
        })
    }
}

/// The saved draft and the issues that require a decision or additional evidence.
#[derive(Serialize, JsonSchema)]
pub struct DraftReport {
    pub id: String,
    pub catalog: String,
    pub ok: bool,
    pub rendered: Option<String>,
    pub diagnostics: Vec<super::Diagnostic>,
}

pub(super) fn compile_draft(
    ir: &Requirement,
    snapshot: &super::WorkspaceSnapshot,
    settings: &super::ProjectSettings,
) -> super::Compiled {
    let mut compiled = super::compile(ir, snapshot, settings);
    let mut seen = BTreeSet::from([ir.content_hash(), compiled.requirement.content_hash()]);
    // Mechanical corrections share the snapshot. Questions, placements and
    // source changes are kept as diagnostics for review.
    for _ in 0..4 {
        let edits = compiled
            .diagnostics
            .iter()
            .filter_map(|diagnostic| match &diagnostic.fix {
                Some(super::Fix::EditIr { edits, .. }) => Some(edits),
                _ => None,
            });
        let Some(edited) = edits.into_iter().find_map(|edits| {
            let edited = edits
                .iter()
                .try_fold(compiled.requirement.clone(), |ir, edit| {
                    super::placed::fixes::apply_ir_edit(&ir, edit)
                })
                .ok()?;
            seen.insert(edited.content_hash()).then_some(edited)
        }) else {
            break;
        };
        compiled = super::compile(&edited, snapshot, settings);
        seen.insert(compiled.requirement.content_hash());
    }
    compiled
}
