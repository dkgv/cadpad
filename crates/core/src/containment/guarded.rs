//! Linux and Windows worker sandbox, host side. `cadpad-worker-guard` applies the
//! policy (Landlock and seccomp, or an AppContainer and a Job Object) to the
//! worker it starts and refuses to start it when any part is unavailable.
//!
//! The policy matches `containment.sbpl`: read the runtime and source, write
//! only the cache, no network, no child processes, no loss of the cache lease.
use crate::{
    Error, Result,
    worker::{Containment, WorkerConfig},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use tokio::process::Command;

struct Roots {
    executable: PathBuf,
    runtime: PathBuf,
    cache: PathBuf,
    source: Option<PathBuf>,
}

fn unavailable(message: &str) -> Error {
    Error::domain("CONTAINMENT_UNAVAILABLE", message)
}

fn roots(config: &WorkerConfig, cache: &Path, source: Option<&Path>) -> Result<Roots> {
    let executable = std::path::absolute(&config.executable)?.canonicalize()?;
    let cache = cache.canonicalize()?;
    let source = source.map(Path::canonicalize).transpose()?;
    let runtime = executable
        .parent()
        .ok_or_else(|| unavailable("Missing bundled runtime root"))?
        .to_path_buf();
    if std::iter::once(&runtime)
        .chain(source.iter())
        .any(|root| root.parent().is_none() || cache.starts_with(root) || root.starts_with(&cache))
    {
        return Err(unavailable(
            "Runtime, immutable inputs and writable cache must have separate roots",
        ));
    }
    Ok(Roots {
        executable,
        runtime,
        cache,
        source,
    })
}

/// Refuse before starting anything, with an error that names the cause. The
/// guardian repeats this check where it matters, when it applies the policy.
#[cfg(target_os = "linux")]
fn require_landlock() -> Result<()> {
    // SAFETY: the version query takes no attributes and only returns a number.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1 as libc::c_ulong,
        )
    };
    if version < 1 {
        return Err(unavailable(
            "Cadpad isolates model builds with Landlock, which this Linux kernel does not provide. Use Linux 5.13 or later with Landlock enabled",
        ));
    }
    Ok(())
}

pub(super) fn command(
    config: &WorkerConfig,
    cache: &Path,
    source: Option<&Path>,
) -> Result<Command> {
    #[cfg(target_os = "linux")]
    require_landlock()?;
    let roots = roots(config, cache, source)?;
    // Programs cannot use the verbatim form as a working or home directory.
    let cache = crate::platform::plain_path(&roots.cache);
    let home = cache.join(".sandbox-home");
    let temporary = cache.join(".sandbox-tmp");
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(&temporary)?;
    let mut command = Command::new(crate::platform::plain_path(&roots.executable));
    command.env_clear().current_dir(&cache);
    #[cfg(target_os = "linux")]
    command
        .env("HOME", &home)
        .env("TMPDIR", &temporary)
        .env("XDG_CACHE_HOME", home.join(".cache"));
    #[cfg(windows)]
    {
        command
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", &home)
            .env("APPDATA", &home)
            .env("TEMP", &temporary)
            .env("TMP", &temporary);
        // The C runtime and the loader need the system location. Nothing else
        // of the app's environment is passed on.
        for name in ["SystemRoot", "windir", "SystemDrive"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    Ok(command)
}

/// Sandbox arguments of the guardian, placed before its `--` separator. Empty
/// only for the test bypass; the guardian applies the policy when any is given.
pub(crate) fn guardian_args(
    config: &WorkerConfig,
    cache: &Path,
    source: Option<&Path>,
) -> Result<Vec<OsString>> {
    if config.containment == Containment::UncontainedForTrustedTests {
        return Ok(vec![]);
    }
    let roots = roots(config, cache, source)?;
    let mut args = vec![
        "--sandbox-runtime".into(),
        crate::platform::plain_path(&roots.runtime).into_os_string(),
        "--sandbox-cache".into(),
        crate::platform::plain_path(&roots.cache).into_os_string(),
    ];
    if let Some(source) = roots.source {
        args.push("--sandbox-source".into());
        args.push(crate::platform::plain_path(&source).into_os_string());
    }
    Ok(args)
}
