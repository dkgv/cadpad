//! A plan the assistant drafts with the user and then works through step by
//! step. This file holds the data and its rules; `plan_runner` runs it.
//!
//! The chat's newest message carries the plan as it stood at that point, so
//! rewinding a chat also returns the plan to its earlier version, or removes it
//! when the request that started it is gone.
use crate::runner::ChatMessage;
use cadpad_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const SUBMIT: &str = "submit_plan";
pub const FINISH: &str = "finish_step";
pub const MAX_STEPS: usize = 20;
const MAX_LIST: usize = 12;
const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}
impl StepStatus {
    /// Finished steps are kept as they are when a plan is revised.
    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Skipped)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    /// Waiting for the user to revise or approve this version.
    Draft,
    Running,
    Paused,
    Done,
    Discarded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Failed,
    Question,
    /// The step used up its turn's rounds, tool calls, tokens or time.
    Budget,
    Credits,
    Stopped,
    /// The app closed while the plan was running.
    Restarted,
    /// The user undid a finished step.
    Undone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pause {
    pub reason: PauseReason,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub details: String,
    pub done_when: String,
    /// Whether the step is meant to save a model change. A step that only
    /// measures or checks is not expected to.
    #[serde(default = "yes")]
    pub changes_model: bool,
    pub status: StepStatus,
    /// Turns that ran this step.
    #[serde(default)]
    pub attempts: u32,
    /// Attempts that failed; the backend uses a stronger model after one.
    #[serde(default)]
    pub failures: u32,
    /// How the step ended, in the assistant's words or as an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// What the step's turns saved, one line per file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved: Vec<String>,
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub version: u32,
    pub state: PlanState,
    /// Empty in plans stored before plans had titles.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub questions: Vec<String>,
    pub steps: Vec<PlanStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<Pause>,
    /// The version the user last approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_version: Option<u32>,
    /// The model the steps work on.
    pub model_workspace: String,
    /// That model's file, to recognise it after it was reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_entry: Option<String>,
    /// The model's revision when the last step ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_revision: Option<String>,
    /// The turn that wrote this version. Submitting again in the same turn
    /// replaces the version instead of adding one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Which plan step a turn or message belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRef {
    pub plan_id: String,
    pub step_id: String,
}

/// What a turn is for. The app may ask for a normal or a planning turn; only
/// the plan runner starts steps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnMode {
    #[default]
    Normal,
    Plan,
    /// Replace the chat so far with a summary. Uses no tools.
    Compact,
    PlanStep {
        #[serde(flatten)]
        step: StepRef,
        retry: bool,
    },
}
impl TurnMode {
    pub fn is_normal(&self) -> bool {
        *self == Self::Normal
    }
    pub fn step(&self) -> Option<&StepRef> {
        match self {
            Self::PlanStep { step, .. } => Some(step),
            _ => None,
        }
    }
}

/// A plan as the assistant submits it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDraft {
    /// Left out, the plan keeps the title it has.
    #[serde(default)]
    pub title: Option<String>,
    pub goal: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub questions: Vec<String>,
    pub steps: Vec<StepDraft>,
}
/// One step as the assistant or the user writes it. The user's edits carry the
/// `id` of the step they change.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepDraft {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub details: String,
    pub done_when: String,
    #[serde(default = "yes")]
    pub changes_model: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// The model already met the step's check.
    AlreadyDone,
    Failed,
    Question,
}
/// The assistant's own report on a step.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepReport {
    pub outcome: Outcome,
    pub summary: String,
}

/// How a step's turn ended, apart from what the assistant says about it.
pub enum Ended<'a> {
    Finished {
        reply: &'a str,
        /// Why Cadpad ended tool use early, if it did.
        cut_short: Option<CutShort>,
        /// Why the last failed tool call did.
        problem: Option<&'a str>,
    },
    Stopped,
    Error {
        code: &'a str,
        message: &'a str,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutShort {
    Failures,
    Budget,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_PLAN", message.into())
}
fn text(value: &str, what: &str, max: usize) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(invalid(format!("{what} is empty")));
    }
    if value.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    Ok(value.to_owned())
}
fn list(values: &[String], what: &str) -> Result<Vec<String>> {
    if values.len() > MAX_LIST {
        return Err(invalid(format!("Keep {what} to {MAX_LIST} or fewer")));
    }
    values
        .iter()
        .map(|value| text(value, &format!("One of the {what}"), MAX_TEXT))
        .collect()
}

