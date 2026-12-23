//! Small differences between operating systems that several modules share.
//! Each helper is a plain pass-through where the system needs nothing special.
use std::{
    io,
    path::{Path, PathBuf},
};

/// File name of a bundled program: `cadpad-mcp`, or `cadpad-mcp.exe` on Windows.
pub fn executable_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Replace `to` with `from` atomically.
///
/// On Windows, virus scanners and search indexers briefly open new files in a
/// way that refuses a rename. Those errors are retried for up to a second.
#[cfg(not(windows))]
#[inline]
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    std::fs::rename(from, to)
}
#[cfg(windows)]
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let (from, to) = (from.as_ref(), to.as_ref());
    retry_locked(|| std::fs::rename(from, to))
}

/// [`rename`] for async callers.
#[cfg(not(windows))]
#[inline]
pub async fn rename_async(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    tokio::fs::rename(from, to).await
}
#[cfg(windows)]
pub async fn rename_async(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let (from, to) = (from.as_ref().to_owned(), to.as_ref().to_owned());
    tokio::task::spawn_blocking(move || rename(from, to))
        .await
        .map_err(io::Error::other)?
}

#[cfg(windows)]
pub(crate) fn retry_locked<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut pause = std::time::Duration::from_millis(5);
    loop {
        match operation() {
            Err(error)
                if pause < std::time::Duration::from_millis(500)
                    && matches!(
                        error.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                    ) =>
            {
                std::thread::sleep(pause);
                pause *= 2;
            }
            result => return result,
        }
    }
}

/// A path in the form users and other programs expect.
///
/// `canonicalize` returns `\\?\C:\…` on Windows. Git, command-line tools and
/// people do not understand that form. It is kept where the plain form would
/// name something else or be too long.
pub fn plain_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(plain) = path.to_str().and_then(without_verbatim_prefix) {
        return PathBuf::from(plain);
    }
    path.to_path_buf()
}
#[cfg(any(windows, test))]
fn without_verbatim_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (plain, names) = if let Some(share) = rest.strip_prefix(r"UNC\") {
        (format!(r"\\{share}"), share)
    } else {
        let bytes = rest.as_bytes();
        if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != br":\" {
            return None;
        }
        (rest.to_owned(), &rest[3..])
    };
    let ordinary = plain.encode_utf16().count() < 260
        && names.split('\\').filter(|name| !name.is_empty()).all(|name| {
            !name.ends_with(['.', ' ']) && !name.contains('/') && !reserved_name(name)
        });
    ordinary.then_some(plain)
}

/// Device names that Windows refuses as file names, with any extension.
pub(crate) fn reserved_name(name: &str) -> bool {
    [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(&name.split('.').next().unwrap_or("").to_uppercase().as_str())
}

/// Whether an open failed because the name is a symbolic link that must not be
/// followed.
pub(crate) fn is_link_error(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(windows)]
    {
        crate::windows_fs::is_link_error(error)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = error;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_paths_become_plain_only_when_they_mean_the_same_file() {
        let plain = |path: &str| without_verbatim_prefix(path);
        assert_eq!(plain(r"\\?\C:\Work\part.cadpad").as_deref(), Some(r"C:\Work\part.cadpad"));
        assert_eq!(plain(r"\\?\UNC\server\share\a").as_deref(), Some(r"\\server\share\a"));
        assert_eq!(plain(r"C:\Work"), None);
        for kept in [r"\\?\C:\a\nul.txt", r"\\?\C:\a.\b", r"\\?\C:\a \b", r"\\?\Volume{1}\a"] {
            assert_eq!(plain(kept), None, "{kept}");
        }
        assert_eq!(plain(&format!(r"\\?\C:\{}", "a".repeat(300))), None);
    }

    #[test]
    fn device_names_are_reserved_with_any_case_and_extension() {
        for name in ["con", "NUL.stl", "Com1.tar.gz"] {
            assert!(reserved_name(name), "{name}");
        }
        for name in ["console", "null.stl", "COM10"] {
            assert!(!reserved_name(name), "{name}");
        }
    }
}
