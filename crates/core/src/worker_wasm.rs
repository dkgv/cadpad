//! `worker` for the browser build (`crates/web-model`), which runs the
//! geometry worker in-process. There are no subprocesses on wasm, so this
//! keeps the types `Core` names and every spawn reports `WORKER_UNAVAILABLE`.
use crate::{Error, Result};
use serde_json::Value;
use std::{
    convert::Infallible,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

pub(crate) const MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Containment {
    Required,
    UncontainedForTrustedTests,
}

#[derive(Clone)]
pub struct WorkerConfig {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub containment: Containment,
    pub guardian_executable: PathBuf,
    pub limits: crate::worker_limits::Limits,
}

impl WorkerConfig {
    pub fn bundled(executable: PathBuf) -> Self {
        Self {
            executable,
            args: vec![],
            containment: Containment::Required,
            guardian_executable: PathBuf::new(),
            limits: Default::default(),
        }
    }
    pub fn is_native_worker(&self) -> bool {
        false
    }
    pub fn native() -> Option<Self> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkerBinary(Infallible);

impl WorkerBinary {
    pub(crate) fn capture(_: &Path) -> Option<Self> {
        None
    }
    pub(crate) fn matches(&self, _: &Path) -> bool {
        match self.0 {}
    }
}

pub struct Worker {
    pub cache: PathBuf,
    never: Infallible,
}

fn unavailable() -> Error {
    Error::domain(
        "WORKER_UNAVAILABLE",
        "Worker processes are unavailable in the browser",
    )
}

impl crate::Core {
    pub(crate) async fn spawn_managed_worker(
        &self,
        _: PathBuf,
        _: crate::cache::Run,
        _: crate::native_admission::Slot,
        _: watch::Receiver<bool>,
    ) -> Result<Worker> {
        Err(unavailable())
    }
}

impl Worker {
    pub async fn spawn(_: &WorkerConfig, _: PathBuf) -> Result<Self> {
        Err(unavailable())
    }
    pub(crate) async fn spawn_admitted(
        _: &WorkerConfig,
        _: PathBuf,
        _: Option<crate::cache::Run>,
        _: crate::native_admission::Slot,
    ) -> Result<Self> {
        Err(unavailable())
    }
    pub async fn request(
        &mut self,
        _: &str,
        _: &str,
        _: Value,
        _: watch::Receiver<bool>,
    ) -> Result<Value> {
        match self.never {}
    }
    pub async fn stop(&mut self) -> Result<()> {
        match self.never {}
    }
    pub(crate) fn process_id(&self) -> &str {
        match self.never {}
    }
    pub(crate) fn binary(&self) -> Option<&WorkerBinary> {
        match self.never {}
    }
}
