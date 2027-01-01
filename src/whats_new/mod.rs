//! What's new after an upgrade (PRD #2905): the entries every client shows,
//! which of them are due, and the one record of what this machine has seen.
//!
//! Three surfaces read this module: `dot-agent-deck whats-new`, the TUI's
//! hint and list, and the desktop app's dialog (the desktop crate links this
//! library). None of them asks a daemon: the entries are embedded in the
//! build from `whats-new.toml` ([`entries`]), and the seen-state is a file in
//! the user's config directory ([`WhatsNewState`]).
//!
//! **One record per machine, shared by the TUI and the desktop app**, like the
//! star reminder's (`config::StarPromptState`). Whichever client first runs a
//! new version shows its list, and dismissing it in either keeps it dismissed
//! in both until the next upgrade. A client older than the record shows
//! nothing and never moves the record back. A development build that does not
//! know its version ([`running_version`] is `None`) neither shows nor records
//! anything. `dot-agent-deck whats-new` only reads the record.

mod ask;
pub mod entries;

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

pub use ask::{
    ASK_AGENT_NAME, ASK_INTRO, ASK_NO_FOLDER, ASK_NOT_IN_A_CLUSTER, ask_command, ask_dir,
    ask_seed_for_notes,
};
pub use entries::{
    ENTRIES_PATH, EntriesError, EntriesFile, Entry, EntryKind, Release, ReleaseVersion, UNRELEASED,
};

/// The file the seen-state lives in, inside the config directory.
pub const STATE_FILE_NAME: &str = "whats-new-state.json";

/// Names the seen-state file instead of [`STATE_FILE_NAME`] in the config
/// directory (tests, and anyone who keeps it elsewhere).
pub const STATE_ENV: &str = "DOT_AGENT_DECK_WHATS_NEW_STATE";

/// Under the `e2e` feature only: the version the What's new logic treats as
/// running, so an L2 test can drive the real binary as any release.
pub const TEST_VERSION_ENV: &str = "DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION";

/// Under the `e2e` feature only: a path to an entries file read instead of the
/// embedded one, so an L2 test can assert exact lines that the release step
/// will never move.
pub const TEST_ENTRIES_ENV: &str = "DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES";

/// The entries file as it was at build time.
const EMBEDDED_TEXT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/whats-new.toml"));

/// The embedded entries. `build.rs` parsed the same text and checked its pages
/// against `docs/published.toml`, so a file that fails here failed the build.
static EMBEDDED: LazyLock<EntriesFile> = LazyLock::new(|| {
    entries::parse(EMBEDDED_TEXT).unwrap_or_else(|e| panic!("embedded {e} (build.rs checked it)"))
});

/// The entries embedded in this build.
pub fn embedded_entries() -> &'static EntriesFile {
    &EMBEDDED
}

/// The entries the clients show: the embedded ones, or under the `e2e`
/// feature the file [`TEST_ENTRIES_ENV`] names. The error is only possible
/// for that test file.
pub fn entries() -> Result<EntriesFile, String> {
    #[cfg(feature = "e2e")]
    if let Ok(path) = std::env::var(TEST_ENTRIES_ENV)
        && !path.is_empty()
    {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read the What's new entries at {path}: {e}"))?;
        return entries::parse(&text).map_err(|e| e.to_string());
    }
    Ok(embedded_entries().clone())
}

/// The version What's new treats as running: this build's own, or `None` for
/// a build that does not know it (`version::own_version_known`). Under the
/// `e2e` feature, [`TEST_VERSION_ENV`] replaces it (an unparsable value reads
/// as unknown).
pub fn running_version() -> Option<semver::Version> {
    #[cfg(feature = "e2e")]
    if let Ok(version) = std::env::var(TEST_VERSION_ENV)
        && !version.is_empty()
    {
        return parse_version(&version);
    }
    let own = env!("DAD_VERSION");
    if crate::version::is_unknown_version(own) {
        return None;
    }
    parse_version(own)
}

/// A version as a client compares it: SemVer with or without a leading `v`,
/// build metadata dropped (it plays no part in which release is newer).
pub fn parse_version(text: &str) -> Option<semver::Version> {
    let text = text.trim();
    let mut version = semver::Version::parse(text.strip_prefix('v').unwrap_or(text)).ok()?;
    version.build = semver::BuildMetadata::EMPTY;
    Some(version)
}

fn newer(a: &semver::Version, b: &semver::Version) -> bool {
    a.cmp_precedence(b) == Ordering::Greater
}

/// One release's entries in the list, as the clients group them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotes {
    /// The release. Entries written under `unreleased` are shown under the
    /// running version.
    pub version: semver::Version,
    /// In file order, `unreleased` entries first.
    pub entries: Vec<Entry>,
}

/// The heading over a release's removals, in both clients and the CLI. The
/// desktop's dialog has its own copy of this and of
/// [`NEW_AND_CHANGED_HEADING`], which a desktop-crate test reads it for.
pub const REMOVED_HEADING: &str = "Removed";

/// The heading over a release's new and changed entries. It is shown whether
/// or not the release has removals too, so a release reads the same either way.
pub const NEW_AND_CHANGED_HEADING: &str = "New and changed";

