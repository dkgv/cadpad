use super::search;
use cadpad_core::windows_job::Job;
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::process::{Child, Command};

pub const KEYCHAIN_PROMPT: &str = "Windows Credential Manager did not answer. Try again";
pub const KEYCHAIN_STEP: &str = "Waiting for Windows Credential Manager";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where installers put programs. A running app does not see `PATH` changes
/// made after it started.
fn install_folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let mut add = |variable: &str, names: &[&str]| {
        if let Some(root) = std::env::var_os(variable).map(PathBuf::from) {
            folders.extend(names.iter().map(|name| root.join(name)));
        }
    };
    add("USERPROFILE", &[r".local\bin", r".opencode\bin", r".bun\bin", r"scoop\shims"]);
    add("APPDATA", &["npm"]);
    add(
        "LOCALAPPDATA",
        &["cursor-agent", r"Microsoft\WinGet\Links", r"Volta\bin", "pnpm", r"Microsoft\WindowsApps"],
    );
    add("ProgramFiles", &["nodejs"]);
    folders
}
pub async fn which(name: &str) -> Option<PathBuf> {
    // Real programs first: a command script needs an interpreter.
    search::find(name, &[".exe", ".cmd", ".bat"], install_folders(), |path| path.is_file()).await
}

/// Start a tool without a console window. A script that only starts another
/// program is replaced by that program: `cmd` cannot pass on every argument,
/// and stopping it would leave the real program running.
pub fn command(binary: &Path) -> Command {
    let mut command = match launcher_target(binary) {
        Some((program, script)) => {
            let mut command = Command::new(program);
            command.args(script);
            command
        }
        None => Command::new(binary),
    };
    if let Some(path) = search::path_with(binary) {
        command.env("PATH", path);
    }
    command.creation_flags(CREATE_NO_WINDOW);
    command
}
/// The program that a launcher script starts, and its script argument.
fn launcher_target(launcher: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    if !launcher
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    {
        return None;
    }
    let folder = launcher.parent()?;
    // Cursor's launcher selects the newest installed version, each with its
    // own copy of Node.
    for version in search::versions(&folder.join("versions"), "") {
        let (node, script) = (version.join("node.exe"), version.join("index.js"));
        if node.is_file() && script.is_file() {
            return Some((node, Some(script)));
        }
    }
    let text = std::fs::read_to_string(launcher).ok()?;
    let target = folder.join(npm_target(&text)?);
    if !target.is_file() {
        return None;
    }
    if target.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Some((target, None));
    }
    let beside = folder.join("node.exe");
    let node = if beside.is_file() {
        beside
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .chain(install_folders())
            .map(|folder| folder.join("node.exe"))
            .find(|node| node.is_absolute() && node.is_file())?
    };
    Some((node, Some(target)))
}
/// npm launchers end with `"%_prog%" "%dp0%\node_modules\…\cli.js" %*`, or with
/// the program itself in place of the script.
fn npm_target(text: &str) -> Option<&str> {
    text.lines()
        .rev()
        .find(|line| line.contains("%*"))?
        .split('"')
        .filter_map(|part| part.strip_prefix(r"%dp0%\").or_else(|| part.strip_prefix(r"%~dp0\")))
        .rfind(|target| target.contains("node_modules"))
}

pub fn fits_argument(text: &str) -> bool {
    // The whole command line is limited to 32,767 characters, and some tools
    // also get Cadpad's instructions there. Quotes and backslashes can double.
    text.encode_utf16()
        .map(|unit| if unit == b'"' as u16 || unit == b'\\' as u16 { 2 } else { 1 })
        .sum::<usize>()
        < 8_000
}

/// Ends the tool and everything it started when dropped.
pub struct ProcessTree(#[allow(dead_code)] Option<Job>);
impl ProcessTree {
    pub fn of(child: &Child) -> io::Result<Self> {
        let Some(process) = child.raw_handle() else {
            return Ok(Self(None));
        };
        let job = Job::kill_on_close()?;
        job.assign(process)?;
        Ok(Self(Some(job)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_launchers_name_their_program() {
        let script = "@ECHO off\r\nSETLOCAL\r\nCALL :find_dp0\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        assert_eq!(npm_target(script), Some(r"node_modules\@openai\codex\bin\codex.js"));
        let program = "@ECHO off\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        assert_eq!(
            npm_target(program),
            Some(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe")
        );
        assert_eq!(npm_target("@echo off\r\npowershell -File x.ps1 %*\r\n"), None);
    }
}
