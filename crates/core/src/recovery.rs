//! Reconstruct native geometry without silently changing a revision or allocating
//! another display mesh. Derived buffers can be repaired from a verified worker.
use crate::{Core, Error, Result, Worker, id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::{Mutex, watch};
const FORMAT: &str = crate::native::compat::FINGERPRINT_FORMAT;
pub(crate) struct DisplayCheck {
    pub revision: String,
    pub epoch: Arc<String>,
    pub error: Option<Value>,
}
pub(crate) fn contract(model: &Value) -> Value {
    let mut result = model.clone();
    // Counts of reused work differ between builds of the same geometry.
    if let Some(result) = result.as_object_mut() {
        result.remove("cache");
    }
    if let Some(parts) = result["parts"].as_array_mut() {
        for part in parts {
            if let Some(part) = part.as_object_mut() {
                part.remove("mesh");
                part.remove("mesh_warning");
                part.remove("revision");
            }
        }
    }
    result
}
pub(crate) fn validate_publication(model: &Value) -> Result<()> {
    let parts = model["parts"].as_array().ok_or_else(|| {
        Error::domain("INVALID_GEOMETRY", "Worker publication has no parts array")
    })?;
    if parts.iter().any(|part| {
        let format = part["geometry_fingerprint"]["format"]
            .as_str()
            .unwrap_or("");
        let producer = part["geometry_fingerprint"]
            .get("producer")
            .and_then(Value::as_str);
        !crate::native::compat::exact_fingerprint_compatible(producer, format)
            || !part["geometry_fingerprint"]["sha256"]
                .as_str()
                .is_some_and(crate::portable::valid_hash)
    }) {
        return Err(Error::domain(
            "WORKER_UNAVAILABLE",
            "Worker lacks the required geometry fingerprint; rebuild the matching worker bundle",
        ));
    }
    Ok(())
}
pub(crate) fn validate_display_publication(model: &Value) -> Result<()> {
    if !model["parts"].as_array().is_some_and(|parts| {
        parts.iter().all(|part| {
            part["mesh"]["format"] == crate::artifacts::MESH_FORMAT
                || (part["mesh"].is_null() && part["mesh_warning"].is_string())
        })
    }) {
        return Err(Error::domain(
            "WORKER_UNAVAILABLE",
            "Worker display format is outdated; rebuild the matching worker bundle",
        ));
    }
    Ok(())
}

// Kernel measurements and JSON round trips can differ by a few representable
// floats. Only use this for derived numbers, after retaining the exact BRep
// fingerprints and all measurement inputs in the recovery contract.
fn same_derived_value(expected: &Value, actual: &Value) -> bool {
    if expected == actual {
        return true;
    }
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
            let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) else {
                return false;
            };
            a.is_sign_negative() == b.is_sign_negative() && a.to_bits().abs_diff(b.to_bits()) <= 4
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_derived_value(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key)
                        .is_some_and(|other| same_derived_value(value, other))
                })
        }
        _ => false,
    }
}

fn align_derived_field(expected: &Value, actual: &mut Value, field: &str) {
    if let (Some(before), Some(after)) = (expected.get(field), actual.get_mut(field))
        && same_derived_value(before, after)
    {
        *after = before.clone();
    }
}

fn align_derived_rows(expected: &Value, actual: &mut Value, field: &str, value: &str) {
    if let (Some(before), Some(after)) = (
        expected.get(field).and_then(Value::as_array),
        actual.get_mut(field).and_then(Value::as_array_mut),
    ) {
        for (before, after) in before.iter().zip(after) {
            align_derived_field(before, after, value);
        }
    }
}

