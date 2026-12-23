use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::{Child, Command};

pub const KEYCHAIN_PROMPT: &str = "macOS is asking whether Cadpad may read its key from the keychain. Choose Always Allow in that prompt, then send again";
pub const KEYCHAIN_STEP: &str = "Waiting for keychain access (check for a macOS prompt)";

pub async fn which(name: &str) -> Option<PathBuf> {
    let output = Command::new("/usr/bin/env")
        .arg("which")
        .arg(name)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path.is_empty() && Path::new(&path).is_file()).then(|| PathBuf::from(path))
}
pub fn command(binary: &Path) -> Command {
    Command::new(binary)
}
pub fn fits_argument(_: &str) -> bool {
    true
}
/// Dropping the child is enough here.
pub struct ProcessTree;
impl ProcessTree {
    pub fn of(_: &Child) -> std::io::Result<Self> {
        Ok(Self)
    }
}
