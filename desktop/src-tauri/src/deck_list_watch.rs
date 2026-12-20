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
//! rows are read only when the file's length or modification time is not the
//! one last reconciled ([`DeckListPoll`]): the first poll reads, so a deck
//! added between the startup read and the first `stat` is applied, and a read
//! that failed is retried at the same stamp.
//!
//! # Rows, not bytes
//!
//! It compares the decks the app shows ([`RemoteEndpointSettings`]), not the
//! file, so the app's own saves (already put into force by the save) and the
//! CLI's stamps that no row carries (`last_connected`, `version`,
//! `upgraded_at`) change nothing. A deck list that cannot be read is logged
//! and never applied: an unreadable file must not empty the Dashboard.
//! Neither is a settings document that cannot be read: the whole-document
//! read ([`crate::settings::try_load_snapshot_at`]) fails rather than
//! answering with defaults, so a malformed `desktop.toml` never reaches the
//! window as if it were the user's settings, even when the deck list gained a
//! valid deck. The settings in force stay, and the next poll tries again.
//!
//! # Ordered with saves
//!
//! It takes the saves' order (`SettingsSaves::order`) before it reads the whole
//! settings document and compares again, so it applies after a save in flight
//! rather than beside it, and never applies a deck list a save just put into
//! force a second time. The document it sends carries a revision stamped under
//! that order ([`crate::dto::RevisedSettings`]), so a window that took a newer
//! save's reply first drops this one rather than rolling the save back.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tauri::{AppHandle, Emitter, Manager};

use crate::SettingsSaves;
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

/// A deck list's length and modification time, or `None` when it cannot be
/// read (a missing file included, which reads as no remote decks).
pub(crate) type Stamp = Option<(u64, Option<SystemTime>)>;

