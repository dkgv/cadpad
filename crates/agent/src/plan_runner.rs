//! Works through an approved plan: one turn per step, one step at a time.
//!
//! The plan lives on the chat's newest message (see `plan`). Every change goes
//! through `change_plan` or `settle`, which put it there under the state lock.
use super::*;
use crate::plan::{PlanDraft, StepRef, StepStatus};

/// How long to wait before asking again for a free turn.
const RETRY_START: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    /// Approve this version and start its first unfinished step.
    Run,
    /// Continue a paused plan with the step it stopped at.
    Retry,
    /// Continue a paused plan after the step it stopped at.
    Skip,
    Discard,
    Stop,
}

pub(super) fn unsupported() -> Error {
    Error::domain(
        "CAPABILITY_DISABLED",
        "Plans need Cadpad Cloud or an API key. Choose one in the assistant settings.",
    )
}
fn busy() -> Error {
    Error::domain(
        "AGENT_BUSY",
        "Wait for the assistant to finish or stop it first",
    )
}
fn missing() -> Error {
    Error::domain("INVALID_REQUEST", "This chat has no such plan")
}

/// Record on the plan how a step's turn ended. Runs in the same locked change
/// that stores the turn's reply, so the two are always saved together.
pub(super) fn settle(
    state: &mut State,
    turn: &Turn,
    step: &StepRef,
    end: runner::StepEnd,
    saved: Vec<String>,
    revision: Option<String>,
) {
    let Some(chat) = state.chat_mut(&turn.workspace_id, &turn.chat_id) else {
        return;
    };
    let Some(mut plan) = plan::current(&chat.messages)
        .filter(|plan| plan.id == step.plan_id)
        .cloned()
    else {
        return;
    };
    let code = |key: &str| {
        turn.error
            .as_ref()
            .and_then(|error| error[key].as_str())
            .unwrap_or("The assistant could not finish this step.")
    };
    let ended = match turn.state {
        TurnState::Succeeded => Ended::Finished {
            reply: &turn.text,
            cut_short: end.cut_short,
            problem: end.problem.as_deref(),
        },
        TurnState::Cancelled => Ended::Stopped,
        _ => Ended::Error {
            code: code("code"),
            message: code("message"),
        },
    };
    plan.settle(&step.step_id, ended, end.report, saved);
    if revision.is_some() {
        plan.last_revision = revision;
    }
    if let Some(message) = chat.messages.last_mut() {
        message.plan = Some(plan);
    }
}

impl AgentService {
    pub(super) async fn revision(&self, workspace: &str) -> Option<String> {
        let project = self.inner.core.get_project(workspace).await.ok()?;
        project["revision"].as_str().map(str::to_owned)
    }
    async fn model_entry(&self, workspace: &str) -> Option<String> {
        let project = self.inner.core.get_project(workspace).await.ok()?;
        project["model_entry"]["entry"].as_str().map(str::to_owned)
    }

    fn emit_plan(&self, workspace: &str, chat_id: &str, plan: &Plan) {
        let _ = self.inner.events.send(AgentEvent {
            workspace_id: workspace.into(),
            turn_id: String::new(),
            kind: "plan".into(),
            delta: None,
            turn: None,
            chat_id: Some(chat_id.into()),
            plan: Some(plan.clone()),
        });
    }

    /// The plan a reply in this chat would be about.
    pub(super) fn open_plan(
        &self,
        workspace: &str,
        chat_id: Option<&str>,
    ) -> Option<(String, Plan)> {
        let state = self.inner.state.lock().unwrap();
        let book = state.conversations.get(workspace)?;
        let id = chat_id.unwrap_or(&book.active_id);
        let chat = book.chats.iter().find(|chat| chat.id == id)?;
        plan::current(&chat.messages)
            .filter(|plan| plan.open())
            .map(|plan| (chat.id.clone(), plan.clone()))
    }

    /// Change the chat's plan if it still is `plan_id`, and tell the app.
    fn change_plan(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        change: impl FnOnce(&mut Plan) -> Result<()>,
    ) -> Result<Plan> {
        let plan = {
            let mut state = self.inner.state.lock().unwrap();
            change_in(&mut state, workspace, chat_id, plan_id, change)?
        };
        self.emit_plan(workspace, chat_id, &plan);
        Ok(plan)
    }

