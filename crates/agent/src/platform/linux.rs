use super::search;
use std::path::{Path, PathBuf};
use tokio::process::{Child, Command};

pub const KEYCHAIN_PROMPT: &str =
    "Your keyring is waiting to be unlocked. Unlock it in the system's prompt, then send again";
pub const KEYCHAIN_STEP: &str = "Waiting for your keyring (check for an unlock prompt)";

/// Where installers put programs that a desktop session's `PATH` often lacks.
fn install_folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for folder in [
            ".local/bin",
            ".opencode/bin",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            ".local/share/pnpm",
            ".linuxbrew/bin",
        ] {
            folders.push(home.join(folder));
        }
        folders.extend(search::versions(&home.join(".nvm/versions/node"), "bin"));
    }
    folders.extend(
        [
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/snap/bin",
        ]
        .map(PathBuf::from),
    );
    folders
}
pub async fn which(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    search::find(name, &[""], install_folders(), |path| {
        path.metadata()
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    })
    .await
}
pub fn command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    // A script installed by a version manager finds its interpreter beside it.
    if let Some(path) = search::path_with(binary) {
        command.env("PATH", path);
    }
    command
}
pub fn fits_argument(text: &str) -> bool {
    // The kernel limits one argument to 128 KiB.
    text.len() < 120 * 1024
}
/// Dropping the child is enough here, as on macOS.
pub struct ProcessTree;
impl ProcessTree {
    pub fn of(_: &Child) -> std::io::Result<Self> {
        Ok(Self)
    }
}
