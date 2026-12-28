//! Requirement runs end to end (spec §6, P1.55, P1.82): live snapshot, relink
//! against the approved manifest, run the plan on the workers, evaluate, label
//! findings against the previous run, compute the status and store the result.
//!
//! Runs go through the same admission queue as motion tests
//! ([`crate::run_queue`]): one active run per project, two per actor,
//! eight per application, cancellable, with a deadline (the sweep cap). A run
//! that is cancelled, times out or fails to reach the workers stores nothing:
//! the previous result stays. A run that cannot evaluate for a reason the
//! user must see (`needs_review`, `error`) stores that status next to the
//! previous result, which is then shown as "previous".
//!
//! # Stored result (`last_result`)
//!
//! ```text
//! { format: "requirements-run-v1",
//!   status, reasons[], show_previous, changed_since_approval[],   // StatusReport
//!   ran, queued,                      // evaluated now / queued
//!   plan_hash, result_hash,           // of the plan that ran, of body (null when not run)
//!   body,                             // ResultBody of the latest evaluation (maybe previous)
//!   findings[],                       // labelled new / still_failing / resolved
//!   timings, warnings[],              // RunTimings, W_SLOW diagnostics
//!   relink, diff,                     // RelinkReport and its plain text
//!   subjects { "entry#builder": fingerprint },
//!   completed_at_ms, finished_at }   // finished_at: ISO 8601 UTC
//!
//! `relink.changes[]` carry `text` (the human-readable message) next to `message`.
//! ```
use super::bind::model_key;
use super::compile::{Compiled, compile};
use super::diagnostics::{Diagnostic, DiagnosticCode};
use super::dispatch::{LiveSnapshot, ModelView, execute_compiled_chunk};
use super::evaluate::{EvalResult, ResultBody, evaluate};
use super::ir::{Arg, AxisRef, ModelRef, PartName, Requirement};
use super::library::{Accuracy, library};
use super::lifecycle::{StatusInputs, compute_status};
use super::manifest::Manifest;
use super::plan::Plan;
use super::relink::{BuildIndex, Effect, Relink, RelinkReport, relink};
use super::settings::ProjectSettings;
use super::snapshot::WorkspaceSnapshot;
use super::states::StateValue;
use super::status::RequirementStatus;
use super::storage::{Approved, RequirementEntry};
use super::worker_plan::{
    ChunkOptions, ChunkRequest, EvalError, JobOutcome, MeasStatus, PlanExecutor, RawChunk,
    RawResults, parse_chunk_response, run_plan,
};
use crate::requirements::catalog::{Saved, fingerprint};
use crate::requirements::simulation::SimulationState;
use crate::run_queue::{self as queue, Lease, State, Status};
use crate::{Core, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::{Mutex, oneshot, watch};

pub const RUN_FORMAT: &str = "requirements-run-v1";
pub(crate) type StatusRefreshQueue = std::sync::Mutex<
    std::collections::HashMap<String, std::collections::VecDeque<(String, String)>>,
>;
pub(crate) type ModelViewCache =
    std::sync::Mutex<BTreeMap<String, Arc<Mutex<BTreeMap<ModelRef, CachedView>>>>>;

pub(crate) struct CachedView {
    view: ModelView,
    released: oneshot::Receiver<()>,
}

impl CachedView {
    fn new(view: &mut ModelView) -> Self {
        let (lease, released) = oneshot::channel();
        view.lease = Some(Arc::new(lease));
        Self {
            view: view.clone(),
            released,
        }
    }

    fn retire(self, core: Core) {
        let workspace = self.view.workspace.clone();
        drop(self.view);
        tokio::spawn(async move {
            let _ = self.released.await;
            let _ = core.forget_workspace(&workspace).await;
        });
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUIREMENT", message)
}

/// How one evaluation is run. The defaults are what the app uses.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// Evaluator processes per chunk; `None` leaves it to the worker (and the
    /// containment cap). `Some(0)` evaluates in-process, serially.
    pub workers: Option<usize>,
    /// Use the worker's result and rebuild caches.
    pub use_cache: bool,
    /// Store the result in the catalog.
    pub store: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            workers: None,
            use_cache: true,
            store: true,
        }
    }
}

/// The state of a run as the UI reads it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RunInfo {
    pub id: String,
    pub workspace_id: String,
    pub revision: String,
    pub requirement_id: String,
    pub actor: String,
    pub state: State,
    pub error: Option<queue::Failure>,
}

impl From<Status> for RunInfo {
    fn from(s: Status) -> Self {
        Self {
            id: s.id,
            workspace_id: s.workspace_id,
            revision: s.revision,
            requirement_id: s.requirement_id,
            actor: s.actor,
            state: s.state,
            error: s.error,
        }
    }
}

// --------------------------------------------------------------- the executor

/// Runs plan chunks on the live workers: maps each chunk to the built view of
/// its subject model and sends it through [`execute_compiled_chunk`]
/// (which adds the build revision and bounds the limits). Blocking: use it from
/// `spawn_blocking`.
pub struct LiveExecutor {
    core: Core,
    handle: tokio::runtime::Handle,
    /// `entry#builder` to the view that holds its build.
    views: BTreeMap<String, ModelView>,
    cancel: watch::Receiver<bool>,
    use_cache: bool,
    /// The transport or resource error behind the last failed chunk, with its
    /// code (an [`EvalError`] has no room for it).
    pub failure: Option<Error>,
}

impl LiveExecutor {
    pub fn new(
        core: Core,
        views: BTreeMap<String, ModelView>,
        cancel: watch::Receiver<bool>,
        use_cache: bool,
    ) -> Self {
        Self {
            core,
            handle: tokio::runtime::Handle::current(),
            views,
            cancel,
            use_cache,
            failure: None,
        }
    }
}

impl PlanExecutor for LiveExecutor {
    fn run_chunk(&mut self, req: &ChunkRequest) -> std::result::Result<RawChunk, EvalError> {
        let view = self
            .views
            .get(&req.model)
            .ok_or_else(|| EvalError::Executor(format!("model {} has no built view", req.model)))?;
        let mut params = req.params.clone();
        if !self.use_cache {
            params["cache"] = json!({"results": false, "rebuild": false});
        }
        let reply = self.handle.block_on(execute_compiled_chunk(
            &self.core,
            view,
            params,
            self.cancel.clone(),
        ));
        match reply {
            Ok(reply) => parse_chunk_response(req, &reply),
            Err(error) => {
                let message = error.to_string();
                self.failure = Some(error);
                Err(EvalError::Executor(message))
            }
        }
    }
}

