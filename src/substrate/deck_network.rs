//! PRD #2662 M5a (audit A11-2, A11-3, A12-3, review R12-2, R13-1,
//! R14-3): the order in which changes to the deck's network reach the
//! agents running in Substrate.
//!
//! A deck-wide allow ([`crate::daemon_protocol`]'s `AllowScope::Deck`)
//! saves the settings through [`DeckNetwork::save_allow`], one save at a
//! time. While a save is under way its settings are the deck change in
//! flight ([`DeckNetwork::in_flight`]), which a change asked of an agent is
//! checked against too, so no change takes the room the save checked for.
//! Each save is numbered with a revision and queued, under the same lock,
//! for every running agent's writer
//! ([`crate::agent_link::remote_pty::NetState`]), which supersedes an older
//! revision with a newer one. An agent placed from settings read before a
//! save, and published after the save listed the running agents, is caught
//! up once it is published ([`DeckNetwork::latest`]), and so is a running
//! agent a deck change missed.
//!
//! A change to the deck's network made any other way is numbered too (Qodo
//! 4896924950), so an older allow never grants again what the person took
//! out since: a settings change goes through [`DeckNetwork::edit`], which
//! queues it for the running agents as an allow does, and a file edited by
//! hand is noticed when a start or a restart reads it
//! ([`DeckNetwork::observe`]).
//!
//! Nothing here is held while an agent's policy is written: each agent's
//! writer writes on its own, and a deck allow bounds its wait for their
//! outcomes ([`DeckNetwork::reach_limit`]).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::settings::{NetworkSettings, SubstrateSettings};

/// How long an allow waits for an agent's policy to be written before it
/// answers without it: inside the shortest client wait for an allow (the
/// TUI's 30 seconds). The write stays queued for the agent's writer.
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
    /// Bumped once per change to the deck's network, after it is saved.
    revision: AtomicU64,
    /// The deck's newest network settings, with their revision: what the last
    /// allow or settings change saved, or what a start last read.
    latest: Mutex<Option<(u64, NetworkSettings)>>,
    /// Where the settings are read and written; the user's settings file
    /// unless a unit test pointed it elsewhere.
    path: Mutex<Option<PathBuf>>,
    /// Unit tests: a shorter [`REACH_LIMIT`].
    reach_limit: Mutex<Option<Duration>>,
    /// The settings a save under way checked, until it is published or
    /// refused.
    in_flight: Mutex<Option<NetworkSettings>>,
}

/// Clears [`DeckNetwork::in_flight`] when a save ends, however it ends.
struct Saving<'a>(&'a DeckNetwork);

impl Drop for Saving<'_> {
    fn drop(&mut self) {
        *self.0.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl std::fmt::Debug for DeckNetwork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckNetwork")
            .field("revision", &self.revision())
            .finish_non_exhaustive()
    }
}

impl DeckNetwork {
    /// Blocking: add `host` to the deck's network in the settings file. The
    /// settings that makes are the deck change in flight while `check` is
    /// asked about them (a refusal saves nothing) and while they are saved;
    /// once saved, they are numbered with a revision and handed to
    /// `publish`, under the same lock, which queues them for the running
    /// agents. Answers the revision, the settings saved and what `publish`
    /// answered.
    pub fn save_allow<R>(
        &self,
        host: &str,
        check: impl FnOnce(&NetworkSettings) -> Result<(), String>,
        publish: impl FnOnce(u64, &NetworkSettings) -> R,
    ) -> Result<(u64, SubstrateSettings, R), String> {
        let _save = self.saves.lock().unwrap_or_else(|e| e.into_inner());
        let _saving = Saving(self);
        let settings = super::settings::allow_at(&self.settings_path(), host, |candidate| {
            *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(candidate.network.clone());
            check(&candidate.network)
        })?;
        let revision = {
            let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            self.number(&mut latest, &settings.network)
        };
        let published = publish(revision, &settings.network);
        Ok((revision, settings, published))
    }

    /// Number `network` as the deck's newest, superseding what `latest` held.
    fn number(
        &self,
        latest: &mut Option<(u64, NetworkSettings)>,
        network: &NetworkSettings,
    ) -> u64 {
        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        *latest = Some((revision, network.clone()));
        revision
    }

    /// Blocking: apply a person's `edit` to the settings file. One to the
    /// deck's network is numbered and handed to `publish` under the save's
    /// lock, as a deck allow's is ([`Self::save_allow`]). One that allows a
    /// host the settings did not is asked of `check` first, and its refusal
    /// saves nothing (audit A18-3); one that only takes hosts out is always
    /// saved.
    pub fn edit(
        &self,
        edit: &super::settings::SubstrateSettingEdit,
        check: impl FnOnce(&NetworkSettings) -> Result<(), String>,
        publish: impl FnOnce(u64, &NetworkSettings),
    ) -> Result<(), String> {
        self.edit_many(std::slice::from_ref(edit), |_, _| Ok(()), check, publish)
    }

    /// PRD #2662 M5c fix round 6: [`Self::edit`] for several `edits`,
    /// written together or not at all, with `settled` also asked about the
    /// settings before and after them, under the save's lock, before
    /// anything is written; its refusal saves nothing.
    pub fn edit_many(
        &self,
        edits: &[super::settings::SubstrateSettingEdit],
        settled: impl FnOnce(
            &super::settings::SubstrateSettings,
            &super::settings::SubstrateSettings,
        ) -> Result<(), String>,
        check: impl FnOnce(&NetworkSettings) -> Result<(), String>,
        publish: impl FnOnce(u64, &NetworkSettings),
    ) -> Result<(), String> {
        let _save = self.saves.lock().unwrap_or_else(|e| e.into_inner());
        let _saving = Saving(self);
        let network = edits.iter().any(|edit| edit.key.starts_with("network."));
        let path = self.settings_path();
        let settings = super::settings::edit_many_at_checked(&path, edits, |before, after| {
            settled(before, after)?;
            let had = super::egress::deck_list(before);
            let adds = super::egress::deck_list(after)
                .iter()
                .any(|host| !super::egress::allowed_by(&had, host));
            if !network || !adds {
                return Ok(());
            }
            *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = Some(after.network.clone());
            check(&after.network)
        })?;
        if network {
            let revision = {
                let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
                self.number(&mut latest, &settings.network)
            };
            publish(revision, &settings.network);
        }
        Ok(())
    }

    /// A start or a restart read `network` from the settings file, having
    /// read the revision `read_at` before it. Settings other than the newest
    /// known, with no save since, were edited in the file: they are numbered
    /// as the newest, so the next catch-up brings the running agents these
    /// rather than what an earlier allow saved. Answers the revision `network`
    /// stands at.
    pub fn observe(&self, read_at: u64, network: &NetworkSettings) -> u64 {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        if self.revision() != read_at {
            return read_at;
        }
        match &*latest {
            Some((_, known)) if known == network => read_at,
            None => {
                *latest = Some((read_at, network.clone()));
                read_at
            }
            Some(_) => self.number(&mut latest, network),
        }
    }

    /// The settings a deck allow is saving, checked against the running
    /// agents and not queued for them yet.
    pub fn in_flight(&self) -> Option<NetworkSettings> {
        self.in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

    /// How many changes to the deck's network were numbered. A placement reads it before it
    /// reads the settings, so a revision older than this one when its agent
    /// is published means it may have read them before the last save.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// The deck's newest network settings, with their revision.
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