impl ReleaseNotes {
    /// The new and changed entries, in file order.
    pub fn new_and_changed(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| !e.is_removal())
    }

    /// The removals, in file order.
    pub fn removals(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.is_removal())
    }

    /// The release as the list shows it: its removals first, because they are
    /// rare and probably matter most, then its new and changed entries, each
    /// group under its heading. A group with no entries is left out. The TUI,
    /// the CLI and Ask your agent's seed all take their order from here; the
    /// desktop's dialog groups the same way in its own code.
    pub fn sections(&self) -> Vec<(&'static str, Vec<&Entry>)> {
        let mut sections = vec![
            (REMOVED_HEADING, self.removals().collect::<Vec<_>>()),
            (NEW_AND_CHANGED_HEADING, self.new_and_changed().collect()),
        ];
        sections.retain(|(_, entries)| !entries.is_empty());
        sections
    }

    /// The release's entries in the order the list shows them ([`Self::sections`]).
    pub fn in_list_order(&self) -> impl Iterator<Item = &Entry> {
        self.sections().into_iter().flat_map(|(_, entries)| entries)
    }
}

/// Which releases a list covers, up to and including the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Since {
    /// Every release after this version (exclusive).
    After(semver::Version),
    /// The running version's own entries only: an upgrade whose previous
    /// version is not known.
    RunningOnly,
    /// Every release in the file.
    Beginning,
}

impl Since {
    /// The range's name in `dot-agent-deck whats-new --json`'s `range`:
    /// `since` (after a version), `running` (the running version only) or
    /// `all` (every release).
    pub fn range_name(&self) -> &'static str {
        match self {
            Since::After(_) => "since",
            Since::RunningOnly => "running",
            Since::Beginning => "all",
        }
    }
}

/// The label of the list's button that closes it, in both clients. Closing
/// the list, however it was opened, marks it seen through the running
/// version ([`WhatsNewState::dismiss`]), so the button says so.
pub const DISMISS_LABEL: &str = "Dismiss";

/// What an empty list of every release says ([`empty_message`] for
/// [`Since::Beginning`]): the CLI's `--all` when the file has no entries.
pub const NO_ENTRIES_YET: &str = "No What's new entries yet.";

/// The one line a list with nothing in its range shows, the same in the CLI,
/// the TUI and the desktop app: `Nothing new since v<from>.` for a range after
/// a version, `Nothing new in v<running>.` for the running version only, and
/// [`NO_ENTRIES_YET`] for every release.
pub fn empty_message(since: &Since, running: &semver::Version) -> String {
    match since {
        Since::After(from) => format!("Nothing new since v{from}."),
        Since::RunningOnly => format!("Nothing new in v{running}."),
        Since::Beginning => NO_ENTRIES_YET.to_string(),
    }
}

/// The entries of the releases `since` covers, up to and including `running`,
/// grouped by release, newest first. Entries written under `unreleased`
/// belong to `running`. Empty when nothing in range has entries.
pub fn select(file: &EntriesFile, since: &Since, running: &semver::Version) -> Vec<ReleaseNotes> {
    let in_range = |version: &semver::Version| {
        if newer(version, running) {
            return false;
        }
        match since {
            Since::After(from) => newer(version, from),
            Since::RunningOnly => version.cmp_precedence(running) == Ordering::Equal,
            Since::Beginning => true,
        }
    };
    let mut notes: Vec<ReleaseNotes> = Vec::new();
    for release in &file.releases {
        let version = match &release.version {
            ReleaseVersion::Unreleased => running.clone(),
            ReleaseVersion::Released(version) => version.clone(),
        };
        if !in_range(&version) {
            continue;
        }
        match notes
            .iter_mut()
            .find(|n| n.version.cmp_precedence(&version) == Ordering::Equal)
        {
            Some(existing) => existing.entries.extend(release.entries.iter().cloned()),
            None => notes.push(ReleaseNotes {
                version,
                entries: release.entries.clone(),
            }),
        }
    }
    notes.sort_by(|a, b| b.version.cmp_precedence(&a.version));
    notes
}

/// Where the seen-state lives: [`STATE_FILE_NAME`] in the config directory, or
/// the file [`STATE_ENV`] names.
pub fn state_path() -> PathBuf {
    if let Ok(path) = std::env::var(STATE_ENV)
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    crate::config::config_dir().join(STATE_FILE_NAME)
}

/// The signs that some earlier version of the deck ran on this machine, read
/// when there is no seen-state yet (a version from before What's new, or a
/// first install).
///
/// - the star reminder's state (`config::star_prompt_path`) with at least one
///   launch counted: every TUI and desktop launch since PRD #37 / #2174 counts
///   one, so this is the strong sign. A client must observe its launch
///   ([`launch`]) **before** it counts that launch for the star reminder, or a
///   first install would read as an upgrade;
/// - the desktop app's settings, `desktop.toml` in the config directory;
/// - the TUI's saved session, `session.toml` in the config directory (or the
///   file `DOT_AGENT_DECK_SESSION` names).
pub fn earlier_version_ran() -> bool {
    earlier_version_ran_from(
        crate::config::star_prompt_launch_count(&crate::config::star_prompt_path()),
        &[
            crate::config::config_dir().join("desktop.toml"),
            crate::config::session_path(),
        ],
    )
}

