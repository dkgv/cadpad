//! Read-only preview of a recorded requirement state.
use super::dispatch::ModelView;
use super::evaluate::ResultBody;
use super::ir::ModelRef;
use super::manifest::Manifest;
use super::plan::Plan;
use super::snapshot::WorkspaceSnapshot;
use super::states::{ConcreteState, StateValue};
use super::storage::StoredHashes;
use super::worker_plan::{split_part_key, worker_state};
use crate::requirements::catalog::Saved;
use crate::{Core, Error, Inputs, JobKind, JobState, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::RwLockReadGuard;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUIREMENT_REPLAY", message)
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplayMode {
    Rest,
    Rigid,
    Parameter,
    Simulation,
    /// Two placed model files posed at the claim's worst position.
    Placed,
    /// Two parts bolted together through their openings (`mount_fit`): both
    /// models, B seated on A as the solver found best.
    Mount,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayRequest {
    pub requirement_id: String,
    pub primitive_id: String,
    pub state: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RequirementReplay {
    pub requirement_id: String,
    pub primitive_id: String,
    pub state_index: usize,
    pub model: ModelRef,
    pub state: ConcreteState,
    pub mode: ReplayMode,
    /// The model view to load; none for a placed claim, whose meshes come
    /// in `placed`.
    pub view: Option<ReplayView>,
    /// Ordered world-space moves, exactly as sent to the evaluator.
    pub moves: Vec<Value>,
    /// Body poses from the selected dynamics sample, when replaying a
    /// simulation-backed state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation_poses: Option<BTreeMap<String, crate::kinematics::Pose>>,
    /// Both placed meshes and where they meet, for a placed claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<super::placed::replay::PlacedReplay>,
    /// Both models and the seat, for a `mount_fit` check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<MountReplay>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MountReplay {
    /// The model of side A, then of side B.
    pub views: [ReplayView; 2],
    /// Part names of each side in its model.
    pub parts: [Vec<String>; 2],
    /// The solver's seat ([`super::mounts::MountSeat`]), in A's coordinates.
    pub seat: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReplayView {
    pub workspace: String,
    pub revision: String,
    pub temporary: bool,
}

/// What a state is shown against: the compiled plan and the built models.
struct StateSource<'a> {
    views: &'a BTreeMap<String, ModelView>,
    plan: &'a Plan,
    manifest: &'a Manifest,
    snapshot: &'a WorkspaceSnapshot,
}

/// User-only: show a draft's planned states before approving it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftPreviewRequest {
    pub workspace_id: String,
    pub requirement_id: String,
    /// The draft hashes the user is reviewing; a changed draft is refused.
    pub hashes: StoredHashes,
    /// The check to show; the first one when omitted.
    #[serde(default)]
    pub primitive_id: Option<String>,
    #[serde(default)]
    pub state: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DraftPreview {
    pub replay: RequirementReplay,
    /// Every part the check would measure at this state, side A then B.
    pub pair: [Vec<String>; 2],
    /// The draft's checks and their planned states, for the pickers.
    pub claims: Vec<PreviewClaim>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PreviewClaim {
    pub id: String,
    pub primitive: String,
    /// One label per planned state, in plan order.
    pub states: Vec<String>,
    /// False when the scene only exists once the check runs (a bolted fit).
    pub previewable: bool,
}

impl Core {
    /// User-only: the viewer state of one planned state of a draft, before
    /// it is approved. Compiles the draft against the current build exactly
    /// as approval does and refuses when that differs from what the user is
    /// reviewing. Measures nothing and stores nothing. Not reachable from
    /// `tools::dispatch`.
    pub async fn preview_requirement_draft(
        &self,
        request: DraftPreviewRequest,
    ) -> Result<DraftPreview> {
        const USER: &str = "local-user";
        self.ensure_actor_active(USER)?;
        let cancel = self.actor_signal(USER);
        let (_, catalog) = self
            .requirement_catalog(USER, &request.workspace_id)
            .await?;
        let draft = catalog
            .get(&request.requirement_id)
            .and_then(Saved::requirement)
            .ok_or_else(|| invalid("Unknown requirement"))?
            .draft
            .clone();
        let settings = super::storage::settings_in(&catalog);
        let live =
            super::tool::live_for_requirement(self, &request.workspace_id, USER, &draft).await?;
        let compiled = super::compile::compile(&draft, &live.snapshot, &settings);
        if compiled.has_errors() {
            return Err(invalid("Fix the requirement's errors before previewing it"));
        }
        let (Some(manifest), Some(plan), Some(hashes)) =
            (&compiled.manifest, &compiled.plan, &compiled.hashes)
        else {
            return Err(invalid("The requirement did not compile to a plan"));
        };
        if StoredHashes::from(hashes) != request.hashes {
            return Err(Error::domain(
                "REQUIREMENT_CHANGED",
                "The requirement or its model changed since this review. Look at the updated \
                 checks, then preview again.",
            ));
        }
        let claims: Vec<PreviewClaim> = plan
            .claims
            .iter()
            .map(|claim| PreviewClaim {
                id: claim.id.clone(),
                primitive: claim.primitive.clone(),
                states: manifest
                    .states
                    .get(&claim.id)
                    .map(|states| states.iter().map(super::evaluate::state_label).collect())
                    .unwrap_or_default(),
                previewable: !super::route::spans_models_primitive(&claim.primitive),
            })
            .collect();
        let claim = match &request.primitive_id {
            Some(id) => plan.claims.iter().find(|claim| &claim.id == id),
            None => plan
                .claims
                .iter()
                .find(|claim| !super::route::spans_models_primitive(&claim.primitive))
                .or(plan.claims.first()),
        }
        .ok_or_else(|| invalid("The draft has no such check"))?;
        if super::route::spans_models_primitive(&claim.primitive) {
            return Err(invalid(
                "Where the bolts land is worked out when the check runs, so a bolted fit \
                 can't be previewed. Approve and check it to see the fit.",
            ));
        }
        let mut sides: [Vec<String>; 2] = [vec![], vec![]];
        for job in claim.jobs.iter().filter(|job| job.state == request.state) {
            for (side, keys) in sides.iter_mut().zip([&job.a, &job.b]) {
                for key in keys {
                    if !side.contains(key) {
                        side.push(key.clone());
                    }
                }
            }
        }
        let views = live
            .views
            .iter()
            .map(|(model, view)| (super::bind::model_key(model), view.clone()))
            .collect();
        let source = StateSource {
            views: &views,
            plan,
            manifest,
            snapshot: &live.snapshot,
        };
        let replay = self
            .state_replay(
                USER,
                &source,
                &request.requirement_id,
                &claim.id,
                request.state,
                (&sides[0], &sides[1]),
                None,
                &cancel,
            )
            .await?;
        Ok(DraftPreview {
            replay,
            pair: sides,
            claims,
        })
    }

    pub async fn replay_requirement_state(
        &self,
        actor: &str,
        workspace: &str,
        requirement_id: &str,
        primitive_id: &str,
        state_index: usize,
    ) -> Result<RequirementReplay> {
        self.ensure_actor_active(actor)?;
        let cancel = self.actor_signal(actor);
        let (_, prepared, result) = self
            .prepare_requirement(actor, workspace, requirement_id, &cancel)
            .await?;
        // A status refresh re-stores the last measurements with `ran: false`; they are
        // still current when the plan hash and subjects below match, as the status says.
        let result = result
            .filter(|result| result["body"].is_object() && result["show_previous"] != true)
            .ok_or_else(|| invalid("The requirement has no current result to replay"))?;
        let run = prepared
            .run
            .as_ref()
            .ok_or_else(|| invalid("The requirement needs review before replay"))?;
        let body: ResultBody = serde_json::from_value(result["body"].clone())
            .map_err(|_| invalid("The saved result has no replayable measurements"))?;
        if body.plan_hash != run.plan.content_hash()
            || json!(prepared.subjects) != result["subjects"]
        {
            return Err(invalid(
                "The model changed after this result. Check the requirement again before replay.",
            ));
        }
        let primitive = body
            .primitives
            .iter()
            .find(|primitive| primitive.id == primitive_id)
            .ok_or_else(|| invalid("The requested check is not in the saved result"))?;
        let sample = primitive
            .worst
            .iter()
            .chain(&primitive.witness)
            .find(|sample| sample.state == state_index);
        let pair = sample
            .map(|sample| (&sample.pair.a, &sample.pair.b))
            .or_else(|| {
                body.findings
                    .iter()
                    .find(|finding| {
                        finding.claim == primitive_id
                            && finding
                                .states
                                .iter()
                                .any(|state| state.index == state_index)
                    })
                    .map(|finding| (&finding.a, &finding.b))
            })
            .ok_or_else(|| invalid("This state was not saved for replay"))?;
        let seat = sample.and_then(|sample| sample.scene.clone());
        let source = StateSource {
            views: &prepared.views,
            plan: &run.plan,
            manifest: &run.manifest,
            snapshot: &prepared.snapshot,
        };
        let replay = self
            .state_replay(
                actor,
                &source,
                requirement_id,
                primitive_id,
                state_index,
                (pair.0, pair.1),
                seat,
                &cancel,
            )
            .await?;
        if let Err(error) = self
            .ensure_replay_current(actor, workspace, requirement_id, &prepared, &result)
            .await
        {
            if let Some(view) = replay.view.as_ref().filter(|view| view.temporary) {
                let _ = self.close_requirement_replay(&view.workspace).await;
            }
            return Err(error);
        }
        Ok(replay)
    }

    /// The viewer state of one planned state: its model view (rebuilt when
    /// parameters change), its moves or simulation poses, or the placed or
    /// mounted scene. Shared by the replay of a result and the draft
    /// preview; currency checks are the caller's.
    #[allow(clippy::too_many_arguments)]
    async fn state_replay(
        &self,
        actor: &str,
        source: &StateSource<'_>,
        requirement_id: &str,
        primitive_id: &str,
        state_index: usize,
        pair: (&[String], &[String]),
        seat: Option<Value>,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<RequirementReplay> {
        let state = source
            .manifest
            .states
            .get(primitive_id)
            .and_then(|states| states.get(state_index))
            .cloned()
            .ok_or_else(|| invalid("The state is outside the evaluated plan"))?;
        if let Some(claim) = source.plan.claims.iter().find(|claim| {
            claim.id == primitive_id && super::placed::is_placed_primitive(&claim.primitive)
        }) {
            let world = source
                .snapshot
                .placements
                .as_deref()
                .ok_or_else(|| invalid("The project has no placements to replay"))?;
            let placed = super::placed::replay::placed_replay(world, claim).map_err(invalid)?;
            let model = match claim.args.get("a") {
                Some(super::ir::Arg::Part(part)) => part.model.clone(),
                _ => return Err(invalid("The check names no placed part")),
            };
            return Ok(RequirementReplay {
                requirement_id: requirement_id.to_owned(),
                primitive_id: primitive_id.to_owned(),
                state_index,
                model,
                state,
                mode: ReplayMode::Placed,
                view: None,
                moves: vec![],
                simulation_poses: None,
                placed: Some(placed),
                mount: None,
            });
        }
        let subject = |key: &str| -> Result<ModelRef> {
            source
                .manifest
                .subjects
                .iter()
                .map(|subject| &subject.model)
                .find(|model| super::bind::model_key(model) == key)
                .cloned()
                .ok_or_else(|| invalid("The model is no longer a subject of the check"))
        };
        if source
            .plan
            .claims
            .iter()
            .any(|claim| claim.id == primitive_id && claim.primitive == "mount_fit")
        {
            let seat = seat.ok_or_else(|| {
                invalid("This result has no recorded fit. Run the requirement again to see it.")
            })?;
            let side = |keys: &[String]| -> Result<(ReplayView, Vec<String>, ModelRef)> {
                let (key, _) = keys
                    .iter()
                    .find_map(|key| split_part_key(key))
                    .ok_or_else(|| invalid("The saved state has no model reference"))?;
                let view = source
                    .views
                    .get(key)
                    .ok_or_else(|| invalid("The model for this state could not be built"))?;
                let parts = keys
                    .iter()
                    .filter_map(|key| split_part_key(key).map(|(_, part)| part.to_owned()))
                    .collect();
                Ok((
                    ReplayView {
                        workspace: view.workspace.clone(),
                        revision: view.revision.clone(),
                        temporary: false,
                    },
                    parts,
                    subject(key)?,
                ))
            };
            let (view_a, parts_a, model) = side(pair.0)?;
            let (view_b, parts_b, _) = side(pair.1)?;
            return Ok(RequirementReplay {
                requirement_id: requirement_id.to_owned(),
                primitive_id: primitive_id.to_owned(),
                state_index,
                model,
                state,
                mode: ReplayMode::Mount,
                view: None,
                moves: vec![],
                simulation_poses: None,
                placed: None,
                mount: Some(MountReplay {
                    views: [view_a, view_b],
                    parts: [parts_a, parts_b],
                    seat,
                }),
            });
        }
        // A state with no measured pair (an empty set) still shows its model.
        let key = pair
            .0
            .iter()
            .chain(pair.1)
            .find_map(|key| split_part_key(key).map(|(key, _)| key.to_owned()))
            .or_else(|| {
                source
                    .manifest
                    .subjects
                    .first()
                    .map(|subject| super::bind::model_key(&subject.model))
            })
            .ok_or_else(|| invalid("The saved state has no model reference"))?;
        let key = key.as_str();
        let view = source
            .views
            .get(key)
            .ok_or_else(|| invalid("The model for this state could not be built"))?;
        let model = subject(key)?;
        let mut simulation_poses = None;
        let sample = if let Some(StateValue::Simulate {
            model: simulation_model,
            simulation,
            sample_index,
            ..
        }) = state
            .values
            .iter()
            .find(|value| matches!(value, StateValue::Simulate { .. }))
        {
            if simulation_model != &model {
                return Err(invalid("The simulation state belongs to another model"));
            }
            let revision = self
                .requirement_revision(&view.workspace, &view.revision)
                .await?;
            let trace = crate::requirements::simulation::simulate_requirement_state(
                &revision,
                simulation,
                &[],
                &[],
                cancel,
            )?;
            let selected = trace
                .get(*sample_index)
                .ok_or_else(|| invalid("The simulation sample is outside its trace"))?;
            simulation_poses = Some(selected.evaluation.poses.clone());
            super::worker_plan::WorkerState {
                params: BTreeMap::new(),
                moves: vec![],
            }
        } else {
            worker_state(
                primitive_id,
                &state,
                source.manifest,
                &mut Some(key.to_owned()),
            )
            .map_err(|error| invalid(error.to_string()))?
        };
        let shared = || ReplayView {
            workspace: view.workspace.clone(),
            revision: view.revision.clone(),
            temporary: false,
        };
        let (mode, view) = if simulation_poses.is_some() {
            (ReplayMode::Simulation, shared())
        } else if sample.params.is_empty() {
            let mode = if sample.moves.is_empty() {
                ReplayMode::Rest
            } else {
                ReplayMode::Rigid
            };
            (mode, shared())
        } else {
            (
                ReplayMode::Parameter,
                self.build_replay_view(actor, view, sample.params).await?,
            )
        };
        Ok(RequirementReplay {
            requirement_id: requirement_id.to_owned(),
            primitive_id: primitive_id.to_owned(),
            state_index,
            model,
            state,
            mode,
            view: Some(view),
            moves: sample.moves,
            simulation_poses,
            placed: None,
            mount: None,
        })
    }

    /// Refuse a replay of a result that is no longer the requirement's latest.
    async fn ensure_replay_current(
        &self,
        actor: &str,
        workspace: &str,
        requirement_id: &str,
        prepared: &super::run::Prepared,
        result: &Value,
    ) -> Result<()> {
        let (_, catalog) = self.requirement_catalog(actor, workspace).await?;
        let current = catalog.get(requirement_id).and_then(Saved::requirement);
        if !current.is_some_and(|entry| {
            !entry.rerun_required
                && entry
                    .approved
                    .as_ref()
                    .is_some_and(|approved| approved.hashes == prepared.approved.hashes)
                && entry.last_result.as_ref().is_some_and(|now| {
                    now["result_hash"] == result["result_hash"]
                        && now["subjects"] == result["subjects"]
                })
        }) {
            return Err(invalid(
                "The requirement changed. Open its latest result to replay.",
            ));
        }
        Ok(())
    }

    async fn build_replay_view(
        &self,
        actor: &str,
        source: &ModelView,
        overrides: BTreeMap<String, f64>,
    ) -> Result<ReplayView> {
        let _source_memory = self.pin_workspace(&source.workspace).await?;
        let assets = self.blob_publication.read().await;
        let mut inputs = {
            let all = self.workspace(&source.workspace).await?;
            let stored = &all[&source.workspace].stored;
            if stored.current != source.revision {
                return Err(invalid("The model changed before replay could open"));
            }
            stored.current_revision().inputs.clone()
        };
        let params = inputs
            .parameters
            .as_object_mut()
            .ok_or_else(|| invalid("The model has invalid parameter overrides"))?;
        params.extend(
            overrides
                .into_iter()
                .map(|(name, value)| (name, json!(value))),
        );

        self.build_isolated_view(actor, &source.workspace, inputs, assets)
            .await
    }

    /// Build `inputs` of `source_workspace` in a disposable workspace, leaving
    /// the source untouched. The caller reads the inputs under `assets` and
    /// pins the source. Generators run only if the source already approved
    /// them; release the view with `close_requirement_replay`.
    pub(crate) async fn build_isolated_view(
        &self,
        actor: &str,
        source_workspace: &str,
        inputs: Inputs,
        assets: RwLockReadGuard<'_, ()>,
    ) -> Result<ReplayView> {
        let approvals = {
            let all = self.workspace_metadata(source_workspace).await?;
            crate::projects::approval_directory(
                &self.root,
                all[source_workspace].stored.project_directory(),
                source_workspace,
            )
        };
        crate::projects::require_native_generator_approval(&inputs, &approvals)?;
        let workspace = self.create_workspace_with_lifetime(actor, true).await?;
        let result = async {
            let directory = crate::projects::approval_directory(&self.root, None, &workspace);
            crate::projects::copy_native_generator_approvals(&inputs, &approvals, &directory)?;
            let (base, draft_id) = {
                let mut all = self.workspace(&workspace).await?;
                let ws = all
                    .get_mut(&workspace)
                    .ok_or_else(|| invalid("Preview workspace closed"))?;
                let mut next = ws.stored.clone();
                let base = next.current.clone();
                let draft = Self::input_draft(inputs, &base, actor);
                let draft_id = draft.id.clone();
                next.drafts.insert(draft_id.clone(), draft);
                self.persist(&next).await?;
                ws.stored = next;
                (base, draft_id)
            };
            drop(assets);
            let job = self
                .queue_job(&workspace, &base, &draft_id, actor, JobKind::Build, false)
                .await?;
            let revision = tokio::time::timeout(Duration::from_secs(120), async {
                loop {
                    let job = self.get_job(&workspace, &job.id).await?;
                    match job.state {
                        JobState::Succeeded => {
                            return job.resulting_revision.ok_or_else(|| {
                                invalid("Preview build returned no geometry revision")
                            });
                        }
                        JobState::Failed | JobState::Cancelled => {
                            return Err(invalid(
                                job.diagnostics["message"]
                                    .as_str()
                                    .unwrap_or("Preview build failed"),
                            ));
                        }
                        JobState::Queued | JobState::Running => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                }
            })
            .await
            .map_err(|_| invalid("Preview build exceeded 120 seconds"))??;
            Ok(ReplayView {
                workspace: workspace.clone(),
                revision,
                temporary: true,
            })
        }
        .await;
        if result.is_err() {
            let _ = self.forget_workspace(&workspace).await;
        }
        result
    }

    /// Release an isolated replay workspace when its viewer closes.
    pub async fn close_requirement_replay(&self, workspace: &str) -> Result<()> {
        let disposable = {
            let all = self.workspaces.lock().await;
            all.get(workspace)
                .is_some_and(|ws| ws.stored.ephemeral && ws.stored.model_parent.is_none())
        };
        if disposable {
            self.forget_workspace(workspace).await?;
        }
        Ok(())
    }
}
