//! Resource layout shared by the packaged desktop and headless packaging probe.
//! Release startup never falls back to a repository build or debug helper.
use crate::{
    Error, Result,
    worker::{Containment, WorkerConfig},
};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct PackagedRuntime {
    pub worker: PathBuf,
    pub guardian: PathBuf,
    pub bridge: PathBuf,
}
impl PackagedRuntime {
    pub fn open(resources: &Path) -> Result<Self> {
        let root = resources.canonicalize().map_err(|error| {
            Error::domain(
                "APP_UNAVAILABLE",
                format!("Packaged runtime resources are unavailable: {error}"),
            )
        })?;
        let executable = |relative: &str| -> Result<PathBuf> {
            let path = root.join(relative).canonicalize().map_err(|error| {
                Error::domain(
                    "APP_UNAVAILABLE",
                    format!("Missing packaged runtime {relative}: {error}"),
                )
            })?;
            if !path.starts_with(&root) || !path.is_file() {
                return Err(Error::domain(
                    "APP_UNAVAILABLE",
                    format!("Invalid packaged executable {relative}"),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if path.metadata()?.permissions().mode() & 0o111 == 0 {
                    return Err(Error::domain(
                        "APP_UNAVAILABLE",
                        format!("Packaged runtime {relative} is not executable"),
                    ));
                }
            }
            Ok(path)
        };
        let worker = [
            "worker/native/cadpad-native-worker",
            "worker/cadpad-native-worker",
        ]
        .iter()
        .find_map(|relative| executable(relative).ok())
        .ok_or_else(|| {
            Error::domain(
                "APP_UNAVAILABLE",
                "Packaged runtime is missing the native OCCT worker",
            )
        })?;
        let libraries = worker
            .parent()
            .unwrap()
            .join("occt")
            .canonicalize()
            .map_err(|error| {
                Error::domain(
                    "APP_UNAVAILABLE",
                    format!("Bundled OCCT libraries are missing: {error}"),
                )
            })?;
        if !libraries.starts_with(&root) || !libraries.is_dir() {
            return Err(Error::domain(
                "APP_UNAVAILABLE",
                "Bundled OCCT libraries must stay within the runtime resources",
            ));
        }
        Ok(Self {
            worker,
            guardian: executable("cadpad-worker-guard")?,
            bridge: executable("mcp/cadpad-mcp")?,
        })
    }
    pub fn worker_config(&self) -> WorkerConfig {
        WorkerConfig {
            executable: self.worker.clone(),
            args: vec![],
            containment: Containment::Required,
            guardian_executable: self.guardian.clone(),
            limits: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn packaged_runtime_opens_native_resources_from_a_path_with_spaces() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Cadpad Runtime With Spaces");
        for directory in ["worker/native/occt", "mcp"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        for file in [
            "worker/native/cadpad-native-worker",
            "cadpad-worker-guard",
            "mcp/cadpad-mcp",
        ] {
            let path = root.join(file);
            std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        let runtime = PackagedRuntime::open(&root).unwrap();
        assert_eq!(
            runtime.worker,
            root.join("worker/native/cadpad-native-worker")
                .canonicalize()
                .unwrap()
        );
        let config = runtime.worker_config();
        assert!(config.is_native_worker());
        assert!(config.executable.is_file());
    }
}
