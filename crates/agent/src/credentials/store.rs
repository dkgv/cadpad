//! API keys in Windows Credential Manager or the Linux Secret Service (GNOME
//! Keyring, KWallet, KeePassXC). Without one, saving a key fails with a reason.
//! Keys are never written to a file instead.
use super::{Secret, keychain_cache};
use cadpad_core::{Error, Result};
use zeroize::Zeroizing;

const SERVICE: &str = "app.cadpad.desktop";

fn unavailable(error: &keyring::Error) -> Error {
    #[cfg(windows)]
    let message = match error {
        keyring::Error::TooLong(..) => {
            "This key is too long for Windows Credential Manager, which stores up to 1,280 characters"
        }
        _ => "Windows Credential Manager is unavailable for this account",
    };
    // Saving to a locked keyring arrives as a general failure that carries the
    // Secret Service's own error name.
    #[cfg(not(windows))]
    let message = if matches!(error, keyring::Error::NoStorageAccess(_))
        || format!("{error:?}").contains("org.freedesktop.Secret.Error.IsLocked")
    {
        "Your keyring is locked. Unlock it, then try again"
    } else {
        "No system keyring is running. Start GNOME Keyring, KWallet or another Secret Service provider, then try again"
    };
    Error::domain("CREDENTIAL_UNAVAILABLE", message)
}

pub fn keychain_get(account: &str) -> Result<Option<Secret>> {
    if let Some(value) = keychain_cache().get(account) {
        return Ok(Some(Secret::new(value.to_string())?));
    }
    match keyring::Entry::new(SERVICE, account).and_then(|entry| entry.get_password()) {
        Ok(value) => {
            let secret = Secret::new(value)?;
            remember(account, &secret);
            Ok(Some(secret))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(unavailable(&error)),
    }
}
pub fn keychain_set(account: &str, secret: Secret) -> Result<()> {
    keychain_cache().remove(account);
    keyring::Entry::new(SERVICE, account)
        .and_then(|entry| entry.set_password(secret.expose()))
        .map_err(|error| unavailable(&error))?;
    remember(account, &secret);
    Ok(())
}
pub fn keychain_delete(account: &str) -> Result<()> {
    keychain_cache().remove(account);
    match keyring::Entry::new(SERVICE, account).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(unavailable(&error)),
    }
}
fn remember(account: &str, secret: &Secret) {
    keychain_cache().insert(
        account.to_string(),
        Zeroizing::new(secret.expose().to_string()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_locked_keyring_is_not_reported_as_missing() {
        let failure =
            |text: &str| unavailable(&keyring::Error::PlatformFailure(text.into())).to_string();
        let locked = failure("Cannot create an item (org.freedesktop.Secret.Error.IsLocked)");
        assert!(locked.contains("locked"), "{locked}");
        let missing = failure("Failed to connect (org.freedesktop.DBus.Error.FileNotFound)");
        assert!(missing.contains("No system keyring"), "{missing}");
    }

    /// Run where a keyring is unlocked:
    /// `cargo test -p cadpad-agent --lib real_keyring -- --ignored`
    #[test]
    #[ignore = "writes to the real system keyring"]
    fn the_real_keyring_stores_replaces_and_deletes_a_key() {
        let account = format!("cadpad-test-{}", std::process::id());
        // Read back from the keyring, not from this process.
        let stored = || {
            keychain_cache().clear();
            keychain_get(&account)
                .unwrap()
                .map(|secret| secret.expose().to_string())
        };
        assert_eq!(stored(), None);
        for value in ["first-value".to_string(), "x".repeat(1200)] {
            keychain_set(&account, Secret::new(value.clone()).unwrap()).unwrap();
            assert_eq!(stored(), Some(value));
        }
        keychain_delete(&account).unwrap();
        assert_eq!(stored(), None);
        keychain_delete(&account).unwrap();
    }
}
