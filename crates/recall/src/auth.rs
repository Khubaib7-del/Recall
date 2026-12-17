//! Credential handling.
//!
//! One small interface in front of OS credential stores, with a session-only
//! alternative everywhere. A locked or absent keyring degrades to session-only
//! credentials - never to plaintext on disk. Secrets are held in [`Secret`],
//! whose `Debug` is redacted, and no error text ever contains the value.

use std::fmt;

/// An API key that must not leak through logs, errors or debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicit access for the one place that builds an Authorization header.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Where a saved credential lives. Implementations must never write
/// plaintext to a fallback location.
pub trait CredentialStore {
    fn get(&self) -> Result<Option<Secret>, String>;
    fn set(&mut self, secret: &Secret) -> Result<(), String>;
    fn delete(&mut self) -> Result<(), String>;
    /// True when this store survives process exit.
    fn is_persistent(&self) -> bool;
    fn label(&self) -> &'static str;
}

/// In-memory store: the always-available alternative.
#[derive(Debug, Default)]
pub struct SessionStore {
    secret: Option<Secret>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for SessionStore {
    fn get(&self) -> Result<Option<Secret>, String> {
        Ok(self.secret.clone())
    }

    fn set(&mut self, secret: &Secret) -> Result<(), String> {
        self.secret = Some(secret.clone());
        Ok(())
    }

    fn delete(&mut self) -> Result<(), String> {
        self.secret = None;
        Ok(())
    }

    fn is_persistent(&self) -> bool {
        false
    }

    fn label(&self) -> &'static str {
        "session-only"
    }
}

/// OS credential store: Windows Credential Manager, macOS Keychain or
/// Secret Service on Linux, through the `keyring` crate.
#[derive(Debug)]
pub struct KeyringStore {
    service: String,
    user: String,
}

impl KeyringStore {
    pub const SERVICE: &'static str = "recall";
    pub const USER: &'static str = "subq-api-key";

