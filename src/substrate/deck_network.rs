//! PRD #2662 M5a (audit A11-2, A11-3, review R12-2): the order in which
//! changes to the deck's network reach the agents running in Substrate.
//!
//! A deck-wide allow ([`crate::daemon_protocol`]'s `AllowScope::Deck`) holds
//! [`DeckNetwork::change`] from its preflight, through saving the settings,
//! to the last running agent's policy write. Every other change to an
//! agent's policy holds [`DeckNetwork::hold`] across its write: an allow for
//! one agent, a restart under a new role network, and the catch-up of an
//! agent that started while a deck allow ran. So:
//!
//! * two deck allows reach every agent in the order their settings were
//!   saved, and an older snapshot never overwrites a newer one;
//! * no other write can change an agent's rules between the preflight that
//!   counted them and the write that adds the deck's host;
//! * an agent placed from settings read before a save, and published after
//!   the allow listed the running agents, is caught up once it is published
//!   ([`DeckNetwork::revision`] says whether it read them before the save).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::settings::NetworkSettings;

/// The deck network's ordering (see the module docs). One per daemon, held
/// by its agent registry.
#[derive(Default)]
pub struct DeckNetwork {
    lock: tokio::sync::RwLock<()>,
    /// Bumped once per saved deck allow, after the save.
    revision: AtomicU64,
    /// The network settings the last deck allow saved, with its revision.
    latest: Mutex<Option<(u64, NetworkSettings)>>,
    /// Where the settings are read and written; the user's settings file
    /// unless a unit test pointed it elsewhere.
    path: Mutex<Option<PathBuf>>,
}

impl std::fmt::Debug for DeckNetwork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckNetwork")
            .field("revision", &self.revision())
            .finish_non_exhaustive()
    }
}

impl DeckNetwork {
    /// Held by a deck-wide allow, from its preflight to its last write.
    pub async fn change(&self) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.lock.write().await
    }

    /// Held by any other write of an agent's policy, across that write.
    pub async fn hold(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.lock.read().await
    }

    /// How many deck allows were saved. A placement reads it before it
    /// reads the settings, so a revision older than this one when its agent
    /// is published means it may have read them before the last save.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// A deck allow, holding `_change`, saved `network`: answers the new
    /// revision.
    pub fn saved(
        &self,
        _change: &tokio::sync::RwLockWriteGuard<'_, ()>,
        network: NetworkSettings,
    ) -> u64 {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        *latest = Some((revision, network));
        revision
    }

    /// The settings the last deck allow saved, with their revision.
    pub fn latest(&self) -> Option<(u64, NetworkSettings)> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The Substrate settings file this deck reads and writes.
    pub fn settings_path(&self) -> PathBuf {
        self.path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(super::settings::settings_path)
    }

    /// Unit tests: read and write the settings at `path` instead of the
    /// user's.
    #[cfg(test)]
    pub fn use_settings_path(&self, path: PathBuf) {
        *self.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
    }
}
