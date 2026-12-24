//! Live view of geometry worker processes for the desktop process panel, and
//! the user's Stop/Restart. Every worker registers itself, so builds, warm
//! registries and background work are all listed. Stopping a worker never
//! touches a committed revision: the next use starts a new one.
use crate::{Core, Error, JobKind, JobState, Result, Worker, Workspace};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

static LIVE: Mutex<Vec<Weak<Process>>> = Mutex::new(Vec::new());
/// How long Restart waits for a busy worker to give up its current request.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// Shared by a worker and the registry; the registry never keeps it alive.
pub(crate) struct Process {
    pub(crate) id: String,
    pid: Option<u32>,
    cache: PathBuf,
    started: Instant,
    request: Mutex<Option<(String, Instant)>>,
    stage: Box<dyn Fn() -> Option<String> + Send + Sync>,
    halt: watch::Sender<bool>,
    ended: AtomicBool,
}

/// Marks a request as running until it finishes or its future is dropped.
pub(crate) struct Request(Arc<Process>);
impl Drop for Request {
    fn drop(&mut self) {
        if let Ok(mut request) = self.0.request.lock() {
            *request = None;
        }
    }
}

impl Process {
    pub(crate) fn register(
        id: String,
        pid: Option<u32>,
        cache: PathBuf,
        stage: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let process = Arc::new(Self {
            id,
            pid,
            cache,
            started: Instant::now(),
            request: Mutex::new(None),
            stage: Box::new(stage),
            halt: watch::channel(false).0,
            ended: AtomicBool::new(false),
        });
        let mut live = LIVE.lock().unwrap_or_else(|error| error.into_inner());
        live.retain(|item| item.strong_count() > 0);
        live.push(Arc::downgrade(&process));
        process
    }
    pub(crate) fn begin(self: &Arc<Self>, method: &str) -> Request {
        if let Ok(mut request) = self.request.lock() {
            *request = Some((method.to_owned(), Instant::now()));
        }
        Request(self.clone())
    }
    pub(crate) fn halted(&self) -> watch::Receiver<bool> {
        self.halt.subscribe()
    }
    pub(crate) fn end(&self) {
        self.ended.store(true, Ordering::Release);
    }
    fn running(&self) -> Option<(String, Instant)> {
        self.request.lock().ok().and_then(|request| request.clone())
    }
}

fn live() -> Vec<Arc<Process>> {
    LIVE.lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|process| !process.ended.load(Ordering::Acquire))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// A build that has not started its worker yet.
    Waiting,
    Building,
    Restoring,
    /// Answering a question about finished geometry.
    Working,
    /// Loaded and ready, doing nothing.
    Idle,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProcessInfo {
    /// Worker to restart. Absent while a build waits for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Build to stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// Model or project name; absent for background work without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub activity: Activity,
    /// Part and feature being built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Time in the current activity.
    pub elapsed_ms: u64,
    /// Absent where the system does not report it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Processes {
    pub processes: Vec<ProcessInfo>,
    /// Memory at which one worker is stopped automatically.
    pub memory_limit_bytes: u64,
}