/// [`earlier_version_ran`] on its inputs: the star reminder's launch count
/// (`None` when it has no readable file) and the files whose existence counts.
pub fn earlier_version_ran_from(star_launches: Option<u64>, files: &[PathBuf]) -> bool {
    star_launches.is_some_and(|n| n > 0) || files.iter().any(|f| f.exists())
}

/// The record of what this machine has seen, shared by the TUI and the
/// desktop app (one file, [`state_path`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WhatsNewState {
    /// The newest version a client has run on this machine.
    last_run: Option<String>,
    /// The version run before `last_run`: where the default range starts
    /// once the running version is the last run ([`Self::default_since`]).
    previous: Option<String>,
    /// The version through which the list has been dismissed.
    seen_through: Option<String>,
    /// The first version whose list is still outstanding when no earlier
    /// version is known: the running version of an upgrade from a version
    /// before What's new. Its entries stay due, with every later release's,
    /// until a list is dismissed at or after it; [`Self::previous`] cannot
    /// carry them, because it moves on with the next upgrade. Older builds
    /// ignore the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    unseen_from: Option<String>,
    /// The file this state is read from and saved to. Not serialised.
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// What the file at a path holds: a state, or nothing usable (missing,
/// unreadable or corrupt, which all read as no record).
enum Read {
    State(WhatsNewState),
    Nothing,
}

/// The most of the state file a client reads. The record is three version
/// strings, well under a KiB; a file larger than this is not one, and reads
/// as no record without being read whole.
const MAX_STATE_BYTES: u64 = 4 * 1024;

fn read_state(path: &Path) -> Read {
    read_capped(path, MAX_STATE_BYTES)
        .and_then(|text| serde_json::from_str::<WhatsNewState>(&text).ok())
        .map_or(Read::Nothing, Read::State)
}

