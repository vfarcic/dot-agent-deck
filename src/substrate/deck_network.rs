//! PRD #2662 M5a (audit A11-2, A11-3, A12-3, review R12-2, R13-1): the
//! order in which changes to the deck's network reach the agents running in
//! Substrate.
//!
//! A deck-wide allow ([`crate::daemon_protocol`]'s `AllowScope::Deck`)
//! saves the settings through [`DeckNetwork::save_allow`], which numbers
//! each save, in the order the saves were made, with a revision. Each agent
//! keeps the revision whose settings are in force
//! ([`crate::agent_link::remote_pty::NetState`]) and drops a write of an
//! older one, so:
//!
//! * two deck allows reach every agent in the order their settings were
//!   saved, and an older snapshot never overwrites a newer one;
//! * the preflight of a deck allow reserves, on each running agent, the room
//!   it checked, so no other write takes it before the deck's write lands;
//! * an agent placed from settings read before a save, and published after
//!   the allow listed the running agents, is caught up once it is published
//!   ([`DeckNetwork::revision`] says whether it read them before the save),
//!   and so is a running agent a deck change missed.
//!
//! Nothing here is held while an agent's policy is written: a slow or
//! starting agent holds up only its own writes, and each caller bounds its
//! wait for them ([`DeckNetwork::reach_limit`]).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::settings::{NetworkSettings, SubstrateSettings};

/// How long an allow waits for an agent's policy to be written before it
/// answers without it: inside the shortest client wait for an allow (the
/// TUI's 30 seconds). The write goes on; one that fails is shown on the
/// agent's card.
pub const REACH_LIMIT: Duration = Duration::from_secs(20);

/// How long a deck allow waits for its settings to be saved and written to
/// the agents before it answers: inside the TUI's 30 seconds too.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(25);

/// The deck network's ordering (see the module docs). One per daemon, held
/// by its agent registry.
#[derive(Default)]
pub struct DeckNetwork {
    /// One deck allow's save at a time, from reading the settings to
    /// numbering the save.
    saves: Mutex<()>,
    /// Bumped once per saved deck allow, after the save.
    revision: AtomicU64,
    /// The network settings the last deck allow saved, with its revision.
    latest: Mutex<Option<(u64, NetworkSettings)>>,
    /// Where the settings are read and written; the user's settings file
    /// unless a unit test pointed it elsewhere.
    path: Mutex<Option<PathBuf>>,
    /// Unit tests: a shorter [`REACH_LIMIT`].
    reach_limit: Mutex<Option<Duration>>,
}

impl std::fmt::Debug for DeckNetwork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckNetwork")
            .field("revision", &self.revision())
            .finish_non_exhaustive()
    }
}

impl DeckNetwork {
    /// Blocking: add `host` to the deck's network in the settings file, with
    /// `check` asked about the settings that makes before they are written
    /// (a refusal saves nothing). Answers the revision the save was given,
    /// numbered under the same lock as the save, and the settings saved.
    pub fn save_allow(
        &self,
        host: &str,
        check: impl FnOnce(&SubstrateSettings) -> Result<(), String>,
    ) -> Result<(u64, SubstrateSettings), String> {
        let _save = self.saves.lock().unwrap_or_else(|e| e.into_inner());
        let settings = super::settings::allow_at(&self.settings_path(), host, check)?;
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        *latest = Some((revision, settings.network.clone()));
        Ok((revision, settings))
    }

    /// How long an allow waits for one agent's policy write
    /// ([`REACH_LIMIT`]).
    pub fn reach_limit(&self) -> Duration {
        self.reach_limit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(REACH_LIMIT)
    }

    /// Unit tests: wait `limit` for an agent's policy write.
    #[cfg(test)]
    pub fn use_reach_limit(&self, limit: Duration) {
        *self.reach_limit.lock().unwrap_or_else(|e| e.into_inner()) = Some(limit);
    }

    /// How many deck allows were saved. A placement reads it before it
    /// reads the settings, so a revision older than this one when its agent
    /// is published means it may have read them before the last save.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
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