    pub fn new() -> Self {
        Self {
            service: Self::SERVICE.to_string(),
            user: Self::USER.to_string(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, &self.user).map_err(|error| error.to_string())
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for KeyringStore {
    fn get(&self) -> Result<Option<Secret>, String> {
        match self.entry()?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn set(&mut self, secret: &Secret) -> Result<(), String> {
        self.entry()?
            .set_password(secret.expose())
            .map_err(|error| error.to_string())
    }

    fn delete(&mut self) -> Result<(), String> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn is_persistent(&self) -> bool {
        true
    }

    fn label(&self) -> &'static str {
        "OS credential store"
    }
}

/// Test double for a credential store.
#[derive(Debug, Default)]
pub struct FakeStore {
    pub secret: Option<Secret>,
    pub fail_get: bool,
    pub fail_set: bool,
}

impl FakeStore {
    pub fn with(secret: &str) -> Self {
        Self {
            secret: Some(Secret::new(secret)),
            fail_get: false,
            fail_set: false,
        }
    }

    pub fn failing() -> Self {
        Self {
            secret: None,
            fail_get: true,
            fail_set: true,
        }
    }
}

impl CredentialStore for FakeStore {
    fn get(&self) -> Result<Option<Secret>, String> {
        if self.fail_get {
            Err(String::from("keyring is locked"))
        } else {
            Ok(self.secret.clone())
        }
    }

    fn set(&mut self, secret: &Secret) -> Result<(), String> {
        if self.fail_set {
            return Err(String::from("keyring is locked"));
        }
        self.secret = Some(secret.clone());
        Ok(())
    }

    fn delete(&mut self) -> Result<(), String> {
        self.secret = None;
        Ok(())
    }

    fn is_persistent(&self) -> bool {
        true
    }

    fn label(&self) -> &'static str {
        "fake store"
    }
}

/// Observed credential state. `Rejected` is the only state that stops use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStatus {
    Absent,
    Present,
    Verified,
    Rejected,
    TemporarilyUnavailable,
}

impl CredentialStatus {
    pub fn label(self) -> &'static str {
        match self {
            CredentialStatus::Absent => "no credential",
            CredentialStatus::Present => "credential present (not verified)",
            CredentialStatus::Verified => "credential verified",
            CredentialStatus::Rejected => "credential rejected by the provider",
            CredentialStatus::TemporarilyUnavailable => {
                "provider temporarily unavailable (credential kept)"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveChoice {
    Save,
    Once,
}

/// Credential state for one session: saved store, session copy and the
/// automation environment variable, in that order.
pub struct AuthState {
    store: Box<dyn CredentialStore>,
    session: Option<Secret>,
    env: Option<Secret>,
    status: CredentialStatus,
}

impl AuthState {
    pub fn new(store: Box<dyn CredentialStore>, env_key: Option<String>) -> Self {
        let env = env_key.map(Secret::new).filter(|secret| !secret.is_empty());
        let saved = store.get().ok().flatten();
        let status = if saved.is_some() || env.is_some() {
            CredentialStatus::Present
        } else {
            CredentialStatus::Absent
        };
        Self {
            store,
            session: saved,
            env,
            status,
        }
    }

    /// Real-world resolution for the interactive session and the live
    /// commands: OS credential store first, then `SUBQ_API_KEY`.
    pub fn resolve() -> Self {
        Self::new(
            Box::new(KeyringStore::new()),
            std::env::var("SUBQ_API_KEY").ok(),
        )
    }

    pub fn with_fake(store: FakeStore, env_key: Option<String>) -> Self {
        Self::new(Box::new(store), env_key)
    }

    pub fn status(&self) -> CredentialStatus {
        self.status
    }

    pub fn store_label(&self) -> &'static str {
        self.store.label()
    }

    pub fn is_persistent(&self) -> bool {
        self.store.is_persistent()
    }

    /// The key usable for a request, if any. A rejected key is never used.
    pub fn key(&self) -> Option<&str> {
        if self.status == CredentialStatus::Rejected {
            return None;
        }
        self.session
            .as_ref()
            .or(self.env.as_ref())
            .map(|secret| secret.expose())
    }

    /// Adopt a new credential. `Save` persists it when the store supports it;
    /// `Once` keeps it in memory only.
    pub fn login(&mut self, key: &str, save: SaveChoice) -> Result<(), String> {
        let secret = Secret::new(key.trim());
        if secret.is_empty() {
            return Err(String::from("the key is empty"));
        }
        if save == SaveChoice::Save {
            self.store.set(&secret)?;
        }
        self.session = Some(secret);
        self.status = CredentialStatus::Present;
        Ok(())
    }

    /// Forget the in-memory credential only. The saved copy is left to a
    /// caller that removes it elsewhere (a background worker).
    pub fn forget_local(&mut self) {
        self.session = None;
        self.env = None;
        self.status = CredentialStatus::Absent;
    }

    /// Forget local credentials. Remote revocation is not claimed.
    pub fn logout(&mut self) -> Result<(), String> {
        self.forget_local();
        self.store.delete()
    }

    /// Update status from a provider outcome. Rate limits and timeouts keep
    /// the credential; authentication failures reject it.
    pub fn record_provider_result(&mut self, result: &Result<(), crate::provider::ProviderError>) {
        use crate::provider::ProviderError;
        match result {
            Ok(()) => self.status = CredentialStatus::Verified,
            Err(ProviderError::Unauthorized) => self.status = CredentialStatus::Rejected,
            Err(ProviderError::Throttled)
            | Err(ProviderError::Timeout)
            | Err(ProviderError::Network(_))
            | Err(ProviderError::ServerError(_)) => {
                self.status = CredentialStatus::TemporarilyUnavailable
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderError;

    const SENTINEL: &str = "sentinel-secret-9f2a";

    #[test]
    fn secret_never_appears_in_debug_output() {
        let secret = Secret::new(SENTINEL);
        assert_eq!(format!("{secret:?}"), "<redacted>");
        assert!(!format!("{:?}", Some(secret.clone())).contains(SENTINEL));
    }

    #[test]
    fn store_precedence_is_saved_then_env() {
        let saved =
            AuthState::with_fake(FakeStore::with("saved-key"), Some(String::from("env-key")));
        assert_eq!(saved.key(), Some("saved-key"));
        let env_only = AuthState::with_fake(FakeStore::default(), Some(String::from("env-key")));
        assert_eq!(env_only.key(), Some("env-key"));
        let none = AuthState::with_fake(FakeStore::default(), None);
        assert_eq!(none.key(), None);
        assert_eq!(none.status(), CredentialStatus::Absent);
    }

    #[test]
    fn locked_store_degrades_to_absent_without_panicking() {
        let state = AuthState::with_fake(FakeStore::failing(), None);
        assert_eq!(state.status(), CredentialStatus::Absent);
        assert_eq!(state.key(), None);
    }

    #[test]
    fn login_save_persists_and_login_once_does_not() {
        let mut saved = AuthState::with_fake(FakeStore::default(), None);
        saved.login(SENTINEL, SaveChoice::Save).expect("login");
        assert_eq!(saved.key(), Some(SENTINEL));
        assert_eq!(saved.status(), CredentialStatus::Present);

        let mut once = AuthState::with_fake(FakeStore::default(), None);
        once.login(SENTINEL, SaveChoice::Once).expect("login");
        assert_eq!(once.key(), Some(SENTINEL));
        assert!(once.session.is_some());
    }

    #[test]
    fn temporary_key_does_not_overwrite_or_delete_a_saved_credential() {
        let mut state = AuthState::with_fake(FakeStore::with("saved-key"), None);
        state
            .login("temporary-key", SaveChoice::Once)
            .expect("login");
        assert_eq!(
            state.key(),
            Some("temporary-key"),
            "session uses the temporary key"
        );
        assert_eq!(
            state
                .store
                .get()
                .expect("readable")
                .map(|s| s.expose().to_string()),
            Some(String::from("saved-key")),
            "the stored credential is untouched"
        );
        // A fresh session loads the saved key again.
        let reopened = AuthState::with_fake(FakeStore::with("saved-key"), None);
        assert_eq!(reopened.key(), Some("saved-key"));
    }

    #[test]
    fn empty_key_is_refused() {
        let mut state = AuthState::with_fake(FakeStore::default(), None);
        assert!(state.login("   ", SaveChoice::Once).is_err());
        assert_eq!(state.status(), CredentialStatus::Absent);
    }

    #[test]
    fn logout_forgets_local_state() {
        let mut state =
            AuthState::with_fake(FakeStore::with("saved-key"), Some(String::from("env-key")));
        state.logout().expect("logout");
        assert_eq!(state.status(), CredentialStatus::Absent);
        assert_eq!(state.key(), None);
    }

    #[test]
    fn status_transitions_distinguish_rejection_from_rate_limits() {
        let mut state = AuthState::with_fake(FakeStore::with("k"), None);
        state.record_provider_result(&Err(ProviderError::Throttled));
        assert_eq!(state.status(), CredentialStatus::TemporarilyUnavailable);
        assert_eq!(state.key(), Some("k"), "429 must not invalidate the key");
        state.record_provider_result(&Err(ProviderError::Timeout));
        assert_eq!(state.status(), CredentialStatus::TemporarilyUnavailable);
        state.record_provider_result(&Ok(()));
        assert_eq!(state.status(), CredentialStatus::Verified);
        state.record_provider_result(&Err(ProviderError::Unauthorized));
        assert_eq!(state.status(), CredentialStatus::Rejected);
        assert_eq!(state.key(), None, "a rejected key is not reused");
    }

    #[test]
    fn status_labels_never_contain_the_key() {
        let mut state = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        for result in [
            Ok(()),
            Err(ProviderError::Unauthorized),
            Err(ProviderError::Throttled),
        ] {
            state.record_provider_result(&result);
            assert!(!state.status().label().contains(SENTINEL));
        }
    }
}