impl Plan {
    pub fn new(model_workspace: String, model_entry: Option<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            version: 0,
            state: PlanState::Draft,
            title: String::new(),
            goal: String::new(),
            assumptions: vec![],
            questions: vec![],
            steps: vec![],
            pause: None,
            approved_version: None,
            model_workspace,
            model_entry,
            last_revision: None,
            turn_id: None,
        }
    }

    /// Whether a reply in the chat is about this plan.
    pub fn open(&self) -> bool {
        matches!(self.state, PlanState::Draft | PlanState::Paused)
    }
    pub fn next_step(&self) -> Option<usize> {
        self.steps.iter().position(|step| !step.status.finished())
    }
    pub fn step_mut(&mut self, id: &str) -> Option<&mut PlanStep> {
        self.steps.iter_mut().find(|step| step.id == id)
    }

    /// Replace everything that has not finished yet. Finished steps stay first
    /// and unchanged, so a revision can never rewrite work already in the model.
    pub fn revise(&mut self, draft: PlanDraft, turn_id: Option<&str>) -> Result<()> {
        if !self.open() {
            return Err(invalid("This plan can no longer be changed"));
        }
        let title = match draft.title.as_deref().map(str::trim) {
            None | Some("") => self.title.clone(),
            Some(title) => text(title, "The title", MAX_TITLE)?,
        };
        let goal = text(&draft.goal, "The goal", MAX_TEXT)?;
        let assumptions = list(&draft.assumptions, "assumptions")?;
        let questions = list(&draft.questions, "questions")?;
        if draft.steps.is_empty() {
            return Err(invalid("A plan needs at least one step to do"));
        }
        let mut steps = self
            .steps
            .iter()
            .filter(|step| step.status.finished())
            .cloned()
            .collect::<Vec<_>>();
        if steps.len() + draft.steps.len() > MAX_STEPS {
            return Err(invalid(format!("Keep the plan to {MAX_STEPS} steps")));
        }
        for (index, draft) in draft.steps.iter().enumerate() {
            let label = format!("Step {}", steps.len() + 1);
            let earlier = draft
                .id
                .as_ref()
                .map(|id| {
                    self.steps
                        .iter()
                        .find(|step| step.id == *id && !step.status.finished())
                        .ok_or_else(|| {
                            invalid(format!(
                                "Step {} is not an open step of this plan",
                                index + 1
                            ))
                        })
                })
                .transpose()?;
            let step = PlanStep {
                id: earlier
                    .map(|step| step.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                title: text(&draft.title, &format!("{label}: the title"), MAX_TITLE)?,
                details: match draft.details.trim() {
                    "" => String::new(),
                    details => text(details, &format!("{label}: the details"), MAX_TEXT)?,
                },
                done_when: text(
                    &draft.done_when,
                    &format!("{label}: the \"done when\" check"),
                    MAX_TEXT,
                )?,
                changes_model: draft.changes_model,
                status: StepStatus::Pending,
                attempts: earlier.map_or(0, |step| step.attempts),
                failures: earlier.map_or(0, |step| step.failures),
                result: None,
                saved: earlier.map(|step| step.saved.clone()).unwrap_or_default(),
            };
            if steps.iter().any(|other| other.id == step.id) {
                return Err(invalid(format!("{label} is listed twice")));
            }
            steps.push(step);
        }
        self.title = title;
        self.goal = goal;
        self.assumptions = assumptions;
        self.questions = questions;
        self.steps = steps;
        if self.version == 0 || turn_id.is_none() || self.turn_id.as_deref() != turn_id {
            self.version += 1;
        }
        self.turn_id = turn_id.map(str::to_owned);
        self.state = PlanState::Draft;
        self.pause = None;
        Ok(())
    }

    /// Refuse an action aimed at a version the user is no longer looking at.
    pub fn check_version(&self, version: u32) -> Result<()> {
        if self.version == version {
            return Ok(());
        }
        Err(Error::domain(
            "STALE_PLAN",
            "The plan changed. Review the current version and try again.",
        ))
    }

    pub fn pause(&mut self, reason: PauseReason, message: impl Into<String>) {
        self.state = PlanState::Paused;
        self.pause = Some(Pause {
            reason,
            message: message.into(),
        });
    }

    /// Record how a step's turn ended. The turn's end and what it saved decide;
    /// the assistant's report can only add detail or admit a problem.
    pub fn settle(
        &mut self,
        step_id: &str,
        ended: Ended<'_>,
        report: Option<StepReport>,
        saved: Vec<String>,
    ) {
        let Some(step) = self.steps.iter_mut().find(|step| step.id == step_id) else {
            return;
        };
        for line in saved {
            if !step.saved.contains(&line) {
                step.saved.push(line);
            }
        }
        let summary = report
            .as_ref()
            .map(|report| report.summary.trim().to_owned())
            .filter(|summary| !summary.is_empty());
        let reported = report.map(|report| report.outcome);
        let fail = |step: &mut PlanStep, reason, message: String| {
            step.status = StepStatus::Failed;
            step.failures += 1;
            step.result = Some(message.clone());
            Some((reason, message))
        };
        let pause = match ended {
            Ended::Stopped => {
                step.status = StepStatus::Pending;
                Some((PauseReason::Stopped, "You stopped the plan.".to_owned()))
            }
            Ended::Error { code, message } => match code {
                "AGENT_LIMIT" => fail(step, PauseReason::Budget, message.to_owned()),
                // Not the step's fault, so it does not count as a failed attempt.
                "INSUFFICIENT_CREDITS" | "LLM_NOT_CONFIGURED" => {
                    step.status = StepStatus::Pending;
                    let reason = if code == "INSUFFICIENT_CREDITS" {
                        PauseReason::Credits
                    } else {
                        PauseReason::Failed
                    };
                    Some((reason, message.to_owned()))
                }
                _ => fail(step, PauseReason::Failed, message.to_owned()),
            },
            Ended::Finished {
                reply,
                cut_short,
                problem,
            } => {
                let said = summary.unwrap_or_else(|| shorten(reply));
                match (cut_short, reported) {
                    (_, Some(Outcome::Question)) => {
                        step.status = StepStatus::Pending;
                        step.result = None;
                        Some((PauseReason::Question, said))
                    }
                    (_, Some(Outcome::Failed)) => fail(step, PauseReason::Failed, said),
                    // The reply then only narrates the attempts; the error says what was wrong.
                    (Some(CutShort::Failures), _) => fail(
                        step,
                        PauseReason::Failed,
                        match problem {
                            Some(problem) => format!(
                                "The assistant stopped after several failed attempts. The last problem was: {problem}"
                            ),
                            None => said,
                        },
                    ),
                    (Some(CutShort::Budget), None) => fail(step, PauseReason::Budget, said),
                    (_, Some(Outcome::AlreadyDone)) => {
                        step.status = StepStatus::Done;
                        step.result = Some(said);
                        None
                    }
                    _ if step.changes_model && step.saved.is_empty() => fail(
                        step,
                        PauseReason::Failed,
                        format!("The step ended without saving a model change. {said}"),
                    ),
                    _ => {
                        step.status = StepStatus::Done;
                        step.result = Some(said);
                        None
                    }
                }
            }
        };
        if let Some((reason, message)) = pause {
            self.pause(reason, message);
        }
    }

    /// A saved plan cannot still be running: nothing is driving it.
    pub fn recover(&mut self, reason: PauseReason, message: &str) {
        let mut interrupted = self.state == PlanState::Running;
        for step in &mut self.steps {
            if step.status == StepStatus::Running {
                step.status = StepStatus::Pending;
                interrupted = true;
            }
        }
        if interrupted {
            self.pause(reason, message);
        }
    }

    /// The instructions for one step's turn.
    pub fn step_prompt(&self, index: usize, edited: Option<(&str, &str)>) -> String {
        let step = &self.steps[index];
        let mut out = format!(
            "Carry out step {} of {} of the plan the user approved. Do only this step.\n\nGoal: {}\n",
            index + 1,
            self.steps.len(),
            self.goal
        );
        if !self.assumptions.is_empty() {
            out.push_str("\nAssumptions:\n");
            for item in &self.assumptions {
                out.push_str(&format!("- {item}\n"));
            }
        }
        out.push_str("\nPlan:\n");
        for (at, other) in self.steps.iter().enumerate() {
            let status = match other.status {
                _ if at == index => "this step",
                StepStatus::Done => "done",
                StepStatus::Skipped => "skipped by the user",
                _ => "later",
            };
            out.push_str(&format!("{}. {} [{status}]\n", at + 1, other.title));
            if other.status == StepStatus::Done {
                if let Some(result) = &other.result {
                    out.push_str(&format!("   Result: {result}\n"));
                }
                if !other.saved.is_empty() {
                    out.push_str(&format!("   Saved: {}\n", other.saved.join("; ")));
                }
            }
        }
        out.push_str(&format!("\nThis step: {}\n", step.title));
        if !step.details.is_empty() {
            out.push_str(&format!("{}\n", step.details));
        }
        out.push_str(&format!("Done when: {}\n", step.done_when));
        if !step.changes_model {
            out.push_str("This step is not expected to change the model.\n");
        }
        if step.attempts > 0 {
            out.push_str("\nAn earlier attempt at this step did not finish.");
            if let Some(result) = &step.result {
                out.push_str(&format!(" It ended with: {result}"));
            }
            if step.saved.is_empty() {
                out.push_str(" It may have saved changes; check the current model first.\n");
            } else {
                out.push_str(&format!(
                    " It already saved {}. Do not repeat those changes.\n",
                    step.saved.join("; ")
                ));
            }
        }
        if let Some((before, now)) = edited {
            out.push_str(&format!(
                "\nThe model changed outside this plan since the previous step (revision {before} is now {now}). Read it again, keep those edits, and adapt this step to them. If they make the step impossible or pointless, report that instead of undoing them.\n"
            ));
        }
        out
    }
}

