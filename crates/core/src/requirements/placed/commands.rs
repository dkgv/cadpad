//! The placement commands: `list_placements`, `suggest_placements`,
//! `place_model` and `remove_placement`.
//!
//! One function per action, ids and numbers only. The pure functions here
//! take a project folder and a [`PlacementWorld`]; the `Core` methods at the
//! bottom add the workspace lookup and recompile the requirements the change
//! touches.
//!
//! Who decides: `suggest_placements` only reports. `place_model` takes a
//! candidate id and recomputes the candidates itself (nothing a client
//! sends is trusted), and records who chose: the user's UI passes
//! [`ChosenBy::User`]; the agent tool may only place the candidate the
//! engine itself would ([`ChosenBy::Engine`], and only when exactly one
//! candidate is valid). Placing never deletes anything.
use super::candidates::{
    CandidateInfo, FixedRef, FreedomInfo, PartnerSetup, PlacementAsk, StatusInfo, SuggestOutcome,
    Suggestion, suggest_between,
};
use super::motion::motion_of;
use super::resolve::instances_of_requirement;
use super::world::PlacementWorld;
use crate::mates::types::{Mate, Pose};
use crate::placements::{
    Anchor, ChosenBy, PartRef as StoredPart, Partner, Placement, PoseHint, StoredMate, context_of,
    remove, save,
};
use crate::requirements::compile::compile;
use crate::requirements::diagnostics::Diagnostic;
use crate::requirements::ir::{FaceRef, ModelRef, PlacementIntent, Requirement};
use crate::requirements::storage::settings_in;
use crate::requirements::tool::snapshot_for;
use crate::{Core, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_PLACEMENT", message)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlacementInfo {
    /// `inst_` + 12 hex: how requirements refer to this placed copy.
    pub instance: String,
    /// `pl_` + 12 hex: the record.
    pub placement_id: String,
    /// The model file this instance is of (where it was last seen).
    pub model: String,
    pub status: StatusInfo,
    /// `user` or `engine`.
    pub chosen_by: String,
    /// `ground` (fixed at its file frame) or `mated`.
    pub anchor: String,
    /// Instances this one is mated to.
    pub partners: Vec<String>,
    /// Motion the mates leave free, from the reference pose.
    pub free: Vec<FreedomInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListPlacementsReply {
    pub placements: Vec<PlacementInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecompiledRequirement {
    pub id: String,
    pub ok: bool,
    pub diagnostics: Vec<Diagnostic>,
    /// The print lines the user reviews.
    pub print: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlaceReply {
    /// The placed instance.
    pub instance: String,
    /// Instances saved (a ground placement for the fixed model first, when
    /// it was not placed yet).
    pub saved: Vec<String>,
    pub chosen_by: String,
    /// Requirements that refer to the placed models, compiled again.
    pub requirements: Vec<RecompiledRequirement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveReply {
    pub removed: String,
    /// Requirements that referred to the removed instance, compiled again
    /// (they now ask for a placement).
    pub requirements: Vec<RecompiledRequirement>,
}

/// Arguments of `list_placements`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListPlacementsArgs {
    /// Any workspace of the project.
    pub workspace_id: String,
}

/// Arguments of `suggest_placements`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestPlacementsArgs {
    /// Any workspace of the project.
    pub workspace_id: String,
    /// Model to place. Use builder `$file` for STL or STEP, or a code model builder.
    pub moving_model: ModelRef,
    /// What it goes on: `{"kind":"model","model":{...}}` or
    /// `{"kind":"instance","instance":"inst_..."}`.
    pub fixed: FixedRef,
    /// How the user said the two go together, when they did:
    /// `end_to_end` for "their ends together, in a line" (a flat end of each
    /// against the other, sides flush). Default `any`: every placement.
    #[serde(default)]
    pub intent: PlacementIntent,
    /// Faces the placement must use. At most one moving face; several fixed
    /// faces can bound a slot. Reuse resolved face ids from chips,
    /// inspect_placement_selection, describe_model_faces or find_model_face.
    #[serde(default)]
    pub faces: Vec<FaceRef>,
    /// An existing moving instance to replace, if the placement diagnostic gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<String>,
}

impl SuggestPlacementsArgs {
    pub fn ask(&self) -> PlacementAsk {
        PlacementAsk {
            intent: self.intent,
            faces: self.faces.clone(),
        }
    }
}

/// Arguments of get_placement_search and cancel_placement_search.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacementSearchArgs {
    pub workspace_id: String,
    pub search_id: String,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlacementSearchStatus {
    pub search_id: String,
    pub state: crate::run_queue::State,
    pub phase: Option<String>,
    pub error: Option<crate::run_queue::Failure>,
    pub outcome: Option<SuggestOutcome>,
}

/// Arguments of `place_model`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceModelArgs {
    /// Any workspace of the project.
    pub workspace_id: String,
    /// `candidate_id` from a completed placement search.
    pub candidate_id: String,
    pub moving_model: ModelRef,
    pub fixed: FixedRef,
    /// The same intent used for the search.
    #[serde(default)]
    pub intent: PlacementIntent,
    /// The same faces used for the search.
    #[serde(default)]
    pub faces: Vec<FaceRef>,
    /// Optional existing instance id to replace in one atomic step.
    #[serde(default)]
    pub replace: Option<String>,
}

impl PlaceModelArgs {
    pub fn ask(&self) -> PlacementAsk {
        PlacementAsk {
            intent: self.intent,
            faces: self.faces.clone(),
        }
    }
}

/// Arguments of `remove_placement`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovePlacementArgs {
    /// Any workspace of the project.
    pub workspace_id: String,
    /// `inst_` + 12 hex, from list_placements.
    pub instance: String,
}