// ------------------------------------------------------------------ preparing

/// What a run will do, decided before any worker call.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub id: String,
    pub approved: Approved,
    /// The draft differs from the approved IR (the approved one still runs).
    pub edited: bool,
    pub relink: Option<RelinkReport>,
    /// The plan to execute; `None` when the run must not evaluate.
    pub run: Option<RunPlan>,
    pub build_failed: bool,
    pub bind_failed: bool,
    /// A face the requirement keeps cannot be found again in the model
    /// (`E_FACE_UNIDENTIFIED`); the notes name it and say why.
    pub faces_lost: bool,
    /// Why, in addition to the status reasons (build errors, diagnostics).
    pub notes: Vec<String>,
    pub views: BTreeMap<String, ModelView>,
    /// Subject model key to the fingerprint of the build seen now.
    pub subjects: BTreeMap<String, String>,
    pub snapshot: WorkspaceSnapshot,
    pub settings: ProjectSettings,
}

pub(crate) struct ResultGuard<'a> {
    pub views: &'a BTreeMap<String, ModelView>,
    pub cancel: &'a watch::Receiver<bool>,
}

#[derive(Clone, Debug)]
pub struct RunPlan {
    pub requirement: Requirement,
    pub plan: Plan,
    pub manifest: Manifest,
}

/// Models a requirement's manifest refers to.
fn referenced_models(approved: &Approved) -> Vec<ModelRef> {
    let m = &approved.manifest;
    let mut out: BTreeSet<ModelRef> = m.subjects.iter().map(|s| s.model.clone()).collect();
    out.extend(m.chips.iter().map(|c| c.model.clone()));
    let keys = m
        .parts
        .keys()
        .chain(m.sets.values().flatten().map(|l| &l.key))
        .chain(m.parts.values().flatten().map(|l| &l.key))
        .chain(m.params.keys())
        .chain(m.features.keys());
    for key in keys {
        if let Some((entry, rest)) = key.split_once('#') {
            let builder: String = rest
                .chars()
                .take_while(|c| !matches!(c, '/' | ':' | '#'))
                .collect();
            out.insert(ModelRef {
                entry: entry.to_owned(),
                builder,
            });
        }
    }
    out.into_iter().collect()
}

/// The IR with auto-relinked part names substituted (P1.57): every part
/// reference whose `entry#builder/name` is a relink source now names the entity
/// with the same exact geometry. A relink into another model cannot be
/// expressed by renaming and is returned as an error.
pub fn substitute_relinks(
    req: &Requirement,
    relinks: &[Relink],
) -> std::result::Result<Requirement, String> {
    fn model_of(key: &str) -> Option<(&str, &str)> {
        let (m, n) = key.split_once('#')?;
        let slash = n.find('/')?;
        let model = &key[..m.len() + 1 + slash];
        Some((model, &n[slash + 1..]))
    }
    let mut renames: BTreeMap<String, String> = BTreeMap::new();
    for r in relinks {
        // Feature relinks name `part#feature`; they are not part names.
        if r.from.contains('#')
            && r.from
                .rsplit_once('#')
                .is_some_and(|(a, _)| a.contains('/'))
        {
            continue;
        }
        let (Some((from_model, _)), Some((to_model, to_name))) =
            (model_of(&r.from), model_of(&r.to))
        else {
            continue;
        };
        if from_model != to_model {
            return Err(format!(
                "{} moved to {}, a different model; review the requirement",
                r.from, r.to
            ));
        }
        renames.insert(r.from.clone(), to_name.to_owned());
    }
    fn walk(v: &mut Value, renames: &BTreeMap<String, String>) {
        match v {
            Value::Object(map) => {
                let key = match (map.get("model"), map.get("part")) {
                    (Some(m), Some(p)) => match (
                        m["entry"].as_str(),
                        m["builder"].as_str(),
                        p["name"].as_str(),
                    ) {
                        (Some(e), Some(b), Some(n)) => Some(format!("{e}#{b}/{n}")),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(to) = key.and_then(|k| renames.get(&k)) {
                    map["part"] = json!({"name": to});
                }
                for child in map.values_mut() {
                    walk(child, renames);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|i| walk(i, renames)),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(req).map_err(|e| e.to_string())?;
    walk(&mut value, &renames);
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn note_of(d: &Diagnostic) -> String {
    format!("{} at {}: {}", d.code, d.at, d.message)
}

fn error_notes(c: &Compiled) -> Vec<String> {
    c.diagnostics
        .iter()
        .filter(|d| d.is_error())
        .take(5)
        .map(note_of)
        .collect()
}

fn error_notes_of(c: &Compiled, code: DiagnosticCode) -> Vec<String> {
    c.diagnostics
        .iter()
        .filter(|d| d.code == code)
        .map(note_of)
        .collect()
}

/// Decide what to do with `approved` on the snapshot: relink, recompile with
/// relinked names, and pick the plan to run (P1.57, P1.58).
pub fn prepare(
    id: &str,
    approved: &Approved,
    edited: bool,
    live: &LiveSnapshot,
    settings: &ProjectSettings,
) -> Prepared {
    let snap = &live.snapshot;
    let mut notes = Vec::new();
    let mut build_failed = false;
    let mut subjects = BTreeMap::new();
    for s in &approved.manifest.subjects {
        let model = snap.model(&s.model);
        if let Some(error) = model.and_then(|m| m.build_error.as_ref()) {
            build_failed = true;
            notes.push(format!("{} fails to build: {error}", model_key(&s.model)));
        }
        if let Some(b) = model.and_then(|m| m.built.as_ref()) {
            subjects.insert(model_key(&s.model), b.fingerprint.clone());
        }
    }
    let fresh = compile(&approved.requirement, snap, settings);
    // A face the requirement relies on that cannot be found again fails the
    // requirement with the reason, whatever else is going on (a requirement
    // is the spec; the model has to conform to it).
    let face_failures = error_notes_of(&fresh, DiagnosticCode::EFaceUnidentified);
    notes.extend(face_failures.iter().cloned());
    let build = BuildIndex::from_snapshot(snap);
    let report = relink(
        &approved.manifest,
        fresh.manifest.as_ref(),
        &build,
        settings,
    );
    let views = live
        .views
        .iter()
        .map(|(m, v)| (model_key(m), v.clone()))
        .collect();
    let mut out = Prepared {
        id: id.to_owned(),
        approved: approved.clone(),
        edited,
        relink: Some(report.clone()),
        run: None,
        build_failed,
        bind_failed: !face_failures.is_empty(),
        faces_lost: !face_failures.is_empty(),
        notes,
        views,
        subjects,
        snapshot: snap.clone(),
        settings: settings.clone(),
    };
    if build_failed || report.decision == Effect::NeedsReview {
        return out;
    }
    // A placed instance that is dormant or needs review is the placement's
    // to resolve, not something to evaluate against.
    if !super::placed::resolve::problems_for(&approved.requirement, snap).is_empty() {
        return out;
    }
    let compiled = if report.relinks.is_empty() && !fresh.has_errors() {
        fresh
    } else {
        match substitute_relinks(&approved.requirement, &report.relinks) {
            Ok(req) => compile(&req, snap, settings),
            Err(message) => {
                out.bind_failed = true;
                out.notes.push(message);
                return out;
            }
        }
    };
    if compiled.has_errors() {
        out.bind_failed = true;
        for note in error_notes(&compiled) {
            if !out.notes.contains(&note) {
                out.notes.push(note);
            }
        }
    } else if let (Some(plan), Some(manifest)) = (compiled.plan, compiled.manifest) {
        if !report.relinks.is_empty() {
            let mut rebound = relink(&approved.manifest, Some(&manifest), &build, settings);
            // This IR change was produced by exact-hash relinking.
            rebound.requirement_changed = report.requirement_changed;
            let runs = rebound.runs();
            out.relink = Some(rebound);
            if !runs {
                return out;
            }
        }
        out.run = Some(RunPlan {
            requirement: compiled.requirement,
            plan,
            manifest,
        });
    } else {
        out.bind_failed = true;
    }
    out
}

// ------------------------------------------------------------------ assembling

fn previous_body(previous: Option<&Value>) -> Option<ResultBody> {
    previous.and_then(|v| serde_json::from_value(v.get("body")?.clone()).ok())
}

#[derive(Clone)]
struct SimulationBatch {
    model: ModelRef,
    simulation: SimulationState,
    contact_pairs: BTreeSet<(String, String)>,
    drivers: BTreeSet<String>,
}

fn simulation_key(model: &ModelRef, simulation: &SimulationState) -> String {
    format!(
        "{}:{}",
        model_key(model),
        serde_json::to_string(simulation).unwrap_or_default()
    )
}

fn body_instance(
    revision: &crate::Revision,
    model: &ModelRef,
    arg: Option<&Arg>,
) -> Result<String> {
    let Some(Arg::Part(part)) = arg else {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation body argument must be one published part",
        ));
    };
    if part.model != *model {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation body must belong to the simulated model",
        ));
    }
    let PartName::Name(name) = &part.part else {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation bodies must resolve to one published part",
        ));
    };
    revision.model["parts"]
        .as_array()
        .and_then(|parts| {
            parts.iter().find(|p| {
                p["name"].as_str() == Some(name) || p["instance_id"].as_str() == Some(name)
            })
        })
        .and_then(|p| p["instance_id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            Error::domain(
                "INVALID_SIMULATION",
                format!("No simulation body for published part {name}"),
            )
        })
}