/// The first part of a reply, for a step that ended without a report.
/// The end of a reply, where it says how things went. Before that it narrates the work.
fn shorten(reply: &str) -> String {
    let reply = reply.trim();
    let reply = reply.rsplit("\n\n").next().unwrap_or(reply).trim();
    let mut short = reply.chars().take(400).collect::<String>();
    if short.len() < reply.len() {
        short.push('…');
    }
    short
}

/// The chat's plan: the one its newest message with a plan carries.
pub fn current(messages: &[ChatMessage]) -> Option<&Plan> {
    messages
        .iter()
        .rev()
        .find_map(|message| message.plan.as_ref())
}

/// The plan as a document to read outside Cadpad.
pub fn markdown(plan: &Plan) -> String {
    use std::fmt::Write;
    let state = match plan.state {
        PlanState::Draft => "Not run yet",
        PlanState::Running => "Running",
        PlanState::Paused => "Paused",
        PlanState::Done => "Finished",
        PlanState::Discarded => "Discarded",
    };
    let mut out = format!(
        "# {}\n\nVersion {} · {state}\n\n{}\n",
        name(plan),
        plan.version,
        plan.goal
    );
    let list = |out: &mut String, title: &str, items: &[String]| {
        if !items.is_empty() {
            let _ = writeln!(out, "\n## {title}\n");
            for item in items {
                let _ = writeln!(out, "- {item}");
            }
        }
    };
    list(&mut out, "Questions", &plan.questions);
    out.push_str("\n## Steps\n");
    for (at, step) in plan.steps.iter().enumerate() {
        let status = match step.status {
            StepStatus::Pending => "",
            StepStatus::Running => " (running)",
            StepStatus::Done => " (done)",
            StepStatus::Failed => " (failed)",
            StepStatus::Skipped => " (skipped)",
        };
        let _ = writeln!(out, "\n### {}. {}{status}\n", at + 1, step.title);
        if !step.details.is_empty() {
            let _ = writeln!(out, "{}\n", step.details);
        }
        let _ = writeln!(out, "**Done when:** {}", step.done_when);
        if let Some(result) = &step.result {
            let _ = writeln!(out, "\n**Result:** {result}");
        }
        if !step.saved.is_empty() {
            out.push_str("\n**Saved:**\n\n");
            for line in &step.saved {
                let _ = writeln!(out, "- {line}");
            }
        }
    }
    list(&mut out, "Assumptions", &plan.assumptions);
    if let Some(pause) = &plan.pause {
        let _ = writeln!(out, "\n## Paused\n\n{}", pause.message);
    }
    out.push_str("\n---\nWritten by Cadpad from the plan in the chat. Changes made here are overwritten and do not change the plan.\n");
    out
}
/// The plan's title, or the start of its goal for plans made before titles.
fn name(plan: &Plan) -> String {
    if !plan.title.is_empty() {
        return plan.title.clone();
    }
    let mut out = String::new();
    for word in plan.goal.split_whitespace() {
        if out.chars().count() + word.chars().count() > 60 {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}
/// The plan's name as the start of a file name.
pub fn file_name(plan: &Plan) -> String {
    let name = name(plan)
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(8)
        .collect::<Vec<_>>()
        .join("-");
    match name
        .chars()
        .take(48)
        .collect::<String>()
        .trim_end_matches('-')
    {
        "" => "plan".into(),
        name => name.into(),
    }
}

const MENTION: &str = "@step:";
/// Most steps one message can bring along.
const MAX_MENTIONS: usize = 8;

/// Describes the plan steps a message names as `@step:<start of the step's ID>`.
/// `plans` comes newest first, so a step is described as it stands now.
pub fn mentioned_steps<'a>(
    text: &str,
    plans: impl Iterator<Item = &'a Plan> + Clone,
) -> Vec<String> {
    let mut ids = Vec::<&str>::new();
    for piece in text.split(MENTION).skip(1) {
        let end = piece
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .unwrap_or(piece.len());
        let id = &piece[..end];
        if id.len() >= 8 && !ids.contains(&id) && ids.len() < MAX_MENTIONS {
            ids.push(id);
        }
    }
    ids.into_iter()
        .map(|id| {
            let found = plans.clone().find_map(|plan| {
                let at = plan.steps.iter().position(|step| step.id.starts_with(id))?;
                Some((plan, at))
            });
            let Some((plan, at)) = found else {
                return format!("[{MENTION}{id} is a plan step that no longer exists.]");
            };
            let step = &plan.steps[at];
            let name = if plan.title.is_empty() {
                &plan.goal
            } else {
                &plan.title
            };
            format!(
                "[{MENTION}{id} is step {} of {} in the plan \"{name}\", version {}: {}]",
                at + 1,
                plan.steps.len(),
                plan.version,
                json!({
                    "title": step.title, "details": step.details, "done_when": step.done_when,
                    "status": step.status, "result": step.result, "saved": step.saved,
                })
            )
        })
        .collect()
}

pub fn submit_schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false, "required": ["title", "goal", "steps"],
        "properties": {
            "title": {"type": "string", "maxLength": MAX_TITLE, "description": "A name for the plan in two to six plain words."},
            "goal": {"type": "string", "description": "What the finished model must be, in one short, plain sentence."},
            "assumptions": {"type": "array", "maxItems": MAX_LIST, "items": {"type": "string"}, "description": "Values and choices you filled in that the user did not state."},
            "questions": {"type": "array", "maxItems": MAX_LIST, "items": {"type": "string"}, "description": "Only questions whose answer would change the steps."},
            "steps": {"type": "array", "minItems": 1, "maxItems": MAX_STEPS, "items": {
                "type": "object", "additionalProperties": false, "required": ["title", "done_when"],
                "properties": {
                    "title": {"type": "string", "maxLength": MAX_TITLE, "description": "The visible result in a few plain words, without IDs."},
                    "details": {"type": "string", "description": "Features, dimensions and parts involved, with exact IDs."},
                    "done_when": {"type": "string", "description": "A check that can be measured on the model."},
                    "changes_model": {"type": "boolean", "default": true, "description": "False for a step that only measures or checks."}
                }
            }}
        }
    })
}
pub fn finish_schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false, "required": ["outcome", "summary"],
        "properties": {
            "outcome": {"type": "string", "enum": ["done", "already_done", "failed", "question"]},
            "summary": {"type": "string", "description": "What changed and the measured check, why it failed, or the question for the user."}
        }
    })
}

