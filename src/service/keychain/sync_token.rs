//! The token of the user's own Cloudflare sync server (the Worker's `RELAY_TOKEN`), kept in the
//! system's secure storage and never in the database. It is read only when Cloudflare is the
//! chosen sync service and sync starts, so a Mac that syncs with iCloud is never prompted. Under
//! `DEGENVIEW_NO_KEYCHAIN` it lives in memory for the session.

use crate::service::keychain::api_keys::{KeyBackend, default_backend};
use crate::service::keychain::cached_secret::CachedSecret;
use crate::service::keychain::webhook_secrets::Scope;
use crate::service::webhook::delivery::SecretStoreError;
use std::sync::OnceLock;

const SCOPE: Scope = Scope {
    service: "es.nico.degenview.sync",
    shared_group: false,
};
const ACCOUNT: &str = "cloudflare-token-v1";

pub struct SyncTokenStore {
    backend: Box<dyn KeyBackend>,
    secret: CachedSecret,
}

impl SyncTokenStore {
    pub fn with_backend(backend: Box<dyn KeyBackend>) -> Self {
        Self {
            backend,
            secret: CachedSecret::new(SCOPE, ACCOUNT),
        }
    }

    pub fn shared() -> &'static Self {
        static STORE: OnceLock<SyncTokenStore> = OnceLock::new();
        STORE.get_or_init(|| Self::with_backend(default_backend()))
    }

    /// The saved token. The first read may prompt for Keychain access.
    pub fn read(&self) -> Option<String> {
        self.secret.read(&*self.backend)
    }

    /// Saves the token, without the spaces a paste brings along; an empty one removes it.
    pub fn save(&self, token: &str) -> Result<(), SecretStoreError> {
        let token = token.trim();
        if token.is_empty() {
            return self.secret.remove(&*self.backend);
        }
        self.secret.save(&*self.backend, token)
    }

    /// Whether one is saved, without reading it (so without a prompt).
    pub fn is_saved(&self) -> bool {
        self.secret.is_saved(&*self.backend)
    }
}

/// Where the Sync page's Cloudflare token goes (`sync::transport::service`).
impl crate::sync::transport::service::TokenSlot for &'static SyncTokenStore {
    fn read(&self) -> Option<String> {
        SyncTokenStore::read(self)
    }
    fn save(&self, token: &str) -> Result<(), String> {
        SyncTokenStore::save(self, token).map_err(|error| error.to_string())
    }
    fn is_saved(&self) -> bool {
        SyncTokenStore::is_saved(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::keychain::api_keys::MemoryBackend;

    #[test]
    fn a_token_is_saved_trimmed_and_an_empty_one_removes_it() {
        let store = SyncTokenStore::with_backend(Box::new(MemoryBackend::default()));
        assert!(!store.is_saved());
        store.save("  secret \n").unwrap();
        assert!(store.is_saved());
        assert_eq!(store.read().as_deref(), Some("secret"));
        store.save("   ").unwrap();
        assert!(!store.is_saved());
    }
}