fn name_of(ws: &Workspace) -> String {
    let stored = &ws.stored;
    let entry = stored
        .model_parent
        .as_ref()
        .and_then(|_| stored.revisions.header(&stored.current))
        .map(|header| header.entry_point.clone())
        .filter(|entry| !entry.is_empty())
        .and_then(|entry| entry.rsplit('/').next().map(str::to_owned));
    entry
        .or_else(|| {
            let folder = stored.project.as_ref()?.directory.file_name()?;
            Some(folder.to_string_lossy().into_owned())
        })
        .or_else(|| stored.title.clone())
        .unwrap_or_else(|| "Untitled".into())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

impl Core {
    /// The workspace whose artifacts a worker writes.
    fn process_workspace(&self, process: &Process) -> Option<String> {
        let path = process.cache.strip_prefix(self.root.join("artifacts")).ok()?;
        Some(path.components().next()?.as_os_str().to_str()?.to_owned())
    }

    pub async fn processes(&self) -> Processes {
        let mut workers = live()
            .into_iter()
            .map(|process| (self.process_workspace(&process), process.running(), process))
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        {
            let workspaces = self.workspaces.lock().await;
            for (id, ws) in workspaces.iter() {
                for job in ws.stored.jobs.values() {
                    if !matches!(job.state, JobState::Queued | JobState::Running) {
                        continue;
                    }
                    let own = workers.iter().position(|(workspace, request, _)| {
                        workspace.as_ref() == Some(id)
                            && request.as_ref().is_some_and(|(method, _)| {
                                matches!(method.as_str(), "build" | "remesh")
                            })
                    });
                    let process = own.map(|index| workers.swap_remove(index).2);
                    rows.push((
                        process.as_ref().and_then(|process| process.pid),
                        ProcessInfo {
                            worker: None,
                            workspace: Some(id.clone()),
                            job: Some(job.id.clone()),
                            name: Some(name_of(ws)),
                            activity: match (&job.kind, &job.state) {
                                (_, JobState::Queued) => Activity::Waiting,
                                (JobKind::RepairDisplay, _) => Activity::Restoring,
                                _ => Activity::Building,
                            },
                            detail: process.as_ref().and_then(|process| (process.stage)()),
                            elapsed_ms: now_ms().saturating_sub(job.created_at),
                            memory_bytes: None,
                        },
                    ));
                }
            }
            for (workspace, request, process) in workers {
                let building = request
                    .as_ref()
                    .is_some_and(|(method, _)| matches!(method.as_str(), "build" | "remesh"));
                rows.push((
                    process.pid,
                    ProcessInfo {
                        name: workspace
                            .as_ref()
                            .and_then(|id| workspaces.get(id))
                            .map(name_of),
                        worker: Some(process.id.clone()),
                        workspace,
                        job: None,
                        activity: match &request {
                            Some(_) if building => Activity::Building,
                            Some(_) => Activity::Working,
                            None => Activity::Idle,
                        },
                        detail: building.then(|| (process.stage)()).flatten(),
                        elapsed_ms: request
                            .map_or(process.started, |(_, started)| started)
                            .elapsed()
                            .as_millis() as u64,
                        memory_bytes: None,
                    },
                ));
            }
        }
        // Reading process counters needs no application lock.
        let mut processes = rows
            .into_iter()
            .map(|(pid, mut row)| {
                row.memory_bytes = pid.and_then(crate::worker_limits::memory_bytes);
                row
            })
            .collect::<Vec<_>>();
        processes.sort_by(|a, b| {
            (a.activity == Activity::Idle, &a.name, &a.workspace, &a.job, &a.worker).cmp(&(
                b.activity == Activity::Idle,
                &b.name,
                &b.workspace,
                &b.job,
                &b.worker,
            ))
        });
        Processes {
            processes,
            memory_limit_bytes: self.config.limits.memory_bytes,
        }
    }

    /// End one worker, interrupting its request. Saved models, revisions and
    /// history are untouched, and the next use starts a new worker.
    pub async fn restart_worker(&self, worker: &str) -> Result<()> {
        let Some(process) = live().into_iter().find(|process| process.id == worker) else {
            // It finished or was replaced since the panel was drawn.
            return Ok(());
        };
        let workspace = self.process_workspace(&process);
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            if let Some(idle) = self.take_idle(workspace.as_deref(), &process).await {
                return idle.lock().await.stop().await;
            }
            process.halt.send_replace(true);
            if process.ended.load(Ordering::Acquire) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::domain(
                    "WORKER_UNAVAILABLE",
                    "The geometry worker did not stop. Try again.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Detach a workspace's warm worker unless a request is using it.
    async fn take_idle(
        &self,
        workspace: Option<&str>,
        process: &Arc<Process>,
    ) -> Option<Arc<tokio::sync::Mutex<Worker>>> {
        let mut workspaces = self.workspaces.lock().await;
        let ws = workspaces.get_mut(workspace?)?;
        let matches = ws
            .worker
            .as_ref()?
            .try_lock()
            .is_ok_and(|worker| worker.process_id() == process.id);
        if !matches {
            return None;
        }
        ws.worker_binary = None;
        ws.worker.take()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::worker::{Containment, WorkerConfig};

    async fn core_with_worker(
        root: &std::path::Path,
        script: &str,
    ) -> (Core, String, String) {
        let config = WorkerConfig::bundled("unused".into());
        let core = Core::open(root.join("app"), config.clone()).await.unwrap();
        let id = core.create_workspace("user").await.unwrap();
        let config = WorkerConfig {
            executable: "/bin/sh".into(),
            guardian_executable: config.guardian_executable,
            args: vec!["-c".into(), script.into()],
            containment: Containment::UncontainedForTrustedTests,
            limits: Default::default(),
        };
        let cache = core.root.join("artifacts").join(&id).join("rev");
        let worker = Worker::spawn(&config, cache).await.unwrap();
        let process = worker.process_id().to_owned();
        core.workspaces.lock().await.get_mut(&id).unwrap().worker =
            Some(Arc::new(tokio::sync::Mutex::new(worker)));
        (core, id, process)
    }
    async fn row(core: &Core, worker: &str) -> Option<ProcessInfo> {
        let list = core.processes().await;
        list.processes
            .into_iter()
            .find(|row| row.worker.as_deref() == Some(worker))
    }

    #[tokio::test]
    async fn an_idle_worker_is_listed_and_restart_keeps_the_model() {
        let temp = tempfile::tempdir().unwrap();
        let (core, id, worker) = core_with_worker(temp.path(), "sleep 30").await;
        let before = core.get_project(&id).await.unwrap()["revision"].clone();
        let listed = row(&core, &worker).await.unwrap();
        assert_eq!(listed.activity, Activity::Idle);
        assert_eq!(listed.workspace.as_deref(), Some(id.as_str()));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(listed.memory_bytes.is_some_and(|bytes| bytes > 0));

        core.restart_worker(&worker).await.unwrap();
        assert!(row(&core, &worker).await.is_none());
        assert!(core.workspaces.lock().await[&id].worker.is_none());
        assert_eq!(core.get_project(&id).await.unwrap()["revision"], before);
        // A second click on a stale row is harmless.
        core.restart_worker(&worker).await.unwrap();
    }

    #[tokio::test]
    async fn restart_interrupts_a_stuck_request() {
        let temp = tempfile::tempdir().unwrap();
        let (core, id, worker) = core_with_worker(temp.path(), "sleep 30").await;
        let stuck = core.workspaces.lock().await[&id].worker.clone().unwrap();
        let (_send, cancel) = watch::channel(false);
        let request = tokio::spawn(async move {
            let mut stuck = stuck.lock().await;
            stuck
                .request("rev", "inspect", serde_json::json!({}), cancel)
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while row(&core, &worker).await.unwrap().activity != Activity::Working {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        core.restart_worker(&worker).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(3), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code(), "CANCELLED");
        assert!(row(&core, &worker).await.is_none());
    }
}