    /// Stores what a planning turn submits. Other turns are not offered the tool.
    pub(super) async fn plan_submitter(
        &self,
        turn: &Turn,
        model_workspace: &str,
    ) -> runner::SubmitPlan {
        let (entry, revision) = if turn.mode == TurnMode::Plan {
            (
                self.model_entry(model_workspace).await,
                self.revision(model_workspace).await,
            )
        } else {
            (None, None)
        };
        let (service, turn, model) = (self.clone(), turn.clone(), model_workspace.to_owned());
        Arc::new(move |draft| {
            let plan = {
                let mut state = service.inner.state.lock().unwrap();
                let chat = state
                    .chat_mut(&turn.workspace_id, &turn.chat_id)
                    .ok_or_else(missing)?;
                let mut plan = plan::current(&chat.messages)
                    .filter(|plan| plan.open())
                    .cloned()
                    .unwrap_or_else(|| Plan::new(model.clone(), entry.clone()));
                plan.revise(draft, Some(&turn.id))?;
                plan.last_revision = revision.clone();
                chat.messages.last_mut().ok_or_else(missing)?.plan = Some(plan.clone());
                plan
            };
            service.emit_plan(&turn.workspace_id, &turn.chat_id, &plan);
            Ok(json!({
                "saved": true, "version": plan.version, "steps": plan.steps.len(),
                "note": "The user now sees the plan and decides whether to run it.",
            }))
        })
    }

    /// The user's own edit of a plan that is not running.
    pub async fn edit_plan(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        version: u32,
        draft: PlanDraft,
    ) -> Result<Value> {
        self.idle_plan(workspace, chat_id, plan_id, |plan| {
            plan.check_version(version)?;
            plan.revise(draft, None)
        })
        .await
    }

    /// Change a plan while nothing runs in its chat, and save it.
    async fn idle_plan(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        change: impl FnOnce(&mut Plan) -> Result<()>,
    ) -> Result<Value> {
        valid_workspace(workspace)?;
        let plan = {
            let mut state = self.inner.state.lock().unwrap();
            if state.changing_chats.contains(workspace) || state.busy(workspace, Some(chat_id)) {
                return Err(busy());
            }
            change_in(&mut state, workspace, chat_id, plan_id, change)?
        };
        self.emit_plan(workspace, chat_id, &plan);
        self.persist_conversation(workspace).await?;
        Ok(json!(plan))
    }

    pub async fn plan_action(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        version: u32,
        action: PlanAction,
        model_workspace: Option<&str>,
    ) -> Result<Value> {
        valid_workspace(workspace)?;
        match action {
            PlanAction::Stop => return self.stop_plan(workspace, chat_id, plan_id).await,
            PlanAction::Discard => {
                return self
                    .idle_plan(workspace, chat_id, plan_id, |plan| {
                        plan.check_version(version)?;
                        if !plan.open() {
                            return Err(missing());
                        }
                        plan.state = PlanState::Discarded;
                        plan.pause = None;
                        Ok(())
                    })
                    .await;
            }
            _ => {}
        }
        if self.inner.settings.lock().await.backend.is_cli() {
            return Err(unsupported());
        }
        let model = self
            .reopened_model(workspace, chat_id, plan_id, model_workspace)
            .await;
        let before = self.claim_plan(workspace, chat_id, plan_id, |plan| {
            plan.check_version(version)?;
            let expected = if action == PlanAction::Run {
                PlanState::Draft
            } else {
                PlanState::Paused
            };
            if plan.state != expected {
                return Err(Error::domain(
                    "STALE_PLAN",
                    "The plan changed. Review its current state and try again.",
                ));
            }
            if action == PlanAction::Run {
                plan.approved_version = Some(version);
            }
            if action == PlanAction::Skip
                && let Some(at) = plan.next_step()
            {
                plan.steps[at].status = StepStatus::Skipped;
            }
            if let Some(model) = model {
                plan.model_workspace = model;
            }
            Ok(())
        })?;
        if let Err(error) = self.persist_conversation(workspace).await {
            self.release_plan(workspace, chat_id, before);
            return Err(error);
        }
        let plan = self
            .open_or_running(workspace, chat_id)
            .ok_or_else(missing)?;
        self.spawn_plan(workspace, chat_id, plan_id, None);
        Ok(json!(plan))
    }

