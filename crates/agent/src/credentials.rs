use crate::cli::Backend;
use cadpad_core::{Error, Result};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Never Debug/Serialize: keys stay outside tools, project files and event logs.
pub struct Secret(Zeroizing<String>);
impl Secret {
    pub fn new(value: String) -> Result<Self> {
        if value.trim().is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(Error::domain("INVALID_PARAMETER", "Enter a valid API key"));
        }
        Ok(Self(Zeroizing::new(value)))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
pub trait Credentials: Send + Sync {
    fn get(&self) -> Result<Option<Secret>>;
    fn set(&self, secret: Secret) -> Result<()>;
    fn delete(&self) -> Result<()>;
    /// Per-backend credential storage. `None` shares the base store, which is
    /// appropriate for test and cloud implementations.
    fn scoped(&self, _backend: Backend) -> Option<Arc<dyn Credentials>> {
        None
    }
}

/// Direct API keys. Each backend keeps its key in a separate keychain account.
pub struct SystemCredentials;
impl Credentials for SystemCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        KeychainCredentials::new(Backend::AnthropicApi).get()
    }
    fn set(&self, secret: Secret) -> Result<()> {
        KeychainCredentials::new(Backend::AnthropicApi).set(secret)
    }
    fn delete(&self) -> Result<()> {
        KeychainCredentials::new(Backend::AnthropicApi).delete()
    }
    fn scoped(&self, backend: Backend) -> Option<Arc<dyn Credentials>> {
        Some(Arc::new(KeychainCredentials::new(backend)))
    }
}

struct KeychainCredentials {
    account: &'static str,
}
impl KeychainCredentials {
    fn new(backend: Backend) -> Self {
        Self {
            account: match backend {
                Backend::OpenRouterApi => "openrouter-api-key",
                _ => "anthropic-api-key",
            },
        }
    }
}
#[cfg(target_os = "macos")]
impl Credentials for KeychainCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        keychain_get(self.account)
    }
    fn set(&self, secret: Secret) -> Result<()> {
        keychain_set(self.account, secret)
    }
    fn delete(&self) -> Result<()> {
        keychain_delete(self.account)
    }
}
#[cfg(not(target_os = "macos"))]
impl Credentials for KeychainCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Native credential storage is currently implemented for macOS",
        ))
    }
    fn set(&self, _: Secret) -> Result<()> {
        self.get().map(|_| ())
    }
    fn delete(&self) -> Result<()> {
        self.get().map(|_| ())
    }
}

/// Cadpad cloud API key (`cpd_…`) for image→CAD generation.
pub struct CadpadCloudCredentials;
#[cfg(target_os = "macos")]
impl Credentials for CadpadCloudCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        keychain_get("cadpad-api-key")
    }
    fn set(&self, secret: Secret) -> Result<()> {
        keychain_set("cadpad-api-key", secret)
    }
    fn delete(&self) -> Result<()> {
        keychain_delete("cadpad-api-key")
    }
}
#[cfg(not(target_os = "macos"))]
impl Credentials for CadpadCloudCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Native credential storage is currently implemented for macOS",
        ))
    }
    fn set(&self, _: Secret) -> Result<()> {
        self.get().map(|_| ())
    }
    fn delete(&self) -> Result<()> {
        self.get().map(|_| ())
    }
}

/// Keys already read from the keychain in this process. Every keychain read can
/// raise a macOS access prompt (always after an ad-hoc signed rebuild), and a
/// prompt hidden behind the window stalls the turn, so each key is read once.
#[cfg(target_os = "macos")]
fn keychain_cache()
-> std::sync::MutexGuard<'static, std::collections::HashMap<String, Zeroizing<String>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Zeroizing<String>>>,
    > = std::sync::OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
#[cfg(target_os = "macos")]
fn keychain_get(account: &str) -> Result<Option<Secret>> {
    if let Some(value) = keychain_cache().get(account) {
        return Ok(Some(Secret::new(value.to_string())?));
    }
    let entry = keyring::Entry::new("app.cadpad.desktop", account).map_err(|_| {
        Error::domain(
            "CREDENTIAL_UNAVAILABLE",
            "Could not open the system keychain",
        )
    })?;
    match entry.get_password() {
        Ok(value) => {
            let secret = Secret::new(value)?;
            keychain_cache().insert(
                account.to_string(),
                Zeroizing::new(secret.expose().to_string()),
            );
            Ok(Some(secret))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(Error::domain(
            "CREDENTIAL_UNAVAILABLE",
            "Allow Cadpad access to its API key in the system keychain",
        )),
    }
}
#[cfg(target_os = "macos")]
fn keychain_set(account: &str, secret: Secret) -> Result<()> {
    keychain_cache().remove(account);
    keyring::Entry::new("app.cadpad.desktop", account)
        .and_then(|entry| entry.set_password(secret.expose()))
        .map_err(|_| {
            Error::domain(
                "CREDENTIAL_UNAVAILABLE",
                "Could not store the API key in the system keychain",
            )
        })?;
    keychain_cache().insert(
        account.to_string(),
        Zeroizing::new(secret.expose().to_string()),
    );
    Ok(())
}
#[cfg(target_os = "macos")]
fn keychain_delete(account: &str) -> Result<()> {
    keychain_cache().remove(account);
    match keyring::Entry::new("app.cadpad.desktop", account)
        .and_then(|entry| entry.delete_credential())
    {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(Error::domain(
            "CREDENTIAL_UNAVAILABLE",
            "Could not remove the API key from the system keychain",
        )),
    }
}