/// Added to the system prompt of a planning turn.
pub const PLANNING: &str = r#"
You are planning, not modeling. Nothing you do in this turn may change the model or the project, and only read-only tools are available. Earlier instructions about editing, building and exporting describe the later steps, not this turn.
Look at the current model first, as far as the request depends on it. Then call submit_plan once with a short title, the goal, the assumptions you made, and the steps in the order to do them. Each step is carried out later in its own turn by an assistant that sees the plan and the model but not your reasoning, so put every dimension, part and feature name it needs into the step. Make a step one coherent model change that can be checked and undone on its own; a small request needs one to three steps. Give each step a "done when" check that can be measured on the model.
The chat shows the user only the plan's title and progress; the plan's own tab shows everything in it. Write the goal as one short sentence and each title as the visible result, both in plain words without IDs, parameter names or file paths. Put the exact values in the details, and name every part the step works on by its ID there, such as part:lever: the app shows those IDs as links to the part.
Choose sensible values yourself and list them as assumptions. Put something in questions only when the answer would change the steps and the model or conversation does not settle it. If you cannot draft useful steps without an answer, ask in your reply and do not submit a plan.
If the user only asks a question, answer it without submitting a plan. When the chat already has a plan, the user's message is about that plan. If it asks for a change, submit the complete revised plan. Steps already done or skipped are kept automatically: submit only the remaining ones.
The app shows the plan to the user, who can edit, run or discard it. The chat stays in Plan mode until the user chooses Run plan or switches to Build mode; if they ask you to start, tell them that. Do not repeat the steps in your reply; say in one or two sentences what matters most or what you need to know. Never say that a change has been made."#;
/// Added to the system prompt of a step's turn.
pub const STEP: &str = r#"
You are carrying out one step of a plan the user approved. Do this step only; later steps have their own turns. Save its changes with a successful build, measure the "done when" check on the built model, then call finish_step once and close with one short sentence. Use outcome done when the check passed, already_done when the model met it before you changed anything, failed when you could not meet it, and question when only the user can decide how to go on. Do not ask questions in plain text: only finish_step pauses the plan. Never report done for a check you did not measure."#;

