//! Build-time identity of the OCCT native worker. Geometry stays out of process;
//! this crate only reports the verified executable produced by `build.rs`.
use std::path::PathBuf;

/// Absolute path of the worker built for this target, when OCCT was available.
pub fn worker_path() -> Option<PathBuf> {
    option_env!("CADPAD_NATIVE_WORKER_PATH")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn occt_version() -> Option<&'static str> {
    option_env!("CADPAD_OCCT_VERSION").filter(|value| !value.is_empty())
}

pub fn kernel_id() -> &'static str {
    "occt-7.8.1"
}

/// The worker reads its own build report; tests compare this against the
/// `occt` dependency published by a build.
pub fn is_available() -> bool {
    worker_path().is_some_and(|path| path.is_file())
}