    /// Take the chat for the plan and mark the plan running. Returns the plan
    /// as it was, for `release_plan` when the start then fails.
    fn claim_plan(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        change: impl FnOnce(&mut Plan) -> Result<()>,
    ) -> Result<Plan> {
        let (before, plan) = {
            let mut state = self.inner.state.lock().unwrap();
            if state.changing_chats.contains(workspace) || state.busy(workspace, Some(chat_id)) {
                return Err(busy());
            }
            let mut before = None;
            let plan = change_in(&mut state, workspace, chat_id, plan_id, |plan| {
                before = Some(plan.clone());
                change(plan)?;
                plan.state = PlanState::Running;
                plan.pause = None;
                Ok(())
            })?;
            state.running_plans.insert(
                chat_id.into(),
                PlanRun {
                    workspace: workspace.into(),
                    stop: false,
                },
            );
            (before.ok_or_else(missing)?, plan)
        };
        self.emit_plan(workspace, chat_id, &plan);
        Ok(before)
    }

    fn release_plan(&self, workspace: &str, chat_id: &str, before: Plan) {
        self.inner
            .state
            .lock()
            .unwrap()
            .running_plans
            .remove(chat_id);
        let id = before.id.clone();
        let _ = self.change_plan(workspace, chat_id, &id, |plan| {
            *plan = before;
            Ok(())
        });
    }

    fn open_or_running(&self, workspace: &str, chat_id: &str) -> Option<Plan> {
        let state = self.inner.state.lock().unwrap();
        plan::current(&state.chat(workspace, chat_id)?.messages).cloned()
    }

    /// The plan's model may have been closed and opened again under a new ID.
    /// `candidate` stands in for it when it is the same file.
    async fn reopened_model(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        candidate: Option<&str>,
    ) -> Option<String> {
        let plan = self
            .open_or_running(workspace, chat_id)
            .filter(|plan| plan.id == plan_id)?;
        let candidate = candidate?;
        let core = &self.inner.core;
        let related = candidate == workspace
            || core.model_parent(candidate).await.as_deref() == Some(workspace);
        (!core.has_workspace(&plan.model_workspace).await
            && related
            && plan.model_entry.is_some()
            && self.model_entry(candidate).await == plan.model_entry)
            .then(|| candidate.to_owned())
    }

    /// The user's reply to the question a step stopped at: run that step again
    /// with the answer, then go on with the plan.
    pub(super) async fn answer_plan(
        &self,
        mut request: TurnRequest,
        chat_id: String,
        plan: Plan,
        question: &str,
    ) -> Result<Turn> {
        let workspace = request.workspace.clone();
        let at = plan.next_step().ok_or_else(missing)?;
        let before = self.claim_plan(&workspace, &chat_id, &plan.id, |now| {
            now.check_version(plan.version)
        })?;
        request.sent = Some(format!(
            "{}\nIn the earlier attempt you asked the user: {question}\nThe user answered: {}\n",
            plan.step_prompt(at, self.edited(&plan).await.as_ref().map(edit_refs)),
            request.prompt
        ));
        request.chat_id = Some(chat_id.clone());
        request.model_workspace = Some(plan.model_workspace.clone());
        match self.begin_step(request, &chat_id, &plan, at).await {
            Ok(prepared) => {
                let turn = prepared.turn.clone();
                self.spawn_plan(&workspace, &chat_id, &plan.id, Some(prepared));
                Ok(turn)
            }
            Err(error) => {
                self.release_plan(&workspace, &chat_id, before);
                Err(error)
            }
        }
    }

    /// The revisions around an edit made since the plan last looked at the model.
    async fn edited(&self, plan: &Plan) -> Option<(String, String)> {
        let before = plan.last_revision.clone()?;
        let now = self.revision(&plan.model_workspace).await?;
        (before != now).then_some((before, now))
    }

