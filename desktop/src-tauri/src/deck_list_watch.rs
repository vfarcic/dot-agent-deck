//! Issue #2663 (review A1): the open app picks up a deck list changed outside
//! it.
//!
//! The deck list (`remotes.toml`) is shared with the CLI, and the app read it
//! only at startup and after its own writes. So a deck that `remote add` or
//! the **Add a deck** agent registered, or a socket `remote test` recorded,
//! stayed invisible until the app restarted. This task polls the file and,
//! when its decks differ from the ones the app last put into force, puts the
//! disk's settings into force the way a save does (`put_settings_in_force` in
//! `lib.rs`) and tells the webview with [`DECK_LIST_CHANGED_EVENT`].
//!
//! # A poll, not a file watcher
//!
//! The file is replaced by rename (`deck_list::write_atomic`), so a watch
//! would have to be on its directory, which may not exist yet on a machine
//! that never had a remote. A `stat` every [`DECK_LIST_POLL`] handles every
//! one of those cases with the same code and needs no new dependency. The
//! rows are read only when the file's length or modification time moved.
//!
//! # Rows, not bytes
//!
//! It compares the decks the app shows ([`RemoteEndpointSettings`]), not the
//! file, so the app's own saves (already put into force by the save) and the
//! CLI's stamps that no row carries (`last_connected`, `version`,
//! `upgraded_at`) change nothing. A deck list that cannot be read is logged
//! and never applied: an unreadable file must not empty the Dashboard.
//!
//! # Ordered with saves
//!
//! It takes the saves' order (`VoiceState::saves`) before it reads the whole
//! settings document and compares again, so it applies after a save in flight
//! rather than beside it, and never applies a deck list a save just put into
//! force a second time.

use std::path::Path;
use std::time::{Duration, SystemTime};

use tauri::{AppHandle, Emitter, Manager};

use crate::VoiceState;
use crate::settings::{DesktopSettings, RemoteEndpointSettings};
use crate::terminal::DesktopState;

/// How often the deck list's `stat` is taken: a deck registered from a
/// terminal appears within about this long.
pub(crate) const DECK_LIST_POLL: Duration = Duration::from_secs(2);

/// The event the webview's settings hook applies; its payload is the settings
/// document now in force, the shape `desktop_set_settings` answers with.
pub(crate) const DECK_LIST_CHANGED_EVENT: &str = "desktop://deck-list-changed";

/// The remote decks a settings document holds.
pub(crate) fn rows_of(settings: &DesktopSettings) -> Vec<RemoteEndpointSettings> {
    settings
        .endpoints
        .as_ref()
        .map(|endpoints| endpoints.remote.clone())
        .unwrap_or_default()
}

/// Whether the decks on disk differ from the ones in force: a deck added or
/// removed, or one whose address, name, key, jump host or socket changed.
/// Order is not a difference, since the app shows decks by id.
pub(crate) fn deck_rows_changed(
    in_force: &[RemoteEndpointSettings],
    disk: &[RemoteEndpointSettings],
) -> bool {
    in_force.len() != disk.len() || !disk.iter().all(|row| in_force.contains(row))
}

/// The decks to put into force from a read of the deck list: `None` when the
/// read failed (logged, never applied) or when nothing the app shows changed.
pub(crate) fn rows_to_apply(
    in_force: &[RemoteEndpointSettings],
    disk: Result<Vec<RemoteEndpointSettings>, String>,
) -> Option<Vec<RemoteEndpointSettings>> {
    match disk {
        Ok(rows) => deck_rows_changed(in_force, &rows).then_some(rows),
        Err(error) => {
            eprintln!(
                "desktop decks: the deck list could not be read, so it was not re-applied: {error}"
            );
            None
        }
    }
}

/// The file's length and modification time, or `None` when it cannot be
/// read (a missing file included, which reads as no remote decks).
fn stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}

/// The decks the app put into force last: the newest settings a save (or this
/// watch) published, or the ones it started with.
fn in_force(
    state: &DesktopState,
    started_with: &[RemoteEndpointSettings],
) -> Vec<RemoteEndpointSettings> {
    state
        .saved_selections
        .newer_than(0)
        .map(|(_, settings)| rows_of(&settings))
        .unwrap_or_else(|| started_with.to_vec())
}