fn joint_id(model: &ModelRef, arg: Option<&Arg>) -> Result<String> {
    let Some(Arg::Joint(joint)) = arg else {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation joint argument must be one joint",
        ));
    };
    if joint.model != *model {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation joint must belong to the simulated model",
        ));
    }
    Ok(joint.name.clone())
}

fn axis_vector(arg: Option<&Arg>) -> Result<glam::DVec3> {
    let Some(Arg::Axis(axis)) = arg else {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation direction must be an axis",
        ));
    };
    let vector = match axis {
        AxisRef::X => glam::DVec3::X,
        AxisRef::Y => glam::DVec3::Y,
        AxisRef::Z => glam::DVec3::Z,
        AxisRef::Vector(v) => glam::DVec3::from_array(*v),
        AxisRef::Feature(_) => {
            return Err(Error::domain(
                "INVALID_SIMULATION",
                "Feature axes cannot drive proxy motion checks",
            ));
        }
    };
    if !vector.is_finite() || vector.length_squared() < 1e-24 {
        return Err(Error::domain(
            "INVALID_SIMULATION",
            "Simulation direction must be finite and nonzero",
        ));
    }
    Ok(vector.normalize())
}

fn sim_error(reason: String) -> JobOutcome {
    JobOutcome {
        status: MeasStatus::Error,
        value: None,
        max: None,
        witness: None,
        reason: Some(reason),
        slow: Vec::new(),
        scene: None,
    }
}

