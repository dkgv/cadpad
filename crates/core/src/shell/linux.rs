//! freedesktop.org tools for links and files.
use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
};

fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
fn xdg_open(target: &OsStr) -> io::Result<()> {
    let mut child = quiet("xdg-open").arg(target).spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                error.kind(),
                "xdg-open is missing; install the xdg-utils package",
            )
        } else {
            error
        }
    })?;
    // It may stay as long as the program it starts. Collect its exit elsewhere.
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn open_url(url: &str) -> io::Result<()> {
    xdg_open(OsStr::new(url))
}

pub fn reveal(path: &Path) -> io::Result<()> {
    // The file manager interface selects the item. Not every desktop has it.
    let selected = quiet("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--reply-timeout=3000",
            "--dest=org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("array:string:{}", file_uri(path)))
        .arg("string:")
        .status()
        .is_ok_and(|status| status.success());
    if selected {
        return Ok(());
    }
    xdg_open(path.parent().unwrap_or(path).as_os_str())
}

/// Encoded so that `dbus-send` does not split the name at a comma either.
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                uri.push(char::from(*byte));
            }
            byte => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_addresses_are_fully_encoded() {
        assert_eq!(
            super::file_uri(std::path::Path::new("/home/å b/x,1.cadpad")),
            "file:///home/%C3%A5%20b/x%2C1.cadpad"
        );
    }
}