fn verify(expected: &Value, actual: &Value) -> Result<()> {
    let before = expected["parts"]
        .as_array()
        .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "Stored parts are invalid"))?;
    if before.is_empty() && actual["parts"].as_array().is_some_and(Vec::is_empty) {
        return Ok(());
    }
    if validate_publication(expected).is_err() {
        return Err(Error::domain(
            "RECOVERY_VERIFICATION_REQUIRED",
            "This revision predates geometry fingerprints. Rebuild it explicitly before native recovery",
        ));
    }
    validate_publication(actual)?;
    let expected = contract(expected);
    let mut actual = contract(actual);
    if expected == actual {
        return Ok(());
    }
    align_derived_rows(&expected, &mut actual, "constants", "values");
    if let (Some(before), Some(after)) = (
        expected.get("annotations").and_then(Value::as_array),
        // Mutable indexing would insert a missing key and cause a mismatch.
        actual.get_mut("annotations").and_then(Value::as_array_mut),
    ) {
        for (before, after) in before.iter().zip(after) {
            for field in ["start", "end", "center", "vertex", "value"] {
                align_derived_field(before, after, field);
            }
        }
    }
    if let (Some(before), Some(after)) =
        (expected["parts"].as_array(), actual["parts"].as_array_mut())
    {
        for (before, after) in before.iter().zip(after) {
            for field in ["bounds", "volume", "area", "mass_kg", "centroid", "inertia"] {
                align_derived_field(before, after, field);
            }
            align_derived_rows(before, after, "dimensions", "value");
        }
    }
    if expected != actual {
        return Err(Error::domain(
            "RECOVERY_GEOMETRY_CHANGED",
            "Rebuilding the committed inputs produced different geometry or publication metadata. The committed model is unchanged; create a new build revision to accept the new result",
        ));
    }
    Ok(())
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkerPurpose {
    CommittedGeometry,
    Requirement,
}

