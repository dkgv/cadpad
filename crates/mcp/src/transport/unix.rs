//! Unix domain socket in a private temporary directory.
use cadpad_core::{Error, Result};
use std::{
    fs::File,
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
pub use tokio::net::{
    UnixStream as ClientStream, UnixStream as ServerStream,
    unix::{
        OwnedReadHalf as ClientReader, OwnedReadHalf as ServerReader,
        OwnedWriteHalf as ClientWriter, OwnedWriteHalf as ServerWriter,
    },
};

pub const PRIVATE_FILE: &str =
    "Connection credentials must be a private regular file (mode 0600)";

pub struct Listener {
    listener: tokio::net::UnixListener,
    // Removes the socket when the listener is dropped.
    _directory: tempfile::TempDir,
}
impl Listener {
    pub async fn bind() -> Result<(Self, PathBuf)> {
        let socket_directory = tempfile::Builder::new().prefix("cp").tempdir()?;
        // A long TMPDIR leaves no room for a socket path. Each session has a
        // short private folder of its own for sockets.
        #[cfg(target_os = "linux")]
        let socket_directory = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(runtime) if socket_directory.path().as_os_str().len() > 98 => {
                tempfile::Builder::new().prefix("cp").tempdir_in(runtime)?
            }
            _ => socket_directory,
        };
        std::fs::set_permissions(
            socket_directory.path(),
            std::fs::Permissions::from_mode(0o700),
        )?;
        let endpoint = socket_directory.path().join("s");
        if endpoint.as_os_str().as_encoded_bytes().len() > 100 {
            return Err(Error::domain(
                "APP_UNAVAILABLE",
                "Temporary directory is too long for a local Unix socket; set TMPDIR to a shorter private directory",
            ));
        }
        let listener = tokio::net::UnixListener::bind(&endpoint)?;
        tokio::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600)).await?;
        Ok((
            Self {
                listener,
                _directory: socket_directory,
            },
            endpoint,
        ))
    }
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
        self.listener.accept().await.map(|(stream, _)| stream)
    }
}

pub fn split_server(stream: ServerStream) -> (ServerReader, ServerWriter) {
    stream.into_split()
}
pub fn split_client(stream: ClientStream) -> (ClientReader, ClientWriter) {
    stream.into_split()
}
pub async fn connect(endpoint: &Path) -> io::Result<ClientStream> {
    ClientStream::connect(endpoint).await
}

pub async fn protect_directory(directory: &Path) -> io::Result<()> {
    tokio::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).await
}
pub fn create_private_file(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}
pub fn is_private_file(_: &Path, metadata: &std::fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o077 == 0
}