/// Describes the current plan to a planning turn.
pub fn revision_note(plan: &Plan) -> String {
    format!(
        "The chat's current plan, which the user may have edited:\n{}\n\nThe user's message about it:\n",
        describe(plan)
    )
}
/// Describes a plan that was not finished to a turn that changes the model.
pub fn build_note(plan: &Plan) -> String {
    format!(
        "The chat has a plan that is not finished:\n{}\n\nThe user left Plan mode, so carry out their message now. Follow the plan as far as the message is about it; it does not approve the other steps.\n\nThe user's message:\n",
        describe(plan)
    )
}
fn describe(plan: &Plan) -> Value {
    let steps = plan
        .steps
        .iter()
        .map(|step| {
            json!({
                "title": step.title, "details": step.details, "done_when": step.done_when,
                "changes_model": step.changes_model, "status": step.status, "result": step.result,
            })
        })
        .collect::<Vec<_>>();
    let mut note = json!({
        "version": plan.version, "title": plan.title, "goal": plan.goal, "assumptions": plan.assumptions,
        "questions": plan.questions, "steps": steps,
    });
    if let Some(pause) = &plan.pause {
        note["paused"] = json!(pause);
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(titles: &[&str]) -> PlanDraft {
        serde_json::from_value(json!({
            "goal": "A bracket",
            "steps": titles.iter().map(|title| json!({"title": title, "done_when": "It is 10 mm wide"})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }
    fn plan(titles: &[&str]) -> Plan {
        let mut plan = Plan::new("ws".into(), None);
        plan.revise(draft(titles), Some("t1")).unwrap();
        plan
    }
    fn report(outcome: Outcome) -> Option<StepReport> {
        Some(StepReport {
            outcome,
            summary: "Measured 10 mm".into(),
        })
    }
    const FINISHED: Ended<'static> = Ended::Finished {
        reply: "ok",
        cut_short: None,
        problem: None,
    };

    #[test]
    fn invalid_drafts_leave_the_plan_alone() {
        let mut plan = plan(&["Base"]);
        let before = plan.clone();
        let long = "x".repeat(MAX_TITLE + 1);
        for bad in [
            draft(&[]),
            draft(&[" "]),
            draft(&[&long]),
            draft(&["s"; MAX_STEPS + 1]),
        ] {
            assert_eq!(
                plan.revise(bad, Some("t2")).unwrap_err().code(),
                "INVALID_PLAN"
            );
        }
        let mut unknown = draft(&["Base"]);
        unknown.steps[0].id = Some("missing".into());
        assert!(plan.revise(unknown, None).is_err());
        assert_eq!(plan, before);
    }

    #[test]
    fn each_turn_or_user_edit_adds_one_version() {
        let mut plan = plan(&["Base"]);
        plan.revise(draft(&["Base", "Hole"]), Some("t1")).unwrap();
        assert_eq!(plan.version, 1);
        plan.revise(draft(&["Base"]), Some("t2")).unwrap();
        plan.revise(draft(&["Base"]), None).unwrap();
        plan.revise(draft(&["Base"]), None).unwrap();
        assert_eq!(plan.version, 4);
        assert_eq!(plan.check_version(3).unwrap_err().code(), "STALE_PLAN");
    }

    #[test]
    fn a_revision_keeps_finished_steps_and_needs_a_new_approval() {
        let mut plan = plan(&["Base", "Hole", "Round"]);
        plan.steps[0].status = StepStatus::Done;
        plan.steps[1].status = StepStatus::Skipped;
        plan.steps[2].status = StepStatus::Failed;
        plan.steps[2].failures = 1;
        plan.pause(PauseReason::Failed, "no");
        let kept = plan.steps[..2].to_vec();
        let mut next = draft(&["Smaller round"]);
        next.steps[0].id = Some(plan.steps[2].id.clone());
        plan.revise(next, Some("t2")).unwrap();
        assert_eq!(plan.steps[..2], kept);
        assert_eq!(
            (plan.steps[2].status, plan.steps[2].failures),
            (StepStatus::Pending, 1)
        );
        assert_eq!((plan.state, plan.pause.is_none()), (PlanState::Draft, true));
        // A finished step cannot be edited by naming it.
        let mut rewrite = draft(&["Other base"]);
        rewrite.steps[0].id = Some(plan.steps[0].id.clone());
        assert!(plan.revise(rewrite, None).is_err());
    }

    #[test]
    fn the_result_depends_on_the_turn_and_what_it_saved() {
        let settle = |ended, report, saved: &[&str]| {
            let mut plan = plan(&["Base"]);
            plan.state = PlanState::Running;
            let id = plan.steps[0].id.clone();
            plan.settle(
                &id,
                ended,
                report,
                saved.iter().map(|s| s.to_string()).collect(),
            );
            (plan.steps[0].status, plan.pause.map(|pause| pause.reason))
        };
        use {Outcome as O, PauseReason as P, StepStatus as S};
        assert_eq!(settle(FINISHED, report(O::Done), &["a"]), (S::Done, None));
        assert_eq!(settle(FINISHED, None, &["a"]), (S::Done, None));
        // Saying "done" without saving anything is not done.
        assert_eq!(
            settle(FINISHED, report(O::Done), &[]),
            (S::Failed, Some(P::Failed))
        );
        assert_eq!(
            settle(FINISHED, report(O::AlreadyDone), &[]),
            (S::Done, None)
        );
        assert_eq!(
            settle(FINISHED, report(O::Failed), &["a"]),
            (S::Failed, Some(P::Failed))
        );
        assert_eq!(
            settle(FINISHED, report(O::Question), &[]),
            (S::Pending, Some(P::Question))
        );
        assert_eq!(
            settle(Ended::Stopped, report(O::Done), &["a"]),
            (S::Pending, Some(P::Stopped))
        );
        for (cut, reason) in [
            (CutShort::Budget, P::Budget),
            (CutShort::Failures, P::Failed),
        ] {
            let ended = Ended::Finished {
                reply: "ok",
                cut_short: Some(cut),
                problem: None,
            };
            assert_eq!(settle(ended, None, &["a"]), (S::Failed, Some(reason)));
        }
        for (code, status, reason) in [
            ("AGENT_LIMIT", S::Failed, P::Budget),
            ("INSUFFICIENT_CREDITS", S::Pending, P::Credits),
            ("LLM_UNAVAILABLE", S::Failed, P::Failed),
        ] {
            let ended = Ended::Error {
                code,
                message: "no",
            };
            assert_eq!(
                settle(ended, report(O::Done), &["a"]),
                (status, Some(reason))
            );
        }
    }

    #[test]
    fn a_step_that_ran_out_of_attempts_says_what_went_wrong() {
        let mut plan = plan(&["One"]);
        let id = plan.steps[0].id.clone();
        plan.settle(
            &id,
            Ended::Finished {
                reply: "First I will look around.\n\nThen I will edit.",
                cut_short: Some(CutShort::Failures),
                problem: Some("Unknown material `petg`"),
            },
            None,
            vec![],
        );
        assert!(
            plan.pause
                .unwrap()
                .message
                .ends_with("The last problem was: Unknown material `petg`")
        );
        assert_eq!(
            shorten("I will look.\n\nThe slot is 5 mm."),
            "The slot is 5 mm."
        );
    }

    #[test]
    fn a_message_brings_the_steps_it_names() {
        let mut plan = plan(&["Base", "Hole"]);
        plan.steps[1].status = StepStatus::Failed;
        plan.steps[1].result = Some("It broke through".into());
        let old = Plan {
            version: 0,
            ..plan.clone()
        };
        let id = &plan.steps[1].id[..8];
        let notes = mentioned_steps(
            &format!("Why did @step:{id}, fail? @step:{id} and @step:00000000 and @step:x"),
            [&plan, &old].into_iter(),
        );
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("step 2 of 2 in the plan \"A bracket\", version 1"));
        assert!(notes[0].contains("It broke through") && notes[0].contains("\"failed\""));
        assert!(notes[1].contains("no longer exists"));
    }

    #[test]
    fn a_checking_step_needs_no_saved_change() {
        let mut plan = plan(&["Check the fit"]);
        plan.steps[0].changes_model = false;
        let id = plan.steps[0].id.clone();
        plan.settle(&id, FINISHED, report(Outcome::Done), vec![]);
        assert_eq!(plan.steps[0].status, StepStatus::Done);
    }

    #[test]
    fn a_saved_running_plan_comes_back_paused() {
        let mut plan = plan(&["Base", "Hole"]);
        plan.state = PlanState::Running;
        plan.steps[0].status = StepStatus::Done;
        plan.steps[1].status = StepStatus::Running;
        plan.recover(PauseReason::Restarted, "closed");
        assert_eq!((plan.state, plan.next_step()), (PlanState::Paused, Some(1)));
        assert_eq!(plan.steps[1].status, StepStatus::Pending);
        let mut draft = self::plan(&["Base"]);
        draft.recover(PauseReason::Restarted, "closed");
        assert_eq!(draft.state, PlanState::Draft);
    }
}