/// The file's [`Stamp`].
fn stamp(path: &Path) -> Stamp {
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

/// What one tick of the watch reads and does, so a test can drive
/// [`DeckListPoll::tick`] without an app (issue #2663 review, B3 and S1).
pub(crate) trait DeckListIo<'a> {
    /// The saves' order, held from the whole-document read to the publish.
    type Order;
    /// The deck list's [`Stamp`] now.
    async fn stat(&self) -> Stamp;
    /// The decks the deck list holds now.
    async fn load_rows(&self) -> Result<Vec<RemoteEndpointSettings>, String>;
    /// The decks in force now.
    fn in_force(&self) -> Vec<RemoteEndpointSettings>;
    /// Wait for a save in flight, and hold the order until the publish.
    async fn order(&'a self) -> Self::Order;
    /// The whole settings document on disk, deck list included, or why it
    /// could not be read ([`crate::settings::try_load_snapshot_at`]): never a
    /// document made up of defaults.
    async fn load_snapshot(&self) -> Result<DesktopSettings, String>;
    /// Put `settings` into force and tell the window, under `order`.
    async fn publish(&'a self, order: Self::Order, settings: DesktopSettings);
    /// Tell the window the decks in clusters changed, once they are in force.
    fn cluster_decks_changed(&self, update: &crate::cluster_decks::ClusterDecksUpdate);
}

/// PRD #2662 M9b review P3: the poll of `cluster-decks.toml`, beside the deck
/// list's. A deck `remote add --kubernetes` registered or `remote remove`
/// removed while the app is open is listed, or dropped, within a poll.
///
/// It keeps the stamp it last reconciled, as [`DeckListPoll`] does, and
/// reads the file only when that moved. A change is applied whole or not at
/// all (M9b recheck P2-2): the list the app holds, the settings put into force
/// again so the fleet and the selection see it, then the window told. When
/// any read fails, the cluster file's or the settings', nothing changes and
/// the stamp stays unacknowledged, so the next tick tries again, at the same
/// stamp too.
#[derive(Debug, Default)]
pub(crate) struct ClusterDecksPoll {
    acknowledged: Option<Stamp>,
}

impl ClusterDecksPoll {
    /// One poll of the file at `path`, applied through `io` when its decks
    /// differ from the ones the app lists ([`crate::cluster_decks::current`]).
    pub(crate) async fn tick<'a, I: DeckListIo<'a>>(&mut self, io: &'a I, path: &Path) -> Tick {
        let now = stamp(path);
        if self.acknowledged == Some(now) {
            return Tick::Unmoved;
        }
        let decks = match dot_agent_deck::cluster_link::registry::ClusterDecksFile::load(path) {
            Ok(file) => file.decks,
            Err(error) => {
                eprintln!(
                    "desktop decks: the list of decks in clusters could not be read, so it was not re-applied: {error}"
                );
                return Tick::Failed;
            }
        };
        if crate::cluster_decks::current() == decks {
            self.acknowledged = Some(now);
            return Tick::Unchanged;
        }
        // Ordered with saves, as the deck list's change is: the list changes,
        // and the settings are put into force against it, under one order.
        let order = io.order().await;
        let disk = match io.load_snapshot().await {
            Ok(disk) => disk,
            Err(error) => {
                eprintln!(
                    "desktop decks: the settings could not be read, so the decks in clusters were not re-applied: {error}"
                );
                return Tick::Failed;
            }
        };
        let update = crate::cluster_decks::set(decks);
        io.publish(order, disk).await;
        io.cluster_decks_changed(&update);
        self.acknowledged = Some(now);
        Tick::Published
    }
}

/// What a tick did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tick {
    /// The file's stamp is the one already reconciled: nothing was read.
    Unmoved,
    /// A read failed: nothing was published, the settings in force stay, and
    /// the next tick reads again, at the same stamp too.
    Failed,
    /// The decks on disk are the ones in force: nothing to publish.
    Unchanged,
    /// The disk's settings were put into force and sent to the window.
    Published,
}

/// The watch's state between ticks.
///
/// It starts **unacknowledged**: the first tick reads and reconciles against
/// the decks in force (the ones the app started with), so a deck added between
/// the startup read and the watch's first `stat` is applied even if the file
/// never changes again. A stamp is acknowledged only after a read that
/// succeeded and was reconciled, so a failed read is retried on the next tick
/// even when the file's length and time stay the same (a permission fixed).
#[derive(Debug, Default)]
pub(crate) struct DeckListPoll {
    acknowledged: Option<Stamp>,
}

impl DeckListPoll {
    /// One poll: stat, read the decks when the stamp is not yet reconciled,
    /// and, when they differ from the ones in force, take the saves' order,
    /// read the whole document strictly and publish it if its decks still
    /// differ. Any failed read publishes nothing and keeps the stamp
    /// unacknowledged.
    pub(crate) async fn tick<'a, I: DeckListIo<'a>>(&mut self, io: &'a I) -> Tick {
        let now = io.stat().await;
        if self.acknowledged == Some(now) {
            return Tick::Unmoved;
        }
        let rows = match io.load_rows().await {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!(
                    "desktop decks: the deck list could not be read, so it was not re-applied: {error}"
                );
                return Tick::Failed;
            }
        };
        if !deck_rows_changed(&io.in_force(), &rows) {
            self.acknowledged = Some(now);
            return Tick::Unchanged;
        }
        // Ordered with saves: wait for one in flight, then read the whole
        // document and compare again against what that save put into force.
        let order = io.order().await;
        let disk = match io.load_snapshot().await {
            Ok(disk) => disk,
            Err(error) => {
                eprintln!(
                    "desktop decks: the settings could not be read, so the deck list was not re-applied: {error}"
                );
                return Tick::Failed;
            }
        };
        self.acknowledged = Some(now);
        if !deck_rows_changed(&io.in_force(), &rows_of(&disk)) {
            return Tick::Unchanged;
        }
        io.publish(order, disk).await;
        Tick::Published
    }
}

/// The app's [`DeckListIo`]: the real files, the app's state, and the event.
struct AppDeckList {
    app: AppHandle,
    remotes: PathBuf,
    settings: PathBuf,
    started_with: Vec<RemoteEndpointSettings>,
}

impl<'a> DeckListIo<'a> for AppDeckList {
    type Order = tokio::sync::MutexGuard<'a, ()>;