/// Poll the deck list for the life of the app. `started_with` is the decks
/// the app loaded at startup.
pub(crate) async fn run(app: AppHandle, started_with: Vec<RemoteEndpointSettings>) {
    let path = crate::decks::remotes_path();
    let mut last_stamp = {
        let path = path.clone();
        tauri::async_runtime::spawn_blocking(move || stamp(&path))
            .await
            .ok()
            .flatten()
    };
    loop {
        tokio::time::sleep(DECK_LIST_POLL).await;
        let now = {
            let path = path.clone();
            match tauri::async_runtime::spawn_blocking(move || stamp(&path)).await {
                Ok(now) => now,
                Err(_) => continue,
            }
        };
        if now == last_stamp {
            continue;
        }
        last_stamp = now;

        let disk = {
            let path = path.clone();
            match tauri::async_runtime::spawn_blocking(move || {
                crate::decks::load_rows(&path).map_err(|error| error.to_string())
            })
            .await
            {
                Ok(disk) => disk,
                Err(_) => continue,
            }
        };
        let state = app.state::<DesktopState>();
        let voice_state = app.state::<VoiceState>();
        if rows_to_apply(&in_force(&state, &started_with), disk).is_none() {
            continue;
        }

        // Ordered with saves: wait for one in flight, then read the whole
        // document and compare again against what that save put into force.
        let order = voice_state.saves.lock().await;
        let Some(disk) = crate::load_disk_settings().await else {
            continue;
        };
        if !deck_rows_changed(&in_force(&state, &started_with), &rows_of(&disk)) {
            continue;
        }
        crate::put_settings_in_force(&app, &state, &voice_state, order, &disk).await;
        let _ = app.emit(DECK_LIST_CHANGED_EVENT, &disk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{EndpointId, Selection};
    use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath, SshPort};

    fn row(id: &str, host: &str) -> RemoteEndpointSettings {
        RemoteEndpointSettings {
            host: Hostname::parse(host).unwrap(),
            id: EndpointId::parse(id).unwrap(),
            identity: None,
            jump: None,
            name: None,
            name_digest: None,
            port: SshPort::parse(22).unwrap(),
            socket: None,
            user: None,
        }
    }

    /// Issue #2663: a deck registered outside the app is a change; the same
    /// decks in another order, or the app's own save read back, are not; a
    /// socket recorded by `remote test` and a removed deck are.
    #[test]
    fn deck_rows_changed_sees_what_the_app_shows_and_nothing_else() {
        let published = vec![row("box", "box.example"), row("vm", "vm.example")];
        assert!(!deck_rows_changed(&published, &published.clone()));
        let reordered = vec![published[1].clone(), published[0].clone()];
        assert!(!deck_rows_changed(&published, &reordered));

        let mut added = published.clone();
        added.push(row("mac", "mac.example"));
        assert!(deck_rows_changed(&published, &added));
        assert!(deck_rows_changed(&published, &published[..1]));

        let mut with_socket = published.clone();
        with_socket[0].socket =
            Some(RemoteSocketPath::parse("/run/user/1000/dot-agent-deck-attach.sock").unwrap());
        assert!(deck_rows_changed(&published, &with_socket));
    }

    /// Issue #2663: the CLI's stamps that no row carries (`last_connected`,
    /// `version`, `upgraded_at`) change the file and not the decks, so they are
    /// not applied; a deck list that cannot be read is never applied.
    #[test]
    fn rows_to_apply_skips_stamps_and_unreadable_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.toml");
        let mut entry = dot_agent_deck::remote::RemoteEntry {
            name: "box".into(),
            kind: "ssh".into(),
            host: "dev@box.example".into(),
            port: 22,
            key: None,
            version: "0.50.0".into(),
            added_at: "2026-12-05T00:00:00Z".into(),
            upgraded_at: None,
            last_connected: None,
            install: None,
            binary: None,
            id: None,
            user: None,
            jump_host: None,
            socket: None,
        };
        let save = |entry: &dot_agent_deck::remote::RemoteEntry| {
            dot_agent_deck::remote::RemotesFile {
                remotes: vec![entry.clone()],
            }
            .save(&path)
            .unwrap()
        };
        save(&entry);
        let in_force = crate::decks::load_rows(&path).unwrap();
        assert_eq!(in_force.len(), 1);

        entry.last_connected = Some("2026-12-05T01:00:00Z".into());
        entry.version = "0.51.0".into();
        entry.upgraded_at = Some("2026-12-05T01:00:00Z".into());
        save(&entry);
        let disk = crate::decks::load_rows(&path).map_err(|error| error.to_string());
        assert_eq!(rows_to_apply(&in_force, disk), None);

        entry.socket = Some("/run/user/1000/dot-agent-deck-attach.sock".into());
        save(&entry);
        let disk = crate::decks::load_rows(&path).map_err(|error| error.to_string());
        let applied = rows_to_apply(&in_force, disk).expect("a recorded socket is applied");
        assert!(applied[0].socket.is_some());

        std::fs::write(&path, "this is [not toml").unwrap();
        let disk = crate::decks::load_rows(&path).map_err(|error| error.to_string());
        assert!(disk.is_err(), "the fixture must be unreadable");
        assert_eq!(
            rows_to_apply(&[], disk),
            None,
            "an unreadable file is never applied"
        );
    }

    /// The decks a document holds, and none for a document without endpoints.
    #[test]
    fn rows_of_reads_the_documents_remote_decks() {
        let mut settings = DesktopSettings::default();
        assert!(rows_of(&settings).is_empty());
        settings.endpoints = Some(crate::settings::EndpointSettings {
            remote: vec![row("box", "box.example")],
            selection: Selection::Local,
        });
        assert_eq!(rows_of(&settings), vec![row("box", "box.example")]);
    }
}