/// The explicitly named placement tools.
pub const TOOL_NAMES: [&str; 11] = [
    "list_placements",
    "suggest_placements",
    "start_placement_search",
    "get_placement_search",
    "cancel_placement_search",
    "inspect_assembly_pose",
    "inspect_placement_selection",
    "place_model",
    "remove_placement",
    "describe_model_faces",
    "find_model_face",
];

/// Every placement, with its status and what it leaves free.
pub fn list_placements(world: &PlacementWorld) -> ListPlacementsReply {
    let placements = world
        .placements
        .iter()
        .map(|p| PlacementInfo {
            instance: p.instance.clone(),
            placement_id: p.id.clone(),
            model: p.part.last_path.clone(),
            status: StatusInfo::from(&p.status),
            chosen_by: match p.chosen_by {
                ChosenBy::User => "user",
                ChosenBy::Engine => "engine",
            }
            .to_string(),
            anchor: match p.anchor {
                Anchor::Ground => "ground",
                Anchor::Mated { .. } => "mated",
            }
            .to_string(),
            partners: p.partners().iter().map(|q| q.instance.clone()).collect(),
            free: if p.status.is_ok() {
                motion_of(world, p)
                    .ok()
                    .flatten()
                    .map(|m| {
                        m.freedoms
                            .iter()
                            .chain(&m.play)
                            .map(FreedomInfo::from)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
        })
        .collect();
    ListPlacementsReply { placements }
}

/// Candidate placements of `moving` on `fixed`. Saves nothing.
pub fn suggest_placements(
    world: &PlacementWorld,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
) -> Result<SuggestOutcome> {
    suggest_between(world, moving, fixed, ask)
        .map(|s| s.outcome.clone())
        .map_err(invalid)
}

/// What `place_model` did, before requirements are recompiled.
#[derive(Clone, Debug)]
pub struct Placed {
    pub instance: String,
    pub saved: Vec<String>,
    /// Model files whose placements changed.
    pub models: BTreeSet<String>,
}

fn partner_for(
    setup: &PartnerSetup,
    instance: &str,
    moving: &crate::placements::PartGeometry,
    mates: &[Mate],
) -> Result<Partner> {
    let mut stored = Vec::new();
    for m in mates {
        let stored_mate = StoredMate::from_mate(m, moving, &setup.geometry)
            .ok_or_else(|| invalid("a mate names a feature that is not in the part"))?;
        stored.push(stored_mate);
    }
    Ok(Partner {
        instance: instance.to_string(),
        part_fingerprint: setup.fingerprint.clone(),
        mates: stored,
    })
}

fn unprefixed(m: &Mate) -> (String, Mate) {
    let (moving, fixed, rebuild): (&String, &String, fn(String, String) -> Mate) = match m {
        Mate::Coincident { moving, fixed } => (moving, fixed, |a, b| Mate::Coincident {
            moving: a,
            fixed: b,
        }),
        Mate::Concentric { moving, fixed } => (moving, fixed, |a, b| Mate::Concentric {
            moving: a,
            fixed: b,
        }),
        Mate::Tangent { moving, fixed } => (moving, fixed, |a, b| Mate::Tangent {
            moving: a,
            fixed: b,
        }),
        Mate::Centered { moving, fixed } => (moving, fixed, |a, b| Mate::Centered {
            moving: a,
            fixed: b,
        }),
        Mate::Flush { moving, fixed } => (moving, fixed, |a, b| Mate::Flush {
            moving: a,
            fixed: b,
        }),
    };
    let (owner, feature) = fixed.split_once(':').unwrap_or(("", fixed));
    (
        owner.to_string(),
        rebuild(moving.clone(), feature.to_string()),
    )
}

fn stored_part(path: &str, fingerprint: &str) -> StoredPart {
    StoredPart {
        fingerprint: fingerprint.to_string(),
        last_path: path.to_string(),
    }
}

/// Save the placement the candidate stands for. The candidates are computed
/// again here; `candidate_id` must be one of them and valid.
pub fn place_model(
    directory: &Path,
    world: &PlacementWorld,
    candidate_id: &str,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
    chosen_by: ChosenBy,
) -> Result<Placed> {
    place_model_replacing(
        directory,
        world,
        candidate_id,
        moving,
        fixed,
        ask,
        chosen_by,
        None,
    )
}

/// Like [`place_model`], optionally replacing an existing instance in one
/// atomic step (the old placement is removed only after the new one is saved
/// and verified).
#[allow(clippy::too_many_arguments)]
pub fn place_model_replacing(
    directory: &Path,
    world: &PlacementWorld,
    candidate_id: &str,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
    chosen_by: ChosenBy,
    replace: Option<&str>,
) -> Result<Placed> {
    let old_placement = if let Some(inst) = replace {
        let existing = world
            .find(inst)
            .ok_or_else(|| invalid(format!("{inst} is not a placed instance")))?;
        let deps = world.dependents_of(inst);
        if !deps.is_empty() {
            let names: Vec<&str> = deps.iter().map(|p| p.instance.as_str()).collect();
            return Err(invalid(format!(
                "cannot replace {inst} while {} depend on it",
                names.join(", ")
            )));
        }
        Some(existing.clone())
    } else {
        None
    };
    let suggestion: Arc<Suggestion> =
        super::candidates::suggest_between_replacing(world, moving, fixed, ask, replace)
            .map_err(invalid)?;
    let Some(detail) = suggestion.details.iter().find(|d| d.id == candidate_id) else {
        return Err(invalid(format!(
            "{candidate_id} is not a candidate for {} on this fixed side (candidates change when files or placements change); call suggest_placements again",
            moving.entry
        )));
    };
    if !detail.valid {
        let why = suggestion
            .outcome
            .candidates
            .iter()
            .find(|c| c.candidate_id == candidate_id)
            .map(|c| c.problems.join("; "))
            .unwrap_or_default();
        return Err(invalid(format!("{candidate_id} is not valid: {why}")));
    }
    if chosen_by == ChosenBy::Engine
        && suggestion.outcome.auto_place.as_deref() != Some(candidate_id)
    {
        return Err(invalid(format!(
            "{} candidates are valid; choosing between them is the user's decision. Ask the user which one, with the distinguishing facts of each.",
            suggestion.outcome.valid
        )));
    }
    let mut saved = Vec::new();
    let mut models = BTreeSet::new();
    let mut all: Vec<Placement> = world
        .placements
        .iter()
        .filter(|p| replace != Some(p.instance.as_str()))
        .cloned()
        .collect();
    // Name the owner of each fixed feature: placed instances keep their id;
    // a fixed part that is not placed yet becomes the ground of the assembly.
    let mut owners: Vec<(Option<String>, &PartnerSetup)> = Vec::new();
    for setup in &suggestion.partners {
        let instance = match &setup.instance {
            Some(i) => Some(i.clone()),
            None => {
                let ground =
                    Placement::ground(stored_part(&setup.path, &setup.fingerprint), chosen_by);
                let id = ground.instance.clone();
                save(directory, &ground).map_err(|e| invalid(e.to_string()))?;
                models.insert(setup.path.clone());
                saved.push(id.clone());
                all.push(ground);
                Some(id)
            }
        };
        owners.push((instance, setup));
    }
    let mut by_owner: Vec<(String, &PartnerSetup, Vec<Mate>)> = Vec::new();
    for m in &detail.mates {
        let (prefix, plain) = unprefixed(m);
        let Some((instance, setup)) = owners
            .iter()
            .find(|(_, s)| s.instance.as_deref().unwrap_or("pending") == prefix)
        else {
            return Err(invalid(
                "a mate belongs to a part that is not in the assembly",
            ));
        };
        let instance = instance.clone().expect("set above");
        match by_owner.iter_mut().find(|(i, _, _)| *i == instance) {
            Some((_, _, mates)) => mates.push(plain),
            None => by_owner.push((instance, setup, vec![plain])),
        }
    }
    let mut partners = Vec::new();
    for (instance, setup, mates) in &by_owner {
        partners.push(partner_for(setup, instance, &suggestion.moving, mates)?);
    }
    let mut placement = Placement::mated(
        stored_part(&suggestion.moving_path, &suggestion.moving_fingerprint),
        partners,
        chosen_by,
    );
    let mut with_new = all.clone();
    with_new.push(placement.clone());
    let context = context_of(&with_new, &placement.instance);
    placement.hint = Some(PoseHint::capture(
        &suggestion.moving.mesh,
        &detail.pose,
        context,
        &suggestion.fixed_mesh,
    ));
    save(directory, &placement).map_err(|e| invalid(e.to_string()))?;
    saved.push(placement.instance.clone());
    models.insert(suggestion.moving_path.clone());
    // Read it back: the stored record must reproduce the pose it was chosen at.
    let check = PlacementWorld::load_with(directory, shared_source_of(world))
        .map_err(|e| invalid(e.to_string()))?;
    let verdict = check
        .find(&placement.instance)
        .map(|p| (p.status.clone(), check.pose(&p.instance)));
    let ok = match &verdict {
        Some((status, Ok(pose))) => status.is_ok() && near(pose, &detail.pose, &suggestion),
        _ => false,
    };
    if !ok {
        let why = match verdict {
            Some((status, Err(e))) => format!("{status:?}: {e}"),
            Some((status, Ok(_))) => format!("{status:?}"),
            None => "the record was not found".to_string(),
        };
        let _ = remove_record(directory, &placement);
        for inst in saved.iter().filter(|i| **i != placement.instance) {
            if let Some(p) = all.iter().find(|p| &p.instance == inst) {
                let _ = remove_record(directory, p);
            }
        }
        return Err(invalid(format!(
            "the saved placement did not reproduce the chosen pose ({why}); nothing was kept"
        )));
    }
    if let Some(old) = &old_placement {
        models.insert(old.part.last_path.clone());
        let _ = remove_record(directory, old);
    }
    Ok(Placed {
        instance: placement.instance,
        saved,
        models,
    })
}

fn shared_source_of(
    world: &PlacementWorld,
) -> Arc<dyn crate::placements::FeatureSource + Send + Sync> {
    world.shared()
}

fn remove_record(directory: &Path, p: &Placement) -> Result<()> {
    remove(directory, &p.id)
}

/// Fully constrained candidates must come back at the same pose; with free
/// motion the record may sit anywhere on its free path (the hint picks it),
/// so only a reconciled `Ok` status is asked for.
fn near(pose: &Pose, wanted: &Pose, s: &Suggestion) -> bool {
    let fixed = s
        .details
        .iter()
        .find(|d| d.pose == *wanted)
        .is_some_and(|d| d.free.is_empty());
    if !fixed {
        return true;
    }
    let mesh = &s.moving.mesh;
    let step = (mesh.vertices.len() / 64).max(1);
    mesh.vertices
        .iter()
        .step_by(step)
        .map(|v| (pose.apply(*v) - wanted.apply(*v)).length())
        .fold(0.0, f64::max)
        < 0.05
}

/// Remove one placed instance. Refused while another placement is mated to
/// it or while a requirement still refers to it.
pub fn remove_placement(
    directory: &Path,
    world: &PlacementWorld,
    instance: &str,
    requirements: &[(String, Requirement)],
) -> Result<String> {
    let Some(p) = world.find(instance) else {
        return Err(invalid(format!("{instance} is not a placed instance")));
    };
    let dependents = world.dependents_of(instance);
    if !dependents.is_empty() {
        return Err(invalid(format!(
            "{instance} is still the partner of {}; remove those first",
            dependents
                .iter()
                .map(|d| d.instance.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let named: Vec<&str> = requirements
        .iter()
        .filter(|(_, r)| {
            r.claims.iter().any(|c| {
                super::sides_of(c)
                    .is_some_and(|s| s.iter().any(|r| r.instance.as_deref() == Some(instance)))
            })
        })
        .map(|(id, _)| id.as_str())
        .collect();
    if !named.is_empty() {
        return Err(invalid(format!(
            "{instance} is still used by requirement(s) {}; change or delete those first",
            named.join(", ")
        )));
    }
    remove(directory, &p.id).map_err(|e| invalid(e.to_string()))?;
    Ok(p.part.last_path.clone())
}

fn mentions(req: &Requirement, models: &BTreeSet<String>) -> bool {
    req.claims.iter().any(|c| {
        super::is_placed_claim(c)
            && super::sides_of(c).is_some_and(|s| {
                s.iter()
                    .any(|r| models.contains(&super::placement_key(&r.model)))
            })
    })
}

impl Core {
    /// Carry the project's placements over file changes made outside the app
    /// (re-exports, renames, deletions): writes the records that changed and
    /// says which requirements depend on them. Their results go stale on
    /// their own (the plan carries the placement digests); the next compile
    /// shows `needs_placement` / `needs_review` with the placement's reason
    /// for the ones that did not carry over. For `scan_external_changes`.
    pub async fn placements_synced(&self, workspace_id: &str) -> Result<serde_json::Value> {
        let owner = self.requirement_owner(workspace_id).await?;
        let directory = self.project_directory(&owner).await?;
        let (_, catalog) = self
            .requirement_catalog(crate::requirements::storage::USER, workspace_id)
            .await?;
        let requirements: Vec<(String, Requirement)> = catalog
            .iter()
            .filter_map(|(id, s)| {
                crate::requirements::catalog::Saved::requirement(s)
                    .map(|e| (id.clone(), e.draft.clone()))
            })
            .collect();
        // Placed STEP files need their tessellation before reconciling.
        let placed: Vec<String> = crate::placements::load_all(&directory)?
            .into_iter()
            .map(|p| p.part.last_path)
            .collect();
        let _ = self
            .ensure_tessellations(workspace_id, crate::requirements::storage::USER, &placed)
            .await;
        self.placement_source(&directory);
        let synced = tokio::task::spawn_blocking(move || {
            super::sync::placements_changed(&directory, &requirements)
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        Ok(serde_json::json!({
            "changed_instances": synced.instances,
            "affected_requirements": synced.requirements,
            "changes": synced.changes.iter().map(|c| serde_json::json!({
                "instance": c.instance,
                "placement": c.placement,
                "kind": format!("{:?}", c.kind),
                "reason": c.reason,
            })).collect::<Vec<_>>(),
        }))
    }

    async fn placement_context(
        &self,
        workspace_id: &str,
    ) -> Result<(std::path::PathBuf, PlacementWorld)> {
        let owner = self.requirement_owner(workspace_id).await?;
        let directory = self.project_directory(&owner).await?;
        let dir = directory.clone();
        let source = self.placement_source(&directory);
        let world = tokio::task::spawn_blocking(move || PlacementWorld::load_with(&dir, source))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        Ok((directory, world))
    }

    /// `list_placements`.
    pub async fn list_placements(&self, workspace_id: &str) -> Result<ListPlacementsReply> {
        let (_, world) = self.placement_context(workspace_id).await?;
        tokio::task::spawn_blocking(move || list_placements(&world))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))
    }

    /// STEP files a suggestion between `moving` and `fixed` reads: the two
    /// files, and every placed file (the fixed side may be an assembly).
    async fn prepare_step_files(
        &self,
        actor: &str,
        workspace_id: &str,
        moving: &ModelRef,
        fixed: &FixedRef,
    ) -> Result<()> {
        let owner = self.requirement_owner(workspace_id).await?;
        let directory = self.project_directory(&owner).await?;
        let mut entries = vec![super::placement_key(moving)];
        if let FixedRef::Model { model } = fixed {
            entries.push(super::placement_key(model));
        }
        entries.extend(
            crate::placements::load_all(&directory)?
                .into_iter()
                .map(|p| p.part.last_path),
        );
        let failures = self
            .ensure_tessellations(workspace_id, actor, &entries)
            .await?;
        if let Some((entry, why)) = failures.iter().find(|(e, _)| {
            *e == super::placement_key(moving)
                || matches!(fixed, FixedRef::Model { model } if super::placement_key(model) == *e)
        }) {
            return Err(invalid(format!(
                "{entry} could not be turned into a mesh for placing: {why}"
            )));
        }
        Ok(())
    }

    /// `suggest_placements`.
    pub async fn suggest_placements(
        &self,
        actor: &str,
        workspace_id: &str,
        moving: ModelRef,
        fixed: FixedRef,
        ask: PlacementAsk,
    ) -> Result<SuggestOutcome> {
        self.search_placements(actor, workspace_id, moving, fixed, ask, None, |_| {})
            .await
    }

    /// Search outside compilation. Dropping the request or disconnecting the
    /// actor signals the worker to stop at its next cancellation check.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_placements(
        &self,
        actor: &str,
        workspace_id: &str,
        moving: ModelRef,
        fixed: FixedRef,
        ask: PlacementAsk,
        replace: Option<String>,
        progress: impl Fn(&'static str) + Send + 'static,
    ) -> Result<SuggestOutcome> {
        self.search_placements_controlled(
            actor,
            workspace_id,
            moving,
            fixed,
            ask,
            replace,
            progress,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn search_placements_controlled(
        &self,
        actor: &str,
        workspace_id: &str,
        moving: ModelRef,
        fixed: FixedRef,
        ask: PlacementAsk,
        replace: Option<String>,
        progress: impl Fn(&'static str) + Send + 'static,
        cancellation: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<SuggestOutcome> {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct CancelOnDrop(Arc<AtomicBool>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        self.ensure_actor_active(actor)?;
        progress("Preparing models…");
        let prepare = async {
            self.prepare_step_files(actor, workspace_id, &moving, &fixed)
                .await?;
            self.placement_context(workspace_id).await
        };
        let (_, world) = if let Some(mut signal) = cancellation.clone() {
            tokio::select! {
                biased;
                _ = signal.wait_for(|cancelled| *cancelled) => {
                    return Err(Error::domain("CANCELLED", super::candidates::SEARCH_CANCELLED));
                }
                ready = prepare => ready?,
            }
        } else {
            prepare.await?
        };
        let stopped = Arc::new(AtomicBool::new(false));
        let _cancel_on_drop = CancelOnDrop(stopped.clone());
        let actor_cancel = self.actor_signal(actor);
        tokio::task::spawn_blocking(move || {
            let cancelled = || {
                stopped.load(Ordering::Relaxed)
                    || *actor_cancel.borrow()
                    || cancellation.as_ref().is_some_and(|signal| *signal.borrow())
            };
            super::candidates::search(
                &world,
                &moving,
                &fixed,
                &ask,
                replace.as_deref(),
                super::candidates::SearchControl {
                    cancelled: &cancelled,
                    progress: &progress,
                },
            )
            .map(|s| s.outcome.clone())
            .map_err(|why| {
                if why == super::candidates::SEARCH_CANCELLED {
                    Error::domain("CANCELLED", why)
                } else {
                    invalid(why)
                }
            })
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
    }

    pub async fn start_placement_search(
        &self,
        actor: &str,
        args: SuggestPlacementsArgs,
    ) -> Result<PlacementSearchStatus> {
        self.ensure_actor_active(actor)?;
        let owner = self.requirement_owner(&args.workspace_id).await?;
        let lease = self.placement_searches.start(&owner, "", "", actor)?;
        let search_id = lease.id().to_owned();
        let core = self.clone();
        let actor = actor.to_owned();
        let actor_signal = self.actor_signal(&actor);
        tokio::spawn(async move {
            let _watchers = lease.watch(actor_signal);
            lease.running();
            let progress = lease.clone();
            let ask = args.ask();
            let result = core
                .search_placements_controlled(
                    &actor,
                    &args.workspace_id,
                    args.moving_model,
                    args.fixed,
                    ask,
                    args.replace,
                    move |phase| progress.phase(phase),
                    Some(lease.signal()),
                )
                .await;
            lease.finish_output(result.and_then(|outcome| Ok(serde_json::to_value(outcome)?)));
        });
        Ok(PlacementSearchStatus {
            search_id,
            state: crate::run_queue::State::Queued,
            phase: None,
            error: None,
            outcome: None,
        })
    }

    pub async fn placement_search_status(
        &self,
        actor: &str,
        args: PlacementSearchArgs,
        cancel: bool,
    ) -> Result<PlacementSearchStatus> {
        self.ensure_actor_active(actor)?;
        let owner = self.requirement_owner(&args.workspace_id).await?;
        if cancel {
            self.placement_searches
                .stop(&owner, &args.search_id, actor)?;
        }
        let (status, phase, output) =
            self.placement_searches
                .read_output(&owner, &args.search_id, actor)?;
        Ok(PlacementSearchStatus {
            search_id: status.id,
            state: status.state,
            phase,
            error: status.error,
            outcome: output.map(serde_json::from_value).transpose()?,
        })
    }

    /// `place_model`. The user's UI passes `ChosenBy::User`; the agent tool
    /// passes `ChosenBy::Engine`, which only accepts the single valid
    /// candidate.
    #[allow(clippy::too_many_arguments)]
    pub async fn place_model(
        &self,
        actor: &str,
        workspace_id: &str,
        candidate_id: String,
        moving: ModelRef,
        fixed: FixedRef,
        ask: PlacementAsk,
        chosen_by: ChosenBy,
    ) -> Result<PlaceReply> {
        self.place_model_replacing(
            actor,
            workspace_id,
            candidate_id,
            moving,
            fixed,
            ask,
            chosen_by,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn place_model_replacing(
        &self,
        actor: &str,
        workspace_id: &str,
        candidate_id: String,
        moving: ModelRef,
        fixed: FixedRef,
        ask: PlacementAsk,
        chosen_by: ChosenBy,
        replace: Option<String>,
    ) -> Result<PlaceReply> {
        self.prepare_step_files(actor, workspace_id, &moving, &fixed)
            .await?;
        let (directory, world) = self.placement_context(workspace_id).await?;
        let dir = directory.clone();
        let placed = tokio::task::spawn_blocking(move || {
            place_model_replacing(
                &dir,
                &world,
                &candidate_id,
                &moving,
                &fixed,
                &ask,
                chosen_by,
                replace.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        let requirements = self
            .recompile_for_models(actor, workspace_id, &placed.models)
            .await?;
        Ok(PlaceReply {
            instance: placed.instance,
            saved: placed.saved,
            chosen_by: match chosen_by {
                ChosenBy::User => "user",
                ChosenBy::Engine => "engine",
            }
            .to_string(),
            requirements,
        })
    }

    /// `remove_placement`.
    pub async fn remove_placement(
        &self,
        actor: &str,
        workspace_id: &str,
        instance: String,
    ) -> Result<RemoveReply> {
        let (directory, world) = self.placement_context(workspace_id).await?;
        let (_, catalog) = self.requirement_catalog(actor, workspace_id).await?;
        let requirements: Vec<(String, Requirement)> = catalog
            .iter()
            .filter_map(|(id, s)| {
                crate::requirements::catalog::Saved::requirement(s)
                    .map(|e| (id.clone(), e.draft.clone()))
            })
            .collect();
        let id = instance.clone();
        let model = tokio::task::spawn_blocking(move || {
            remove_placement(&directory, &world, &id, &requirements)
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        let models = BTreeSet::from([model]);
        Ok(RemoveReply {
            removed: instance,
            requirements: self
                .recompile_for_models(actor, workspace_id, &models)
                .await?,
        })
    }

    /// Compile again every requirement whose placed claims mention one of
    /// `models`, against the project as it is now, and persist the updated
    /// draft diagnostics, print, and hashes back to the catalog (leaving any
    /// approved version untouched).
    pub(crate) async fn recompile_for_models(
        &self,
        actor: &str,
        workspace_id: &str,
        models: &BTreeSet<String>,
    ) -> Result<Vec<RecompiledRequirement>> {
        let (owner, mut catalog) = self.requirement_catalog(actor, workspace_id).await?;
        let current = crate::requirements::catalog::fingerprint(&catalog)?;
        let settings = settings_in(&catalog);
        let mut out = Vec::new();
        let mut compiled_entries = Vec::new();
        for (id, saved) in catalog.iter() {
            let Some(entry) = crate::requirements::catalog::Saved::requirement(saved) else {
                continue;
            };
            if !mentions(&entry.draft, models) {
                continue;
            }
            let snapshot = snapshot_for(self, workspace_id, actor, &entry.draft).await?;
            let compiled = compile(&entry.draft, &snapshot, &settings);
            out.push(RecompiledRequirement {
                id: id.clone(),
                ok: !compiled.has_errors(),
                print: compiled.print.as_ref().map(|p| p.render()),
                diagnostics: compiled.diagnostics.clone(),
            });
            compiled_entries.push((id.clone(), compiled));
        }
        if !compiled_entries.is_empty() {
            for (id, compiled) in &compiled_entries {
                if let Some(crate::requirements::catalog::Saved::Requirement(entry)) =
                    catalog.get_mut(id)
                {
                    entry.set_draft(compiled);
                }
            }
            let _ = self
                .commit_requirement_catalog(actor, &owner, workspace_id, &current, &catalog, None)
                .await;
        }
        Ok(out)
    }
}

impl Core {
    /// The STL bytes of each posed part, read from the project folder (and
    /// checked to be inside it), a code model or STEP file from its
    /// tessellation.
    async fn posed_part_files(
        &self,
        workspace_id: &str,
        parts: &[super::candidates::PosedPart],
    ) -> Result<Vec<Vec<u8>>> {
        if parts.is_empty() || parts.len() > 16 {
            return Err(invalid("a preview shows between 1 and 16 parts"));
        }
        let owner = self.requirement_owner(workspace_id).await?;
        let code_paths: Vec<String> = parts
            .iter()
            .map(|p| p.path.clone())
            .filter(|p| crate::placements::split_code_key(p).is_some())
            .collect();
        if !code_paths.is_empty() {
            let _ = self
                .ensure_tessellations(&owner, "local-user", &code_paths)
                .await;
        }
        let directory = self.project_directory(&owner).await?;
        let tessellations = self.tessellation_dir();
        let source = self.placement_source(&directory);
        let paths: Vec<String> = parts.iter().map(|p| p.path.clone()).collect();
        tokio::task::spawn_blocking(move || -> Result<_> {
            let root = directory.canonicalize()?;
            let mut files = Vec::new();
            for path in &paths {
                // A code model is drawn from its latest tessellation.
                if crate::placements::split_code_key(path).is_some() {
                    let stl = source
                        .derived(path)
                        .and_then(|d| source.mesh_bytes(path, &d.fingerprint).ok().flatten())
                        .ok_or_else(|| {
                            invalid(format!("{path} has not been built for placing yet"))
                        })?;
                    files.push(stl);
                    continue;
                }
                let step = crate::placements::is_step_path(path);
                if !step {
                    crate::portable::mesh_path(path)?;
                }
                let file = crate::portable::checked_path(&root, path)?;
                let canonical = file.canonicalize()?;
                if !canonical.starts_with(&root) {
                    return Err(invalid("a preview shows model files inside this project"));
                }
                let bytes =
                    crate::portable::read_bounded(&canonical, crate::portable::ASSET_LIMIT)?;
                // A STEP file is drawn from the tessellation it was placed by.
                files.push(if step {
                    let fingerprint = crate::portable::bytes_hash(&bytes);
                    std::fs::read(crate::placements::tessellation_path(
                        &tessellations,
                        &fingerprint,
                    ))
                    .map_err(|_| {
                        invalid(format!("{path} has not been tessellated for placing yet"))
                    })?
                } else {
                    bytes
                });
            }
            Ok(files)
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
    }

    /// A picture of model files posed together (for a placement candidate):
    /// base64 `size × size` triples of (shade, alpha, highlight), framed on
    /// the part being placed.
    pub async fn placement_preview(
        &self,
        workspace_id: &str,
        parts: Vec<super::candidates::PosedPart>,
        size: u32,
    ) -> Result<serde_json::Value> {
        let files = self.posed_part_files(workspace_id, &parts).await?;
        let picture = tokio::task::spawn_blocking(move || {
            let posed: Vec<crate::mesh_thumbnail::PosedStl> = parts
                .iter()
                .zip(&files)
                .map(|(part, bytes)| crate::mesh_thumbnail::PosedStl {
                    bytes,
                    rotation: part.pose.rotation,
                    translation: part.pose.translation,
                    highlighted: part.moving,
                })
                .collect();
            crate::mesh_thumbnail::render_posed_stl_thumbnail(&posed, size)
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))??;
        use base64::Engine;
        Ok(serde_json::json!({
            "size": picture.size,
            "pixels": base64::engine::general_purpose::STANDARD.encode(picture.pixels),
        }))
    }

    /// The meshes of model files posed together, for looking at a placement
    /// candidate in 3D: per part its path, display name, whether it is the
    /// part being placed, its pose, and base64 little-endian `f32` vertex
    /// triples (one triangle per three vertices; `indices` count up).
    pub async fn placement_meshes(
        &self,
        workspace_id: &str,
        parts: Vec<super::candidates::PosedPart>,
    ) -> Result<serde_json::Value> {
        let files = self.posed_part_files(workspace_id, &parts).await?;
        tokio::task::spawn_blocking(move || -> Result<_> {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD;
            let mut out = Vec::new();
            for (part, bytes) in parts.iter().zip(&files) {
                let capacity = if bytes.len() >= 84 {
                    let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
                    if count > 0 && 84 + count.saturating_mul(50) == bytes.len() {
                        count.saturating_mul(36)
                    } else {
                        0
                    }
                } else {
                    0
                };
                let mut positions = Vec::with_capacity(capacity);
                crate::portable::visit_stl(bytes, |p| {
                    for c in p {
                        positions.extend_from_slice(&(c as f32).to_le_bytes());
                    }
                    Ok(())
                })?;
                out.push(serde_json::json!({
                    "path": part.path,
                    "name": super::display_name(&part.path),
                    "moving": part.moving,
                    "pose": part.pose,
                    "positions": b64.encode(positions),
                    "indices": "",
                }));
            }
            Ok(serde_json::json!({ "parts": out }))
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
    }
}

/// Instances (not their assemblies) a set of candidates would put the part on.
pub fn candidate_ids(outcome: &SuggestOutcome) -> Vec<&str> {
    outcome
        .candidates
        .iter()
        .map(|c: &CandidateInfo| c.candidate_id.as_str())
        .collect()
}

/// Instances each requirement refers to (for tools and tests).
pub fn instances_in(req: &Requirement, world: &PlacementWorld) -> Vec<String> {
    instances_of_requirement(req, world)
}