/// The file's text, or `None` when it is missing, unreadable, not UTF-8,
/// longer than `max` bytes or not a regular file (opening a FIFO
/// nothing writes to would block the client's start). Reads at most one byte
/// past the cap. The startup notice's record is read with it too.
pub(crate) fn read_capped(path: &Path, max: u64) -> Option<String> {
    use std::io::Read as _;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// How long a client waits for the other one's lock on a shared record.
pub(crate) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Write a client's shared record to `path`, atomically (a sibling file
/// renamed over it, the star reminder's `write_config_atomically`). `what`
/// names the record in the error. Refused when something other than a regular
/// file is there: the writer opens what it replaces, which on a FIFO nothing
/// reads would block.
pub(crate) fn write_state(path: &Path, what: &str, text: &str) -> Result<(), String> {
    let failed = |why: String| format!("Failed to write the {what} at {}: {why}", path.display());
    if std::fs::metadata(path).is_ok_and(|there| !there.is_file()) {
        return Err(failed("it is not a regular file".into()));
    }
    crate::config::write_config_atomically(path, text.as_bytes()).map_err(|e| failed(e.to_string()))
}

impl WhatsNewState {
    /// The state at [`state_path`].
    pub fn load() -> Self {
        Self::load_from(state_path())
    }

    /// The state at `path`: no record when the file is missing, and also when
    /// it is corrupt or cannot be read (never an error: a broken file must not
    /// stop a client starting, and the next save replaces it). Quiet, because
    /// the TUI may already own the terminal.
    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut state = match read_state(&path) {
            Read::State(state) => state.normalised(),
            Read::Nothing => Self::default(),
        };
        state.path = Some(path);
        state
    }

    /// Drop any field that is not a version, so a hand-edited or partial file
    /// reads as less of a record rather than a wrong one.
    fn normalised(mut self) -> Self {
        let keep = |v: Option<String>| v.filter(|v| parse_version(v).is_some());
        self.last_run = keep(self.last_run);
        self.previous = keep(self.previous);
        self.seen_through = keep(self.seen_through);
        self.unseen_from = keep(self.unseen_from);
        self
    }

    fn path(&self) -> PathBuf {
        self.path.clone().unwrap_or_else(state_path)
    }

    /// The newest version a client has run here, if any.
    pub fn last_run(&self) -> Option<semver::Version> {
        self.last_run.as_deref().and_then(parse_version)
    }

    /// The version run before [`Self::last_run`], if known.
    pub fn previous(&self) -> Option<semver::Version> {
        self.previous.as_deref().and_then(parse_version)
    }

    /// The version through which the list was dismissed, if ever.
    pub fn seen_through(&self) -> Option<semver::Version> {
        self.seen_through.as_deref().and_then(parse_version)
    }

    /// The first version whose list is outstanding with no earlier version
    /// known, if any ([`Self::due`]).
    pub fn unseen_from(&self) -> Option<semver::Version> {
        self.unseen_from.as_deref().and_then(parse_version)
    }

    /// Whether there is any record at all.
    pub fn has_record(&self) -> bool {
        self.last_run.is_some()
    }

    /// Record that `running` started, on the state in memory only:
    /// - no record and `earlier_version_ran`: an upgrade from a version
    ///   before What's new; `running` becomes the last run, nothing is seen,
    ///   and `running`'s list is outstanding until it is dismissed;
    /// - no record otherwise: a first install; `running` is the last run and
    ///   already seen, so nothing is shown;
    /// - `running` newer than the last run: the last run becomes the previous
    ///   one and `running` the last run;
    /// - the same or an older version: nothing changes.
    pub fn observe(&mut self, running: &semver::Version, earlier_version_ran: bool) {
        match self.last_run() {
            None => {
                self.last_run = Some(running.to_string());
                self.previous = None;
                (self.seen_through, self.unseen_from) = if earlier_version_ran {
                    (None, Some(running.to_string()))
                } else {
                    (Some(running.to_string()), None)
                };
            }
            Some(last) if newer(running, &last) => {
                self.previous = Some(last.to_string());
                self.last_run = Some(running.to_string());
            }
            Some(_) => {}
        }
    }

    /// Where the list due at `running` starts:
    /// - from [`Self::unseen_from`] on, when a list outstanding there was never
    ///   dismissed: the running version only when that is the running
    ///   version, else after the newest release in `file` older than it (every
    ///   release when there is none), so the entries an upgrade from a version
    ///   before What's new showed are not dropped by the next upgrade;
    /// - else after the version last dismissed, else after the previous
    ///   version, else the running version only.
    pub fn due_since(&self, running: &semver::Version, file: &EntriesFile) -> Since {
        if let Some(unseen) = self.outstanding_from() {
            if !newer(running, &unseen) {
                return Since::RunningOnly;
            }
            return file
                .releases
                .iter()
                .filter_map(|release| match &release.version {
                    ReleaseVersion::Released(version) if newer(&unseen, version) => {
                        Some(version.clone())
                    }
                    _ => None,
                })
                .max_by(|a, b| a.cmp_precedence(b))
                .map_or(Since::Beginning, Since::After);
        }
        match self.seen_through().or_else(|| self.previous()) {
            Some(from) => Since::After(from),
            None => Since::RunningOnly,
        }
    }

    /// [`Self::unseen_from`] while no list has been dismissed at or after it.
    fn outstanding_from(&self) -> Option<semver::Version> {
        let unseen = self.unseen_from()?;
        match self.seen_through() {
            Some(seen) if !newer(&unseen, &seen) => None,
            _ => Some(unseen),
        }
    }

    /// The default range of a list opened on demand at `running`
    /// (`dot-agent-deck whats-new` with no flag, the TUI's `W`, the desktop's
    /// Show what's new): what changed since the version run before this one.
    ///
    /// When `running` is newer than the record's last run, that last run is
    /// the version before this one: the CLI records nothing, so right after
    /// an upgrade it runs ahead of the record. Otherwise the record's previous
    /// version, else the running version only.
    pub fn default_since(&self, running: &semver::Version) -> Since {
        if let Some(last) = self.last_run()
            && newer(running, &last)
        {
            return Since::After(last);
        }
        match self.previous() {
            Some(from) => Since::After(from),
            None => Since::RunningOnly,
        }
    }

    /// The list to show at `running`, or `None` when nothing is due: the
    /// record is not newer than `running` (an older client), `running` has
    /// been seen, or nothing in range has entries.
    pub fn due(&self, running: &semver::Version, file: &EntriesFile) -> Option<Due> {
        let last = self.last_run()?;
        if newer(&last, running) {
            return None;
        }
        if self
            .seen_through()
            .is_some_and(|seen| !newer(running, &seen))
        {
            return None;
        }
        let since = self.due_since(running, file);
        let notes = select(file, &since, running);
        (!notes.is_empty()).then_some(Due { since, notes })
    }

    /// Mark the list seen through `running`, on the state in memory only.
    /// Never moves the mark back.
    pub fn mark_seen(&mut self, running: &semver::Version) {
        if self.seen_through().is_none_or(|seen| newer(running, &seen)) {
            self.seen_through = Some(running.to_string());
        }
        if self.outstanding_from().is_none() {
            self.unseen_from = None;
        }
    }

    /// Fold in what the file holds now, so this client never undoes what the
    /// other one saved since it read: the newer last run (with its previous)
    /// and the newer seen mark win.
    fn refresh(&mut self) {
        if let Read::State(disk) = read_state(&self.path()) {
            let disk = disk.normalised();
            let disk_newer = match (disk.last_run(), self.last_run()) {
                (Some(d), Some(m)) => newer(&d, &m),
                (Some(_), None) => true,
                _ => false,
            };
            if disk_newer {
                self.last_run = disk.last_run.clone();
                self.previous = disk.previous.clone();
            }
            // The earlier outstanding start wins; a dismissal at or after it,
            // here or on disk, clears it below.
            if let Some(disk_unseen) = disk.unseen_from()
                && self
                    .unseen_from()
                    .is_none_or(|mine| newer(&mine, &disk_unseen))
            {
                self.unseen_from = disk.unseen_from.clone();
            }
            if let Some(seen) = disk.seen_through() {
                self.mark_seen(&seen);
            }
        }
    }

    /// Write the state to its file ([`write_state`]).
    pub fn save(&self) -> Result<(), String> {
        let path = self.path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create the What's new state directory: {e}"))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize the What's new state: {e}"))?;
        write_state(&path, "What's new state", &text)
    }

    /// Read the file under the clients' shared lock, apply `change`, save.
    fn update(&mut self, change: impl FnOnce(&mut Self)) -> Result<(), String> {
        let path = self.path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create the What's new state directory: {e}"))?;
        }
        let _lock = crate::config::lock_reminder_state(
            &path,
            STATE_FILE_NAME,
            "What's new state",
            LOCK_WAIT,
        )?;
        self.refresh();
        change(self);
        self.save()
    }

    /// [`Self::observe`], saved. The state in memory is updated even when the
    /// save fails; the error says why.
    pub fn record_launch(
        &mut self,
        running: &semver::Version,
        earlier_version_ran: bool,
    ) -> Result<(), String> {
        let mut applied = false;
        let saved = self.update(|state| {
            state.observe(running, earlier_version_ran);
            applied = true;
        });
        if !applied {
            self.observe(running, earlier_version_ran);
        }
        saved
    }

    /// Dismiss the list: [`Self::mark_seen`], saved. Dismissing in either
    /// client holds in both until the next upgrade.
    pub fn dismiss(&mut self, running: &semver::Version) -> Result<(), String> {
        let mut applied = false;
        let saved = self.update(|state| {
            state.mark_seen(running);
            applied = true;
        });
        if !applied {
            self.mark_seen(running);
        }
        saved
    }
}

