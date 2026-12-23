//! Named pipe with a random name that only the current user can open.
use cadpad_core::{
    Result,
    windows_security::{self, OwnerOnly},
};
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    },
};

pub type ServerStream = NamedPipeServer;
pub type ServerReader = ReadHalf<NamedPipeServer>;
pub type ServerWriter = WriteHalf<NamedPipeServer>;
pub type ClientStream = NamedPipeClient;
pub type ClientReader = ReadHalf<NamedPipeClient>;
pub type ClientWriter = WriteHalf<NamedPipeClient>;

pub const PRIVATE_FILE: &str =
    "Connection credentials must be a file that only your Windows account can read";

pub struct Listener {
    endpoint: PathBuf,
    security: OwnerOnly,
    /// The instance that the next client connects to. One always exists, so a
    /// client never finds the name missing and nobody else can take it.
    next: NamedPipeServer,
}
impl Listener {
    pub async fn bind() -> Result<(Self, PathBuf)> {
        let endpoint = PathBuf::from(format!(
            r"\\.\pipe\cadpad-{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ));
        let security = OwnerOnly::new()?;
        // Fails if any process already serves this name.
        let next = Self::instance(&endpoint, &security, true)?;
        Ok((
            Self {
                endpoint: endpoint.clone(),
                security,
                next,
            },
            endpoint,
        ))
    }
    fn instance(endpoint: &Path, security: &OwnerOnly, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: the pointer is a valid SECURITY_ATTRIBUTES that outlives the call.
        unsafe {
            options.create_with_security_attributes_raw(endpoint, security.as_ptr() as *mut _)
        }
    }
    /// Cancelling this future loses no client: a connected instance stays in
    /// `next` and completes the following call.
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
        loop {
            match self.next.connect().await {
                Ok(()) => break,
                // The client connected and left again before being served.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                    self.next.disconnect()?;
                }
                Err(error) => return Err(error),
            }
        }
        let following = Self::instance(&self.endpoint, &self.security, false)?;
        Ok(std::mem::replace(&mut self.next, following))
    }
}

pub fn split_server(stream: ServerStream) -> (ServerReader, ServerWriter) {
    tokio::io::split(stream)
}
pub fn split_client(stream: ClientStream) -> (ClientReader, ClientWriter) {
    tokio::io::split(stream)
}
pub async fn connect(endpoint: &Path) -> io::Result<ClientStream> {
    const PIPE_BUSY: i32 = 231;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match ClientOptions::new().open(endpoint) {
            // Another client took the free instance; the next one follows.
            Err(error)
                if error.raw_os_error() == Some(PIPE_BUSY)
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return result,
        }
    }
}

/// The directory is inside the user's profile. The credentials file carries its
/// own access list and does not depend on the directory's.
pub async fn protect_directory(_: &Path) -> io::Result<()> {
    Ok(())
}
pub fn create_private_file(path: &Path) -> io::Result<File> {
    windows_security::create_private_file(path)
}
pub fn is_private_file(path: &Path, _: &std::fs::Metadata) -> bool {
    windows_security::is_private_file(path).unwrap_or(false)
}