    async fn stat(&self) -> Stamp {
        let path = self.remotes.clone();
        tauri::async_runtime::spawn_blocking(move || stamp(&path))
            .await
            .unwrap_or(None)
    }

    async fn load_rows(&self) -> Result<Vec<RemoteEndpointSettings>, String> {
        let path = self.remotes.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::decks::load_rows(&path).map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("the read did not complete: {error}"))?
    }

    fn in_force(&self) -> Vec<RemoteEndpointSettings> {
        in_force(&self.app.state::<DesktopState>(), &self.started_with)
    }

    async fn order(&'a self) -> Self::Order {
        self.app.state::<SettingsSaves>().inner().order.lock().await
    }

    async fn load_snapshot(&self) -> Result<DesktopSettings, String> {
        let (settings, remotes) = (self.settings.clone(), self.remotes.clone());
        tauri::async_runtime::spawn_blocking(move || {
            crate::settings::try_load_snapshot_at(&settings, &remotes)
        })
        .await
        .map_err(|error| format!("the read did not complete: {error}"))?
    }

    async fn publish(&'a self, order: Self::Order, settings: DesktopSettings) {
        // Issue #2663 (B1): stamped while the order is held, after the read,
        // so the window can tell this document from a save's either side of it.
        let disk = crate::dto::RevisedSettings::stamp(settings);
        let state = self.app.state::<DesktopState>();
        crate::put_settings_in_force(&self.app, &state, order, &disk.settings).await;
        let _ = self.app.emit(DECK_LIST_CHANGED_EVENT, &disk);
    }

    fn cluster_decks_changed(&self, update: &crate::cluster_decks::ClusterDecksUpdate) {
        let _ = self
            .app
            .emit(crate::cluster_decks::CLUSTER_DECKS_CHANGED_EVENT, update);
    }
}

/// Start [`run`] on a thread of its own, for the life of the app.
///
/// A thread that blocks on the app's runtime rather than a task spawned on
/// it: the tick is generic over [`DeckListIo`], whose `async fn`s the
/// compiler cannot prove `Send` for a guard borrowed from the app's state,
/// and a future that never leaves its thread need not be `Send`. The reads
/// and the publish still run on the runtime (`spawn_blocking`, the saves'
/// order), as before.
pub(crate) fn spawn(app: AppHandle, started_with: Vec<RemoteEndpointSettings>) {
    let started = std::thread::Builder::new()
        .name("deck-list-watch".into())
        .spawn(move || tauri::async_runtime::block_on(run(app, started_with)));
    if let Err(error) = started {
        eprintln!(
            "desktop decks: the deck list watch did not start, so decks changed outside the app appear after a restart: {error}"
        );
    }
}

