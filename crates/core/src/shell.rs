//! Hand a link or file to the user's browser or file manager on Windows and
//! Linux. macOS uses `open` where it needs this.
#[cfg_attr(target_os = "linux", path = "shell/linux.rs")]
#[cfg_attr(windows, path = "shell/windows.rs")]
mod platform;
#[cfg(windows)]
pub use platform::show_error;
use std::{io, path::Path};

/// Open a web address in the default browser.
pub fn open_url(url: &str) -> io::Result<()> {
    // Anything else could name a local program or document.
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Only web addresses can be opened in the browser",
        ));
    }
    platform::open_url(url)
}

/// Show a file or folder, selected, in the file manager. `path` is absolute.
pub fn reveal(path: &Path) -> io::Result<()> {
    platform::reveal(&crate::platform::plain_path(path))
}