    /// Mark a step running and record its turn.
    async fn begin_step(
        &self,
        mut request: TurnRequest,
        chat_id: &str,
        plan: &Plan,
        at: usize,
    ) -> Result<Prepared> {
        let workspace = request.workspace.clone();
        let step = StepRef {
            plan_id: plan.id.clone(),
            step_id: plan.steps[at].id.clone(),
        };
        request.mode = TurnMode::PlanStep {
            step: step.clone(),
            retry: plan.steps[at].failures > 0,
        };
        let mark = |status, attempts| {
            let id = step.step_id.clone();
            self.change_plan(&workspace, chat_id, &plan.id, move |plan| {
                let step = plan.step_mut(&id).ok_or_else(missing)?;
                step.status = status;
                step.attempts = attempts;
                Ok(())
            })
        };
        let earlier = &plan.steps[at];
        mark(StepStatus::Running, earlier.attempts + 1)?;
        let prepared = self.prepare_turn(request).await;
        if prepared.is_err() {
            mark(StepStatus::Pending, earlier.attempts)?;
        }
        prepared
    }

    fn spawn_plan(&self, workspace: &str, chat_id: &str, plan_id: &str, first: Option<Prepared>) {
        let service = self.clone();
        let (workspace, chat_id, plan_id) =
            (workspace.to_owned(), chat_id.to_owned(), plan_id.to_owned());
        tokio::spawn(async move {
            let mut next = first;
            loop {
                let prepared = match next.take() {
                    Some(prepared) => prepared,
                    None => match service.next_step(&workspace, &chat_id, &plan_id).await {
                        Some(prepared) => prepared,
                        None => break,
                    },
                };
                service.execute(prepared).await;
            }
            if let Err(error) = service.persist_conversation(&workspace).await {
                eprintln!("cadpad: could not save the plan's state: {error}");
            }
            if let Some(plan) = service.open_or_running(&workspace, &chat_id) {
                service.emit_plan(&workspace, &chat_id, &plan);
            }
        });
    }

    /// Start the plan's next step. `None` once the plan is done or paused; the
    /// chat is then free again.
    async fn next_step(&self, workspace: &str, chat_id: &str, plan_id: &str) -> Option<Prepared> {
        loop {
            // Other chats may use every turn, or a chat may be being saved.
            let wait = {
                let state = self.inner.state.lock().unwrap();
                state
                    .running_plans
                    .get(chat_id)
                    .is_some_and(|run| !run.stop)
                    && (state.active.len() >= MAX_ACTIVE_TURNS
                        || state.changing_chats.contains(workspace))
            };
            if wait {
                tokio::time::sleep(RETRY_START).await;
                continue;
            }
            let (plan, at) = {
                let mut state = self.inner.state.lock().unwrap();
                let stop = state.running_plans.get(chat_id).is_none_or(|run| run.stop);
                let changed = change_in(&mut state, workspace, chat_id, plan_id, |plan| {
                    if plan.state == PlanState::Running && plan.next_step().is_none() {
                        plan.state = PlanState::Done;
                    } else if plan.state == PlanState::Running && stop {
                        plan.pause(PauseReason::Stopped, "You stopped the plan.");
                    }
                    Ok(())
                });
                match changed {
                    Ok(plan) if plan.state == PlanState::Running => {
                        let at = plan.next_step()?;
                        (plan, at)
                    }
                    _ => {
                        state.running_plans.remove(chat_id);
                        return None;
                    }
                }
            };
            self.emit_plan(workspace, chat_id, &plan);
            let error = if self.inner.settings.lock().await.backend.is_cli() {
                unsupported()
            } else if !self.inner.core.has_workspace(&plan.model_workspace).await {
                Error::domain(
                    "APP_UNAVAILABLE",
                    match &plan.model_entry {
                        Some(entry) => format!("Open {entry} again, then retry the step."),
                        None => "The plan's model is no longer open.".into(),
                    },
                )
            } else {
                let edited = self.edited(&plan).await;
                let step = &plan.steps[at];
                let request = TurnRequest {
                    workspace: workspace.into(),
                    prompt: format!("Step {} of {}: {}", at + 1, plan.steps.len(), step.title),
                    sent: Some(plan.step_prompt(at, edited.as_ref().map(edit_refs))),
                    attachments: Attachments::default(),
                    chat_id: Some(chat_id.into()),
                    model_workspace: Some(plan.model_workspace.clone()),
                    mode: TurnMode::Normal,
                    planning: false,
                };
                match self.begin_step(request, chat_id, &plan, at).await {
                    Ok(prepared) => return Some(prepared),
                    // Something else took the last turn since the check above.
                    Err(error) if error.code() == "AGENT_BUSY" => {
                        tokio::time::sleep(RETRY_START).await;
                        continue;
                    }
                    Err(error) => error,
                }
            };
            let message = error_value(&error)["message"]
                .as_str()
                .unwrap_or("The step could not start.")
                .to_owned();
            let _ = self.change_plan(workspace, chat_id, plan_id, |plan| {
                plan.pause(PauseReason::Failed, message);
                Ok(())
            });
        }
    }