/// Poll the deck list for the life of the app. `started_with` is the decks
/// the app loaded at startup; the first tick reconciles against them.
async fn run(app: AppHandle, started_with: Vec<RemoteEndpointSettings>) {
    let io = AppDeckList {
        app,
        remotes: crate::decks::remotes_path(),
        settings: crate::settings::settings_path(),
        started_with,
    };
    let clusters_path = dot_agent_deck::cluster_link::registry::path_beside(&io.remotes);
    let mut poll = DeckListPoll::default();
    // Starts unacknowledged, as the deck list's poll does: the first tick
    // reads and compares with the list the app loaded at startup.
    let mut clusters = ClusterDecksPoll::default();
    loop {
        poll.tick(&io).await;
        clusters.tick(&io, &clusters_path).await;
        tokio::time::sleep(DECK_LIST_POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{EndpointId, Selection};
    use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath, SshPort};
    use std::cell::RefCell;
    use std::collections::VecDeque;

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
    /// not a change; a recorded socket is; a deck list that cannot be read is
    /// an error, which the watch never applies (see the tick tests below).
    #[test]
    fn deck_rows_skip_stamps_and_unreadable_files_are_errors() {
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
            platform: None,
            windows_binary: None,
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
        let disk = crate::decks::load_rows(&path).unwrap();
        assert!(!deck_rows_changed(&in_force, &disk));

        entry.socket = Some("/run/user/1000/dot-agent-deck-attach.sock".into());
        save(&entry);
        let disk = crate::decks::load_rows(&path).unwrap();
        assert!(
            deck_rows_changed(&in_force, &disk),
            "a recorded socket is a change"
        );
        assert!(disk[0].socket.is_some());

        std::fs::write(&path, "this is [not toml").unwrap();
        assert!(
            crate::decks::load_rows(&path).is_err(),
            "the fixture must be unreadable"
        );
    }

    /// A scripted [`DeckListIo`]: each read takes the next scripted answer,
    /// and a publish puts its decks into force as the app's does.
    #[derive(Default)]
    struct Scripted {
        stamps: RefCell<VecDeque<Stamp>>,
        rows: RefCell<VecDeque<Result<Vec<RemoteEndpointSettings>, String>>>,
        snapshots: RefCell<VecDeque<Result<DesktopSettings, String>>>,
        in_force: RefCell<Vec<RemoteEndpointSettings>>,
        published: RefCell<Vec<DesktopSettings>>,
        cluster_events: RefCell<Vec<crate::cluster_decks::ClusterDecksUpdate>>,
    }

    impl Scripted {
        fn starting_with(in_force: Vec<RemoteEndpointSettings>) -> Self {
            let io = Self::default();
            *io.in_force.borrow_mut() = in_force;
            io
        }
        fn stat_then(&self, stamp: Stamp) -> &Self {
            self.stamps.borrow_mut().push_back(stamp);
            self
        }
        fn rows_then(&self, rows: Result<Vec<RemoteEndpointSettings>, &str>) -> &Self {
            self.rows
                .borrow_mut()
                .push_back(rows.map_err(str::to_string));
            self
        }
        fn snapshot_then(&self, snapshot: Result<DesktopSettings, &str>) -> &Self {
            self.snapshots
                .borrow_mut()
                .push_back(snapshot.map_err(str::to_string));
            self
        }
        fn published(&self) -> Vec<DesktopSettings> {
            self.published.borrow().clone()
        }
    }

    impl DeckListIo<'_> for Scripted {
        type Order = ();
        async fn stat(&self) -> Stamp {
            self.stamps
                .borrow_mut()
                .pop_front()
                .expect("a scripted stat")
        }
        async fn load_rows(&self) -> Result<Vec<RemoteEndpointSettings>, String> {
            self.rows
                .borrow_mut()
                .pop_front()
                .expect("a scripted deck read")
        }
        fn in_force(&self) -> Vec<RemoteEndpointSettings> {
            self.in_force.borrow().clone()
        }
        async fn order(&self) {}
        async fn load_snapshot(&self) -> Result<DesktopSettings, String> {
            self.snapshots
                .borrow_mut()
                .pop_front()
                .expect("a scripted settings read")
        }
        async fn publish(&self, (): (), settings: DesktopSettings) {
            *self.in_force.borrow_mut() = rows_of(&settings);
            self.published.borrow_mut().push(settings);
        }
        fn cluster_decks_changed(&self, update: &crate::cluster_decks::ClusterDecksUpdate) {
            self.cluster_events.borrow_mut().push(update.clone());
        }
    }

    fn settings_with(rows: Vec<RemoteEndpointSettings>) -> DesktopSettings {
        DesktopSettings {
            endpoints: Some(crate::settings::EndpointSettings {
                remote: rows,
                selection: Selection::Local,
            }),
            ..DesktopSettings::default()
        }
    }

    const AT: Stamp = Some((120, None));

    /// Issue #2663 review B3: the deck list gained a deck on the first read,
    /// and the whole-document read under the saves' order then fails. Nothing
    /// is published, the decks in force stay, and the next tick at the same
    /// stamp reads again and publishes once the read succeeds.
    #[tokio::test]
    async fn a_failed_settings_read_after_a_valid_deck_read_publishes_nothing() {
        let old = vec![row("box", "box.example")];
        let new = vec![row("box", "box.example"), row("vm", "vm.example")];
        let io = Scripted::starting_with(old.clone());
        io.stat_then(AT)
            .rows_then(Ok(new.clone()))
            .snapshot_then(Err("remotes.toml: permission denied"));
        let mut poll = DeckListPoll::default();
        assert_eq!(poll.tick(&io).await, Tick::Failed);
        assert!(io.published().is_empty(), "a failed read publishes nothing");
        assert_eq!(io.in_force(), old, "the decks in force stay");

        io.stat_then(AT)
            .rows_then(Ok(new.clone()))
            .snapshot_then(Ok(settings_with(new.clone())));
        assert_eq!(poll.tick(&io).await, Tick::Published);
        assert_eq!(io.published(), vec![settings_with(new)]);
    }

    /// Issue #2663 review B3: `desktop.toml` is malformed while `remotes.toml`
    /// gained a valid deck. The strict reader refuses the document instead of
    /// answering with defaults, so the tick publishes nothing; the startup
    /// load keeps answering with defaults and a problem for the window.
    #[tokio::test]
    async fn a_malformed_settings_document_with_a_new_deck_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("desktop.toml");
        let remotes = dir.path().join("remotes.toml");
        std::fs::write(
            &desktop,
            "[appearance
mode = ",
        )
        .unwrap();
        dot_agent_deck::remote::RemotesFile {
            remotes: vec![dot_agent_deck::remote::RemoteEntry {
                name: "vm".into(),
                kind: "ssh".into(),
                host: "dev@vm.example".into(),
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
                platform: None,
                windows_binary: None,
            }],
        }
        .save(&remotes)
        .unwrap();
        let rows = crate::decks::load_rows(&remotes).unwrap();
        assert_eq!(rows.len(), 1, "the new deck itself is valid");
        let strict = crate::settings::try_load_snapshot_at(&desktop, &remotes);
        assert!(
            strict.is_err(),
            "a malformed document is an error, not defaults: {strict:?}"
        );
        let startup = crate::settings::load_snapshot_at(&desktop, &remotes);
        assert!(
            startup.problem.is_some(),
            "the startup load still answers with a problem for the window"
        );

        let io = Scripted::starting_with(Vec::new());
        io.stat_then(AT)
            .rows_then(Ok(rows))
            .snapshot_then(strict.map_err(|_| "desktop.toml: malformed"));
        let mut poll = DeckListPoll::default();
        assert_eq!(poll.tick(&io).await, Tick::Failed);
        assert!(io.published().is_empty(), "defaults are never published");
        assert!(io.in_force().is_empty());
    }

    /// Issue #2663 review B3: an unreadable deck list is an error from the
    /// strict reader too, never an empty list of decks.
    #[test]
    fn the_strict_reader_keeps_a_deck_list_error() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("desktop.toml");
        let remotes = dir.path().join("remotes.toml");
        std::fs::write(&remotes, "this is [not toml").unwrap();
        assert!(crate::settings::try_load_snapshot_at(&desktop, &remotes).is_err());
        assert_eq!(
            crate::settings::load_snapshot_at(&desktop, &remotes)
                .settings
                .endpoints
                .map(|endpoints| endpoints.remote),
            None,
            "the startup load still answers with no decks"
        );
        std::fs::remove_file(&remotes).unwrap();
        assert_eq!(
            crate::settings::try_load_snapshot_at(&desktop, &remotes),
            Ok(DesktopSettings::default()),
            "missing files are an empty document and no decks"
        );
    }

    /// Issue #2663 review S1 (a): the deck list already differs from the decks
    /// the app started with when the watch begins, and its stamp never
    /// changes. The first tick reconciles and publishes; the next, at the
    /// same stamp, reads nothing.
    #[tokio::test]
    async fn the_first_tick_reconciles_against_the_decks_started_with() {
        let new = vec![row("vm", "vm.example")];
        let io = Scripted::starting_with(Vec::new());
        io.stat_then(AT)
            .rows_then(Ok(new.clone()))
            .snapshot_then(Ok(settings_with(new.clone())));
        let mut poll = DeckListPoll::default();
        assert_eq!(poll.tick(&io).await, Tick::Published);
        assert_eq!(io.published(), vec![settings_with(new)]);

        io.stat_then(AT);
        assert_eq!(poll.tick(&io).await, Tick::Unmoved);
        assert_eq!(io.published().len(), 1);
    }

    /// Issue #2663 review S1 (b): the stamp moves and the deck read fails;
    /// the next tick, at exactly the same stamp, reads again and publishes.
    #[tokio::test]
    async fn a_failed_deck_read_is_retried_at_the_same_stamp() {
        let old = vec![row("box", "box.example")];
        let new = vec![row("vm", "vm.example")];
        let io = Scripted::starting_with(old.clone());
        io.stat_then(AT).rows_then(Ok(old.clone()));
        let mut poll = DeckListPoll::default();
        assert_eq!(poll.tick(&io).await, Tick::Unchanged);

        let moved: Stamp = Some((140, None));
        io.stat_then(moved).rows_then(Err("permission denied"));
        assert_eq!(poll.tick(&io).await, Tick::Failed);
        assert!(io.published().is_empty());

        io.stat_then(moved)
            .rows_then(Ok(new.clone()))
            .snapshot_then(Ok(settings_with(new.clone())));
        assert_eq!(poll.tick(&io).await, Tick::Published);
        assert_eq!(io.published(), vec![settings_with(new)]);
    }

    fn cluster_deck(
        name: &str,
        id: &str,
    ) -> dot_agent_deck::cluster_link::registry::ClusterDeckEntry {
        dot_agent_deck::cluster_link::registry::ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: "kind-deck".into(),
            namespace: "decks".into(),
        }
    }

    /// Scenario: With the app open and a deck in a cluster chosen, an ssh deck is written into remotes.toml under an id that looks like that deck's: the app lists it, still has the cluster deck open, and lists that one as before. The other way round, with an ssh deck chosen, registering a cluster deck whose id looks like the ssh deck's leaves the ssh deck open.
    #[spec::spec("cluster/registry/014")]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn registry_014_a_deck_added_while_the_app_is_open_takes_no_other_decks_place() {
        use dot_agent_deck::daemon_client::Endpoint;
        let _held = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let team = cluster_deck("team", "abcdefgh");
        let mut twin = row("box", "box.example");
        twin.id = crate::settings::EndpointId::parse("cluster-abcdefgh").unwrap();
        twin.socket = Some(
            dot_agent_deck::remote_tunnel::RemoteSocketPath::parse("/run/user/1000/deck.sock")
                .unwrap(),
        );
        let choosing = |rows: Vec<RemoteEndpointSettings>, token: &str| DesktopSettings {
            endpoints: Some(crate::settings::EndpointSettings {
                remote: rows,
                selection: serde_json::from_value(serde_json::json!(token)).unwrap(),
            }),
            ..DesktopSettings::default()
        };
        let opened = |io: &Scripted| {
            let settings = io.published().last().cloned().expect("published");
            settings.endpoints.expect("decks").resolve()
        };

        let listed = crate::cluster_decks::set(vec![team.clone()]);
        let io = Scripted::starting_with(Vec::new());
        io.stat_then(Some((1, None)))
            .rows_then(Ok(vec![twin.clone()]))
            .snapshot_then(Ok(choosing(vec![twin.clone()], &listed.decks[0].id)));
        assert_eq!(DeckListPoll::default().tick(&io).await, Tick::Published);
        assert_eq!(opened(&io).endpoint, Endpoint::Cluster(team.clone()));
        assert_eq!(opened(&io).fallback, None);
        assert_eq!(crate::cluster_decks::listed().decks, listed.decks);

        crate::cluster_decks::set(Vec::new());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cluster-decks.toml");
        let mut file = dot_agent_deck::cluster_link::registry::ClusterDecksFile::default();
        file.decks.push(team);
        file.save(&path).unwrap();
        let io = Scripted::starting_with(vec![twin.clone()]);
        io.snapshot_then(Ok(choosing(vec![twin.clone()], twin.id.as_str())));
        assert_eq!(
            ClusterDecksPoll::default().tick(&io, &path).await,
            Tick::Published
        );
        assert_eq!(
            opened(&io).endpoint,
            Endpoint::Remote(twin.endpoint().expect("it has a socket"))
        );
        let told = io.cluster_events.borrow().last().cloned().expect("told");
        assert_eq!(told.decks, listed.decks);
        crate::cluster_decks::set(Vec::new());
    }

    /// Scenario: With the desktop app open, a deck in a cluster is registered from a terminal, then a second one, then the file is broken. The app's list of cluster decks picks up each registration within a poll, puts the settings into force again and tells the window, reads nothing while the file is unchanged, and keeps the last list it read while the file cannot be read.
    #[spec::spec("cluster/registry/004")]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn registry_004_the_app_lists_a_cluster_deck_registered_while_it_is_open() {
        use dot_agent_deck::cluster_link::registry::ClusterDecksFile;
        let _held = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        crate::cluster_decks::set(Vec::new());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cluster-decks.toml");
        let io = Scripted::starting_with(Vec::new());
        let mut poll = ClusterDecksPoll::default();
        assert_eq!(
            poll.tick(&io, &path).await,
            Tick::Unchanged,
            "no file is no cluster deck"
        );

        let mut file = ClusterDecksFile::default();
        file.decks.push(cluster_deck("team", "abcdefgh"));
        file.save(&path).unwrap();
        io.snapshot_then(Ok(settings_with(Vec::new())));
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(
            io.published().len(),
            1,
            "the settings were put into force again"
        );
        let events = io.cluster_events.borrow().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].decks[0].name, "team");
        assert_eq!(
            poll.tick(&io, &path).await,
            Tick::Unmoved,
            "an unchanged file is not read again"
        );

        file.decks.push(cluster_deck("other", "bcdefghi"));
        file.save(&path).unwrap();
        io.snapshot_then(Ok(settings_with(Vec::new())));
        // A save within the same second as the last can keep the stamp's time
        // but not its length.
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(crate::cluster_decks::current().len(), 2);

        std::fs::write(&path, "not toml [[").unwrap();
        assert_eq!(poll.tick(&io, &path).await, Tick::Failed);
        assert_eq!(
            crate::cluster_decks::current().len(),
            2,
            "a broken file keeps the list"
        );
        crate::cluster_decks::set(Vec::new());
    }

    /// Scenario: With the desktop app open, a deck in a cluster is registered from a terminal, and the window reads its settings before the next poll. The read answers the list in force, without the new deck, and changes nothing; the next poll then puts the deck into force with the settings and tells the window.
    #[spec::spec("cluster/registry/008")]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn registry_008_a_settings_read_does_not_apply_a_cluster_deck_the_poll_has_not() {
        use dot_agent_deck::cluster_link::registry::ClusterDecksFile;
        let _held = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        crate::cluster_decks::set(Vec::new());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cluster-decks.toml");
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var("DOT_AGENT_DECK_CLUSTER_DECKS", &path) };
        let io = Scripted::starting_with(Vec::new());
        let mut poll = ClusterDecksPoll::default();
        assert_eq!(poll.tick(&io, &path).await, Tick::Unchanged);

        let mut file = ClusterDecksFile::default();
        file.decks.push(cluster_deck("team", "abcdefgh"));
        file.save(&path).unwrap();
        let before = crate::cluster_decks::listed();
        let snapshot = crate::settings::load_snapshot_at(
            &dir.path().join("desktop.toml"),
            &dir.path().join("remotes.toml"),
        );
        assert!(
            snapshot.cluster_decks.is_empty(),
            "the read answers the list in force"
        );
        assert_eq!(snapshot.cluster_decks_revision, before.revision);
        assert!(
            crate::cluster_decks::current().is_empty(),
            "the read put nothing into force"
        );

        io.snapshot_then(Ok(settings_with(Vec::new())));
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(
            io.published().len(),
            1,
            "the settings were put into force again"
        );
        let events = io.cluster_events.borrow().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].decks[0].name, "team");
        assert!(events[0].revision > before.revision);
        crate::cluster_decks::set(Vec::new());
        unsafe { std::env::remove_var("DOT_AGENT_DECK_CLUSTER_DECKS") };
    }

    /// Scenario: With the desktop app open on a deck in a cluster, its registration is corrected from a terminal to another context, and later removed; each time the window reads its settings before the next poll. The read changes nothing, and each poll then puts the correction, and the removal, into force with the settings and tells the window.
    #[spec::spec("cluster/registry/010")]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn registry_010_a_settings_read_does_not_apply_a_correction_or_removal_the_poll_has_not()
    {
        use dot_agent_deck::cluster_link::registry::ClusterDecksFile;
        let _held = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cluster-decks.toml");
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var("DOT_AGENT_DECK_CLUSTER_DECKS", &path) };
        let read_settings = || {
            crate::settings::load_snapshot_at(
                &dir.path().join("desktop.toml"),
                &dir.path().join("remotes.toml"),
            )
        };
        let mut old = cluster_deck("team", "abcdefgh");
        old.context = "kind-old".into();
        crate::cluster_decks::set(vec![old.clone()]);
        let mut file = ClusterDecksFile::default();
        file.decks.push(old.clone());
        file.save(&path).unwrap();
        let io = Scripted::starting_with(Vec::new());
        let mut poll = ClusterDecksPoll::default();
        assert_eq!(poll.tick(&io, &path).await, Tick::Unchanged);
        let id = crate::cluster_decks::ClusterDeckId::of(&old);

        let mut corrected = old.clone();
        corrected.context = "kind-deck-corrected".into();
        file.decks = vec![corrected.clone()];
        file.save(&path).unwrap();
        assert_eq!(read_settings().cluster_decks[0].context, "kind-old");
        assert_eq!(crate::cluster_decks::current(), vec![old.clone()]);
        io.snapshot_then(Ok(settings_with(Vec::new())));
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(
            crate::cluster_decks::find(&id),
            Some(dot_agent_deck::daemon_client::Endpoint::Cluster(
                corrected.clone()
            ))
        );

        file.decks.clear();
        file.save(&path).unwrap();
        assert_eq!(read_settings().cluster_decks.len(), 1);
        assert_eq!(crate::cluster_decks::current(), vec![corrected]);
        io.snapshot_then(Ok(settings_with(Vec::new())));
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(crate::cluster_decks::find(&id), None);
        assert_eq!(
            io.published().len(),
            2,
            "each change put the settings into force"
        );
        let events = io.cluster_events.borrow().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].decks[0].context, "kind-deck-corrected");
        assert!(events[1].decks.is_empty());
        assert!(events[1].revision > events[0].revision);
        crate::cluster_decks::set(Vec::new());
        unsafe { std::env::remove_var("DOT_AGENT_DECK_CLUSTER_DECKS") };
    }

    /// Scenario: With the desktop app open and its settings file unreadable for a moment, a deck in a cluster is registered from a terminal. The app lists nothing new, puts nothing into force and tells the window nothing; once the settings file reads again, the next poll applies the registration whole, though the cluster file did not change again.
    #[spec::spec("cluster/registry/006")]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn registry_006_a_cluster_deck_change_the_settings_could_not_take_is_tried_again() {
        use dot_agent_deck::cluster_link::registry::ClusterDecksFile;
        let _held = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        crate::cluster_decks::set(Vec::new());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cluster-decks.toml");
        let mut file = ClusterDecksFile::default();
        file.decks.push(cluster_deck("team", "abcdefgh"));
        file.save(&path).unwrap();
        let io = Scripted::starting_with(Vec::new());
        let mut poll = ClusterDecksPoll::default();

        io.snapshot_then(Err("desktop.toml: expected `=`"));
        assert_eq!(poll.tick(&io, &path).await, Tick::Failed);
        assert!(crate::cluster_decks::current().is_empty(), "nothing listed");
        assert!(io.published().is_empty(), "nothing put into force");
        assert!(
            io.cluster_events.borrow().is_empty(),
            "the window told nothing"
        );

        io.snapshot_then(Ok(settings_with(Vec::new())));
        assert_eq!(poll.tick(&io, &path).await, Tick::Published);
        assert_eq!(crate::cluster_decks::current().len(), 1);
        assert_eq!(io.published().len(), 1);
        assert_eq!(io.cluster_events.borrow().len(), 1);
        assert_eq!(poll.tick(&io, &path).await, Tick::Unmoved);
        crate::cluster_decks::set(Vec::new());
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