impl Core {
    /// Remember a recovery build that timed out, lost its worker or did not match
    /// the committed model. Cancellation is not kept.
    pub(crate) fn record_recovery_failure(&self, workspace: &str, revision: &str, error: &Error) {
        if !matches!(
            error.code(),
            "RESOURCE_LIMIT" | "WORKER_UNAVAILABLE" | "RECOVERY_GEOMETRY_CHANGED"
        ) {
            return;
        }
        let (code, message, details) = match error {
            Error::Domain {
                code,
                message,
                details,
            } => (code.clone(), message.clone(), details.clone()),
            other => (other.code().to_owned(), other.to_string(), Value::Null),
        };
        if let Ok(mut failures) = self.recovery_failures.lock() {
            failures.insert(
                (workspace.to_owned(), revision.to_owned()),
                (code, message, details),
            );
        }
    }
    pub(crate) fn recorded_recovery_failure(
        &self,
        workspace: &str,
        revision: &str,
    ) -> Option<Error> {
        let failures = self.recovery_failures.lock().ok()?;
        let (code, message, details) = failures
            .get(&(workspace.to_owned(), revision.to_owned()))?
            .clone();
        Some(Error::Domain {
            code,
            message,
            details,
        })
    }
    /// Explicit user retry: allow the next request to rebuild this workspace.
    pub fn clear_recovery_failure(&self, workspace: &str) {
        if let Ok(mut failures) = self.recovery_failures.lock() {
            failures.retain(|(id, _), _| id != workspace);
        }
    }
    pub(crate) async fn verified_worker(
        &self,
        workspace: &str,
        revision: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<crate::worker_cache::WorkerUse> {
        self.worker_for_revision(
            workspace,
            revision,
            cancel,
            WorkerPurpose::CommittedGeometry,
        )
        .await
    }

    pub(crate) async fn requirement_worker(
        &self,
        workspace: &str,
        revision: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<crate::worker_cache::WorkerUse> {
        self.worker_for_revision(workspace, revision, cancel, WorkerPurpose::Requirement)
            .await
    }

    pub(crate) async fn retire_stale_worker(&self, workspace: &str) {
        let retired = {
            let Ok(mut workspaces) = self.workspace(workspace).await else {
                return;
            };
            let Some(ws) = workspaces.get_mut(workspace) else {
                return;
            };
            let current =
                crate::native::worker_config(&self.config).map(|config| config.executable);
            let stale = ws.worker_binary.as_ref().is_some_and(|binary| {
                current
                    .as_deref()
                    .is_none_or(|executable| !binary.matches(executable))
            });
            if stale {
                let retired = ws.worker.take();
                ws.worker_binary = None;
                retired
            } else {
                None
            }
        };
        if let Some(worker) = retired
            && let Ok(mutex) = Arc::try_unwrap(worker)
        {
            let mut worker = mutex.into_inner();
            let _ = worker.stop().await;
        }
    }

    async fn worker_for_revision(
        &self,
        workspace: &str,
        revision: &str,
        cancel: watch::Receiver<bool>,
        purpose: WorkerPurpose,
    ) -> Result<crate::worker_cache::WorkerUse> {
        let _memory = self.pin_workspace(workspace).await?;
        self.retire_stale_worker(workspace).await;
        let recovery = {
            let workspaces = self.workspace(workspace).await?;
            let ws = workspaces
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "Recovery revision is no longer current",
                ));
            }
            ws.recovery.clone()
        };
        let mut cancel = cancel;
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Recovery cancelled"));
        }
        let _recovery = tokio::select! {guard=recovery.lock()=>guard,_=cancel.changed()=>return Err(Error::domain("CANCELLED","Cancelled while waiting for native recovery"))};
        let (inputs, expected) = {
            let mut workspaces = self.workspace(workspace).await?;
            let ws = workspaces.get_mut(workspace).unwrap();
            if ws.stored.current != revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "Revision changed before recovery",
                ));
            }
            if let Some(worker) = self.worker_cache.acquire(ws) {
                return Ok(worker);
            }
            (
                ws.stored.current_revision().inputs.clone(),
                ws.stored.current_revision().model.clone(),
            )
        };
        let is_mesh = crate::stl_model::is_mesh(&expected);
        if purpose == WorkerPurpose::CommittedGeometry
            && !expected["parts"].as_array().is_some_and(Vec::is_empty)
            && !is_mesh
        {
            validate_publication(&expected).map_err(|_| {
                Error::domain(
                    "RECOVERY_VERIFICATION_REQUIRED",
                    "This revision needs an explicit rebuild before native recovery",
                )
            })?;
        }
        // A build that timed out, crashed its worker or did not match is not
        // retried by background callers (queries, display repair, requirement
        // checks); only an explicit retry or a new revision clears this.
        // Requirement checks accept a changed rebuild, so a mismatch does not stop them.
        if let Some(error) = self.recorded_recovery_failure(workspace, revision)
            && (purpose == WorkerPurpose::CommittedGeometry
                || error.code() != "RECOVERY_GEOMETRY_CHANGED")
        {
            return Err(error);
        }
        let (admission, _slot) = self.native_construction(cancel.clone()).await?;
        {
            let mut workspaces = self.workspace(workspace).await?;
            let ws = workspaces.get_mut(workspace).unwrap();
            if ws.stored.current != revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "Revision changed while waiting for geometry capacity",
                ));
            }
            if let Some(worker) = self.worker_cache.acquire(ws) {
                return Ok(worker);
            }
        }
        if *cancel.borrow() {
            return Err(Error::domain(
                "CANCELLED",
                "Recovery cancelled before native execution",
            ));
        }
        let run = self.materialize(workspace, &id(), &inputs).await?;
        let source = run.source.clone();
        let mut worker = self
            .spawn_managed_worker(
                self.root.join("artifacts").join(workspace).join(revision),
                run,
                admission,
                cancel.clone(),
            )
            .await?;
        let input_digest = crate::portable::fingerprint(&inputs)?;
        let offered = match self
            .reusable_geometry(workspace, revision, revision, &input_digest, cancel.clone())
            .await
        {
            Ok(value) => value,
            Err(error) => {
                let _ = worker.stop().await;
                return Err(error);
            }
        };
        let mut params = json!({"source_root":source,"entry_point":inputs.entry_point,"parameters":inputs.parameters,"annotations":inputs.annotations,"collision":inputs.mechanism.get("collision"),"expected_dependencies":inputs.dependencies,"allow_empty":inputs.files.get(&inputs.entry_point).is_some_and(|source| crate::portable::is_starter_source(source))&&inputs.parameters==json!({}),"generate_mesh":false,"input_digest":input_digest,"geometry_cache":offered});
        crate::native::augment_build_params(&mut params, &inputs)?;
        let parts = self
            .offer_parts(
                &self.root.join("artifacts").join(workspace).join(revision),
                &mut params,
            )
            .await;
        let built = worker.request(revision, "build", params, cancel).await;
        self.collect_parts(parts).await;
        let share_worker = match built.and_then(|result| {
            let model = &result["data"];
            if is_mesh {
                validate_publication(model)?;
                return Ok(true);
            }
            if purpose == WorkerPurpose::Requirement {
                validate_publication(model)?;
                // A fresh build of the current inputs can serve the check.
                // Only a verified match can also serve committed-model operations.
                return Ok(verify(&expected, model).is_ok());
            }
            verify(&expected, model)?;
            Ok(true)
        }) {
            Ok(share) => share,
            Err(error) => {
                let _ = worker.stop().await;
                self.record_recovery_failure(workspace, revision, &error);
                if matches!(
                    error.code(),
                    "RECOVERY_GEOMETRY_CHANGED" | "RECOVERY_VERIFICATION_REQUIRED"
                ) && let Ok(mut workspaces) = self.workspace(workspace).await
                    && let Some(ws) = workspaces.get_mut(workspace)
                {
                    ws.recovery_drifted.insert(revision.to_owned());
                }
                return Err(error);
            }
        };
        let mut workspaces = self.workspace(workspace).await?;
        let ws = workspaces.get_mut(workspace).unwrap();
        if ws.stored.current != revision {
            drop(workspaces);
            let _ = worker.stop().await;
            return Err(Error::domain(
                "STALE_ENTITY",
                "Revision changed during native recovery",
            ));
        }
        if !share_worker {
            return Ok(self.worker_cache.private_use(worker));
        }
        ws.worker_binary = worker.binary().cloned();
        ws.worker = Some(Arc::new(Mutex::new(worker)));
        Ok(self.worker_cache.acquire(ws).unwrap())
    }
    /// Reading context never re-executes model code. Explicit repair is an
    /// actor-owned cancellable job, including when native recovery is required.
    pub(crate) async fn ensure_display_cache(&self, workspace: &str) -> Result<DisplayCheck> {
        let _memory = self.pin_workspace(workspace).await?;
        let (revision, expected, mesh_warning, epoch) = {
            let workspaces = self.workspace(workspace).await?;
            let ws = workspaces
                .get(workspace)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            let current = ws.stored.current_revision();
            let warning = current.model["parts"].as_array().and_then(|parts| {
                parts.iter().find_map(|part| {
                    part["mesh"]
                        .is_null()
                        .then(|| part["mesh_warning"].as_str().map(str::to_owned))
                        .flatten()
                })
            });
            (
                ws.stored.current.clone(),
                crate::artifacts::mesh_buffer_manifest(&current.model),
                warning,
                ws.display_epoch.clone(),
            )
        };
        let result = if let Some(warning) = mesh_warning {
            Err(Error::domain(
                crate::native::publication::MESH_VALIDATION_FAILED,
                warning,
            ))
        } else {
            self.verify_mesh_buffer_manifest(workspace, &revision, expected)
                .await
                .and_then(|valid| if valid { Ok(()) } else { Err(Error::domain(
                    "DISPLAY_CACHE_MISSING",
                    "Display data is missing, corrupt or outdated. Restore display to regenerate it without changing the design revision",
                )) })
        };
        Ok(DisplayCheck {
            revision,
            epoch,
            error: result.err().map(|error| crate::error_value(&error)),
        })
    }
    async fn repair_buffers(
        &self,
        workspace: &str,
        revision: &str,
        worker: Arc<Mutex<Worker>>,
        mut cancel: watch::Receiver<bool>,
        attempted: &mut bool,
    ) -> Result<()> {
        let _memory = self.pin_workspace(workspace).await?;
        let (expected, is_native) = {
            let workspaces = self.workspace(workspace).await?;
            let ws = &workspaces[workspace];
            if ws.stored.current != revision {
                return Err(Error::domain("STALE_ENTITY", "Display revision changed"));
            }
            let current = ws.stored.current_revision();
            (
                current.model.clone(),
                crate::native::is_native(&current.inputs),
            )
        };
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Display repair cancelled"));
        }
        // Tessellation repair shares the construction budget, but never waits
        // for capacity while holding the committed interpreter's mutex.
        let _slot = self.construction_slot(cancel.clone()).await?;
        // Newly generated buffers are not roots until the matching model is
        // durable. Keep collection out of this publication interval, including
        // its wait for the native worker and the final metadata commit.
        let _publication = tokio::select! {
            guard=self.display_publication.read()=>guard,
            _=cancel.changed()=>return Err(Error::domain("CANCELLED","Cancelled while waiting for display publication"))
        };
        let mut native = tokio::select! {guard=worker.lock()=>guard,_=cancel.changed()=>return Err(Error::domain("CANCELLED","Cancelled while waiting for native geometry"))};
        if self
            .mesh_buffers_valid(workspace, revision, &expected)
            .await?
        {
            return Ok(());
        }
        *attempted = true;
        let mut repaired = native
            .request(revision, "remesh", json!({}), cancel.clone())
            .await?;
        if is_native {
            let cache = self.root.join("artifacts").join(workspace).join(revision);
            if let Err(err) =
                crate::native::publication::validate_display(&cache, &repaired["data"])
            {
                if err.code() != crate::native::publication::MESH_VALIDATION_FAILED {
                    return Err(err);
                }
                let mut last_err = err;
                let mut ok = false;
                for deflection in [0.01_f64, 0.002] {
                    let Ok(retried) = native
                        .request(
                            revision,
                            "remesh",
                            json!({"deflection": deflection}),
                            cancel.clone(),
                        )
                        .await
                    else {
                        continue;
                    };
                    repaired = retried;
                    match crate::native::publication::validate_display(&cache, &repaired["data"]) {
                        Ok(()) => {
                            ok = true;
                            break;
                        }
                        Err(e) => last_err = e,
                    }
                }
                if !ok {
                    return Err(last_err);
                }
            }
        }
        verify(&expected, &repaired["data"])?;
        validate_display_publication(&repaired["data"])?;
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Display repair cancelled"));
        }
        let mut workspaces = self.workspace(workspace).await?;
        let ws = workspaces.get_mut(workspace).unwrap();
        if ws.stored.current != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Revision changed during display cache repair",
            ));
        }
        verify(&ws.stored.current_revision().model, &repaired["data"])?;
        let mut next = ws.stored.clone();
        {
            // Repair only the display buffers, preserving the committed metadata.
            let mut committed = next.revisions.resident_mut(revision).unwrap();
            if let Some(parts) = committed.model["parts"].as_array_mut() {
                for (part, rebuilt) in parts
                    .iter_mut()
                    .zip(repaired["data"]["parts"].as_array().unwrap())
                {
                    part["mesh"] = rebuilt["mesh"].clone();
                    if let Some(obj) = part.as_object_mut() {
                        obj.remove("mesh_warning");
                    }
                }
            }
        }
        self.persist(&next).await?;
        ws.stored = next;
        ws.display_epoch = Arc::new(id());
        self.display_use.touch(workspace, revision);
        Ok(())
    }
    pub async fn repair_display(&self, actor: &str, args: RepairDisplay) -> Result<crate::Job> {
        let draft = self
            .update_source(
                &args.workspace_id,
                &args.revision,
                None,
                std::collections::BTreeMap::new(),
                actor,
            )
            .await?;
        self.queue_job(
            &args.workspace_id,
            &args.revision,
            &draft.id,
            actor,
            crate::JobKind::RepairDisplay,
            false,
        )
        .await
    }
    pub(crate) async fn run_display_repair(
        &self,
        workspace: &str,
        job_id: &str,
        draft: crate::Draft,
        cancel: watch::Receiver<bool>,
    ) {
        let Ok(_memory) = self.pin_workspace(workspace).await else {
            return;
        };
        {
            let mut workspaces = self.workspaces.lock().await;
            let ws = workspaces.get_mut(workspace).unwrap();
            ws.stored.jobs.get_mut(job_id).unwrap().state = crate::JobState::Running;
            self.job_activity(workspace, &ws.stored.jobs[job_id]);
        }
        let outcome = async {
            let model = {
                let workspaces = self.workspace(workspace).await?;
                let ws = &workspaces[workspace];
                if ws.stored.current != draft.base_revision {
                    return Err(Error::domain(
                        "STALE_ENTITY",
                        "Display repair revision changed",
                    ));
                }
                ws.stored.current_revision().model.clone()
            };
            if self
                .mesh_buffers_valid(workspace, &draft.base_revision, &model)
                .await?
            {
                return Ok(());
            }
            if crate::stl_model::is_mesh(&model) {
                let (entry, digest) = crate::project_entry::stl_model_asset(&draft.inputs)
                    .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "STL source is missing"))?;
                let _slot = self.construction_slot(cancel.clone()).await?;
                let _publication = self.display_publication.read().await;
                let restored = self
                    .publish_stl(
                        workspace,
                        &draft.base_revision,
                        draft.inputs.clone(),
                        entry,
                        crate::stl_model::Source::stored(digest),
                        model["parts"][0]["geometry_fingerprint"]["format"]
                            == crate::stl_model::FORMAT,
                        cancel.clone(),
                    )
                    .await?;
                let restored = &restored["parts"][0];
                let current = &model["parts"][0];
                if restored["mesh"] != current["mesh"]
                    || restored["geometry_fingerprint"] != current["geometry_fingerprint"]
                {
                    return Err(Error::domain(
                        "RECOVERY_GEOMETRY_CHANGED",
                        "Rebuilt STL display differs from the saved mesh",
                    ));
                }
                return Ok(());
            }
            let worker = self
                .verified_worker(workspace, &draft.base_revision, cancel.clone())
                .await?;
            let mut attempted = false;
            let result = self
                .repair_buffers(
                    workspace,
                    &draft.base_revision,
                    worker.clone(),
                    cancel.clone(),
                    &mut attempted,
                )
                .await;
            if result.is_err() && attempted {
                let mut workspaces = self.workspace(workspace).await?;
                let ws = workspaces.get_mut(workspace).unwrap();
                if ws
                    .worker
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &worker))
                {
                    ws.worker = None;
                    ws.worker_binary = None;
                }
            }
            result
        }
        .await;
        let mut workspaces = self.workspaces.lock().await;
        let ws = workspaces.get_mut(workspace).unwrap();
        let mut next = ws.stored.clone();
        let outcome = outcome.and_then(|()| {
            if *cancel.borrow() {
                Err(Error::domain("CANCELLED", "Display repair cancelled"))
            } else if next.current != draft.base_revision {
                Err(Error::domain(
                    "STALE_ENTITY",
                    "Revision changed during display repair",
                ))
            } else {
                Ok(())
            }
        });
        let job = next.jobs.get_mut(job_id).unwrap();
        match outcome {
            Ok(()) => {
                job.state = crate::JobState::Succeeded;
                job.resulting_revision = Some(draft.base_revision);
                job.diagnostics =
                    json!({"message":"Display buffers restored; design and live pose unchanged"});
            }
            Err(error) => {
                job.state = if error.code() == "CANCELLED" {
                    crate::JobState::Cancelled
                } else {
                    crate::JobState::Failed
                };
                job.diagnostics = crate::error_value(&error);
            }
        }
        match self.persist(&next).await {
            Ok(()) => ws.stored = next,
            Err(error) => {
                let job = ws.stored.jobs.get_mut(job_id).unwrap();
                job.state = crate::JobState::Failed;
                job.diagnostics = crate::error_value(&error);
            }
        }
        ws.cancellation.remove(job_id);
        self.job_activity(workspace, &ws.stored.jobs[job_id]);
    }
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairDisplay {
    pub workspace_id: String,
    pub revision: String,
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn cancellation_interrupts_a_wait_for_the_recovery_owner() {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(
            temp.path().join("app"),
            crate::worker::WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let revision = core.get_project(&ws).await.unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let recovery = core.workspaces.lock().await[&ws].recovery.clone();
        let _owner = recovery.lock().await;
        let (send, cancel) = watch::channel(false);
        let pending = core.verified_worker(&ws, &revision, cancel);
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut pending)
                .await
                .is_err()
        );
        send.send_replace(true);
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(1),&mut pending).await.unwrap(),Err(error) if error.code()=="CANCELLED")
        );
        assert!(!temp.path().join("app/runs").exists());
    }
    #[tokio::test]
    async fn cancelled_queries_waiting_for_a_shared_native_worker_do_not_evict_it() {
        let temp = tempfile::tempdir().unwrap();
        let config = crate::worker::WorkerConfig::bundled("unused".into());
        let core = Core::open(temp.path().join("app"), config.clone())
            .await
            .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let revision = core.get_project(&ws).await.unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        // A controlled worker-mutex wait, independent of geometry execution.
        // The real recovery/cancellation integration test verifies native reaping.
        let config = crate::worker::WorkerConfig {
            executable: "/bin/sh".into(),
            guardian_executable: config.guardian_executable,
            args: vec!["-c".into(), "sleep 30".into()],
            containment: crate::worker::Containment::UncontainedForTrustedTests,
            limits: Default::default(),
        };
        let worker = Arc::new(Mutex::new(
            Worker::spawn(&config, temp.path().join("controlled-worker"))
                .await
                .unwrap(),
        ));
        core.workspaces.lock().await.get_mut(&ws).unwrap().worker = Some(worker.clone());
        let _owner = worker.lock().await;
        let pending = core.query_as_actor(
            "waiting-query",
            &ws,
            &revision,
            "inspect",
            json!({"entities":[]}),
        );
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut pending)
                .await
                .is_err()
        );
        core.revoke_actor("waiting-query").await;
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(1),&mut pending).await.unwrap(),Err(error) if error.code()=="CANCELLED")
        );
        assert!(
            core.workspaces.lock().await[&ws]
                .worker
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &worker))
        );
    }

    #[test]
    fn verify_tolerates_annotation_ulp_drift_and_legacy_part_revision() {
        let sha = "a".repeat(64);
        let stored = json!({
            "revision": "rev-1",
            "parts": [{
                "instance_id": "model",
                "revision": "rev-1",
                "geometry_fingerprint": { "format": FORMAT, "sha256": sha },
                "mesh": { "format": "old" }
            }],
            "annotations": [{
                "id": "automatic:1",
                "start": [20.75, 104.5, 12.127644401727895_f64],
                "end": [29.25, 104.5, 12.127644401727895_f64],
                "value": 8.5
            }]
        });
        let rebuilt = json!({
            "revision": "rev-1",
            "parts": [{
                "instance_id": "model",
                "geometry_fingerprint": { "format": FORMAT, "sha256": sha }
            }],
            "annotations": [{
                "id": "automatic:1",
                "start": [20.75, 104.5, 12.127644401727897_f64],
                "end": [29.25, 104.5, 12.127644401727897_f64],
                "value": 8.5
            }]
        });
        assert!(verify(&stored, &rebuilt).is_ok());

        let drifted = json!({
            "revision": "rev-1",
            "parts": [{
                "instance_id": "model",
                "geometry_fingerprint": { "format": FORMAT, "sha256": sha }
            }],
            "annotations": [{
                "id": "automatic:1",
                "start": [20.75, 104.5, 13.0_f64],
                "end": [29.25, 104.5, 12.127644401727897_f64],
                "value": 8.5
            }]
        });
        assert_eq!(
            verify(&stored, &drifted).unwrap_err().code(),
            "RECOVERY_GEOMETRY_CHANGED"
        );
    }

    #[test]
    fn verify_tolerates_centroid_and_inertia_ulp_drift() {
        let sha = "a".repeat(64);
        let model = |centroid: f64, inertia: f64| {
            json!({
                "parts": [{
                    "instance_id": "model",
                    "geometry_fingerprint": { "format": FORMAT, "sha256": sha },
                    "centroid": [centroid, 0.0, 0.0],
                    "inertia": [[inertia, 0.0, 0.0]]
                }]
            })
        };
        let next = |x: f64| f64::from_bits(x.to_bits() + 1);
        let (centroid, inertia) = (1.0_f64, 2.1578523643909958e-10_f64);
        let stored = model(centroid, inertia);
        assert!(verify(&stored, &model(next(centroid), next(inertia))).is_ok());
        assert_eq!(
            verify(&stored, &model(1.1, inertia)).unwrap_err().code(),
            "RECOVERY_GEOMETRY_CHANGED"
        );
    }

    #[tokio::test]
    async fn geometry_mismatch_is_remembered_until_cleared() {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(
            temp.path().join("app"),
            crate::worker::WorkerConfig::bundled("unused".into()),
        )
        .await
        .unwrap();
        core.record_recovery_failure("ws", "rev", &Error::domain("CANCELLED", "cancelled"));
        assert!(core.recorded_recovery_failure("ws", "rev").is_none());
        core.record_recovery_failure(
            "ws",
            "rev",
            &Error::domain("RECOVERY_GEOMETRY_CHANGED", "changed"),
        );
        assert_eq!(
            core.recorded_recovery_failure("ws", "rev").unwrap().code(),
            "RECOVERY_GEOMETRY_CHANGED"
        );
        core.clear_recovery_failure("ws");
        assert!(core.recorded_recovery_failure("ws", "rev").is_none());
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn an_incompatible_kernel_producer_is_never_accepted_as_current_geometry() {
        let part = json!({
            "instance_id":"plate",
            "geometry_fingerprint":{
                "format":FORMAT,
                "sha256":"a".repeat(64),
                "producer":"occt-7.7.0"
            },
            "mesh":{"format":crate::artifacts::MESH_FORMAT}
        });
        let model = json!({"parts":[part]});
        assert_eq!(
            validate_publication(&model).unwrap_err().code(),
            "WORKER_UNAVAILABLE"
        );
        let mut current = model;
        current["parts"][0]["geometry_fingerprint"]["producer"] =
            json!(crate::native::doc::KERNEL_ID);
        validate_publication(&current).unwrap();
        validate_display_publication(&current).unwrap();
    }
}