    async fn stop_plan(&self, workspace: &str, chat_id: &str, plan_id: &str) -> Result<Value> {
        let turn = {
            let mut state = self.inner.state.lock().unwrap();
            if let Some(run) = state.running_plans.get_mut(chat_id) {
                run.stop = true;
            }
            state
                .active
                .values()
                .filter_map(|id| state.turns.get(id))
                .find(|turn| {
                    turn.chat_id == chat_id
                        && turn.mode.step().is_some_and(|step| step.plan_id == plan_id)
                })
                .map(|turn| turn.id.clone())
        };
        if let Some(turn) = turn {
            self.stop(&turn).await?;
        }
        // The runner records the pause; a message sent next needs the chat free.
        while self
            .inner
            .state
            .lock()
            .unwrap()
            .running_plans
            .contains_key(chat_id)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(json!(self.open_or_running(workspace, chat_id)))
    }

    /// Undo one step's model changes, keeping those of the other steps and the
    /// user. A paused or finished plan can then do the step again.
    pub async fn undo_plan_step(
        &self,
        workspace: &str,
        chat_id: &str,
        plan_id: &str,
        step_id: &str,
    ) -> Result<Value> {
        let messages = self
            .idle_messages(workspace, chat_id)?
            .into_iter()
            .filter(|message| {
                message
                    .plan_step
                    .as_ref()
                    .is_some_and(|step| step.plan_id == plan_id && step.step_id == step_id)
            })
            .collect::<Vec<_>>();
        if messages.is_empty() {
            return Err(Error::domain("INVALID_REQUEST", "This step has not run"));
        }
        let model = self
            .open_or_running(workspace, chat_id)
            .filter(|plan| plan.id == plan_id)
            .ok_or_else(missing)?
            .model_workspace;
        self.revert_messages(workspace, messages).await?;
        let revision = self.revision(&model).await;
        self.idle_plan(workspace, chat_id, plan_id, |plan| {
            let at = plan
                .steps
                .iter()
                .position(|step| step.id == step_id)
                .ok_or_else(missing)?;
            let step = &mut plan.steps[at];
            step.status = StepStatus::Pending;
            step.attempts = 0;
            step.failures = 0;
            step.result = None;
            step.saved.clear();
            if matches!(plan.state, PlanState::Done | PlanState::Paused) {
                plan.pause(PauseReason::Undone, format!("You undid step {}.", at + 1));
            }
            // The plan knows about this change; it is not an outside edit.
            plan.last_revision = revision;
            Ok(())
        })
        .await
    }
}

fn edit_refs(edit: &(String, String)) -> (&str, &str) {
    (&edit.0, &edit.1)
}

/// Most replaced versions kept on one message.
const MAX_EARLIER: usize = 20;

fn change_in(
    state: &mut State,
    workspace: &str,
    chat_id: &str,
    plan_id: &str,
    change: impl FnOnce(&mut Plan) -> Result<()>,
) -> Result<Plan> {
    let chat = state.chat_mut(workspace, chat_id).ok_or_else(missing)?;
    let mut plan = plan::current(&chat.messages)
        .filter(|plan| plan.id == plan_id)
        .cloned()
        .ok_or_else(missing)?;
    change(&mut plan)?;
    let message = chat.messages.last_mut().ok_or_else(missing)?;
    if let Some(earlier) = message.plan.replace(plan.clone())
        && earlier.version < plan.version
    {
        if message.earlier_plans.len() >= MAX_EARLIER {
            message.earlier_plans.remove(0);
        }
        message.earlier_plans.push(earlier);
    }
    Ok(plan)
}