/// A list a client should show now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    /// Where the list starts.
    pub since: Since,
    /// Its releases, newest first.
    pub notes: Vec<ReleaseNotes>,
}

/// What a client's launch found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The version What's new treats as running.
    pub running: semver::Version,
    /// The list to show, if one is due.
    pub due: Option<Due>,
    /// Why the record or the entries could not be read or saved, for the
    /// client to say once. The launch still answers from what it has.
    pub problem: Option<String>,
}

/// A TUI or desktop launch: record it in the shared state and answer whether a
/// list is due. `None` for a build that does not know its version, which
/// records nothing. Call it at startup, before the star reminder counts the
/// launch (see [`earlier_version_ran`]).
pub fn launch() -> Option<Launch> {
    let running = running_version()?;
    let mut state = WhatsNewState::load();
    let earlier = !state.has_record() && earlier_version_ran();
    let mut problem = state.record_launch(&running, earlier).err();
    let due = match entries() {
        Ok(file) => state.due(&running, &file),
        Err(e) => {
            problem.get_or_insert(e);
            None
        }
    };
    Some(Launch {
        running,
        due,
        problem,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> semver::Version {
        semver::Version::parse(text).unwrap()
    }

    fn file() -> EntriesFile {
        entries::parse(
            r#"
[[release]]
version = "unreleased"
[[release.entry]]
kind = "removed"
text = "Gone."
page = "p"

[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Fifty-three."
page = "p"

[[release]]
version = "0.52.5"
[[release.entry]]
kind = "changed"
text = "Fifty-two five."
page = "p"
[[release.entry]]
kind = "removed"
text = "Old removal."
page = "p"
instead = "Something else."

[[release]]
version = "0.52.0"
[[release.entry]]
kind = "new"
text = "Fifty-two."
page = "p"
"#,
        )
        .unwrap()
    }

    fn versions(notes: &[ReleaseNotes]) -> Vec<String> {
        notes.iter().map(|n| n.version.to_string()).collect()
    }

    #[test]
    fn whats_new_select_001_covers_the_range_newest_first_with_unreleased_at_the_running_version() {
        let f = file();
        let notes = select(&f, &Since::After(v("0.52.0")), &v("0.54.0"));
        assert_eq!(versions(&notes), ["0.54.0", "0.53.0", "0.52.5"]);
        assert_eq!(notes[0].entries[0].text, "Gone.");
        let notes = select(&f, &Since::After(v("0.52.5")), &v("0.53.0"));
        assert_eq!(versions(&notes), ["0.53.0"]);
        assert_eq!(
            notes[0]
                .entries
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["Gone.", "Fifty-three."],
            "unreleased entries join the running version's own, first"
        );
        assert!(select(&f, &Since::After(v("0.53.0")), &v("0.53.0")).is_empty());
        assert!(select(&f, &Since::After(v("0.60.0")), &v("0.53.0")).is_empty());
    }

    #[test]
    fn whats_new_select_002_running_only_and_beginning() {
        let f = file();
        let notes = select(&f, &Since::RunningOnly, &v("0.52.5"));
        assert_eq!(versions(&notes), ["0.52.5"]);
        assert_eq!(notes[0].entries.len(), 3, "unreleased plus 0.52.5's two");
        let notes = select(&f, &Since::Beginning, &v("0.52.5"));
        assert_eq!(versions(&notes), ["0.52.5", "0.52.0"]);
    }

    #[test]
    fn whats_new_select_003_removals_are_set_apart() {
        let notes = select(&file(), &Since::RunningOnly, &v("0.52.5"));
        let removals: Vec<_> = notes[0].removals().map(|e| e.text.as_str()).collect();
        let others: Vec<_> = notes[0]
            .new_and_changed()
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(removals, ["Gone.", "Old removal."]);
        assert_eq!(others, ["Fifty-two five."]);
    }

    /// Scenario: a release with both kinds lists its removals under Removed
    /// and then the rest under New and changed; a release with no removals has
    /// that second heading alone.
    #[test]
    fn whats_new_select_004_a_release_lists_its_removals_first() {
        let sections = |notes: &ReleaseNotes| -> Vec<(&'static str, Vec<String>)> {
            let texts = |entries: Vec<&Entry>| entries.iter().map(|e| e.text.clone()).collect();
            let sections = notes.sections().into_iter();
            sections.map(|(h, e)| (h, texts(e))).collect()
        };
        let both = &select(&file(), &Since::RunningOnly, &v("0.52.5"))[0];
        assert_eq!(
            sections(both),
            [
                ("Removed", vec!["Gone.".into(), "Old removal.".into()]),
                ("New and changed", vec!["Fifty-two five.".to_string()]),
            ]
        );
        let order: Vec<_> = both.in_list_order().map(|e| e.text.as_str()).collect();
        assert_eq!(order, ["Gone.", "Old removal.", "Fifty-two five."]);

        let mut only_new = both.clone();
        only_new.entries.retain(|e| !e.is_removal());
        assert_eq!(
            sections(&only_new),
            [("New and changed", vec!["Fifty-two five.".to_string()])]
        );
    }

    #[test]
    fn whats_new_state_001_first_install_shows_nothing_and_records_the_version() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.53.0"), false);
        assert_eq!(state.last_run(), Some(v("0.53.0")));
        assert_eq!(state.due(&v("0.53.0"), &file()), None);
    }

    #[test]
    fn whats_new_state_002_no_record_after_an_earlier_version_shows_the_running_release_only() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.52.5"), true);
        let due = state.due(&v("0.52.5"), &file()).expect("due");
        assert_eq!(due.since, Since::RunningOnly);
        assert_eq!(versions(&due.notes), ["0.52.5"]);
        state.mark_seen(&v("0.52.5"));
        assert_eq!(state.due(&v("0.52.5"), &file()), None);
    }

    #[test]
    fn whats_new_state_003_an_upgrade_is_due_once_and_skipped_releases_come_together() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.52.0"), false);
        state.observe(&v("0.53.0"), false);
        assert_eq!(state.previous(), Some(v("0.52.0")));
        let due = state.due(&v("0.53.0"), &file()).expect("due");
        assert_eq!(versions(&due.notes), ["0.53.0", "0.52.5"]);
        state.mark_seen(&v("0.53.0"));
        assert_eq!(state.due(&v("0.53.0"), &file()), None);
    }

    #[test]
    fn whats_new_state_004_an_undismissed_list_carries_into_the_next_upgrade() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.52.0"), false);
        state.observe(&v("0.52.5"), false);
        state.observe(&v("0.53.0"), false);
        let due = state.due(&v("0.53.0"), &file()).expect("due");
        assert_eq!(due.since, Since::After(v("0.52.0")));
        assert_eq!(state.default_since(&v("0.53.0")), Since::After(v("0.52.5")));
    }

    /// Scenario: an upgrade from a version before What's new runs 0.53.0 with
    /// no record, and the list is not dismissed. The next upgrade, to 0.54.0,
    /// still shows 0.53.0's entries with 0.54.0's (the range starts after
    /// 0.52.5, the release before 0.53.0), not 0.54.0's alone; dismissing it
    /// then hides it and ends the outstanding start. The CLI's default range
    /// is still the version run before this one.
    #[test]
    fn whats_new_state_011_an_undismissed_no_record_list_carries_into_the_next_upgrade() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.53.0"), true);
        let due = state.due(&v("0.53.0"), &file()).expect("due");
        assert_eq!(due.since, Since::RunningOnly);
        assert_eq!(versions(&due.notes), ["0.53.0"]);

        state.observe(&v("0.54.0"), true);
        assert_eq!(state.previous(), Some(v("0.53.0")));
        let due = state.due(&v("0.54.0"), &file()).expect("due");
        assert_eq!(due.since, Since::After(v("0.52.5")));
        assert_eq!(versions(&due.notes), ["0.54.0", "0.53.0"]);
        assert_eq!(state.default_since(&v("0.54.0")), Since::After(v("0.53.0")));

        state.mark_seen(&v("0.54.0"));
        assert_eq!(state.due(&v("0.54.0"), &file()), None);
        assert_eq!(state.unseen_from(), None);
    }

    /// Scenario: the same no-record upgrade to 0.53.0, but the list is
    /// dismissed there. The upgrade to 0.54.0 shows 0.54.0's entries only.
    #[test]
    fn whats_new_state_012_a_dismissed_no_record_list_does_not_come_back() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.53.0"), true);
        state.mark_seen(&v("0.53.0"));
        assert_eq!(state.unseen_from(), None);
        state.observe(&v("0.54.0"), true);
        let due = state.due(&v("0.54.0"), &file()).expect("due");
        assert_eq!(due.since, Since::After(v("0.53.0")));
        assert_eq!(versions(&due.notes), ["0.54.0"]);
    }

    /// Scenario: a no-record upgrade to the oldest release in the file, not
    /// dismissed, then an upgrade: with no release before it, the list covers
    /// every release up to the running one. The outstanding start survives a
    /// save and a load, and a file from before the field reads without it.
    #[test]
    fn whats_new_state_013_the_outstanding_start_is_saved_and_old_files_still_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let mut state = WhatsNewState::load_from(&path);
        state.record_launch(&v("0.52.0"), true).unwrap();
        let mut state = WhatsNewState::load_from(&path);
        assert_eq!(state.unseen_from(), Some(v("0.52.0")));
        state.record_launch(&v("0.53.0"), true).unwrap();
        let state = WhatsNewState::load_from(&path);
        let due = state.due(&v("0.53.0"), &file()).expect("due");
        assert_eq!(due.since, Since::Beginning);
        assert_eq!(versions(&due.notes), ["0.53.0", "0.52.5", "0.52.0"]);

        std::fs::write(&path, r#"{"last_run": "0.53.0", "previous": "0.52.0"}"#).unwrap();
        let state = WhatsNewState::load_from(&path);
        assert_eq!(state.unseen_from(), None);
        assert_eq!(
            state.due(&v("0.53.0"), &file()).expect("due").since,
            Since::After(v("0.52.0"))
        );
    }

    /// Scenario: the CLI runs 0.54.0 right after an upgrade, before any client
    /// recorded it, against a record of 0.53.0 run after 0.52.0. Its default
    /// range starts after 0.53.0, the version run before this one, not after
    /// 0.52.0; once 0.54.0 is recorded, it starts after the recorded previous
    /// version, and with no record it is the running version only.
    #[test]
    fn whats_new_state_009_the_default_range_starts_after_the_last_run_when_running_is_newer() {
        let mut state = WhatsNewState::default();
        assert_eq!(state.default_since(&v("0.54.0")), Since::RunningOnly);
        state.observe(&v("0.52.0"), false);
        state.observe(&v("0.53.0"), false);
        assert_eq!(state.default_since(&v("0.54.0")), Since::After(v("0.53.0")));
        assert_eq!(
            versions(&select(
                &file(),
                &state.default_since(&v("0.54.0")),
                &v("0.54.0")
            )),
            ["0.54.0"],
            "0.53.0, already run, is not listed again"
        );
        assert_eq!(state.default_since(&v("0.53.0")), Since::After(v("0.52.0")));
        assert_eq!(
            state.default_since(&v("0.52.5")),
            Since::After(v("0.52.0")),
            "an older client keeps the recorded range"
        );
        state.observe(&v("0.54.0"), false);
        assert_eq!(state.default_since(&v("0.54.0")), Since::After(v("0.53.0")));
    }

    /// Scenario: a state file larger than the cap is not read whole and reads
    /// as no record; a launch then replaces it with a small one. A record
    /// just under the cap still reads.
    #[test]
    fn whats_new_state_010_an_oversized_file_reads_as_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let record = "{\"last_run\": \"0.53.0\"}";
        let padded = format!(
            "{record}{}",
            " ".repeat(MAX_STATE_BYTES as usize - record.len())
        );
        std::fs::write(&path, &padded).unwrap();
        assert_eq!(
            WhatsNewState::load_from(&path).last_run(),
            Some(v("0.53.0"))
        );

        std::fs::write(&path, format!("{padded} ")).unwrap();
        let mut state = WhatsNewState::load_from(&path);
        assert!(!state.has_record(), "one byte over the cap is no record");
        state.record_launch(&v("0.54.0"), false).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        assert!(len < MAX_STATE_BYTES, "the save replaced it: {len} bytes");
        assert_eq!(
            WhatsNewState::load_from(&path).last_run(),
            Some(v("0.54.0"))
        );
    }

    /// Scenario: the state path names a FIFO nothing reads or writes. A client
    /// starting there gets no record and an error saying it cannot be saved,
    /// at once, instead of waiting for the other end.
    #[cfg(unix)]
    #[test]
    fn whats_new_state_014_a_fifo_reads_as_no_record_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        // On a thread of its own, so a blocking open fails the test here
        // rather than hanging it.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut state = WhatsNewState::load_from(path);
            let had_record = state.has_record();
            let saved = state.record_launch(&v("0.54.0"), false);
            tx.send((had_record, saved, state.last_run()))
        });
        let (had_record, saved, last_run) = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("a FIFO at the state path does not block a launch");
        assert!(!had_record);
        assert!(saved.unwrap_err().ends_with("it is not a regular file"));
        assert_eq!(last_run, Some(v("0.54.0")), "known for this run");
    }

    /// Scenario: every empty range says the same line in every client, and
    /// each range has its JSON name.
    #[test]
    fn whats_new_words_001_empty_messages_and_range_names() {
        let running = v("1.1.0");
        assert_eq!(
            empty_message(&Since::After(v("1.0.0")), &running),
            "Nothing new since v1.0.0."
        );
        assert_eq!(
            empty_message(&Since::RunningOnly, &running),
            "Nothing new in v1.1.0."
        );
        assert_eq!(
            empty_message(&Since::Beginning, &running),
            "No What's new entries yet."
        );
        assert_eq!(Since::After(v("1.0.0")).range_name(), "since");
        assert_eq!(Since::RunningOnly.range_name(), "running");
        assert_eq!(Since::Beginning.range_name(), "all");
        assert_eq!(DISMISS_LABEL, "Dismiss");
    }

    #[test]
    fn whats_new_state_005_an_older_client_shows_nothing_and_moves_nothing_back() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.52.0"), false);
        state.observe(&v("0.53.0"), false);
        state.observe(&v("0.52.5"), false);
        assert_eq!(state.last_run(), Some(v("0.53.0")));
        assert_eq!(state.previous(), Some(v("0.52.0")));
        assert_eq!(state.due(&v("0.52.5"), &file()), None);
        state.mark_seen(&v("0.53.0"));
        state.mark_seen(&v("0.52.5"));
        assert_eq!(state.seen_through(), Some(v("0.53.0")));
    }

    #[test]
    fn whats_new_state_006_nothing_is_due_without_entries_in_range() {
        let mut state = WhatsNewState::default();
        state.observe(&v("0.53.0"), false);
        state.observe(&v("0.53.1"), false);
        let empty = EntriesFile::default();
        assert_eq!(state.due(&v("0.53.1"), &empty), None);
    }

    #[test]
    fn whats_new_state_007_saves_atomically_and_a_corrupt_file_reads_as_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(STATE_FILE_NAME);
        let mut state = WhatsNewState::load_from(&path);
        assert!(!state.has_record());
        state.record_launch(&v("0.52.0"), false).unwrap();
        state.record_launch(&v("0.53.0"), false).unwrap();
        let back = WhatsNewState::load_from(&path);
        assert_eq!(back.last_run(), Some(v("0.53.0")));
        assert_eq!(back.previous(), Some(v("0.52.0")));
        assert_eq!(back.seen_through(), Some(v("0.52.0")));

        std::fs::write(&path, "{\"last_run\": \"0.53").unwrap();
        assert!(!WhatsNewState::load_from(&path).has_record());
        std::fs::write(
            &path,
            "{\"last_run\": \"not a version\", \"seen_through\": 7}",
        )
        .unwrap();
        assert!(!WhatsNewState::load_from(&path).has_record());
        std::fs::write(
            &path,
            "{\"last_run\": \"0.53.0\", \"seen_through\": \"junk\"}",
        )
        .unwrap();
        let partial = WhatsNewState::load_from(&path);
        assert_eq!(partial.last_run(), Some(v("0.53.0")));
        assert_eq!(partial.seen_through(), None);
    }

    #[test]
    fn whats_new_state_008_a_save_keeps_what_the_other_client_saved_since() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let mut tui = WhatsNewState::load_from(&path);
        tui.record_launch(&v("0.52.0"), false).unwrap();
        let mut desktop = WhatsNewState::load_from(&path);
        desktop.record_launch(&v("0.53.0"), false).unwrap();
        desktop.dismiss(&v("0.53.0")).unwrap();
        // The TUI, still at 0.52.0 in memory, dismisses: the newer record stays.
        tui.dismiss(&v("0.52.0")).unwrap();
        let back = WhatsNewState::load_from(&path);
        assert_eq!(back.last_run(), Some(v("0.53.0")));
        assert_eq!(back.seen_through(), Some(v("0.53.0")));
    }

    #[test]
    fn whats_new_signs_001_the_star_count_or_a_client_file_means_an_earlier_version_ran() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop.toml");
        assert!(!earlier_version_ran_from(None, std::slice::from_ref(&file)));
        assert!(!earlier_version_ran_from(
            Some(0),
            std::slice::from_ref(&file)
        ));
        assert!(earlier_version_ran_from(
            Some(1),
            std::slice::from_ref(&file)
        ));
        std::fs::write(&file, "").unwrap();
        assert!(earlier_version_ran_from(None, &[file]));
    }

    #[test]
    fn whats_new_version_001_parse_drops_v_and_build_metadata() {
        assert_eq!(parse_version("v0.53.0+unknown"), Some(v("0.53.0")));
        assert_eq!(parse_version("0.53.0-beta.1"), Some(v("0.53.0-beta.1")));
        assert_eq!(parse_version("nope"), None);
    }

    /// Scenario: the `whats-new.toml` this build embeds parses, its versions
    /// are SemVer newest first, and every entry names a page that
    /// `docs/published.toml` publishes, so `dot-agent-deck docs <page>` prints it.
    #[test]
    fn whats_new_entries_001_the_real_file_parses_and_names_published_pages() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(root.join(ENTRIES_PATH)).unwrap();
        let file = entries::parse(&text).unwrap_or_else(|e| panic!("{e}"));
        entries::check_pages(&file, crate::embedded_docs::PAGES.iter().map(|p| p.slug))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            &file,
            embedded_entries(),
            "the embedded copy is the file on disk"
        );
    }

    /// Scenario: the first entries announce PRD #2875's removal from the
    /// desktop app as a removal, pointing at the settings page that says how
    /// to clean up after it (PRD #2905 milestone 6).
    #[test]
    fn whats_new_entries_002_the_prd_2875_removal_is_listed() {
        let removals: Vec<&Entry> = embedded_entries()
            .releases
            .iter()
            .flat_map(|r| &r.entries)
            .filter(|e| e.is_removal() && e.page == "desktop/settings")
            .collect();
        assert_eq!(removals.len(), 1, "{removals:?}");
        assert!(
            removals[0].text.contains("is removed from the desktop app"),
            "{removals:?}"
        );
    }
}
