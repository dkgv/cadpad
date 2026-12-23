//! How assistant command-line tools are found and started on each system.
#[cfg_attr(target_os = "macos", path = "platform/macos.rs")]
#[cfg_attr(windows, path = "platform/windows.rs")]
#[cfg_attr(not(any(target_os = "macos", windows)), path = "platform/linux.rs")]
mod system;
#[cfg(not(target_os = "macos"))]
mod search;
use std::path::Path;
pub use system::{KEYCHAIN_PROMPT, KEYCHAIN_STEP, ProcessTree, command, which};

/// A prompt as the command line gets it, with text for standard input when the
/// whole prompt is too long for an argument.
pub struct Prompt {
    pub argument: String,
    pub input: Option<String>,
}

/// How a tool accepts a prompt that does not fit on its command line.
#[derive(Clone, Copy)]
pub enum LongPrompt {
    /// This argument makes the tool read the prompt from standard input.
    Input(&'static str),
    /// The tool can read a file in its working directory.
    File,
}

pub async fn prompt(text: &str, long: LongPrompt, work_dir: &Path) -> std::io::Result<Prompt> {
    if system::fits_argument(text) {
        return Ok(Prompt {
            argument: text.into(),
            input: None,
        });
    }
    match long {
        LongPrompt::Input(argument) => Ok(Prompt {
            argument: argument.into(),
            input: Some(text.into()),
        }),
        LongPrompt::File => {
            tokio::fs::write(work_dir.join("REQUEST.md"), text).await?;
            Ok(Prompt {
                argument: "Read REQUEST.md in the current directory completely. It is the user's message. Follow it.".into(),
                input: None,
            })
        }
    }
}

/// Send the prompt, then close the tool's standard input.
pub fn feed(child: &mut tokio::process::Child, input: Option<String>) {
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(text.as_bytes()).await;
        });
    }
}
