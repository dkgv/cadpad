//! Platform enforcement belongs to the native launcher, before the worker executes.
use crate::{
    Result,
    worker::{Containment, WorkerConfig},
};
use std::path::Path;
use tokio::process::Command;

#[cfg(target_os = "macos")]
#[path = "containment/macos.rs"]
mod platform;
// Linux and Windows cannot express the policy as a wrapper command. The trusted
// guardian applies it to the worker it starts; this side only selects the roots.
#[cfg(any(target_os = "linux", windows))]
#[path = "containment/guarded.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod platform {
    use super::*;
    pub(super) fn command(_: &WorkerConfig, _: &Path, _: Option<&Path>) -> Result<Command> {
        Err(crate::Error::domain(
            "CONTAINMENT_UNAVAILABLE",
            "Contained CAD execution is not supported on this operating system",
        ))
    }
}
#[cfg(any(target_os = "linux", windows))]
pub(crate) use platform::guardian_args;

pub(crate) fn command(
    config: &WorkerConfig,
    cache: &Path,
    source: Option<&Path>,
) -> Result<Command> {
    if config.containment == Containment::UncontainedForTrustedTests {
        return Ok(Command::new(&config.executable));
    }
    platform::command(config, cache, source)
}