fn fill_proxy_results(
    plan: &Plan,
    manifest: &Manifest,
    raw: &mut RawResults,
    revisions: &BTreeMap<ModelRef, crate::Revision>,
    cancel: &watch::Receiver<bool>,
) -> std::result::Result<(), EvalError> {
    let mut batches = BTreeMap::<String, SimulationBatch>::new();
    let mut keys = BTreeMap::<(usize, usize), Option<String>>::new();
    for (ci, claim) in plan.claims.iter().enumerate() {
        if library()
            .primitive(&claim.primitive)
            .is_none_or(|p| p.accuracy != Accuracy::Proxy)
        {
            continue;
        }
        for (ji, job) in claim.jobs.iter().enumerate() {
            let Some(state) = manifest
                .states
                .get(&claim.id)
                .and_then(|states| states.get(job.state))
            else {
                keys.insert((ci, ji), None);
                continue;
            };
            let simulations = state
                .values
                .iter()
                .filter_map(|value| match value {
                    StateValue::Simulate {
                        model, simulation, ..
                    } => Some((model, simulation)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if simulations.len() != 1 {
                keys.insert((ci, ji), None);
                continue;
            }
            let (model, simulation) = simulations[0];
            let key = simulation_key(model, simulation);
            let batch = batches
                .entry(key.clone())
                .or_insert_with(|| SimulationBatch {
                    model: model.clone(),
                    simulation: simulation.clone(),
                    contact_pairs: BTreeSet::new(),
                    drivers: BTreeSet::new(),
                });
            let add_pair =
                |batch: &mut SimulationBatch, a: Result<String>, b: Result<String>| -> Result<()> {
                    batch.contact_pairs.insert((a?, b?));
                    Ok(())
                };
            let revision = revisions.get(model);
            if let Some(revision) = revision {
                let result = match claim.primitive.as_str() {
                    "contact" | "contact_impulse" => add_pair(
                        batch,
                        body_instance(revision, model, claim.args.get("a")),
                        body_instance(revision, model, claim.args.get("b")),
                    ),
                    "push" => {
                        let pair = add_pair(
                            batch,
                            body_instance(revision, model, claim.args.get("pusher")),
                            body_instance(revision, model, claim.args.get("receiver")),
                        );
                        if let Ok(driver) = joint_id(model, claim.args.get("driver_joint")) {
                            batch.drivers.insert(driver);
                        }
                        pair
                    }
                    _ => Ok(()),
                };
                if let Err(error) = result {
                    keys.insert((ci, ji), None);
                    raw.jobs.insert((ci, ji), sim_error(error.to_string()));
                    continue;
                }
            }
            keys.insert((ci, ji), Some(key));
        }
    }
    let mut traces = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for (key, batch) in &batches {
        let Some(revision) = revisions.get(&batch.model) else {
            errors.insert(
                key.clone(),
                "simulated model has no pinned built revision".to_string(),
            );
            continue;
        };
        let pairs = batch.contact_pairs.iter().cloned().collect::<Vec<_>>();
        let drivers = batch.drivers.iter().cloned().collect::<Vec<_>>();
        match crate::requirements::simulation::simulate_requirement_state(
            revision,
            &batch.simulation,
            &pairs,
            &drivers,
            cancel,
        ) {
            Ok(trace) => {
                traces.insert(key.clone(), trace);
            }
            Err(error) if error.code() == "CANCELLED" => {
                return Err(EvalError::Cancelled(error.to_string()));
            }
            Err(error) => {
                errors.insert(key.clone(), error.to_string());
            }
        }
    }
    for (ci, claim) in plan.claims.iter().enumerate() {
        if library()
            .primitive(&claim.primitive)
            .is_none_or(|p| p.accuracy != Accuracy::Proxy)
        {
            continue;
        }
        for (ji, job) in claim.jobs.iter().enumerate() {
            if raw.jobs.contains_key(&(ci, ji)) {
                continue;
            }
            let Some(key) = keys.get(&(ci, ji)).and_then(Option::as_ref) else {
                raw.jobs.insert(
                    (ci, ji),
                    sim_error("primitive needs exactly one simulation state".into()),
                );
                continue;
            };
            if let Some(error) = errors.get(key) {
                raw.jobs.insert((ci, ji), sim_error(error.clone()));
                continue;
            }
            let Some(trace) = traces.get(key) else {
                raw.jobs
                    .insert((ci, ji), sim_error("simulation produced no trace".into()));
                continue;
            };
            let Some(state) = manifest
                .states
                .get(&claim.id)
                .and_then(|states| states.get(job.state))
            else {
                raw.jobs
                    .insert((ci, ji), sim_error("simulation state was not found".into()));
                continue;
            };
            let Some(StateValue::Simulate {
                model,
                sample_index,
                ..
            }) = state
                .values
                .iter()
                .find(|v| matches!(v, StateValue::Simulate { .. }))
            else {
                raw.jobs.insert(
                    (ci, ji),
                    sim_error("primitive needs a simulation state".into()),
                );
                continue;
            };
            let Some(sample) = trace.get(*sample_index) else {
                raw.jobs.insert(
                    (ci, ji),
                    sim_error("simulation sample is out of range".into()),
                );
                continue;
            };
            let value = (|| -> Result<f64> {
                match claim.primitive.as_str() {
                    "joint" => {
                        let id = joint_id(model, claim.args.get("j"))?;
                        sample
                            .evaluation
                            .joints
                            .iter()
                            .find(|joint| joint.id == id)
                            .map(|joint| {
                                if joint.unit == "m" {
                                    joint.coordinate * 1000.0
                                } else {
                                    joint.coordinate
                                }
                            })
                            .ok_or_else(|| {
                                Error::domain(
                                    "INVALID_SIMULATION",
                                    format!("Unknown simulated joint {id}"),
                                )
                            })
                    }
                    "displacement" => {
                        let revision = revisions.get(model).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing simulated model revision")
                        })?;
                        let body = body_instance(revision, model, claim.args.get("body"))?;
                        let direction = axis_vector(claim.args.get("direction"))?;
                        let initial = trace
                            .first()
                            .and_then(|s| s.evaluation.poses.get(&body))
                            .ok_or_else(|| {
                                Error::domain("INVALID_SIMULATION", "Missing initial body pose")
                            })?;
                        let current = sample.evaluation.poses.get(&body).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing sampled body pose")
                        })?;
                        Ok((glam::DVec3::from_array(current.position)
                            - glam::DVec3::from_array(initial.position))
                        .dot(direction))
                    }
                    "contact" => {
                        let revision = revisions.get(model).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing simulated model revision")
                        })?;
                        let a = body_instance(revision, model, claim.args.get("a"))?;
                        let b = body_instance(revision, model, claim.args.get("b"))?;
                        Ok(f64::from(sample.contact_impulses.get(&(a, b)).is_some_and(
                            |v| glam::DVec3::from_array(*v).length() > 1e-12,
                        )))
                    }
                    "contact_impulse" => {
                        let revision = revisions.get(model).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing simulated model revision")
                        })?;
                        let a = body_instance(revision, model, claim.args.get("a"))?;
                        let b = body_instance(revision, model, claim.args.get("b"))?;
                        let direction = axis_vector(claim.args.get("direction"))?;
                        Ok(sample
                            .contact_impulses
                            .get(&(a, b))
                            .map(|v| glam::DVec3::from_array(*v).dot(direction))
                            .unwrap_or(0.0))
                    }
                    "push" => {
                        let revision = revisions.get(model).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing simulated model revision")
                        })?;
                        let receiver = body_instance(revision, model, claim.args.get("receiver"))?;
                        let driver = joint_id(model, claim.args.get("driver_joint"))?;
                        let direction = axis_vector(claim.args.get("direction"))?;
                        let current = sample.evaluation.poses.get(&receiver).ok_or_else(|| {
                            Error::domain("INVALID_SIMULATION", "Missing push receiver pose")
                        })?;
                        let baseline = sample
                            .baseline_poses
                            .get(&driver)
                            .and_then(|poses| poses.get(&receiver))
                            .ok_or_else(|| {
                                Error::domain("INVALID_SIMULATION", "Missing push baseline pose")
                            })?;
                        Ok((glam::DVec3::from_array(current.position)
                            - glam::DVec3::from_array(baseline.position))
                        .dot(direction))
                    }
                    _ => Err(Error::domain(
                        "INVALID_SIMULATION",
                        "Unknown proxy primitive",
                    )),
                }
            })();
            raw.jobs.insert(
                (ci, ji),
                match value {
                    Ok(value) if value.is_finite() => JobOutcome {
                        status: MeasStatus::Ok,
                        value: Some(value),
                        max: None,
                        witness: None,
                        reason: None,
                        slow: Vec::new(),
                        scene: None,
                    },
                    Ok(_) => sim_error("simulation produced a nonfinite measurement".into()),
                    Err(error) => sim_error(error.to_string()),
                },
            );
        }
    }
    Ok(())
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` from Unix milliseconds.
pub(crate) fn iso(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rest = ms % 86_400_000;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// The relink report as JSON, each change with a human-readable `text`.
fn relink_json(report: Option<&RelinkReport>) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    let mut v = json!(report);
    if let Some(changes) = v["changes"].as_array_mut() {
        for c in changes {
            c["text"] = c["message"].clone();
        }
    }
    v
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The `last_result` of a run (or of a run that could not evaluate): the
/// evaluation if there is one, else the previous body shown as previous.
pub fn assemble(p: &Prepared, eval: Option<&EvalResult>, previous: Option<&Value>) -> Value {
    let prev_body = previous_body(previous);
    let body: Option<&ResultBody> = eval.map(|e| &e.body).or(prev_body.as_ref());
    let plan_hash = p.run.as_ref().map(|r| r.plan.content_hash());
    let placement = super::placed::resolve::problems_for(&p.approved.requirement, &p.snapshot);
    let mut report = compute_status(&StatusInputs {
        has_errors: false,
        approved: true,
        edited_since_approval: p.edited,
        build_failed: p.build_failed,
        bind_failed: p.bind_failed,
        faces_lost: p.faces_lost,
        running: false,
        relink: p.relink.as_ref(),
        current_plan_hash: plan_hash.as_deref(),
        result: body,
        placement: (!placement.is_empty()).then_some(&placement),
    });
    // An evaluated result is for the plan that ran, whatever the hash says.
    if let Some(e) = eval
        && report.status == RequirementStatus::Pending
    {
        report.status = e.body.status;
        report.reasons.clear();
        report.show_previous = false;
    }
    report.reasons.extend(p.notes.iter().cloned());
    let previous_field = |key: &str| previous.and_then(|v| v.get(key).cloned());
    let findings = match eval {
        Some(e) => json!(e.findings_vs(prev_body.as_ref())),
        None => previous_field("findings").unwrap_or_else(|| json!([])),
    };
    let (timings, warnings) = match eval {
        Some(e) => (json!(e.timings), json!(e.warnings)),
        None => (
            previous_field("timings").unwrap_or(Value::Null),
            previous_field("warnings").unwrap_or_else(|| json!([])),
        ),
    };
    let finished = now_ms();
    json!({
        "format": RUN_FORMAT,
        "status": report.status,
        "reasons": report.reasons,
        "show_previous": report.show_previous,
        "changed_since_approval": report.changed_since_approval,
        "ran": eval.is_some(),
        "queued": false,
        "plan_hash": if eval.is_some() { json!(plan_hash) } else { previous_field("plan_hash").unwrap_or(Value::Null) },
        "result_hash": body.map(ResultBody::hash),
        "unchecked_phrases": if eval.is_some() { json!(p.approved.requirement.unchecked_phrases()) } else { previous_field("unchecked_phrases").unwrap_or(Value::Null) },
        "body": body,
        "findings": findings,
        "timings": timings,
        "warnings": warnings,
        "relink": relink_json(p.relink.as_ref()),
        "diff": p.relink.as_ref().map(RelinkReport::diff_text),
        "subjects": p.subjects,
        "completed_at_ms": finished,
        "finished_at": iso(finished),
    })
}

// ------------------------------------------------------------------- the Core

/// Outcome of [`Core::evaluate_requirement`].
#[derive(Clone, Debug)]
pub struct RunOutcome {
    /// The `last_result` (stored when `RunOptions::store`).
    pub result: Value,
    /// Present when the plan was evaluated.
    pub eval: Option<EvalResult>,
}

/// What [`Core::refresh_requirement_statuses`] did. Nothing is evaluated:
/// requirements run only when someone asks for a run.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct StatusRefreshReport {
    /// Stored with a fresh status (pending, or the still-current verdict).
    pub refreshed: Vec<String>,
    /// Could not evaluate (needs review, error); that status was stored.
    pub blocked: Vec<String>,
    /// Could not be prepared or stored; the previous result was kept.
    pub failed: Vec<FailedRequirement>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FailedRequirement {
    pub id: String,
    pub code: String,
    pub message: String,
}

/// Runs started over at most this many times in all when the models change
/// under them.
const MODEL_CHANGE_RETRIES: usize = 3;

impl Core {
    pub(crate) fn requirement_run_status(&self, owner: &str) -> Option<RunInfo> {
        self.requirement_runs.status(owner).map(RunInfo::from)
    }

    /// A live snapshot of the project's models, reusing the built views of
    /// earlier calls while they are current.
    pub(crate) async fn live_snapshot(
        &self,
        workspace: &str,
        actor: &str,
        referenced: Option<&[ModelRef]>,
    ) -> Result<LiveSnapshot> {
        let owner = self.requirement_owner(workspace).await?;
        let cache = self
            .requirement_views
            .lock()
            .unwrap()
            .entry(owner)
            .or_default()
            .clone();
        let mut cache = cache.lock().await;
        let cached = cache
            .iter()
            .map(|(model, entry)| (model.clone(), entry.view.workspace.clone()))
            .collect();
        let mut live = self
            .snapshot_for_workspace(workspace, actor, referenced, &cached)
            .await?;
        for (_, old) in cache.extract_if(.., |model, _| {
            live.snapshot
                .model(model)
                .is_none_or(|model| model.build_error.is_some())
        }) {
            old.retire(self.clone());
        }
        for (model, view) in &mut live.views {
            if view.workspace == workspace {
                continue;
            }
            if let Some(entry) = cache.get(model)
                && entry.view.workspace == view.workspace
            {
                view.lease = entry.view.lease.clone();
                continue;
            }
            if let Some(old) = cache.insert(model.clone(), CachedView::new(view)) {
                old.retire(self.clone());
            }
        }
        Ok(live)
    }

    pub(crate) async fn forget_requirement_views(&self, owner: &str) {
        let cache = self.requirement_views.lock().unwrap().remove(owner);
        if let Some(cache) = cache {
            for (_, view) in std::mem::take(&mut *cache.lock().await) {
                view.retire(self.clone());
            }
        }
    }

    async fn approved_entry(
        &self,
        actor: &str,
        workspace: &str,
        id: &str,
    ) -> Result<(String, RequirementEntry, ProjectSettings)> {
        let (owner, catalog) = self.requirement_catalog(actor, workspace).await?;
        let settings = super::storage::settings_in(&catalog);
        let entry = catalog
            .get(id)
            .and_then(Saved::requirement)
            .ok_or_else(|| invalid("Unknown requirement"))?
            .clone();
        if entry.approved.is_none() {
            return Err(Error::domain(
                "REQUIREMENT_NOT_APPROVED",
                format!("Requirement '{id}' is a draft and has to be approved first"),
            ));
        }
        Ok((owner, entry, settings))
    }

    pub(super) async fn prepare_requirement(
        &self,
        actor: &str,
        workspace: &str,
        id: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(String, Prepared, Option<Value>)> {
        let (owner, entry, settings) = self.approved_entry(actor, workspace, id).await?;
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Requirement run cancelled"));
        }
        let approved = entry.approved.as_ref().expect("checked approved");
        let models = referenced_models(approved);
        let live = self
            .live_snapshot(
                workspace,
                actor,
                (!models.is_empty()).then_some(models.as_slice()),
            )
            .await?;
        let prepared = self
            .prepare_on_snapshot(actor, id, &entry, &settings, live)
            .await?;
        Ok((owner, prepared, entry.last_result))
    }

    /// Prepare `entry` against a snapshot already taken (one that covers the
    /// models it references), so several requirements can share one.
    async fn prepare_on_snapshot(
        &self,
        actor: &str,
        id: &str,
        entry: &RequirementEntry,
        settings: &ProjectSettings,
        mut live: LiveSnapshot,
    ) -> Result<Prepared> {
        let approved = entry.approved.as_ref().expect("checked approved");
        let edited = entry.approval() == super::storage::Approval::EditedSinceApproval;
        super::tool::hydrate_history_features(self, actor, &mut live, &approved.requirement)
            .await?;
        live.snapshot
            .attach_reference_signatures(&approved.manifest.signature_map());
        Ok(prepare(id, approved, edited, &live, settings))
    }

    /// Replace the stored result under the catalog's compare-and-swap.
    /// Approval and evaluated revisions must remain current at publication.
    async fn store_requirement_result(
        &self,
        actor: &str,
        workspace: &str,
        prepared: &Prepared,
        cancel: &watch::Receiver<bool>,
        make: impl Fn(Option<&Value>) -> Value,
    ) -> Result<Value> {
        let mut last = None;
        for _ in 0..4 {
            let (owner, mut catalog) = self.requirement_catalog(actor, workspace).await?;
            let expected = fingerprint(&catalog)?;
            if super::storage::settings_in(&catalog).content_hash()
                != prepared.settings.content_hash()
            {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "Project requirements settings changed during the run; run it again",
                ));
            }
            let Some(Saved::Requirement(entry)) = catalog.get_mut(&prepared.id) else {
                return Err(invalid("The requirement was deleted during the run"));
            };
            if entry.approved.as_ref().map(|a| &a.hashes) != Some(&prepared.approved.hashes) {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "The requirement was approved again during the run; run it again",
                ));
            }
            let result = make(entry.last_result.as_ref());
            entry.last_result = Some(result.clone());
            entry.rerun_required = false;
            match self
                .commit_requirement_catalog(
                    actor,
                    &owner,
                    workspace,
                    &expected,
                    &catalog,
                    Some(ResultGuard {
                        views: &prepared.views,
                        cancel,
                    }),
                )
                .await
            {
                Ok(()) => return Ok(result),
                Err(error) if error.code() == "REVISION_CONFLICT" => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(last.expect("conflict recorded"))
    }

    /// Evaluate `prepared` on the workers. Returns `Ok(None)` when it must not
    /// evaluate (needs review, error). Cancellation, a time-out and transport
    /// failures are errors: nothing is claimed and nothing stored.
    async fn evaluate_prepared(
        &self,
        prepared: &Prepared,
        opts: &RunOptions,
        cancel: watch::Receiver<bool>,
        lease: Option<Lease>,
    ) -> Result<std::result::Result<Option<EvalResult>, EvalError>> {
        let Some(run) = prepared.run.clone() else {
            return Ok(Ok(None));
        };
        let settings = prepared.settings.clone();
        let mut chunk = ChunkOptions::from_settings(&settings);
        chunk.workers = opts.workers;
        let views = prepared.views.clone();
        let world = prepared.snapshot.placements.clone();
        let id = prepared.id.clone();
        let unsupported = prepared.approved.requirement.unsupported.len();
        let core = self.clone();
        let use_cache = opts.use_cache;
        let mut simulation_revisions = BTreeMap::new();
        for state in run.manifest.states.values().flatten() {
            for value in &state.values {
                let StateValue::Simulate { model, .. } = value else {
                    continue;
                };
                if simulation_revisions.contains_key(model) {
                    continue;
                }
                let view = prepared.views.get(&model_key(model)).ok_or_else(|| {
                    Error::domain(
                        "INVALID_SIMULATION",
                        format!("No built view for simulated model {}", model_key(model)),
                    )
                })?;
                let revision = self
                    .requirement_revision(&view.workspace, &view.revision)
                    .await?;
                simulation_revisions.insert(model.clone(), revision);
            }
        }
        let outcome = tokio::task::spawn_blocking(move || {
            // The lease lives until the entered CPU work ends.
            let _lease = lease;
            let mut exec = LiveExecutor::new(core, views, cancel.clone(), use_cache);
            let raw = run_plan(&run.plan, &run.manifest, &mut exec, &chunk).and_then(|mut raw| {
                fill_proxy_results(
                    &run.plan,
                    &run.manifest,
                    &mut raw,
                    &simulation_revisions,
                    &cancel,
                )?;
                super::placed::eval::fill_placed_results(&run.plan, world.as_deref(), &mut raw);
                Ok(raw)
            });
            (
                raw.map(|raw| {
                    evaluate(&run.plan, &run.manifest, &raw, &settings, &id, unsupported)
                }),
                exec.failure,
            )
        })
        .await
        .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?;
        match outcome {
            (Ok(eval), _) => Ok(Ok(Some(eval))),
            (Err(_), Some(failure)) => Err(failure),
            (Err(EvalError::Cancelled(reason)), None) => Err(Error::domain(
                "RESOURCE_LIMIT",
                format!(
                    "A check hit the chunk time limit ({reason}); the previous result is kept. \
                     Narrow the sweep or run fewer states."
                ),
            )),
            (Err(error), None) => Ok(Err(error)),
        }
    }

    /// Prepare, evaluate and (optionally) store one approved requirement.
    /// `lease` is the queue admission of a leased run; inline callers pass
    /// `None` and are cancelled only through `cancel`.
    pub(crate) async fn run_requirement_inner(
        &self,
        actor: &str,
        workspace: &str,
        id: &str,
        opts: &RunOptions,
        cancel: watch::Receiver<bool>,
        lease: Option<Lease>,
    ) -> Result<RunOutcome> {
        // A requirement is checked against the models as they are now: when
        // one is rebuilt while the run is going (an edit, a tab opening its
        // build), the result would describe a model that no longer exists,
        // so the run starts over on the current models.
        let mut attempt = 0;
        loop {
            attempt += 1;
            let (_owner, prepared, _) = self
                .prepare_requirement(actor, workspace, id, &cancel)
                .await?;
            match self
                .finish_requirement(
                    actor,
                    workspace,
                    prepared,
                    opts,
                    cancel.clone(),
                    lease.clone(),
                )
                .await
            {
                Err(error)
                    if error.code() == super::catalog::MODEL_CHANGED
                        && attempt < MODEL_CHANGE_RETRIES =>
                {
                    continue;
                }
                Err(error) if error.code() == super::catalog::MODEL_CHANGED => {
                    return Err(Error::domain(
                        super::catalog::MODEL_CHANGED,
                        format!(
                            "The models kept changing while the check ran ({attempt} tries); run it again once they have finished rebuilding"
                        ),
                    ));
                }
                other => return other,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_requirement(
        &self,
        actor: &str,
        workspace: &str,
        prepared: Prepared,
        opts: &RunOptions,
        cancel: watch::Receiver<bool>,
        lease: Option<Lease>,
    ) -> Result<RunOutcome> {
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Requirement run cancelled"));
        }
        if let Some(l) = &lease {
            l.running();
        }
        let evaluated = self
            .evaluate_prepared(&prepared, opts, cancel.clone(), lease)
            .await?;
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Requirement run cancelled"));
        }
        let (eval, error) = match evaluated {
            Ok(eval) => (eval, None),
            Err(error) => (None, Some(error)),
        };
        let mut prepared = prepared;
        if let Some(error) = error {
            // The plan cannot be run as written (unsupported state, a
            // measurement spanning models): the user must see why.
            prepared.run = None;
            prepared.bind_failed = true;
            prepared.notes.push(error.to_string());
        }
        let make = |previous: Option<&Value>| assemble(&prepared, eval.as_ref(), previous);
        let result = if opts.store {
            self.store_requirement_result(actor, workspace, &prepared, &cancel, make)
                .await?
        } else {
            let (_, entry, _) = self.approved_entry(actor, workspace, &prepared.id).await?;
            make(entry.last_result.as_ref())
        };
        Ok(RunOutcome { result, eval })
    }

    /// Evaluate an approved requirement without the run queue and wait for the
    /// result. Embedders and tests use this; the agent tools go through
    /// [`Core::control_requirements`].
    pub async fn evaluate_requirement(
        &self,
        actor: &str,
        workspace_id: &str,
        id: &str,
        opts: &RunOptions,
    ) -> Result<RunOutcome> {
        self.ensure_actor_active(actor)?;
        let (_keep, cancel) = watch::channel(false);
        self.run_requirement_inner(actor, workspace_id, id, opts, cancel, None)
            .await
    }

    fn announce_run(&self, workspaces: &[String], actor: &str) {
        for workspace_id in workspaces {
            let _ = self.activity.send(crate::events::Activity {
                workspace_id: workspace_id.clone(),
                kind: "requirement_run_changed".into(),
                job: None,
                actor: Some(actor.into()),
                tool: Some("run_requirement".into()),
            });
        }
    }

    /// Admit a run of `id` and execute `work` under the lease with its
    /// watchers; the receiver yields the outcome. Emits
    /// `requirement_run_changed` when the run starts and ends.
    async fn spawn_requirement_run<F, Fut>(
        &self,
        actor: &str,
        owner: &str,
        workspace: &str,
        id: &str,
        work: F,
    ) -> Result<(Lease, tokio::sync::oneshot::Receiver<Result<Value>>)>
    where
        F: FnOnce(Core, watch::Receiver<bool>, Lease) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Value>> + Send + 'static,
    {
        let revision = {
            let all = self.workspace_metadata(owner).await?;
            all[owner].stored.current.clone()
        };
        let lease = self.requirement_runs.start(owner, &revision, id, actor)?;
        let workspaces: Vec<String> = BTreeSet::from([owner.to_owned(), workspace.to_owned()])
            .into_iter()
            .collect();
        self.announce_run(&workspaces, actor);
        let core = self.clone();
        let actor = actor.to_owned();
        let task_lease = lease.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _watchers = task_lease.watch(core.actor_signal(&actor));
            let mut result = work(core.clone(), task_lease.signal(), task_lease.clone()).await;
            let status = task_lease.finish(&mut result);
            if let (Ok(value), Some(status)) = (&mut result, status) {
                let info = json!(RunInfo::from(status));
                value["run"] = info.clone();
                value["id"] = info["id"].clone();
                value["state"] = info["state"].clone();
            }
            core.announce_run(&workspaces, &actor);
            let _ = send.send(result);
        });
        Ok((lease, receive))
    }

    /// `run` and `start_run` of the agent tool. Returns the run state and, for
    /// a waited run, the stored result.
    pub(crate) async fn requirement_run(
        &self,
        actor: &str,
        workspace_id: &str,
        id: &str,
        background: bool,
    ) -> Result<Value> {
        let (owner, _, _) = self.approved_entry(actor, workspace_id, id).await?;
        let (lease, receive) = {
            let workspace = workspace_id.to_owned();
            let actor_name = actor.to_owned();
            let id_owned = id.to_owned();
            self.spawn_requirement_run(
                actor,
                &owner,
                workspace_id,
                id,
                move |core, cancel, lease| async move {
                    let outcome = core
                        .run_requirement_inner(
                            &actor_name,
                            &workspace,
                            &id_owned,
                            &RunOptions::default(),
                            cancel,
                            Some(lease),
                        )
                        .await?;
                    Ok(json!({"requirement_id": id_owned, "result": outcome.result}))
                },
            )
            .await?
        };
        if background {
            let info = json!(RunInfo::from(lease.status()));
            return Ok(
                json!({"requirement_id": id, "id": info["id"], "state": info["state"], "run": info}),
            );
        }
        // Dropping an inline request cancels the run it owns; an entered
        // worker call and the result commit are never abandoned.
        let _cancel = queue::CancelOnDrop(lease);
        receive
            .await
            .map_err(|_| invalid("Requirement run task ended unexpectedly"))?
    }

    pub(crate) async fn requirement_cancel(
        &self,
        actor: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Result<Option<RunInfo>> {
        let owner = self.requirement_owner(workspace_id).await?;
        self.requirement_runs.stop(&owner, run_id, actor)?;
        Ok(self.requirement_run_status(&owner))
    }

    /// After a build, refresh the stored status of the affected requirements
    /// in the background, coalescing rebuilds of the same view. Never runs a
    /// requirement. Private builds for snapshots and replay never enter this
    /// queue.
    pub(crate) fn schedule_requirement_status_refresh(
        &self,
        owner: &str,
        workspace: &str,
        revision: &str,
    ) {
        {
            use std::collections::hash_map::Entry;
            let mut pending = self.requirement_status_refreshes.lock().unwrap();
            match pending.entry(owner.to_owned()) {
                Entry::Occupied(mut entry) => {
                    let queue = entry.get_mut();
                    queue.retain(|(view, _)| view != workspace);
                    queue.push_back((workspace.to_owned(), revision.to_owned()));
                    return;
                }
                Entry::Vacant(entry) => {
                    entry.insert([(workspace.to_owned(), revision.to_owned())].into());
                }
            }
        }
        let core = self.clone();
        let owner = owner.to_owned();
        tokio::spawn(async move {
            loop {
                let next = {
                    let mut pending = core.requirement_status_refreshes.lock().unwrap();
                    let next = pending.get_mut(&owner).and_then(|queue| queue.pop_front());
                    if next.is_none() {
                        pending.remove(&owner);
                    }
                    next
                };
                let Some((workspace, revision)) = next else {
                    break;
                };
                let current = core
                    .workspace_metadata(&workspace)
                    .await
                    .ok()
                    .and_then(|all| all.get(&workspace).map(|ws| ws.stored.current.clone()));
                if current.as_deref() == Some(&revision) {
                    let _ = core
                        .refresh_requirement_statuses("local-user", &workspace)
                        .await;
                }
            }
        });
    }

    /// Re-derive and store the status of every affected approved requirement
    /// against the current build, without evaluating anything: a requirement
    /// whose plan changed becomes pending (showing its previous result) until
    /// someone runs it; one that cannot run stores needs review or error; one
    /// whose plan is unchanged keeps its verdict. Emits `requirements_changed`
    /// so the UI refreshes.
    pub async fn refresh_requirement_statuses(
        &self,
        actor: &str,
        workspace_id: &str,
    ) -> Result<StatusRefreshReport> {
        self.ensure_actor_active(actor)?;
        let _memory = self.pin_workspace(workspace_id).await?;
        let (_owner, catalog) = self.requirement_catalog(actor, workspace_id).await?;
        let mut report = StatusRefreshReport::default();
        let model = self.requirement_view_model(workspace_id).await?;
        let ids: Vec<String> = catalog
            .iter()
            .filter(|(_, saved)| {
                saved
                    .requirement()
                    .and_then(|entry| entry.approved.as_ref())
                    .is_some_and(|approved| {
                        model
                            .as_ref()
                            .is_none_or(|model| referenced_models(approved).contains(model))
                    })
            })
            .map(|(id, _)| id.clone())
            .collect();
        let (_idle, idle_cancel) = watch::channel(false);
        // One snapshot of every model the requirements reference, shared by
        // all of them: a model save refreshes each requirement, and a snapshot
        // (builds, tessellations, placements) per requirement held the
        // snapshot lock for seconds, stalling replays and runs behind it.
        let referenced: Vec<Vec<ModelRef>> = ids
            .iter()
            .filter_map(|id| catalog.get(id).and_then(Saved::requirement))
            .filter_map(|entry| entry.approved.as_ref())
            .map(referenced_models)
            .collect();
        // A requirement naming no model reads every model, as on its own.
        let union: Option<Vec<ModelRef>> = (!referenced.iter().any(Vec::is_empty)).then(|| {
            referenced
                .into_iter()
                .flatten()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        });
        let shared = if ids.len() > 1 {
            self.live_snapshot(workspace_id, actor, union.as_deref())
                .await
                .ok()
        } else {
            None
        };
        for id in ids {
            let prepared = match &shared {
                Some(live) => match self.approved_entry(actor, workspace_id, &id).await {
                    Ok((_, entry, settings)) => {
                        self.prepare_on_snapshot(actor, &id, &entry, &settings, live.clone())
                            .await
                    }
                    Err(error) => Err(error),
                },
                None => self
                    .prepare_requirement(actor, workspace_id, &id, &idle_cancel)
                    .await
                    .map(|(_, prepared, _)| prepared),
            };
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    report.failed.push(failure(&id, &error));
                    continue;
                }
            };
            let runnable = prepared.run.is_some();
            let stored = self
                .store_requirement_result(actor, workspace_id, &prepared, &idle_cancel, |p| {
                    assemble(&prepared, None, p)
                })
                .await;
            match stored {
                Ok(_) if runnable => report.refreshed.push(id),
                Ok(_) => report.blocked.push(id),
                Err(error) => report.failed.push(failure(&id, &error)),
            }
        }
        Ok(report)
    }
}

fn failure(id: &str, error: &Error) -> FailedRequirement {
    FailedRequirement {
        id: id.to_owned(),
        code: error.code().to_owned(),
        message: error.to_string().chars().take(500).collect(),
    }
}
