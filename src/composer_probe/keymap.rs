//! PRD #1666 part 3 (Q35-18; R6 §9, R5 §7.1): the files an agent reads its
//! key bindings from, and whether the deck can establish that Ctrl+G still
//! runs the agent's external-editor action.
//!
//! A probe sends Ctrl+G, so the deck may send it only while the binding the
//! agent loaded is the default one. This module reads the sources and says
//! [`Hold`] when it can't establish that; it never makes the deck send a
//! rebound key. Its readers are the daemon's: the spawn path's read before the
//! child exists, the observer's evidence when the permission settles, and
//! each probe's admission and settlement (`super::observe`).
//!
//! **A source's identity** ([`Identity`]) is `(dev, ino, size, mtime_ns,
//! ctime_ns)` of the opened file and a SHA-256 of its contents, read from one
//! open descriptor whose `fstat` must not move across the read
//! ([`read_source`]); a symlink is followed and its target's identity is
//! kept. A missing file is a read too ([`SourceRead::Absent`]), so a file
//! created where none was, or removed, differs from what was read before. A
//! file changed and then restored is seen when an identity field or its bytes
//! differ from the earlier read; the timestamps have the filesystem's
//! granularity, so the tuple isn't a count of edits, and an edit undone
//! within one tick with the same bytes isn't seen.
//!
//! The reads are bounded in bytes, not in time ([`read_source`]): a source on
//! a stalled filesystem can block the caller, so callers read with no lock
//! held, and nothing here is a deadline.
//!
//! **Claude Code** ([`ClaudeKeymap`], R6 §9.1) reads `keybindings.json`. The
//! deck records it before the spawn ([`KeymapBaseline`]) and reads it again
//! before each admission and at each settlement ([`ClaudeKeymap::check`]); any difference from the spawn read holds the
//! rest of the generation ([`Hold::Changed`], CL-9t), even if a later read
//! matches again. With an unchanged file, P-KB1 (the release loads its
//! bindings before its first ready frame, M49b) is what makes the spawn
//! read the binding Claude loaded, so a release whose record doesn't verify
//! it holds ([`Hold::Unmeasured`]); every record leaves it absent until M49b
//! is measured. The spawn read's contents hold too when they bind Ctrl+G or
//! the external-editor action, or can't be read or parsed (CL-9), and an
//! object that repeats a member name counts as unparsable. Where
//! Claude looks is measured only for `$HOME/.claude` (M39), so a
//! `CLAUDE_CONFIG_DIR` in the agent's environment holds
//! ([`claude_keybindings_path`]).
//!
//! **Codex** ([`CodexSources`], R6 §9.2, R5 §7.1) reads `$CODEX_HOME/config.toml`,
//! the selected profile's `$CODEX_HOME/<name>.config.toml`, the trusted
//! project files for the pane's cwd, and each `-c key=value`. The deck reads
//! them before the spawn ([`CodexBaseline`]) and again at each check, each
//! read compared with the last one accepted ([`CodexReads`]); any difference
//! holds, except a rewrite of `config.toml` that only steps Codex's own
//! start-up bookkeeping forward ([`CODEX_BOOKKEEPING`], [`codex_unchanged`])
//! or adds trust records in the shape Codex's answers to its startup
//! questions write them ([`CODEX_TRUST_WRITES`]),
//! and a comparison that holds as changed holds the rest of the generation,
//! as Claude's does. A bound agent that launched with other sources than the spawn's
//! holds too (the deck wrapper's own `-c` pair left out,
//! [`CodexBaseline::bound`]). For the project files
//! the deck reads every `.codex/config.toml` Codex's root and trust rules
//! could pick ([`codex_project_files`]) and holds when one of them has a
//! keymap ([`codex_projects_guard`]). Otherwise the sources are merged in the
//! release record's precedence ([`KeymapSource`] order, a later source
//! winning key by key) and the effective `tui.keymap` is checked: a probe
//! is allowed only when `open_external_editor` is Ctrl+G (by default or
//! explicitly) and no other action is on Ctrl+G (CX-10b). Only the
//! contexts, actions and key spellings both pinned releases accept are read
//! ([`CODEX_KEYMAP`], [`codex_key`]); anything else in `tui.keymap` holds
//! ([`Hold::UnknownKey`]). A source present (a file that exists, a selected
//! profile, a `-c`) that the record doesn't list has no known precedence and
//! holds.
//!
//! The doorbell's own ring asks these sources a second, narrower question
//! ([`CodexRingKeys`], issue #2956), on every unix and whether or not the
//! editor helper is installed: does a `list` or `approval` binding act on a
//! character of the line's head, the part the deck types as keys.

use crate::doorbell_activation::{EditorProbe, KeymapSource, Measurement};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The most bytes read from one source; a larger file is unreadable.
pub const SOURCE_BYTES: u64 = 1 << 20;

/// Claude Code's external-editor action.
pub const CLAUDE_EDITOR_ACTION: &str = "chat:externalEditor";

/// Codex's external-editor action.
pub const CODEX_EDITOR_ACTION: &str = "open_external_editor";

/// What a source file was when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
    /// SHA-256 of the contents.
    pub hash: [u8; 32],
}

/// Why a source couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// Not a regular file (a directory, a FIFO, a device).
    NotRegular,
    /// Larger than [`SOURCE_BYTES`].
    TooLarge,
    /// Its `fstat` moved while it was read.
    Unstable,
    /// The open or the read failed.
    Io(std::io::ErrorKind),
    /// The platform has no file identity this module reads.
    Platform,
}

/// One read of a source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRead {
    Absent,
    Present {
        identity: Identity,
        contents: Vec<u8>,
    },
    Unreadable(Unreadable),
}

/// Why the deck can't establish that Ctrl+G runs the agent's external
/// editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The release's record doesn't verify P-KB1 (M49b).
    Unmeasured,
    /// A source changed since the read it is compared with (CL-9t,
    /// CX-10b); for Claude, for the rest of the generation.
    Changed,
    /// A source can't be read.
    Unreadable(Unreadable),
    /// A source can't be parsed, or (Claude's) an object in it names one
    /// member twice.
    Unparsable,
    /// Ctrl+G is bound to another action, or the external-editor action to
    /// another key.
    Rebound,
    /// The keymap table holds a context, action or key spelling outside what
    /// the pinned releases accept, or a value that isn't a binding (CX-10b's
    /// unknown key).
    UnknownKey,
    /// A source the release's record doesn't list, so its precedence isn't
    /// known.
    Unpinned,
    /// The editor the agent's Ctrl+G would open, as the agent's own
    /// environment selects it, isn't exactly the deck's helper
    /// ([`editor_is_helper`], the revcxact review's HIGH-1), or a file the
    /// agent copies variables from into its environment as it starts names
    /// the editor or can't be judged ([`claude_env_guard`],
    /// [`codex_dotenv_guard`], the revcxfix review's MEDIUM-A and
    /// MEDIUM-B): a probe would open another editor in the person's pane.
    Editor,
    /// Codex's home lies inside a folder Codex's sandbox may write to (the
    /// cwd or a root the launch adds with `writable_roots` or `--add-dir`,
    /// other than that folder's own `.codex`, `/tmp` or `$TMPDIR`), or one
    /// of those can't be resolved or read ([`codex_home_checkable`],
    /// [`codex_writable_roots`]): Codex would write the box's file somewhere
    /// the deck doesn't read.
    CodexHome,
    /// Codex's status line, on the frame the check would be admitted on,
    /// doesn't show the directory its session works in in a shape the deck
    /// reads ([`codex_session_cwd`], issue #2130): no status line, one
    /// without the current directory or with it truncated, a `~` with no
    /// `HOME` to resolve it, or a spawn directory the deck can't spell as
    /// Codex does. Decided again by each check.
    Footer,
}

/// Reads `path`, following a symlink: absent, its identity and contents, or
/// why it can't be read. One descriptor is opened (non-blocking, so a FIFO
/// with no writer can't hang it) and judged by `fstat` before and after the
/// read; a file that moved in between, or whose contents aren't the size
/// `fstat` gave, is [`Unreadable::Unstable`].
///
/// It reads at most [`SOURCE_BYTES`] and one more, but nothing bounds how
/// long that takes: the path lookup, the open of a device (rejected only
/// after it opens), and a regular file on a stalled FUSE or network
/// filesystem can each block. Call it with no lock held, and don't treat it
/// as deadline-bounded.
pub fn read_source(path: &Path) -> SourceRead {
    read_source_within(path, SOURCE_BYTES)
}

/// [`read_source`] with its own bound: a file larger than `max` bytes is
/// [`Unreadable::TooLarge`].
pub fn read_source_within(path: &Path, max: u64) -> SourceRead {
    #[cfg(unix)]
    {
        read_unix(path, max)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, max);
        SourceRead::Unreadable(Unreadable::Platform)
    }
}

#[cfg(unix)]
fn read_unix(path: &Path, max: u64) -> SourceRead {
    use sha2::{Digest, Sha256};
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return SourceRead::Absent,
        Err(e) => return SourceRead::Unreadable(Unreadable::Io(e.kind())),
    };
    let stat = |file: &std::fs::File| {
        file.metadata().map(|m| {
            (
                m.file_type().is_file(),
                m.dev(),
                m.ino(),
                m.size(),
                i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
                i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()),
            )
        })
    };
    let before = match stat(&file) {
        Ok(before) => before,
        Err(e) => return SourceRead::Unreadable(Unreadable::Io(e.kind())),
    };
    let (regular, dev, ino, size, mtime_ns, ctime_ns) = before;
    if !regular {
        return SourceRead::Unreadable(Unreadable::NotRegular);
    }
    if size > max {
        return SourceRead::Unreadable(Unreadable::TooLarge);
    }
    // One byte past the size `fstat` gave, so a file that grew is seen to.
    let mut contents = Vec::new();
    if let Err(e) = (&file).take(size + 1).read_to_end(&mut contents) {
        return SourceRead::Unreadable(Unreadable::Io(e.kind()));
    }
    match stat(&file) {
        Ok(after) if after == before && contents.len() as u64 == size => {}
        Ok(_) => return SourceRead::Unreadable(Unreadable::Unstable),
        Err(e) => return SourceRead::Unreadable(Unreadable::Io(e.kind())),
    }
    SourceRead::Present {
        identity: Identity {
            dev,
            ino,
            size,
            mtime_ns,
            ctime_ns,
            hash: Sha256::digest(&contents).into(),
        },
        contents,
    }
}

/// Where Claude Code reads `keybindings.json`, from the agent's environment
/// `env`: `$HOME/.claude/keybindings.json`, the one location M39 measured.
/// [`Hold::Unmeasured`] when `CLAUDE_CONFIG_DIR` is present, empty included,
/// because which source Claude then reads isn't measured and the deck doesn't
/// guess it; and when `HOME` is unset, empty or relative, because where
/// Claude then looks isn't either.
pub fn claude_keybindings_path(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, Hold> {
    if env("CLAUDE_CONFIG_DIR").is_some() {
        return Err(Hold::Unmeasured);
    }
    let home = PathBuf::from(env("HOME").ok_or(Hold::Unmeasured)?);
    if !home.is_absolute() {
        return Err(Hold::Unmeasured);
    }
    Ok(home.join(".claude").join("keybindings.json"))
}

/// Claude Code's `keybindings.json` for one generation (R6 §9.1): the read
/// taken at spawn, and whether a later read has differed from it.
#[derive(Debug)]
pub struct ClaudeKeymap {
    path: PathBuf,
    at_spawn: SourceRead,
    loaded_at_start: bool,
    changed: AtomicBool,
}

impl ClaudeKeymap {
    /// Reads `path` now as the spawn read, for a release whose record is
    /// `probe`.
    pub fn at_spawn(path: PathBuf, probe: &EditorProbe<'_>) -> ClaudeKeymap {
        let at_spawn = read_source(&path);
        ClaudeKeymap::from_spawn_read(path, at_spawn, probe)
    }

    /// `path` as it was read before the spawn, `at_spawn` (the generation's
    /// [`KeymapBaseline`], A-20d-1b), for a release whose record is `probe`.
    pub fn from_spawn_read(
        path: PathBuf,
        at_spawn: SourceRead,
        probe: &EditorProbe<'_>,
    ) -> ClaudeKeymap {
        ClaudeKeymap {
            path,
            at_spawn,
            loaded_at_start: matches!(probe.keymap_loaded_at_start, Measurement::Verified(())),
            changed: AtomicBool::new(false),
        }
    }

    /// The read taken at spawn.
    pub fn spawn_read(&self) -> &SourceRead {
        &self.at_spawn
    }

    /// Reads the file again, before an admission or at a settlement, and
    /// says whether the probe may go on. A read that differs from the spawn read holds this one and every
    /// later one ([`Hold::Changed`]), whatever they read. Otherwise P-KB1
    /// must be verified, and the spawn read must bind neither Ctrl+G nor
    /// [`CLAUDE_EDITOR_ACTION`]. It does file I/O: call it with no lock
    /// held.
    pub fn check(&self) -> Result<(), Hold> {
        if read_source(&self.path) != self.at_spawn {
            self.changed.store(true, Ordering::SeqCst);
        }
        if self.changed.load(Ordering::SeqCst) {
            return Err(Hold::Changed);
        }
        if !self.loaded_at_start {
            return Err(Hold::Unmeasured);
        }
        match &self.at_spawn {
            SourceRead::Absent => Ok(()),
            SourceRead::Unreadable(why) => Err(Hold::Unreadable(*why)),
            SourceRead::Present { contents, .. } => claude_bindings(contents),
        }
    }
}

/// Whether a `keybindings.json` leaves Ctrl+G on the external editor: no
/// string in the document, an object's member name or a value at any depth,
/// may name [`CLAUDE_EDITOR_ACTION`] or spell Ctrl+G, either in one of its
/// strokes ([`claude_strokes`]) or anywhere in it once whitespace is removed
/// ([`claude_mentions`]). The format's layout isn't measured beyond M39
/// (a `Chat` context that unbinds Ctrl+G and binds the action elsewhere), so
/// the check reads every string the same way rather than trusting one
/// layout, and an explicit default binding holds too.
///
/// An object that names one member twice, at any depth and compared after
/// its escapes are decoded (`"a"` and `"\u0061"`), is unparsable: which of
/// the two Claude reads isn't measured, and a parse into
/// [`serde_json::Value`] keeps only the last, so an earlier member's subtree
/// would never reach the check. The scan reads the raw document instead
/// ([`ClaudeScan`]).
fn claude_bindings(contents: &[u8]) -> Result<(), Hold> {
    let ClaudeScan(rebound) = serde_json::from_slice(contents).map_err(|_| Hold::Unparsable)?;
    if rebound { Err(Hold::Rebound) } else { Ok(()) }
}

/// One JSON value of a Claude `keybindings.json`, read straight from the
/// document: whether any string in it, a member name or a value at any
/// depth, names [`CLAUDE_EDITOR_ACTION`] or spells Ctrl+G. Deserializing it
/// fails when an object repeats a member name.
struct ClaudeScan(bool);

impl<'de> serde::Deserialize<'de> for ClaudeScan {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ClaudeScanVisitor)
    }
}

struct ClaudeScanVisitor;

impl ClaudeScanVisitor {
    fn holds(s: &str) -> bool {
        claude_mentions(s) || claude_strokes(s).iter().any(|k| is_ctrl_g(k))
    }
}

impl<'de> serde::de::Visitor<'de> for ClaudeScanVisitor {
    type Value = ClaudeScan;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(false))
    }

    fn visit_i64<E>(self, _: i64) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(false))
    }

    fn visit_u64<E>(self, _: u64) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(false))
    }

    fn visit_f64<E>(self, _: f64) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(false))
    }

    fn visit_unit<E>(self) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(false))
    }

    fn visit_str<E>(self, s: &str) -> Result<ClaudeScan, E> {
        Ok(ClaudeScan(Self::holds(s)))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<ClaudeScan, A::Error> {
        let mut rebound = false;
        while let Some(ClaudeScan(item)) = seq.next_element()? {
            rebound |= item;
        }
        Ok(ClaudeScan(rebound))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<ClaudeScan, A::Error> {
        let mut names = std::collections::HashSet::new();
        let mut rebound = false;
        while let Some(name) = map.next_key::<String>()? {
            rebound |= Self::holds(&name);
            if !names.insert(name) {
                return Err(serde::de::Error::custom("a member name repeats"));
            }
            let ClaudeScan(value) = map.next_value()?;
            rebound |= value;
        }
        Ok(ClaudeScan(rebound))
    }
}

/// Whether `s`, lower-cased and with all its whitespace removed, contains
/// [`CLAUDE_EDITOR_ACTION`] or any of [`CTRL_G`]'s spellings. Removing the
/// whitespace keeps the spellings [`is_ctrl_g`] reads (`c trl+g`, `< c-g >`)
/// that splitting a string into strokes would break apart, and a
/// containment test keeps a stroke that joining strokes would extend
/// (`ctrl+g -`). That over-holds: a string that only happens to contain one,
/// such as `abc-g` or `ctrl+gx`, holds as rebound too. That's accepted:
/// holding is the conservative answer, and every Claude release holds on
/// P-KB1 today anyway. The stroke check still runs beside it, for a stroke
/// whose words something other than whitespace separates (`ctrl + (g)`).
fn claude_mentions(s: &str) -> bool {
    let s = squeezed(s);
    s.contains(&CLAUDE_EDITOR_ACTION.to_lowercase()) || CTRL_G.iter().any(|g| s.contains(g))
}

/// `s` lower-cased, with all its whitespace removed.
fn squeezed(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The key strokes a string could spell: split at anything that can't be
/// part of a spelling [`is_ctrl_g`] reads, then a word that ends in `+`,
/// `-` or `^` joined to the next, and a word that starts with `+` or `-` to
/// the one before, so `ctrl + g` is one stroke and `ctrl+x ctrl+g` two.
fn claude_strokes(s: &str) -> Vec<String> {
    let mut strokes: Vec<String> = Vec::new();
    let mut joining = false;
    let words = s
        .split(|c: char| !(c.is_alphanumeric() || "+-^<>".contains(c)))
        .filter(|word| !word.is_empty());
    for word in words {
        match strokes.last_mut() {
            Some(last) if joining || word.starts_with(['+', '-']) => last.push_str(word),
            _ => strokes.push(word.to_string()),
        }
        joining = word.ends_with(['+', '-', '^']);
    }
    strokes
}

/// Whether a stroke's spelling is Ctrl+G for Claude Code's
/// `keybindings.json`, in any case and with spaces. The spelling the
/// measurements used is `ctrl+g` (M39's and M49b's file for Claude Code
/// 2.1.310: `{"bindings": [{"context": "Chat", "bindings": {"ctrl+g": null,
/// "ctrl+e": "chat:externalEditor"}}]}`). Claude's key grammar isn't
/// pinned, so the others are variants recognised so that a file written with
/// them holds, not spellings Claude is known to accept; a spelling Claude
/// accepts that isn't here isn't seen. Codex has its own, pinned grammar
/// ([`codex_key`]).
pub fn is_ctrl_g(key: &str) -> bool {
    CTRL_G.contains(&squeezed(key).as_str())
}

/// The spellings [`is_ctrl_g`] reads as Ctrl+G, lower-cased and without
/// whitespace.
const CTRL_G: &[&str] = &[
    "ctrl+g",
    "ctrl-g",
    "control+g",
    "control-g",
    "c-g",
    "<c-g>",
    "^g",
];

/// The most bytes read from one file whose `env` Claude Code applies
/// ([`claude_env_sources`]): Claude's own global config, `~/.claude.json`,
/// keeps per-project state and grows past [`SOURCE_BYTES`] on a busy
/// machine, and a larger one holds as [`Unreadable::TooLarge`].
pub const CLAUDE_ENV_BYTES: u64 = 16 << 20;

/// The most entries of Claude Code's managed drop-in directory read; more
/// hold as [`Unreadable::TooLarge`].
pub const CLAUDE_DROP_INS: usize = 64;

/// One place Claude Code may copy an `env` map from into its own
/// environment as it starts ([`claude_env_sources`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeEnvSource {
    /// A settings or config file whose top-level `env` member Claude applies.
    File(PathBuf),
    /// A directory of `*.json` settings files (the managed drop-ins).
    DropIns(PathBuf),
    /// A file whose `settings` member is a settings document whose `env`
    /// Claude applies: the server-managed settings Claude Code caches for an
    /// organisation sign-in ([`claude_settings_member_env`]).
    SettingsMember(PathBuf),
}

/// What one read of a [`ClaudeEnvSource`] found, as far as Claude's
/// environment goes: the `env` member alone, so a rewrite that leaves it as
/// it was (Claude rewrites `~/.claude.json` at every start, and writes
/// `.claude/settings.local.json` when a permission is granted) reads the
/// same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvRead {
    /// No file, or a document with no `env` member; for a directory, that it
    /// was listed (its files follow as their own reads).
    NoEnv,
    /// The document's `env` member, as parsed.
    Env(serde_json::Value),
    /// A document in one of the forms [`claude_env_member`] lists, which
    /// another parser could read a different `env` from than the deck does:
    /// a member named `__proto__`, `VISUAL` or `EDITOR` in any case, or one
    /// starting with [`DECK_ENV_PREFIX`] in any case, at any depth, a line
    /// comment ended by a lone carriage return, or one
    /// holding a line or paragraph separator. These are the forms found so
    /// far, not every way two parsers can differ. Also a document naming a
    /// policy helper ([`CLAUDE_POLICY_HELPER`]), whose `env` Claude computes
    /// as it starts rather than reading it from any file.
    Suspect,
    /// The file or directory exists but can't be read.
    Unreadable(Unreadable),
    /// The document isn't a JSON object once its comments are removed, or
    /// names `env` twice.
    Unparsable,
}

impl EnvRead {
    /// Whether a later read may be a write caught half done (a torn or
    /// moving file) rather than what the file now says.
    fn transient(&self) -> bool {
        matches!(
            self,
            EnvRead::Unparsable | EnvRead::Unreadable(Unreadable::Unstable)
        )
    }
}

/// One read of every [`ClaudeEnvSource`] of a launch, in source order, a
/// drop-in directory's files after its own entry.
pub type ClaudeEnvRead = Vec<(PathBuf, EnvRead)>;

/// The files Claude Code copies an `env` map from into its own environment
/// as it starts, for an agent whose environment is `env`, started in `cwd`
/// (the revcxfix review's MEDIUM-A). Read from the pinned 2.1.318 binary's
/// strings, and confirmed by running it in a sandbox HOME (a `VISUAL` in the
/// user, project, local and global-config files each opened that editor on
/// Ctrl+G, over an inherited `VISUAL`): the settings sources it applies in
/// turn (`userSettings`, `projectSettings`, `localSettings`, `flagSettings`,
/// `policySettings`) and its legacy global config's `env`.
///
/// - user settings: `$HOME/.claude/settings.json`, and
///   `cowork_settings.json` beside it, which Claude reads instead under a
///   switch of its own;
/// - global config: `$HOME/.claude.json` and the `-custom-oauth`,
///   `-staging-oauth` and `-local-oauth` names Claude gives it under other
///   endpoints, and the legacy `$HOME/.claude/.config.json`;
/// - project settings: `<cwd>/.claude/settings.json`;
/// - local settings: `.claude/settings.local.json` in `cwd` and in the
///   nearest ancestor holding a `.git` (Claude reads the git root's, and
///   the cwd's as a legacy location);
/// - managed settings: `/etc/claude-code/managed-settings.json` and the
///   `*.json` files of `/etc/claude-code/managed-settings.d`, and the
///   server-managed settings Claude caches in
///   `$HOME/.claude/remote-settings.json`, a plain settings document (seen
///   on 2.1.319, which rewrote it at each start for an account whose
///   organisation sends settings), and, since 2.1.330, the ones it caches
///   for an organisation sign-in in `$HOME/.claude/state/hybrid-settings.json`
///   (and the `-custom-oauth`, `-staging-oauth` and `-local-oauth` names it
///   gives that file under other endpoints), whose `settings` member is the
///   settings document ([`ClaudeEnvSource::SettingsMember`]).
///
/// What the deck leaves out, read from the pinned 2.1.318 and the installed
/// 2.1.330 binaries' strings and run in a sandbox (issue #2131):
///
/// - the settings of an `--add-dir` directory: Claude reads its
///   `.claude/settings.json` and `settings.local.json` for plugins,
///   marketplaces, skills, agents and further directories, never for
///   `env`, and with `{"env": {"VISUAL": …}}` in both, Ctrl+G opened the
///   inherited editor on 2.1.318 and 2.1.330;
/// - settings a policy helper (`policyHelper`, `policyHelpers`) computes as
///   Claude starts, which no file holds: a managed settings file naming one
///   is held instead ([`CLAUDE_POLICY_HELPER`]);
/// - `remote-settings.json` at another path: the function that would move
///   it is a stub in the public 2.1.318 and 2.1.330 builds, and the variable
///   an internal build reads for it, `CLAUDE_CODE_REMOTE_SETTINGS_PATH`, is
///   held ([`CLAUDE_MOVING_ENV`]).
///
/// The flag source is a launch argument ([`claude_args_move_settings`]).
/// [`Hold::Unmeasured`] as [`claude_keybindings_path`] holds (a
/// `CLAUDE_CONFIG_DIR`, or no absolute `HOME`), for a
/// `CLAUDE_CODE_REMOTE_SETTINGS_PATH`, empty included, and for a relative
/// `cwd`.
pub fn claude_env_sources(
    env: impl Fn(&str) -> Option<OsString>,
    cwd: &Path,
) -> Result<Vec<ClaudeEnvSource>, Hold> {
    let keybindings = claude_keybindings_path(&env)?;
    if env(CLAUDE_REMOTE_SETTINGS_PATH_ENV).is_some() || !cwd.is_absolute() {
        return Err(Hold::Unmeasured);
    }
    let config = keybindings
        .parent()
        .expect("keybindings.json is under the config directory");
    let home = config.parent().expect("the config directory is under HOME");
    let mut sources = vec![
        ClaudeEnvSource::File(config.join("settings.json")),
        ClaudeEnvSource::File(config.join("cowork_settings.json")),
        ClaudeEnvSource::File(config.join(".config.json")),
    ];
    for suffix in CLAUDE_ENDPOINT_SUFFIXES {
        sources.push(ClaudeEnvSource::File(
            home.join(format!(".claude{suffix}.json")),
        ));
    }
    sources.push(ClaudeEnvSource::File(cwd.join(".claude/settings.json")));
    sources.push(ClaudeEnvSource::File(
        cwd.join(".claude/settings.local.json"),
    ));
    if let Some(root) = cwd.ancestors().find(|dir| dir.join(".git").exists())
        && root != cwd
    {
        sources.push(ClaudeEnvSource::File(
            root.join(".claude/settings.local.json"),
        ));
    }
    let managed = Path::new("/etc/claude-code");
    sources.push(ClaudeEnvSource::File(managed.join("managed-settings.json")));
    sources.push(ClaudeEnvSource::DropIns(managed.join("managed-settings.d")));
    sources.push(ClaudeEnvSource::File(config.join("remote-settings.json")));
    for suffix in CLAUDE_ENDPOINT_SUFFIXES {
        sources.push(ClaudeEnvSource::SettingsMember(
            config
                .join("state")
                .join(format!("hybrid-settings{suffix}.json")),
        ));
    }
    Ok(sources)
}

/// The suffixes Claude Code gives its global config and its organisation
/// sign-in's cached settings under its endpoints: none for the production
/// one, then the custom-OAuth, staging and local ones.
const CLAUDE_ENDPOINT_SUFFIXES: [&str; 4] = ["", "-custom-oauth", "-staging-oauth", "-local-oauth"];

/// The variable an internal Claude Code build reads for where it caches its
/// server-managed settings instead of `remote-settings.json`; the public
/// 2.1.318 and 2.1.330 builds ignore it (issue #2131).
const CLAUDE_REMOTE_SETTINGS_PATH_ENV: &str = "CLAUDE_CODE_REMOTE_SETTINGS_PATH";

/// Whether a Claude Code launch's arguments (after the program) name a
/// settings source the deck doesn't read: `--settings` (a file or inline
/// JSON whose `env` Claude applies) or `--project-config-root` (which moves
/// the project's settings), in their separate and `=` forms, anywhere.
pub fn claude_args_move_settings(args: &[OsString]) -> bool {
    args.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        ["--settings", "--project-config-root"]
            .iter()
            .any(|flag| arg == *flag || arg.starts_with(&format!("{flag}=")))
    })
}

/// Reads every source now, once. File I/O: no lock held.
pub fn read_claude_env(sources: &[ClaudeEnvSource]) -> ClaudeEnvRead {
    let mut reads = Vec::new();
    for source in sources {
        match source {
            ClaudeEnvSource::File(path) => reads.push((path.clone(), claude_env_file(path))),
            ClaudeEnvSource::SettingsMember(path) => reads.push((
                path.clone(),
                match read_source_within(path, CLAUDE_ENV_BYTES) {
                    SourceRead::Absent => EnvRead::NoEnv,
                    SourceRead::Unreadable(why) => EnvRead::Unreadable(why),
                    SourceRead::Present { contents, .. } => claude_settings_member_env(&contents),
                },
            )),
            ClaudeEnvSource::DropIns(dir) => match std::fs::read_dir(dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    reads.push((dir.clone(), EnvRead::NoEnv));
                }
                Err(e) => reads.push((dir.clone(), EnvRead::Unreadable(Unreadable::Io(e.kind())))),
                Ok(entries) => {
                    let mut files = Vec::new();
                    let mut failed = None;
                    for entry in entries {
                        match entry {
                            Ok(entry) => {
                                let path = entry.path();
                                if path
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                                {
                                    files.push(path);
                                }
                            }
                            Err(e) => failed = Some(EnvRead::Unreadable(Unreadable::Io(e.kind()))),
                        }
                    }
                    if files.len() > CLAUDE_DROP_INS {
                        failed = Some(EnvRead::Unreadable(Unreadable::TooLarge));
                    }
                    if let Some(failed) = failed {
                        reads.push((dir.clone(), failed));
                        continue;
                    }
                    files.sort();
                    reads.push((dir.clone(), EnvRead::NoEnv));
                    for path in files {
                        let read = claude_env_file(&path);
                        reads.push((path, read));
                    }
                }
            },
        }
    }
    reads
}

/// [`read_claude_env`] read again, up to twice more, 10 ms apart, while any
/// file reads as a write caught half done: for the reads whose result
/// stands for the whole generation (before the spawn, and at the
/// settlement), since another Claude may be rewriting `~/.claude.json` as
/// the deck reads it. File I/O and sleeps: no lock held, off the executor.
pub fn read_claude_env_settled(sources: &[ClaudeEnvSource]) -> ClaudeEnvRead {
    let mut read = read_claude_env(sources);
    for _ in 0..2 {
        if !read.iter().any(|(_, r)| r.transient()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        read = read_claude_env(sources);
    }
    read
}

fn claude_env_file(path: &Path) -> EnvRead {
    match read_source_within(path, CLAUDE_ENV_BYTES) {
        SourceRead::Absent => EnvRead::NoEnv,
        SourceRead::Unreadable(why) => EnvRead::Unreadable(why),
        SourceRead::Present { contents, .. } => claude_env_member(&contents),
    }
}

/// The top-level `env` member of a Claude settings or config document,
/// read after one leading UTF-8 byte-order mark and its `//` and `/* */`
/// comments are removed. A document that is empty once they are, or only
/// whitespace, has none ([`EnvRead::NoEnv`]): Claude Code 2.1.318 applies
/// no `env` from an empty file, refuses a comment-only one as malformed and
/// skips it, and applies the `env` of a document after a byte-order mark
/// (the revcxfix2 review's NIT-2, measured in cxfix3's sandbox runs). It
/// refuses comments altogether, so for 2.1.318 removing them only lets the
/// deck see an `env` Claude skips with the whole file: that `env` holds if
/// it names a variable [`claude_env_guard`] holds on, and otherwise passes,
/// harmlessly, since Claude applies none of it. A document that isn't a JSON
/// object, or names `env` twice (which one Claude keeps isn't measured), is
/// [`EnvRead::Unparsable`].
///
/// Which parser a Claude Code release uses for each of these files isn't
/// pinned (2.1.318 read `~/.claude/settings.json` as strict JSON and applied
/// no `env` from any of the forms below, measured in cxfix3's sandbox; the
/// other files weren't run), so a document two parsers could read
/// differently is [`EnvRead::Suspect`] (the revcxfix2 review's MEDIUM-1),
/// whatever its `env` says:
///
/// - a member named `__proto__`, at any depth: serde reads it as an
///   ordinary member, while a parser that builds its objects by assignment
///   (`jsonc-parser`'s `parse` does) sets the object's prototype with it,
///   so an `env` inside it becomes the document's `env`, and a `VISUAL`
///   inside it one of `env`'s names;
/// - a member named `VISUAL` or `EDITOR`, in any case, at any depth, the
///   way `keybindings.json` is scanned: wherever a parser may put it, it
///   holds; and so does a member whose name starts with
///   [`DECK_ENV_PREFIX`], in any case, at any depth, which in `env` would
///   set one of the deck's own variables (the revcxfix4 review's LOW-3: no
///   parser is known to lift such a name into `env`, so this is defence in
///   depth, like the editor names outside `env`);
/// - a line comment ended by a carriage return that no line feed follows:
///   `jsonc-parser` ends a `//` comment there, a parser that ends it only
///   at a line feed reads on, and each reading can hide an `env` from the
///   other (the second by a `/*` that only the first opens);
/// - a line comment holding a line or paragraph separator (U+2028,
///   U+2029), where a JSON5 parser ends it and one that ends it at a line
///   feed doesn't, the same disagreement (the revcxfix3 review's LOW-A).
///   A `#` comment, a single-quoted string and an unterminated `/*` need
///   no rule of their own: the first two don't parse here and hold, and
///   after the last no parser reads an `env`: one that takes comments
///   reads the rest as a comment, one that doesn't refuses the document.
pub fn claude_env_member(contents: &[u8]) -> EnvRead {
    let contents = contents.strip_prefix(b"\xef\xbb\xbf").unwrap_or(contents);
    let Some(cleaned) = without_json_comments(contents) else {
        return EnvRead::Suspect;
    };
    if cleaned
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        return EnvRead::NoEnv;
    }
    match serde_json::from_slice::<EnvMember>(&cleaned) {
        Ok(EnvMember { suspect: true, .. }) => EnvRead::Suspect,
        Ok(EnvMember {
            env: Some(env),
            suspect: false,
        }) => EnvRead::Env(env),
        Ok(EnvMember {
            env: None,
            suspect: false,
        }) => EnvRead::NoEnv,
        Err(_) => EnvRead::Unparsable,
    }
}

/// The `env` of the settings document in the `settings` member of a
/// [`ClaudeEnvSource::SettingsMember`] file, as [`claude_env_member`] reads
/// a settings document: the whole file is first read as
/// [`claude_env_member`] reads one, so a document it holds on
/// ([`EnvRead::Suspect`], [`EnvRead::Unparsable`]) holds here too, and a
/// member name it holds on anywhere in the file, `settings` included, makes
/// it [`EnvRead::Suspect`]. No `settings` member, or an empty file, has no
/// `env`; `settings` named twice is [`EnvRead::Unparsable`], and so is a
/// `settings` that isn't an object (2.1.330 skips one, so this over-holds).
pub fn claude_settings_member_env(contents: &[u8]) -> EnvRead {
    match claude_env_member(contents) {
        EnvRead::NoEnv | EnvRead::Env(_) => {}
        held => return held,
    }
    let contents = contents.strip_prefix(b"\xef\xbb\xbf").unwrap_or(contents);
    let Some(cleaned) = without_json_comments(contents) else {
        return EnvRead::Suspect;
    };
    if cleaned
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        return EnvRead::NoEnv;
    }
    #[derive(serde::Deserialize)]
    struct Wrapper<'a> {
        #[serde(borrow)]
        settings: Option<&'a serde_json::value::RawValue>,
    }
    match serde_json::from_slice::<Wrapper<'_>>(&cleaned) {
        Ok(Wrapper { settings: None }) => EnvRead::NoEnv,
        Ok(Wrapper {
            settings: Some(settings),
        }) => claude_env_member(settings.get().as_bytes()),
        Err(_) => EnvRead::Unparsable,
    }
}

/// The member names that configure a Claude Code policy helper: an
/// executable Claude runs as it starts, whose output it applies as managed
/// settings, `env` included (issue #2131). Run in a sandbox, 2.1.318 and
/// 2.1.330 ran the helper named by `/etc/claude-code/managed-settings.json`
/// (2.1.330 also from a `managed-settings.d` drop-in) and opened the
/// `VISUAL` its output's `env` named on Ctrl+G, over an inherited `VISUAL`;
/// 2.1.330 ran none named by `~/.claude/settings.json`, since Claude honours
/// one only from its administrator's sources (the managed files, the
/// server-managed settings, and on other systems a plist or registry key).
/// No file holds what a helper returns, so the deck holds a document naming
/// one, in any case, at any depth, in every file it reads
/// ([`suspect_name`]), the user's own included.
pub const CLAUDE_POLICY_HELPER: [&str; 2] = ["policyHelper", "policyHelpers"];

/// Whether a member name is one [`claude_env_member`] holds on wherever it
/// appears: `__proto__`, `VISUAL` or `EDITOR` in any case, a name starting
/// with [`DECK_ENV_PREFIX`] in any case, or one of [`CLAUDE_POLICY_HELPER`]
/// in any case.
fn suspect_name(name: &str) -> bool {
    name == "__proto__"
        || EDITOR_ENV
            .iter()
            .chain(&CLAUDE_POLICY_HELPER)
            .any(|held| name.eq_ignore_ascii_case(held))
        || names_deck_variable(name.as_bytes())
}

/// Whether any member name in `value`, at any depth, is a
/// [`suspect_name`].
fn names_suspect(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(members) => members
            .iter()
            .any(|(name, value)| suspect_name(name) || names_suspect(value)),
        serde_json::Value::Array(items) => items.iter().any(names_suspect),
        _ => false,
    }
}

/// A document's `env` member, or none, and whether any member name in the
/// document is a [`suspect_name`]; fails for a document that isn't an
/// object or that names `env` twice.
struct EnvMember {
    env: Option<serde_json::Value>,
    suspect: bool,
}

impl<'de> serde::Deserialize<'de> for EnvMember {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = EnvMember;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<EnvMember, A::Error> {
                let mut env = None;
                let mut suspect = false;
                while let Some(name) = map.next_key::<String>()? {
                    suspect |= suspect_name(&name);
                    if name == "env" {
                        if env.is_some() {
                            return Err(serde::de::Error::custom("`env` repeats"));
                        }
                        let value = map.next_value::<serde_json::Value>()?;
                        suspect |= names_suspect(&value);
                        env = Some(value);
                    } else {
                        let NameScan(names) = map.next_value()?;
                        suspect |= names;
                    }
                }
                Ok(EnvMember { env, suspect })
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// One JSON value read straight from the document, kept only as whether
/// any member name in it, at any depth, is a [`suspect_name`].
struct NameScan(bool);

impl<'de> serde::Deserialize<'de> for NameScan {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = NameScan;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_i64<E>(self, _: i64) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_u64<E>(self, _: u64) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_f64<E>(self, _: f64) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_unit<E>(self) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_str<E>(self, _: &str) -> Result<NameScan, E> {
                Ok(NameScan(false))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<NameScan, A::Error> {
                let mut suspect = false;
                while let Some(NameScan(item)) = seq.next_element()? {
                    suspect |= item;
                }
                Ok(NameScan(suspect))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<NameScan, A::Error> {
                let mut suspect = false;
                while let Some(name) = map.next_key::<String>()? {
                    suspect |= suspect_name(&name);
                    let NameScan(value) = map.next_value()?;
                    suspect |= value;
                }
                Ok(NameScan(suspect))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// `contents` with its `//` line and `/* */` block comments turned into
/// blanks (newlines kept), outside strings; `None` when a line comment is
/// ended by a carriage return that no line feed follows, or holds a line or
/// paragraph separator (U+2028, U+2029), where JSONC and JSON5 parsers
/// disagree on where the comment ends ([`claude_env_member`]).
fn without_json_comments(contents: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(contents.len());
    let mut i = 0;
    let mut in_string = false;
    while i < contents.len() {
        let c = contents[i];
        let next = contents.get(i + 1).copied();
        if in_string {
            out.push(c);
            if c == b'\\'
                && let Some(next) = next
            {
                out.push(next);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_string = false;
            }
            i += 1;
        } else if c == b'"' {
            in_string = true;
            out.push(c);
            i += 1;
        } else if c == b'/' && next == Some(b'/') {
            while i < contents.len() && contents[i] != b'\n' {
                if contents[i] == b'\r' && contents.get(i + 1) != Some(&b'\n') {
                    return None;
                }
                // U+2028 and U+2029, which end a line comment for a JSON5
                // parser and not for one that ends it at a line feed (the
                // revcxfix3 review's LOW-A).
                if contents[i..].starts_with(b"\xe2\x80\xa8")
                    || contents[i..].starts_with(b"\xe2\x80\xa9")
                {
                    return None;
                }
                out.push(b' ');
                i += 1;
            }
        } else if c == b'/' && next == Some(b'*') {
            out.extend_from_slice(b"  ");
            i += 2;
            while i < contents.len() && !(contents[i] == b'*' && contents.get(i + 1) == Some(&b'/'))
            {
                out.push(if contents[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            if i < contents.len() {
                out.extend_from_slice(b"  ");
                i += 2;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    Some(out)
}

/// Whether a read of Claude Code's `env` sources leaves its editor to the
/// environment it was started with: every file absent, or without an `env`
/// member, or with an `env` object none of whose names is, in any case,
/// `VISUAL` or `EDITOR`, or starts with [`DECK_ENV_PREFIX`]. A name there
/// would replace the helper the deck put in Claude's environment, or the
/// generation it gave the helper (Claude applies these over what it
/// inherited), so it holds as [`Hold::Editor`]; so does anything the deck
/// can't judge:
/// a file that exists but can't be read or parsed, a document another
/// parser could read differently ([`EnvRead::Suspect`]), an `env` that isn't
/// an object, and a managed drop-in directory that can't be listed. An `env`
/// naming one of [`CLAUDE_MOVING_ENV`] in any case holds as
/// [`Hold::Unmeasured`], as the same variable in Claude's environment does
/// ([`claude_keybindings_path`]).
pub fn claude_env_guard(read: &ClaudeEnvRead) -> Result<(), Hold> {
    for (_, env) in read {
        match env {
            EnvRead::NoEnv => {}
            EnvRead::Env(serde_json::Value::Object(names)) => {
                let named = |list: &[&str]| {
                    names
                        .keys()
                        .any(|name| list.iter().any(|n| name.eq_ignore_ascii_case(n)))
                };
                if named(&EDITOR_ENV)
                    || names
                        .keys()
                        .any(|name| names_deck_variable(name.as_bytes()))
                {
                    return Err(Hold::Editor);
                }
                if named(&CLAUDE_MOVING_ENV) {
                    return Err(Hold::Unmeasured);
                }
            }
            EnvRead::Env(_) | EnvRead::Suspect | EnvRead::Unreadable(_) | EnvRead::Unparsable => {
                return Err(Hold::Editor);
            }
        }
    }
    Ok(())
}

/// The variables that, set in the `env` of a Claude Code settings file,
/// can move where Claude reads its configuration (the revcxfix2 review's
/// LOW-1): `CLAUDE_CONFIG_DIR`, which in the pinned 2.1.318 moved where
/// `keybindings.json` was read from (a `Ctrl+E` bound to the editor in the
/// named folder's file opened it, measured in cxfix3's sandbox), `HOME`,
/// which there didn't but is held as well, and
/// `CLAUDE_CODE_REMOTE_SETTINGS_PATH`, which an internal build reads for
/// where it caches server-managed settings and the public builds ignore
/// (issue #2131).
pub const CLAUDE_MOVING_ENV: [&str; 3] =
    ["HOME", "CLAUDE_CONFIG_DIR", CLAUDE_REMOTE_SETTINGS_PATH_ENV];

/// The variables that, set in Codex's `$CODEX_HOME/.env`, can move the home
/// Codex reads its key bindings and keeps its editor folder in, or the
/// folder [`codex_home_checkable`] judges (the revcxfix2 review's LOW-1):
/// `HOME`, `CODEX_HOME` and `TMPDIR`. Not run on a real Codex.
pub const CODEX_MOVING_ENV: [&str; 3] = ["HOME", "CODEX_HOME", "TMPDIR"];

/// Claude Code's `env` sources as the spawn path read them, before the child
/// existed (A-20d-1b's rule for `keybindings.json`, applied to them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeEnvBaseline {
    pub sources: Vec<ClaudeEnvSource>,
    pub read: ClaudeEnvRead,
}

impl ClaudeEnvBaseline {
    /// The sources for the spawn's environment `env` and working directory
    /// `cwd`, read now ([`read_claude_env_settled`]). File I/O: no lock
    /// held.
    pub fn at_spawn(
        env: impl Fn(&str) -> Option<OsString>,
        cwd: &Path,
    ) -> Result<ClaudeEnvBaseline, Hold> {
        let sources = claude_env_sources(env, cwd)?;
        let read = read_claude_env_settled(&sources);
        Ok(ClaudeEnvBaseline { sources, read })
    }

    /// The settlement's judgement for the bound agent, with its own
    /// environment `env`, arguments `args` (after the program; `None` when
    /// they couldn't be read) and working directory `cwd`: the same sources
    /// as the spawn's, else [`Hold::Changed`]; no settings source on its
    /// arguments, else [`Hold::Editor`]; a read now that is the spawn's,
    /// else [`Hold::Changed`]; and the spawn's read passing
    /// [`claude_env_guard`]. File I/O and [`read_claude_env_settled`]'s
    /// sleeps: no lock held.
    pub fn bound(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
        args: Option<&[OsString]>,
        cwd: Option<&Path>,
    ) -> Result<(), Hold> {
        let (Some(args), Some(cwd)) = (args, cwd) else {
            return Err(Hold::Unmeasured);
        };
        if claude_env_sources(env, cwd)? != self.sources {
            return Err(Hold::Changed);
        }
        if claude_args_move_settings(args) {
            return Err(Hold::Editor);
        }
        if read_claude_env_settled(&self.sources) != self.read {
            return Err(Hold::Changed);
        }
        claude_env_guard(&self.read)
    }
}

/// Claude Code's `env` sources for one generation after its settlement: the
/// spawn's read, which [`ClaudeEnv::check`] compares each later read with.
#[derive(Debug)]
pub struct ClaudeEnv {
    sources: Vec<ClaudeEnvSource>,
    at_spawn: ClaudeEnvRead,
    changed: AtomicBool,
}

impl ClaudeEnv {
    /// A generation's `env` sources from its spawn baseline, once
    /// [`ClaudeEnvBaseline::bound`] passed.
    pub fn new(baseline: &ClaudeEnvBaseline) -> ClaudeEnv {
        ClaudeEnv {
            sources: baseline.sources.clone(),
            at_spawn: baseline.read.clone(),
            changed: AtomicBool::new(false),
        }
    }

    /// Reads the sources again, before an admission or at a settlement,
    /// retrying a file that reads as a write caught half done
    /// ([`read_claude_env_settled`]). A read that still differs from the
    /// spawn's holds this check and every later one ([`Hold::Changed`]), as
    /// [`ClaudeKeymap::check`] does, a file that still can't be parsed
    /// included (the revcxfix2 review's LOW-2: a document Claude Code may
    /// read and the deck can't, such as one with trailing commas, would
    /// otherwise hold one check at a time and pass again once reverted).
    /// What it can't see is a change undone before the next check reads it.
    /// It does file I/O and the retries' sleeps: call it with no lock held,
    /// off the executor.
    pub fn check(&self) -> Result<(), Hold> {
        if self.changed.load(Ordering::SeqCst) {
            return Err(Hold::Changed);
        }
        if read_claude_env_settled(&self.sources) == self.at_spawn {
            return claude_env_guard(&self.at_spawn);
        }
        self.changed.store(true, Ordering::SeqCst);
        Err(Hold::Changed)
    }
}

/// The sources one Codex launch reads its key bindings from (R6 §9.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexSources {
    /// `$CODEX_HOME/config.toml`.
    pub config: PathBuf,
    /// The selected profile's `$CODEX_HOME/<name>.config.toml`.
    pub profile: Option<PathBuf>,
    /// The trusted project files for the pane's cwd, lowest precedence
    /// first.
    pub projects: Vec<PathBuf>,
    /// Each `-c key=value`, in command-line order.
    pub overrides: Vec<String>,
    /// `$CODEX_HOME/.env`, which Codex loads into its own environment as it
    /// starts ([`codex_dotenv_guard`]): no key binding, but it can name the
    /// editor.
    pub dotenv: PathBuf,
}

impl CodexSources {
    /// The sources of a launch with `args` (the arguments after the
    /// program), `codex_home` and the trusted `projects`. `-c`/`--config`
    /// and `-p`/`--profile` are read in their separate, `=` and attached
    /// short forms; a flag missing its value, or one that isn't UTF-8, is
    /// [`Hold::Unparsable`].
    pub fn from_launch(
        codex_home: &Path,
        args: &[OsString],
        projects: Vec<PathBuf>,
    ) -> Result<CodexSources, Hold> {
        let mut profile = None;
        let mut overrides = Vec::new();
        // Longest first, so `-c=k=v` is the value `k=v`.
        const PREFIXES: [(&str, Flag); 6] = [
            ("--config=", Flag::Config),
            ("--profile=", Flag::Profile),
            ("-c=", Flag::Config),
            ("-p=", Flag::Profile),
            ("-c", Flag::Config),
            ("-p", Flag::Profile),
        ];
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let Some(arg) = arg.to_str() else {
                let lossy = arg.to_string_lossy();
                if PREFIXES.iter().any(|(prefix, _)| lossy.starts_with(prefix)) {
                    return Err(Hold::Unparsable);
                }
                continue;
            };
            let (kind, attached) = match arg {
                "-c" | "--config" => (Flag::Config, None),
                "-p" | "--profile" => (Flag::Profile, None),
                "--" => break,
                _ => match PREFIXES.iter().find_map(|(prefix, kind)| {
                    arg.strip_prefix(prefix).map(|rest| (*kind, Some(rest)))
                }) {
                    Some(found) => found,
                    None => continue,
                },
            };
            let value = match attached {
                Some(value) => value,
                None => args
                    .next()
                    .and_then(|v| v.to_str())
                    .ok_or(Hold::Unparsable)?,
            };
            match kind {
                Flag::Config => overrides.push(value.to_string()),
                Flag::Profile => profile = Some(value),
            }
        }
        // The profile comes from `-p`/`--profile` alone. A `profile` key in a
        // loaded file selects nothing on Codex 0.178.0 (PRD #2905 review I2,
        // read in its source and measured contained, with `x.config.toml`
        // rebinding the editor action to F6): in `$CODEX_HOME/config.toml`
        // Codex exits ("legacy `profile = "x"` config is no longer
        // supported"), and a project's `.codex/config.toml` drops it
        // (`PROJECT_LOCAL_CONFIG_DENYLIST`), Ctrl+G still opening the editor.
        let profile = match profile {
            Some("") => return Err(Hold::Unparsable),
            Some(name) => Some(codex_home.join(format!("{name}.config.toml"))),
            None => None,
        };
        Ok(CodexSources {
            config: codex_home.join("config.toml"),
            profile,
            projects,
            overrides,
            dotenv: codex_home.join(".env"),
        })
    }

    /// Reads every file source now. It does file I/O: call it with no lock
    /// held.
    pub fn read(&self) -> CodexRead {
        CodexRead {
            config: read_source(&self.config),
            profile: self.profile.as_deref().map(read_source),
            projects: self.projects.iter().map(|p| read_source(p)).collect(),
            overrides: self.overrides.clone(),
            dotenv: read_source(&self.dotenv),
        }
    }
}

#[derive(Clone, Copy)]
enum Flag {
    Config,
    Profile,
}

/// One read of a launch's sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexRead {
    pub config: SourceRead,
    pub profile: Option<SourceRead>,
    pub projects: Vec<SourceRead>,
    pub overrides: Vec<String>,
    pub dotenv: SourceRead,
}

/// Whether Codex launched with these sources keeps Ctrl+G on the external
/// editor (R5 §7.1, R6 §9.2): `before` read before the spawn, `after` after
/// the first ready frame, merged in `precedence` (the release record's
/// [`EditorProbe::keymap_sources`], lowest first).
pub fn codex_keymap(
    before: &CodexRead,
    after: &CodexRead,
    precedence: &[KeymapSource],
) -> Result<(), Hold> {
    codex_unchanged(before, after)?;
    let present = [
        (
            KeymapSource::CodexConfig,
            before.config != SourceRead::Absent,
        ),
        (KeymapSource::CodexProfile, before.profile.is_some()),
        (
            KeymapSource::CodexProject,
            before
                .projects
                .iter()
                .any(|read| *read != SourceRead::Absent),
        ),
        (KeymapSource::CodexOverride, !before.overrides.is_empty()),
    ];
    if present
        .iter()
        .any(|(kind, present)| *present && !precedence.contains(kind))
    {
        return Err(Hold::Unpinned);
    }
    let mut merged = toml::Table::new();
    for kind in precedence {
        match kind {
            KeymapSource::CodexConfig => layer(&mut merged, &before.config)?,
            KeymapSource::CodexProfile => {
                if let Some(read) = &before.profile {
                    layer(&mut merged, read)?;
                }
            }
            KeymapSource::CodexProject => {
                for read in &before.projects {
                    layer(&mut merged, read)?;
                }
            }
            KeymapSource::CodexOverride => {
                for value in &before.overrides {
                    merge(&mut merged, override_table(value)?);
                }
            }
            KeymapSource::ClaudeKeybindings => return Err(Hold::Unpinned),
        }
    }
    codex_bindings(&merged)
}

/// The separator Codex puts between its status line's items (measured on
/// 0.164.0: `nollm-model default · /var/tmp/…/work`).
pub const CODEX_STATUS_SEPARATOR: &str = " · ";

/// How Codex 0.164.0 spells `cwd` in its status line: `~` for `home`
/// itself, `~/<rest>` below it, else the path as it is
/// (`format_directory_display` with no width and `relativize_to_home`, in
/// `codex-rs/tui` at `rust-v0.164.0`, `6aaac69`: a component-wise prefix of
/// `home` as the environment names it, not canonicalised). With no `home`
/// the absolute path, which is what Codex shows unless the passwd entry's
/// home holds `cwd` ([`codex_session_cwd`] holds a `~` then). `None` for a
/// path that isn't UTF-8, or that holds the separator.
pub fn codex_cwd_display(cwd: &Path, home: Option<&Path>) -> Option<String> {
    let shown = match home.and_then(|home| cwd.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.to_str()?),
        None => cwd.to_str()?.to_string(),
    };
    (!shown.contains(CODEX_STATUS_SEPARATOR)).then_some(shown)
}

/// The most entries [`codex_separator_siblings`] reads from one directory;
/// a larger one counts as holding such a sibling.
pub const SIBLING_SCAN_ENTRIES: usize = 65_536;

/// Whether the directory holding `cwd` has an entry whose name is `cwd`'s
/// own name followed by [`CODEX_STATUS_SEPARATOR`] and is a directory, or a
/// symlink to one (the Greptile review's P1 on issue #2130): a directory
/// Codex could be moved into whose status line reads as `cwd` and a thread
/// name. An entry whose type can't be read counts. For `/` itself, an entry of `/`
/// whose name starts with the separator. A directory that can't be read,
/// or holds more than [`SIBLING_SCAN_ENTRIES`] entries, counts as holding
/// one, which can only hold more checks. File I/O, unbounded in time like
/// [`read_source`]: call it with no lock held.
pub fn codex_separator_siblings(cwd: &Path) -> bool {
    let (dir, name) = match (cwd.parent(), cwd.file_name()) {
        (Some(parent), Some(name)) => (parent, name.to_string_lossy()),
        _ => (cwd, "".into()),
    };
    let prefix = format!("{name}{CODEX_STATUS_SEPARATOR}");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut seen = 0usize;
    for entry in entries {
        seen += 1;
        if seen > SIBLING_SCAN_ENTRIES {
            return true;
        }
        match entry {
            // Only a directory, a symlink to one included, is somewhere
            // Codex could be moved into; one whose type can't be read
            // counts (Qodo's review on #2407).
            Ok(entry) if entry.file_name().to_string_lossy().starts_with(&prefix) => {
                match std::fs::metadata(entry.path()) {
                    Ok(meta) if !meta.is_dir() => {}
                    _ => return true,
                }
            }
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    false
}

/// Whether Codex's status line `status_line` shows the directory `cwd` the
/// bound Codex started in, `home` its `HOME` (issue #2130). Codex's default
/// status line is `<model> <reasoning> · <directory>`, then ` · <thread
/// name>` once the thread has one; a configured one can hold other items
/// in another order. The items are split at the separator, and exactly one
/// of them may read as a directory (`/…`, `~` or `~/…`):
/// - it is `cwd` as Codex spells it ([`codex_cwd_display`]): `Ok`, unless
///   more items follow it and `separator_siblings` says a directory beside
///   `cwd` is named like `cwd`'s own name, the separator and more
///   ([`codex_separator_siblings`]): Codex in `/srv/proj · copy` draws
///   `<model> · /srv/proj · copy`, which splits as `/srv/proj` and a
///   thread name (the Greptile review's P1), so that is [`Hold::Footer`];
/// - it is another directory, whole: [`Hold::Changed`], which the caller
///   latches ([`CodexReads::session`]);
/// - anything else is [`Hold::Footer`]: no status line, none or two items
///   that read as a directory, one cut short with `…` (Codex truncates the
///   line at the pane's width), a `~` with no `home` to resolve it (Codex
///   then uses the passwd entry's), or a `cwd` it can't spell.
///
/// The status line is Codex's own drawing, and a configured one can show a
/// thread name that reads as a directory; this reads what Codex shows, it
/// doesn't authenticate it.
pub fn codex_session_cwd(
    status_line: Option<&str>,
    cwd: &Path,
    home: Option<&Path>,
    separator_siblings: bool,
) -> Result<(), Hold> {
    let line = status_line.ok_or(Hold::Footer)?;
    let expected = codex_cwd_display(cwd, home).ok_or(Hold::Footer)?;
    let items: Vec<&str> = line.split(CODEX_STATUS_SEPARATOR).collect();
    let mut directories = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.starts_with('/') || **item == "~" || item.starts_with("~/"));
    let (Some((at, &shown)), None) = (directories.next(), directories.next()) else {
        return Err(Hold::Footer);
    };
    if shown == expected {
        if at + 1 < items.len() && separator_siblings {
            return Err(Hold::Footer);
        }
        Ok(())
    } else if shown.ends_with('…') || (home.is_none() && shown.starts_with('~')) {
        Err(Hold::Footer)
    } else {
        Err(Hold::Changed)
    }
}

/// Whether `after` is the same launch's sources as `before` (CX-10b), else
/// [`Hold::Changed`]. Every source compares by its whole read (identity
/// and bytes, [`read_source`]), except that `$CODEX_HOME/config.toml` may
/// also differ by Codex's own bookkeeping and the trust records its startup
/// answers write ([`codex_config_step`]).
pub fn codex_unchanged(before: &CodexRead, after: &CodexRead) -> Result<(), Hold> {
    codex_step(before, after).map(|_| ())
}

/// [`codex_unchanged`], with what the step moved in `config.toml`: nothing
/// for the same read, else Codex's bookkeeping, a trust record or both.
pub fn codex_step(before: &CodexRead, after: &CodexRead) -> Result<CodexStep, Hold> {
    match codex_config_step(&before.config, &after.config) {
        Some(step)
            if before.profile == after.profile
                && before.projects == after.projects
                && before.overrides == after.overrides
                && before.dotenv == after.dotenv =>
        {
            Ok(step)
        }
        _ => Err(Hold::Changed),
    }
}

/// What one accepted step in `$CODEX_HOME/config.toml` moved
/// ([`codex_step`]): Codex's start-up bookkeeping ([`CODEX_BOOKKEEPING`]),
/// a trust record a startup answer writes ([`CODEX_TRUST_WRITES`]), or
/// both. Both false for the same read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexStep {
    pub bookkeeping: bool,
    pub trust: bool,
}

/// The keys Codex writes into its own `$CODEX_HOME/config.toml` as it
/// starts, under `[tui]`, each with the only shape it writes: the one-time
/// screen-reader probe's marker, a boolean (`tui/src/screen_reader.rs`,
/// once per home), and the startup tooltip's shown counts, a table of
/// model slug to count (`tui/src/app/startup_prompts.rs`, raised on each of
/// a home's first starts up to `MODEL_AVAILABILITY_NUX_MAX_SHOW_COUNT`, 4).
/// A `git grep` for either name in both pinned trees (`rust-v0.160.0`
/// `a956835`, `rust-v0.164.0` `6aaac69`; checkouts outside this repository,
/// not vendored here) found it only in the settings structs and the config
/// schema, the config editor, that probe, that tooltip, a sample binary and
/// tests: no hit in the keymap or the key-handling code.
pub const CODEX_BOOKKEEPING: [&str; 2] = ["screen_reader_detection_done", "model_availability_nux"];

/// The trust records Codex writes into its own `$CODEX_HOME/config.toml`
/// when a person answers one of its startup questions, each in the only
/// shape it writes. The guard accepts a record in that shape whoever wrote
/// it: it can't tell Codex's write from another writer's, and doesn't need
/// to, because neither record can move a key binding (below). Measured on
/// Codex 0.178.0 (PRD #2905; contained, a
/// scratch `CODEX_HOME`, each answer's `config.toml` read before and after):
///
/// - `projects`: the folder question's **Trust and continue** adds one
///   table, `[projects."<the git root>"]` holding `trust_level = "trusted"`
///   alone (started in a subfolder, Codex records the repository's root).
///   **Back to Agent Command Center** and Esc write nothing.
/// - `hooks.state`: the hooks question's **Trust all and continue**, `t` in
///   the hook list and `t` on one hook all set `trusted_hash =
///   "sha256:<64 hex>"` on `[hooks.state."<hooks file>:<event>:<i>:<j>"]`,
///   adding the table for a new hook and replacing the hash of a changed one
///   (Codex also writes an empty `[hooks.state]` header). **Continue without
///   trusting** and Esc write nothing.
///
/// The update question's **Skip** writes nothing and **Skip until next
/// version** writes `version.json`, which isn't a key-binding source.
///
/// Neither record can change a key binding or what the composer does with a
/// key. Codex reads its bindings from `tui.keymap` alone ([`codex_keymap`]).
/// A project's trust only decides which of the candidate project files
/// Codex loads, and the deck already reads every candidate whatever its
/// trust, holds when any of them has a `tui.keymap`
/// ([`codex_projects_guard`]) and merges them all, so trusting one makes
/// Codex load nothing the guard hadn't already allowed. A hook's
/// `trusted_hash` only lets a hook already listed in a hooks file run on
/// Codex's lifecycle events; a hook acts on a submitted prompt, a tool call
/// or a turn's end, after the composer has handled the key, and a hook that
/// blocks the deck's line leaves the doorbell's attempt not taken, which its
/// submit evidence sees.
pub const CODEX_TRUST_WRITES: [&str; 2] = ["projects", "hooks.state"];

/// The highest tooltip count Codex writes: it raises a model's count only
/// while it is below `MODEL_AVAILABILITY_NUX_MAX_SHOW_COUNT`, 4, in both
/// pinned releases (`tui/src/app/startup_prompts.rs`, `rust-v0.160.0` :242,
/// `rust-v0.164.0` :246), and the cxkey measurement's counts stopped at 4.
pub const CODEX_NUX_MAX_COUNT: i64 = 4;

/// Whether `config.toml` read as `after` loads what it did as `before`, and
/// what moved: the same read, or (cxkey) a rewrite whose only difference is
/// a step forward in Codex's own bookkeeping ([`CODEX_BOOKKEEPING`],
/// [`codex_bookkeeping_forward`]), in the trust records its startup answers
/// write ([`CODEX_TRUST_WRITES`], [`codex_trust_forward`]), or in both.
/// Both are parsed; everything but those keys, in those shapes, must be
/// equal, so any other key, a bookkeeping or trust key of another shape, an
/// unreadable or unparsable read, a rewrite that moves none of them (a hand
/// edit undone, a touch) and one that moves them in a way Codex doesn't all
/// differ. An absent file loads as an empty one. `None` when they differ.
fn codex_config_step(before: &SourceRead, after: &SourceRead) -> Option<CodexStep> {
    if before == after {
        return Some(CodexStep::default());
    }
    let (rest_before, kept_before) = codex_config_split(before)?;
    let (rest_after, kept_after) = codex_config_split(after)?;
    if rest_before != rest_after {
        return None;
    }
    let bookkeeping = codex_bookkeeping_forward(&kept_before, &kept_after)?;
    let trust = codex_trust_forward(&kept_before, &kept_after)?;
    (bookkeeping || trust).then_some(CodexStep { bookkeeping, trust })
}

/// Whether the trust records `after` holds are ones Codex could have
/// written over `before` ([`CODEX_TRUST_WRITES`]), and whether any moved;
/// `None` when not. A step adds at most one project, as the folder
/// question's answer does, and sets any number of hook hashes, as Trust all
/// does; every record `before` holds is still there, the projects as they
/// were. Nothing in the records is ever removed, and an existing project's
/// table never changes.
fn codex_trust_forward(before: &toml::Table, after: &toml::Table) -> Option<bool> {
    let records = |kept: &toml::Table, key: &str| {
        kept.get(key)
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default()
    };
    let (projects_was, projects_now) = (
        records(before, CODEX_TRUST_WRITES[0]),
        records(after, CODEX_TRUST_WRITES[0]),
    );
    let (hashes_was, hashes_now) = (
        records(before, CODEX_TRUST_WRITES[1]),
        records(after, CODEX_TRUST_WRITES[1]),
    );
    let kept = projects_was
        .iter()
        .all(|(path, was)| projects_now.get(path) == Some(was))
        && hashes_was.keys().all(|key| hashes_now.contains_key(key));
    let projects_added = projects_now.len() - projects_was.len().min(projects_now.len());
    if !kept || projects_added > 1 {
        return None;
    }
    let hashes_moved = hashes_now
        .iter()
        .any(|(key, hash)| hashes_was.get(key) != Some(hash));
    Some(projects_added > 0 || hashes_moved)
}

/// `trust_level = "trusted"` alone: the table the folder question's Trust
/// writes for a project ([`CODEX_TRUST_WRITES`]).
fn codex_trusted_project(value: &toml::Value) -> bool {
    value.as_table().is_some_and(|table| {
        table.len() == 1
            && table.get("trust_level").and_then(toml::Value::as_str) == Some("trusted")
    })
}

/// `sha256:` and 64 lowercase hex digits: the hash the hooks question's
/// trust writes ([`CODEX_TRUST_WRITES`]).
fn codex_hook_hash(value: &toml::Value) -> bool {
    value.as_str().is_some_and(|hash| {
        hash.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
    })
}

/// Whether the bookkeeping `after` is one Codex could have written over
/// `before` (the revcxkey review's M1), as both pinned releases write it:
/// the screen-reader marker set to `true` where it was absent or `false`
/// (`tui/src/screen_reader.rs`, which writes only `true`), and tooltip counts
/// that each stay or rise by exactly 1 to at most [`CODEX_NUX_MAX_COUNT`],
/// an absent count reading as 0 (`tui/src/app/startup_prompts.rs`, which
/// raises one model's count by 1 per start and rewrites the others as they
/// were), so a new model's count is 1, and at most one count moves.
/// No key may go: a marker or a count removed, a marker cleared, a count
/// lowered, raised by more than 1 or past the maximum, a new one other than
/// 1, or two counts moved in one rewrite is not Codex's write (`None`).
/// `Some` says whether anything moved; [`codex_config_step`] requires that
/// something did, here or in the trust records.
fn codex_bookkeeping_forward(before: &toml::Table, after: &toml::Table) -> Option<bool> {
    let marker = |kept: &toml::Table| {
        kept.get(CODEX_BOOKKEEPING[0])
            .and_then(toml::Value::as_bool)
    };
    let (marker_was, marker_now) = (marker(before), marker(after));
    let marker_ok = marker_was == marker_now
        || (matches!(marker_was, None | Some(false)) && marker_now == Some(true));
    // [`codex_config_split`] keeps a table only when every count is an
    // integer, so `as_integer` below fails only for a key that isn't kept.
    let counts = |kept: &toml::Table| {
        kept.get(CODEX_BOOKKEEPING[1])
            .and_then(toml::Value::as_table)
            .cloned()
    };
    let (counts_was, counts_now) = (counts(before), counts(after));
    let table_kept = counts_was.is_none() || counts_now.is_some();
    let (was, now) = (
        counts_was.unwrap_or_default(),
        counts_now.unwrap_or_default(),
    );
    let counts_ok = was.keys().all(|model| now.contains_key(model))
        && now.iter().all(|(model, count)| {
            let Some(count) = count.as_integer() else {
                return false;
            };
            match was.get(model).map(toml::Value::as_integer) {
                None => count == 1,
                Some(Some(prior)) => {
                    count == prior || (count == prior + 1 && count <= CODEX_NUX_MAX_COUNT)
                }
                Some(None) => false,
            }
        });
    // At most one count moves (the revcxkey2 review's NIT-4): each tooltip
    // write raises one model's count (`prepare_startup_tooltip_override`,
    // both pinned trees). A comparison spanning two such writes that moved
    // different models' counts holds too, which fails closed.
    let counts_moved = now
        .iter()
        .filter(|(model, count)| was.get(*model) != Some(*count))
        .count();
    let moved = marker_was != marker_now || counts_moved > 0;
    (marker_ok && table_kept && counts_ok && counts_moved <= 1).then_some(moved)
}

/// `config.toml` parsed, and the bookkeeping and the trust records taken out
/// of it, each only in the shape Codex writes it: the rest, and what was
/// taken out. `None` when it can't be read or parsed. A project's table is
/// taken out only when it is `trust_level = "trusted"` alone
/// ([`codex_trusted_project`]), and a hook's `trusted_hash` only when it is
/// a `sha256:` hash ([`codex_hook_hash`]): the hook's table and its other
/// keys stay, unless the hash was all it held. Tables left empty by that
/// are dropped.
fn codex_config_split(read: &SourceRead) -> Option<(toml::Table, toml::Table)> {
    let mut table: toml::Table = match read {
        SourceRead::Absent => toml::Table::new(),
        SourceRead::Present { contents, .. } => std::str::from_utf8(contents).ok()?.parse().ok()?,
        SourceRead::Unreadable(_) => return None,
    };
    let mut kept = toml::Table::new();
    if let Some(toml::Value::Table(tui)) = table.get_mut("tui") {
        if matches!(tui.get(CODEX_BOOKKEEPING[0]), Some(toml::Value::Boolean(_))) {
            kept.insert(
                CODEX_BOOKKEEPING[0].into(),
                tui.remove(CODEX_BOOKKEEPING[0])?,
            );
        }
        if let Some(toml::Value::Table(counts)) = tui.get(CODEX_BOOKKEEPING[1])
            && counts
                .values()
                .all(|count| count.as_integer().is_some_and(|n| u32::try_from(n).is_ok()))
        {
            kept.insert(
                CODEX_BOOKKEEPING[1].into(),
                tui.remove(CODEX_BOOKKEEPING[1])?,
            );
        }
        if tui.is_empty() {
            table.remove("tui");
        }
    }
    if let Some(toml::Value::Table(projects)) = table.get_mut(CODEX_TRUST_WRITES[0]) {
        let trusted: Vec<String> = projects
            .iter()
            .filter(|(_, value)| codex_trusted_project(value))
            .map(|(path, _)| path.clone())
            .collect();
        let mut taken = toml::Table::new();
        for path in trusted {
            taken.insert(path.clone(), projects.remove(&path)?);
        }
        if projects.is_empty() {
            table.remove(CODEX_TRUST_WRITES[0]);
        }
        kept.insert(CODEX_TRUST_WRITES[0].into(), toml::Value::Table(taken));
    }
    if let Some(toml::Value::Table(hooks)) = table.get_mut("hooks") {
        if let Some(toml::Value::Table(state)) = hooks.get_mut("state") {
            let mut taken = toml::Table::new();
            for (key, entry) in state.iter_mut() {
                if let toml::Value::Table(entry) = entry
                    && entry.get("trusted_hash").is_some_and(codex_hook_hash)
                {
                    taken.insert(key.clone(), entry.remove("trusted_hash")?);
                }
            }
            state.retain(|key, entry| {
                !(taken.contains_key(key) && entry.as_table().is_some_and(toml::Table::is_empty))
            });
            if state.is_empty() {
                hooks.remove("state");
            }
            kept.insert(CODEX_TRUST_WRITES[1].into(), toml::Value::Table(taken));
        }
        if hooks.is_empty() {
            table.remove("hooks");
        }
    }
    Some((table, kept))
}

/// Where Codex keeps its home, from the agent's environment `env`:
/// `$CODEX_HOME`, else `$HOME/.codex`. `None` when the value chosen is
/// empty or relative (the revb21 review's U1-1b), as
/// [`claude_keybindings_path`] holds for Claude Code: Codex doesn't read
/// such a value as the deck would (an empty one falls back to another
/// home, and a relative one resolves against Codex's own directory), so
/// the files the deck would read needn't be the ones Codex loads.
/// Comparing the spawn's value with the bound agent's can't catch that,
/// since both sides carry the same string.
///
/// `None` too when the value chosen isn't UTF-8 (the revc21 review's
/// U1-1c): Codex reads `CODEX_HOME` through `std::env::var`, which
/// refuses such a value, and falls back to `$HOME/.codex` (as
/// `codex_hooks_manage::codex_home` records), so the path as written
/// isn't the one Codex loads. A non-UTF-8 `HOME` holds the same way:
/// how Codex reads one isn't recorded, and holding costs nothing a real
/// home needs.
pub fn codex_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = match env("CODEX_HOME") {
        Some(codex_home) => PathBuf::from(codex_home.into_string().ok()?),
        None => PathBuf::from(env("HOME")?.into_string().ok()?).join(".codex"),
    };
    home.is_absolute().then_some(home)
}

/// The project files Codex may read for a launch in `cwd` (A-20d-1b, R6
/// §9.2's trusted project file), lowest precedence first: `.codex/config.toml`
/// in `cwd` and in each of its ancestors, the root's first, leaving out the
/// one whose `.codex` is `codex_home` (Codex reads that as its own config).
///
/// It is a superset, on purpose. Both pinned releases read a project's
/// `.codex/config.toml` in each directory from the project root down to the
/// cwd, the root found by markers its config may set (`.git` by default),
/// and ignore one in a directory whose project isn't trusted (`rust-v0.160.0`
/// and `rust-v0.164.0`, `codex-rs/config/src/loader/mod.rs`'s
/// `discover_project_layers`, :1639 and :1838; the CODEX_HOME skip at :1684
/// and :1883). The deck resolves neither the root nor the trust, so it reads
/// every directory those rules could pick, and [`codex_projects_guard`]
/// holds wherever which of them Codex loads could matter.
///
/// The `codex_home` comparison is by the path as written: one that differs
/// from Codex's own only through a symlink is kept, which can only hold
/// more. [`Hold::Unmeasured`] for a relative `cwd`: where Codex then looks
/// isn't known.
pub fn codex_project_files(cwd: &Path, codex_home: &Path) -> Result<Vec<PathBuf>, Hold> {
    if !cwd.is_absolute() {
        return Err(Hold::Unmeasured);
    }
    let mut files: Vec<PathBuf> = cwd
        .ancestors()
        .filter(|dir| dir.join(".codex") != codex_home)
        .map(|dir| dir.join(".codex").join("config.toml"))
        .collect();
    files.reverse();
    Ok(files)
}

/// Whether a Codex launch's arguments move its working directory (`-C`,
/// `--cd`, in their separate, `=` and attached forms; nothing after `--`):
/// its project files are then read from a directory the deck doesn't
/// follow.
pub fn codex_moves_cwd(args: &[OsString]) -> bool {
    for arg in args {
        let arg = arg.to_string_lossy();
        if arg == "--" {
            return false;
        }
        if arg == "--cd" || arg.starts_with("--cd=") || arg.starts_with("-C") {
            return true;
        }
    }
    false
}

/// The project-file half of a Codex read (A-20d-1b): a project file that
/// can't be read or parsed holds as such, and one whose table has a
/// `tui.keymap` holds as [`Hold::Unpinned`], since whether Codex loads it
/// depends on the project root and trust the deck doesn't resolve
/// ([`codex_project_files`]). With no keymap in any of them, the project
/// layer can't move a binding whichever of them Codex loads, so merging
/// them all ([`codex_keymap`]) gives the same effective `tui.keymap` as
/// Codex's own layers, though it includes files Codex doesn't load. Absent
/// files allow.
pub fn codex_projects_guard(read: &CodexRead) -> Result<(), Hold> {
    for project in &read.projects {
        match project {
            SourceRead::Absent => {}
            SourceRead::Unreadable(why) => return Err(Hold::Unreadable(*why)),
            SourceRead::Present { contents, .. } => {
                let text = std::str::from_utf8(contents).map_err(|_| Hold::Unparsable)?;
                let table: toml::Table = text.parse().map_err(|_| Hold::Unparsable)?;
                if table
                    .get("tui")
                    .and_then(toml::Value::as_table)
                    .is_some_and(|tui| tui.contains_key("keymap"))
                {
                    return Err(Hold::Unpinned);
                }
            }
        }
    }
    Ok(())
}

/// A Codex launch's sources and their read, taken before its spawn
/// (A-20d-1b, R5 §7.1: "the deck reads them before the spawn").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexBaseline {
    pub sources: CodexSources,
    pub read: CodexRead,
}

impl CodexBaseline {
    /// The sources of a launch with `args` (after the program) in `cwd`,
    /// with `codex_home`, read now. File I/O: no lock held. A launch that
    /// moves its cwd holds as [`Hold::Unpinned`].
    pub fn at_spawn(
        codex_home: &Path,
        args: &[OsString],
        cwd: &Path,
    ) -> Result<CodexBaseline, Hold> {
        let sources = codex_launch(codex_home, args, cwd)?;
        let read = sources.read();
        Ok(CodexBaseline { sources, read })
    }

    /// The baseline against the launch the bound agent actually made, with
    /// `args` in `cwd`: the same sources, or [`Hold::Changed`] (a launcher
    /// that passed other flags, or started Codex in another directory).
    ///
    /// The bound launch may also be the baseline's with the deck's telemetry
    /// shim's own `otel` overrides in front ([`without_shim_otel`], the
    /// revcxkey review's M3): the baseline reads the deck's launch line,
    /// which never passes through the shim, so only this side can carry
    /// them, and they are left out only when what remains is the baseline's
    /// launch.
    ///
    /// A launcher may also pass `-c` options of its own that the deck's
    /// launch line never shows, as `devbox run codex-big`'s script does
    /// (issue #2258). Those are accepted when none of them can set a key
    /// binding ([`keymap_neutral_override`]) and the launch is otherwise the
    /// baseline's: the effective `tui.keymap` the baseline's read checks is
    /// then the bound agent's too.
    pub fn bound(&self, codex_home: &Path, args: &[OsString], cwd: &Path) -> Result<(), Hold> {
        let args = without_embedded_pair(args);
        let launched = codex_sources(codex_home, args, cwd)?;
        if launched == self.sources {
            return Ok(());
        }
        let rest = without_shim_otel(args);
        if let Some(rest) = rest
            && codex_sources(codex_home, rest, cwd)? == self.sources
        {
            return Ok(());
        }
        let launched = match rest {
            Some(rest) => codex_sources(codex_home, rest, cwd)?,
            None => launched,
        };
        if launched.adds_only_neutral_overrides_to(&self.sources) {
            Ok(())
        } else {
            Err(Hold::Changed)
        }
    }
}

/// Whether the `-c key=value` override `value` can't set a key binding:
/// its key's first segment is a bare key other than `tui` (where Codex
/// reads `tui.keymap`), `profile` or `profiles` (which can select or
/// define another layer of settings), and it holds no control character,
/// so a newline can't add a second key after the value (the revcxkey2
/// review's NIT-1). `otel` and `shell_environment_policy` are left to
/// [`without_shim_otel`] and [`without_embedded_pair`], whose shape rules
/// decide the telemetry shim's overrides and the deck wrapper's own pair. A
/// quoted or empty first segment, or an override with no `=`, counts as one
/// that can.
fn keymap_neutral_override(value: &str) -> bool {
    let Some((key, _)) = value.split_once('=') else {
        return false;
    };
    let first = key.split('.').next().unwrap_or_default().trim();
    !first.is_empty()
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && !matches!(
            first,
            "tui" | "profile" | "profiles" | "otel" | "shell_environment_policy"
        )
        && !value.chars().any(char::is_control)
}

impl CodexSources {
    /// Whether these sources are `baseline`'s with only
    /// [`keymap_neutral_override`]s added: the same files, and `baseline`'s
    /// overrides in order among this launch's, every other one neutral.
    fn adds_only_neutral_overrides_to(&self, baseline: &CodexSources) -> bool {
        if self.config != baseline.config
            || self.profile != baseline.profile
            || self.projects != baseline.projects
            || self.dotenv != baseline.dotenv
        {
            return false;
        }
        let mut expected = baseline.overrides.iter().peekable();
        for value in &self.overrides {
            if expected.peek() == Some(&value) {
                expected.next();
            } else if !keymap_neutral_override(value) {
                return false;
            }
        }
        expected.next().is_none()
    }
}

/// A Codex generation's key-binding sources over its life (A-20d-1b,
/// cxkey): the sources the bound agent launched with, and the last read of
/// them that was accepted, first the one before the spawn. Each check reads
/// them again and compares with that last read ([`codex_unchanged`]). An
/// accepted read becomes the last, so Codex's own bookkeeping write is
/// accepted once, and a later rewrite that leaves the bookkeeping as it was
/// (a hand edit undone, which Codex may have reloaded meanwhile) still holds
/// as changed.
///
/// At most [`CODEX_REWRITES_PER_GENERATION`] bookkeeping rewrites and
/// [`CODEX_TRUST_REWRITES_PER_GENERATION`] trust rewrites are accepted per
/// generation, each a step forward from the last accepted read
/// ([`codex_bookkeeping_forward`], [`codex_trust_forward`]); a further one
/// holds. One read whose step moved both counts against both.
///
/// Which way a read lies from the last accepted one is decided by content
/// (the revcxkey2 review's LOW-1): Codex's bookkeeping only moves forward,
/// and so does a project's trust, which is only ever added
/// ([`codex_config_step`] requires a move). A hook's trusted hash replaced
/// by another is the exception: two reads that differ only in that are each
/// a step forward of the other. A read that is the same as the last
/// accepted one is accepted. One that began before the last adoption
/// ([`CodexReads::start_read`]), a read that was in flight when a later one
/// was adopted (the revcxkey review's M2: the daemon's two callers,
/// admission and the observer's re-read, read outside the lock and may take
/// it in either order), is accepted but never adopted when it lags behind
/// the last accepted read, so the last accepted read can't wind back, a
/// replaced hash included (the PRD #2905 review's F1). Otherwise a read that
/// is a step forward of the last accepted one is adopted; one that began
/// after the last adoption and still lags found the file itself stepped
/// back, and holds.
///
/// The first comparison that fails latches (the revcxkey review's H1): it is
/// returned by that check and every later one of the generation, whatever
/// they read, as [`ClaudeKeymap::check`] holds. A held read is never adopted.
/// Without the latch an edit Codex reloaded could be undone after Codex's own
/// bookkeeping write landed over it, and the undone file, whose bookkeeping
/// then differs from the last accepted read, would be accepted while Codex
/// still ran the edit's binding.
///
/// **The session's directory (issue #2130).** Codex's `/cd` and `/worktree`
/// move the directory its session works in without a `chdir` (measured on
/// 0.164.0: `/proc/<pid>/cwd` stays at the spawn directory), and Codex then
/// loads the new directory's project files and rebuilds its keymap from
/// them, which no read of the spawn's sources sees. So each admission also
/// compares the directory Codex's status line shows on the frame the check
/// is admitted on with the bound agent's own directory
/// ([`CodexReads::session`], [`codex_session_cwd`]): a status line naming
/// another directory latches [`Hold::Changed`] like a changed source, and
/// one the deck can't read holds that check ([`Hold::Footer`]).
#[derive(Debug)]
pub struct CodexReads {
    sources: CodexSources,
    /// The bound Codex's own working directory and the `HOME` its
    /// environment names, which Codex's status line spells the directory
    /// from; `None` when the deck has no directory to compare with, which
    /// holds every check ([`Hold::Footer`]).
    session: Option<CodexSession>,
    state: std::sync::Mutex<CodexReadsState>,
}

/// What a Codex generation's status line is compared with (issue #2130).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexSession {
    /// The bound Codex's working directory (`/proc/<pid>/cwd`).
    pub cwd: PathBuf,
    /// `HOME` in the bound Codex's environment, when set and not empty.
    pub home: Option<PathBuf>,
}

#[derive(Debug)]
struct CodexReadsState {
    /// The last read adopted, first the one before the spawn.
    last: CodexRead,
    /// The first comparison that failed, returned by every later check.
    held: Option<Hold>,
    /// How many adopted reads moved Codex's bookkeeping this generation.
    rewrites: u8,
    /// How many adopted reads moved a trust record this generation.
    trust_rewrites: u8,
    /// How many times `last` has changed.
    adoptions: u8,
    /// [`codex_separator_siblings`] for the session's directory as the last
    /// [`CodexReads::check`] found it; `true` until one has.
    siblings: bool,
}

/// The most bookkeeping rewrites of `config.toml` one Codex generation
/// accepts (the revcxkey review's M1): the cxkey measurement saw at most
/// two per start, the screen-reader marker and one tooltip count on a
/// home's first start, one count on each of the next three. A further
/// rewrite holds as changed, which can only refuse more.
pub const CODEX_REWRITES_PER_GENERATION: u8 = 2;

/// The most trust rewrites of `config.toml` one Codex generation adopts
/// ([`CODEX_TRUST_WRITES`]): one per startup question Codex writes trust
/// for, the folder question and the hooks question (Trust all and `t` in
/// the hook list each write once; `t` on one hook writes once per hook). The
/// cap counts adopted reads, not writes: several writes between two checks
/// are one adopted read, so a third trust rewrite seen by a check holds, as
/// changed, which can only refuse more.
pub const CODEX_TRUST_REWRITES_PER_GENERATION: u8 = 2;

impl CodexReads {
    /// A generation's reads from its spawn baseline.
    pub fn new(baseline: &CodexBaseline) -> CodexReads {
        CodexReads::with_session(baseline, None)
    }

    /// [`CodexReads::new`] with the directory its status line is compared
    /// with ([`CodexReads::session`]).
    pub fn with_session(baseline: &CodexBaseline, session: Option<CodexSession>) -> CodexReads {
        CodexReads {
            sources: baseline.sources.clone(),
            session,
            state: std::sync::Mutex::new(CodexReadsState {
                last: baseline.read.clone(),
                held: None,
                rewrites: 0,
                trust_rewrites: 0,
                adoptions: 0,
                siblings: true,
            }),
        }
    }

    /// Reads the sources now and checks them against the last accepted read
    /// (or the latched hold), the project files ([`codex_projects_guard`])
    /// and the effective keymap in `precedence` ([`codex_keymap`]):
    /// [`CodexReads::read`] then [`CodexReads::settle`]. The file I/O comes
    /// before its own lock, which guards only the comparison: call it with
    /// no lock held.
    /// It also scans the session directory's parent
    /// ([`codex_separator_siblings`]) for [`CodexReads::session`], which
    /// does no I/O of its own.
    pub fn check(&self, precedence: &[KeymapSource]) -> Result<(), Hold> {
        if let Some(session) = self.session.as_ref() {
            let siblings = codex_separator_siblings(&session.cwd);
            self.lock().siblings = siblings;
        }
        self.settle(self.read(), precedence)
    }

    /// Whether `status_line`, Codex's status line on the frame a check is
    /// admitted on (`crate::doorbell_screen::codex_status_line`, `None`
    /// for none), still shows the bound Codex's own directory (issue
    /// #2130): [`codex_session_cwd`]. Another directory latches
    /// [`Hold::Changed`] for the rest of the generation, as a changed
    /// source does, and a latched hold is returned whatever the line says;
    /// a line it can't read, or no directory to compare with, holds this
    /// check alone ([`Hold::Footer`]). No I/O.
    pub fn session(&self, status_line: Option<&str>) -> Result<(), Hold> {
        let mut state = self.lock();
        if let Some(hold) = state.held {
            return Err(hold);
        }
        let Some(session) = self.session.as_ref() else {
            return Err(Hold::Footer);
        };
        let compared = codex_session_cwd(
            status_line,
            &session.cwd,
            session.home.as_deref(),
            state.siblings,
        );
        if compared == Err(Hold::Changed) {
            state.held = Some(Hold::Changed);
        }
        compared
    }

    /// Reads the sources now: [`CodexReads::start_read`] then
    /// [`CodexReads::finish_read`]. File I/O: no lock held.
    pub fn read(&self) -> CodexTicket {
        self.finish_read(self.start_read())
    }

    /// The half of [`CodexReads::read`] before the file I/O: notes how many
    /// reads had been adopted when the read began, so a read that lags
    /// behind the last accepted one can be told from a file that stepped
    /// back ([`CodexReads::settle`]). It takes the comparison's lock only to
    /// copy that count.
    pub fn start_read(&self) -> CodexReadStart {
        CodexReadStart {
            adopted: self.lock().adoptions,
        }
    }

    /// The half of [`CodexReads::read`] that reads the files. File I/O: no
    /// lock held.
    pub fn finish_read(&self, start: CodexReadStart) -> CodexTicket {
        CodexTicket {
            adopted: start.adopted,
            read: self.sources.read(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CodexReadsState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Checks `ticket`'s read (the half of [`CodexReads::check`] after the
    /// I/O). A read that is the same as the last accepted one is accepted. A
    /// read that began before a later one was adopted is accepted without
    /// being adopted when the last accepted read is a step forward of it
    /// ([`codex_unchanged`] with the two swapped: a step in Codex's
    /// bookkeeping, in its trust records, or both); that is decided first,
    /// because a replaced hook hash is a step both ways. Else a step forward
    /// of the last accepted read ([`codex_step`]) is accepted and adopted, a
    /// step counting against [`CODEX_REWRITES_PER_GENERATION`] for what it
    /// moved in Codex's bookkeeping and [`CODEX_TRUST_REWRITES_PER_GENERATION`]
    /// for a trust record. Anything else, an edit included, holds and
    /// latches.
    pub fn settle(&self, ticket: CodexTicket, precedence: &[KeymapSource]) -> Result<(), Hold> {
        let CodexTicket { adopted, read: now } = ticket;
        {
            let mut state = self.lock();
            if let Some(hold) = state.held {
                return Err(hold);
            }
            // A read that began before the last adoption is checked as a
            // late one first: a hook hash replaced is a step both ways
            // ([`codex_trust_forward`]), so such a read can also be a step
            // forward of the last, and adopting it would wind the last back.
            let late = adopted < state.adoptions;
            let compared = match codex_step(&state.last, &now) {
                Ok(_) if state.last == now => Ok(()),
                _ if late && codex_unchanged(&now, &state.last).is_ok() => Ok(()),
                Ok(step)
                    if (!step.bookkeeping || state.rewrites < CODEX_REWRITES_PER_GENERATION)
                        && (!step.trust
                            || state.trust_rewrites < CODEX_TRUST_REWRITES_PER_GENERATION) =>
                {
                    state.rewrites += u8::from(step.bookkeeping);
                    state.trust_rewrites += u8::from(step.trust);
                    state.adoptions += 1;
                    state.last = now.clone();
                    Ok(())
                }
                Ok(_) => Err(Hold::Changed),
                Err(hold) => Err(hold),
            };
            if let Err(hold) = compared {
                state.held = Some(hold);
                return Err(hold);
            }
        }
        // A-20d-1b: the project files are a superset of what Codex loads; a
        // keymap in any of them holds.
        codex_projects_guard(&now)?;
        codex_keymap(&now, &now, precedence)
    }
}

/// One read of a Codex generation's sources ([`CodexReads::read`]), with how
/// many reads had been adopted when it began.
#[derive(Debug)]
pub struct CodexTicket {
    adopted: u8,
    read: CodexRead,
}

/// A read of a Codex generation's sources that has begun and not yet read
/// the files ([`CodexReads::start_read`]).
#[derive(Debug)]
pub struct CodexReadStart {
    adopted: u8,
}

/// [`CodexSources::from_launch`] with the project files for `cwd`, for
/// `args` less the deck's own embedded-mode pair ([`without_embedded_pair`]).
/// The spawn's baseline and the bound agent's launch both come through here,
/// so the pair is left out on both sides (A-20d-13).
fn codex_launch(codex_home: &Path, args: &[OsString], cwd: &Path) -> Result<CodexSources, Hold> {
    codex_sources(codex_home, without_embedded_pair(args), cwd)
}

/// [`CodexSources::from_launch`] with the project files for `cwd`, for
/// `args` as given.
fn codex_sources(codex_home: &Path, args: &[OsString], cwd: &Path) -> Result<CodexSources, Hold> {
    if codex_moves_cwd(args) {
        return Err(Hold::Unpinned);
    }
    CodexSources::from_launch(codex_home, args, codex_project_files(cwd, codex_home)?)
}

/// The keys the deck's telemetry shim sets on a Codex's command line, in
/// the order it writes them (`crate::telemetry::launch::codex_args`).
const SHIM_OTEL_KEYS: [&str; 2] = ["otel.trace_exporter", "otel.metrics_exporter"];

/// `args` (after the deck's embedded-mode pair) without the telemetry
/// shim's leading `otel` overrides, or `None` when they don't open with one
/// (the revcxkey review's M3). With an OTLP endpoint configured, the daemon
/// puts its shim first on the `PATH` of the agents it starts with a
/// telemetry run, when their base environment has a `PATH`
/// (`crate::telemetry::exporter`), and the shim runs a Codex called by name
/// with `-c otel.trace_exporter=…` and `-c otel.metrics_exporter=…` after
/// the pair and before the user's own arguments, only when
/// `crate::telemetry::launch::codex_args`'s conditions hold, either of them
/// left out when its signal has no endpoint or a protocol other than HTTP
/// (`crate::telemetry::shim`).
///
/// Only that position and shape is the shim's: `-c` (not another spelling)
/// and the key, in that order, each at most once, whose value is exactly
/// `{otlp-http={endpoint=<string>,protocol="binary"|"json"}}`; and the shim
/// adds nothing when the user's own arguments override `otel`
/// (`codex_overrides_otel`), so overrides followed by one are not left out.
/// An `otel` override sets no key binding, so leaving out one the user
/// wrote in the shim's shape at the front can't hide a rebinding.
fn without_shim_otel(args: &[OsString]) -> Option<&[OsString]> {
    let mut rest = args;
    for key in SHIM_OTEL_KEYS {
        if let [flag, value, after @ ..] = rest
            && flag == "-c"
            && value
                .to_str()
                .is_some_and(|value| shim_otel_value(key, value))
        {
            rest = after;
        }
    }
    (rest.len() < args.len() && !crate::telemetry::launch::codex_overrides_otel(rest))
        .then_some(rest)
}

/// Whether `arg` is `key=` followed by the exporter table the telemetry
/// shim writes: `{otlp-http={endpoint=<string>,protocol="binary"|"json"}}`
/// with no key or table after it. The value is parsed as the document
/// `v = <value>`, and that document must hold `v` alone (the revcxkey2
/// review's NIT-1): a value that goes on past the table, with a newline and
/// another key, is not the shim's. What TOML ignores after the table (a
/// comment, blanks, a newline) is accepted, which can carry no key binding
/// (the revcxkey3 review's NIT-A).
fn shim_otel_value(key: &str, arg: &str) -> bool {
    let Some(value) = arg
        .strip_prefix(key)
        .and_then(|rest| rest.strip_prefix('='))
    else {
        return false;
    };
    let Ok(mut table) = format!("v = {value}").parse::<toml::Table>() else {
        return false;
    };
    let Some(toml::Value::Table(exporter)) = table.remove("v") else {
        return false;
    };
    if !table.is_empty() {
        return false;
    }
    let Some(toml::Value::Table(http)) = exporter.get("otlp-http") else {
        return false;
    };
    exporter.len() == 1
        && http.len() == 2
        && http.get("endpoint").is_some_and(toml::Value::is_str)
        && http
            .get("protocol")
            .and_then(toml::Value::as_str)
            .is_some_and(|p| p == "binary" || p == "json")
}

/// `args` (after the program) without #2002's embedded-mode pair
/// (`crate::wrap::CODEX_EMBEDDED_ARGS`) when they open with it, else
/// unchanged. Below the deck's `wrap` a direct Codex's argv opens with the
/// pair while the launch line the baseline reads may not carry it (the
/// installation adds it only with the editor's variables), so keeping it
/// would hold every wrapped Codex as changed.
///
/// Only one leading copy of exactly those two words is stripped. The wrapper
/// (`wrap::launch_args`) and the installation (`Installation::command`) put
/// the pair first, and only when the arguments don't already open with it,
/// and the telemetry shim keeps it first, so a launch carries at most one
/// deck pair and it is at the front, where its `-c` can't be another
/// option's value. The same words anywhere else, a second leading copy,
/// another spelling (`--config`, `-c=`) or another value were written by the
/// user and stay sources. A user's own leading copy is indistinguishable
/// from the deck's and is stripped too: it sets no key binding.
fn without_embedded_pair(args: &[OsString]) -> &[OsString] {
    if crate::wrap::opens_with_codex_embedded_args(args) {
        &args[crate::wrap::CODEX_EMBEDDED_ARGS.len()..]
    } else {
        args
    }
}

/// A generation's key-binding sources read before its spawn (A-20d-1b): what
/// each later read is compared with, so a change made after the spawn and
/// before the deck first reads them is seen, rather than becoming the
/// baseline. One per agent the generation may turn out to be: a wrapper's
/// agent is learned only after its spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapBaseline {
    /// Claude Code's `keybindings.json` and its read.
    pub claude: Result<(PathBuf, SourceRead), Hold>,
    /// The files Claude Code copies an `env` map from, and their read (the
    /// revcxfix review's MEDIUM-A).
    pub claude_env: Result<ClaudeEnvBaseline, Hold>,
    pub codex: Result<CodexBaseline, Hold>,
}

impl KeymapBaseline {
    /// Read now, before the spawn, for the agents named: the spawn's
    /// environment `env` (its own variables over the daemon's), its
    /// arguments `args` (after the program) and its working directory
    /// `cwd`. An agent not named is [`Hold::Unmeasured`]. File I/O: no lock
    /// held.
    pub fn at_spawn(
        claude: bool,
        codex: bool,
        env: impl Fn(&str) -> Option<OsString>,
        args: &[OsString],
        cwd: &Path,
    ) -> KeymapBaseline {
        KeymapBaseline {
            claude: if claude {
                claude_keybindings_path(&env).map(|path| {
                    let read = read_source(&path);
                    (path, read)
                })
            } else {
                Err(Hold::Unmeasured)
            },
            claude_env: if claude {
                ClaudeEnvBaseline::at_spawn(&env, cwd)
            } else {
                Err(Hold::Unmeasured)
            },
            codex: if codex {
                codex_home(&env)
                    .ok_or(Hold::Unmeasured)
                    .and_then(|home| CodexBaseline::at_spawn(&home, args, cwd))
            } else {
                Err(Hold::Unmeasured)
            },
        }
    }
}

/// The variables that pick an agent's key-binding files (the reva21
/// review's U1-1): Claude Code's `HOME` and `CLAUDE_CONFIG_DIR`, Codex's
/// `HOME` and `CODEX_HOME`.
pub const KEYMAP_ENV: [&str; 3] = ["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME"];

/// The variables an agent picks its external editor from
/// ([`editor_is_helper`]).
pub const EDITOR_ENV: [&str; 2] = ["VISUAL", "EDITOR"];

/// The prefix of the deck's own variables, which a file an agent copies
/// variables from as it starts (Claude Code's settings `env`, Codex's
/// `$CODEX_HOME/.env`) must not set (the revcxfix3 review's NEW-1). The
/// editor helper takes the check's generation from
/// `DOT_AGENT_DECK_EDITOR_GEN` in its own environment, which it inherits
/// from the agent; one set there names a generation the deck never armed,
/// and the helper then opens the person's saved editor in the pane, as it
/// does for their own Ctrl+G. The whole prefix holds rather than the
/// helper's own `DOT_AGENT_DECK_EDITOR_`: the others (the pane, the
/// sockets, the hooks' binary) wire the agent to the deck, and are set in
/// the environment the deck or its agent starts from, where one set in
/// these files would override them.
pub const DECK_ENV_PREFIX: &str = "DOT_AGENT_DECK_";

/// Whether `name` starts with [`DECK_ENV_PREFIX`], in any case.
fn names_deck_variable(name: &[u8]) -> bool {
    name.get(..DECK_ENV_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(DECK_ENV_PREFIX.as_bytes()))
}

/// A lookup over a process's own environment `environ`, as
/// `/proc/<pid>/environ` lists it, for the variables in [`KEYMAP_ENV`] and
/// [`EDITOR_ENV`] and the helper's generation
/// ([`super::install::GENERATION_ENV`]): the first value a name has, as
/// `getenv` answers. A name in any of them listed twice with different
/// values holds as [`Hold::Unmeasured`]: which one the agent's runtime
/// reads isn't measured, and for the generation the reader that matters is
/// the helper, which an agent that rebuilds its editor's environment
/// (Rust's `Command` does, keeping the last entry) can hand the other one
/// (the revcxfix4 review's LOW-1).
pub fn environ_lookup(
    environ: &[(OsString, OsString)],
) -> Result<impl Fn(&str) -> Option<OsString> + '_, Hold> {
    for name in KEYMAP_ENV
        .into_iter()
        .chain(EDITOR_ENV)
        .chain([super::install::GENERATION_ENV])
    {
        let mut values = environ.iter().filter(|(k, _)| k == name).map(|(_, v)| v);
        if let Some(first) = values.next()
            && values.any(|v| v != first)
        {
            return Err(Hold::Unmeasured);
        }
    }
    Ok(move |name: &str| {
        environ
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    })
}

/// Whether the editor a Codex's Ctrl+G opens, selected from its own
/// environment `env` ([`environ_lookup`]) as Codex selects it, is exactly
/// `helper` (the revcxact review's HIGH-1). The deck puts its helper in
/// `VISUAL` and `EDITOR` only in the spawn's environment, and a shell's
/// start-up file (zsh's `.zshenv` and fish's `config.fish` run for a `-c`
/// command too, which the deck's Codex line is) or a launcher
/// (`VISUAL=nvim codex`, `env VISUAL=… codex`, a wrapper script) can give
/// Codex another. A probe would then open that editor in the person's pane,
/// and a Codex check's held input is released only by the helper's return,
/// so the pane would stay held until the agent is replaced.
///
/// Codex's selection (`EditorSelection::Codex`, M34, the 0.164.0
/// evidence's `editor-probe/README.md`): a set `VISUAL`, else a set
/// `EDITOR`; a set but empty one is an error, not a fall-through, and with
/// neither set Codex opens nothing. The value is split in shell words as
/// Codex splits it ([`super::helper::split_shell_words`]), and the words
/// must be exactly one, byte for byte the helper's path. Anything else,
/// an error or an unsplittable value included, holds as [`Hold::Editor`].
///
/// It reads the environment the agent was started with: a value the agent
/// sets in its own process afterwards isn't seen.
#[cfg(target_os = "linux")]
pub fn codex_editor_is_helper(
    env: impl Fn(&str) -> Option<OsString>,
    helper: &Path,
) -> Result<(), Hold> {
    let value = env("VISUAL")
        .or_else(|| env("EDITOR"))
        .ok_or(Hold::Editor)?;
    if value.is_empty() {
        return Err(Hold::Editor);
    }
    match super::helper::split_shell_words(&value).as_deref() {
        Some([only]) if only.as_os_str() == helper.as_os_str() => Ok(()),
        _ => Err(Hold::Editor),
    }
}

/// Whether `$CODEX_HOME/.env`, as read, leaves Codex's editor to the
/// environment it was started with (the revcxfix review's MEDIUM-B). Codex
/// 0.164.0 loads that file as it starts and sets its variables over the
/// ones it inherited: run in a sandbox HOME with `VISUAL=<a recorder>` in
/// it, Ctrl+G ran the recorder, also over an inherited `VISUAL` and in the
/// `export` and quoted forms, and with `EDITOR=` alone; with no `.env` it
/// drew its "Cannot open external editor" line. So an absent file passes,
/// one that can't be read holds, and one that names the editor's variables
/// holds as [`Hold::Editor`]. The test is a raw scan rather than a parse,
/// so that every quoting, `export` and spacing form holds: any word of
/// letters, digits and `_` that is `VISUAL` or `EDITOR` in any case, on any
/// line, a comment's included, holds, and so does a word that starts with
/// [`DECK_ENV_PREFIX`], which Codex would set over the generation the deck
/// gave its editor helper (the revcxfix3 review's NEW-1): matched in its
/// case, as Codex sets it and the helper reads it. A word that is exactly
/// one of [`CODEX_MOVING_ENV`] holds as [`Hold::Unmeasured`]: matched in
/// its case, as Codex sets it, so a value naming a folder under `/home`
/// doesn't.
pub fn codex_dotenv_guard(read: &SourceRead) -> Result<(), Hold> {
    match read {
        SourceRead::Absent => Ok(()),
        SourceRead::Unreadable(_) => Err(Hold::Editor),
        SourceRead::Present { contents, .. } => {
            let words = || contents.split(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
            let names_editor = words().any(|word| {
                EDITOR_ENV
                    .iter()
                    .any(|name| word.eq_ignore_ascii_case(name.as_bytes()))
                    || word.starts_with(DECK_ENV_PREFIX.as_bytes())
            });
            if names_editor {
                return Err(Hold::Editor);
            }
            if words().any(|word| CODEX_MOVING_ENV.iter().any(|name| word == name.as_bytes())) {
                return Err(Hold::Unmeasured);
            }
            Ok(())
        }
    }
}

/// Whether a Codex whose home is `home` (`$CODEX_HOME`, else `~/.codex`, as
/// the bound native's own environment names it: [`codex_home`]), started in
/// `cwd` with `tmpdir` its `TMPDIR` and `roots` the folders its launch adds
/// to what its sandbox may write ([`codex_writable_roots`]), can be checked
/// at all (the user's ruling Q227b on the revcxact review's STOP-1
/// follow-up, issue #2127). Codex hands its editor a file in the first of
/// `$CODEX_HOME`, `~/.codex` and `<cwd>/.codex` its own sandbox can't
/// write, and the deck reads only `$CODEX_HOME/editor`. Under
/// `workspace-write` the cwd, each added root, `/tmp` and `$TMPDIR` are
/// writable, and a root's own top-level `.codex` is kept read-only (for an
/// added root, when it exists, as a home that resolves does), so a home
/// under any of them, other than a root's `.codex` itself, sends the file
/// elsewhere: the helper is refused the file's shape, exits 1, and Codex
/// draws `Failed to open editor` at each check. This holds such a
/// generation before any check, so no key is typed and no helper runs.
/// Measured on Codex 0.164.0 (`--add-dir`, absolute and relative,
/// `writable_roots` in `config.toml` and in `-c`, an added root's own
/// `.codex`): `docs/develop/doorbell-admission.md`, the Codex activation's
/// item 8.
///
/// Paths are compared resolved (`canonicalize`, symlinks followed): a home
/// reached through a symlink is judged where it lands. The home, the cwd,
/// `/tmp` or a `TMPDIR` that can't be resolved, `TMPDIR` set but empty or
/// relative included, holds. An added root that doesn't exist can't hold
/// an existing home and is passed over; one that exists and can't be
/// resolved holds. It accepts no new path: a home outside all of them is
/// still read only as `$CODEX_HOME/editor` by the export rule. What it
/// doesn't see: Codex's sandbox mode (a home it holds can be one Codex's
/// sandbox wouldn't write, under `read-only` or `danger-full-access`, or
/// under `/tmp` with `exclude_slash_tmp`), its read-only carve-outs other
/// than `.codex`, and a permissions profile (`default_permissions`), which
/// can only hold more or leave the case as it was.
pub fn codex_home_checkable(
    home: &Path,
    cwd: &Path,
    tmpdir: Option<&std::ffi::OsStr>,
    roots: &[PathBuf],
) -> Result<(), Hold> {
    let resolve = |path: &Path| std::fs::canonicalize(path).map_err(|_| Hold::CodexHome);
    let home = resolve(home)?;
    let editor = home.join(super::path_rule::CODEX_EDITOR_DIR);
    let mut writable = vec![resolve(cwd)?];
    for root in roots {
        match std::fs::canonicalize(root) {
            Ok(root) => writable.push(root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Hold::CodexHome),
        }
    }
    // A root inside the home's `editor` makes Codex skip the home as well.
    if writable.iter().any(|root| {
        (home.starts_with(root) && home != root.join(".codex")) || root.starts_with(&editor)
    }) {
        return Err(Hold::CodexHome);
    }
    let mut temporary = vec![resolve(Path::new("/tmp"))?];
    if let Some(tmpdir) = tmpdir {
        let tmpdir = Path::new(tmpdir);
        if !tmpdir.is_absolute() {
            return Err(Hold::CodexHome);
        }
        temporary.push(resolve(tmpdir)?);
    }
    if temporary.iter().any(|dir| home.starts_with(dir)) {
        return Err(Hold::CodexHome);
    }
    Ok(())
}

/// The folders a Codex launch adds to what its sandbox may write, for
/// [`codex_home_checkable`] (issue #2127): every
/// `sandbox_workspace_write.writable_roots` in the launch's sources as the
/// spawn read them (`read`, with their paths in `sources`) and in each
/// `-c` of `args` (the bound agent's arguments after the program, so a
/// launcher's own `-c` counts), and each `--add-dir` of `args`.
///
/// A union, not Codex's merge: a root one layer sets and a later one
/// replaces is still held, which can only hold more. A path is taken as
/// Codex resolves it, and where the deck can't tell which base Codex uses,
/// under each it might: `~` and `~/…` from `home` (the bound agent's
/// `HOME`; none to resolve them with holds), a relative path both under
/// `cwd` and under the folder of the file that names it. A source that
/// can't be read or parsed, a `writable_roots` that isn't a list of
/// strings, and a `--add-dir` that isn't UTF-8 or is missing its value
/// hold. A `writable_roots` under another table (a legacy
/// `[profiles.<name>]`) is read too.
pub fn codex_writable_roots(
    sources: &CodexSources,
    read: &CodexRead,
    args: &[OsString],
    cwd: &Path,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>, Hold> {
    let mut roots = Vec::new();
    let mut add = |path: &str, base: Option<&Path>| -> Result<(), Hold> {
        let path = if path == "~" {
            home.ok_or(Hold::CodexHome)?.to_path_buf()
        } else if let Some(rest) = path.strip_prefix("~/") {
            home.ok_or(Hold::CodexHome)?
                .join(rest.trim_start_matches('/'))
        } else {
            PathBuf::from(path)
        };
        if path.is_absolute() {
            roots.push(path);
        } else {
            roots.push(cwd.join(&path));
            if let Some(base) = base {
                roots.push(base.join(&path));
            }
        }
        Ok(())
    };
    let files = std::iter::once((&sources.config, &read.config))
        .chain(sources.profile.iter().zip(read.profile.iter()))
        .chain(sources.projects.iter().zip(read.projects.iter()));
    for (path, source) in files {
        let table = match source {
            SourceRead::Absent => continue,
            SourceRead::Unreadable(why) => return Err(Hold::Unreadable(*why)),
            SourceRead::Present { contents, .. } => std::str::from_utf8(contents)
                .map_err(|_| Hold::Unparsable)?
                .parse::<toml::Table>()
                .map_err(|_| Hold::Unparsable)?,
        };
        for root in writable_roots_in(&table)? {
            add(root, path.parent())?;
        }
    }
    // The `-c` values, read as `CodexSources` reads them for the key
    // bindings; the home it is given names only files this doesn't read.
    for value in CodexSources::from_launch(cwd, args, Vec::new())?.overrides {
        for root in writable_roots_in(&override_table(&value)?)? {
            add(root, None)?;
        }
    }
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        let Some(arg) = arg.to_str() else {
            if arg.to_string_lossy().starts_with("--add-dir") {
                return Err(Hold::Unparsable);
            }
            continue;
        };
        if arg == "--" {
            break;
        }
        if arg == "--add-dir" {
            let value = words
                .next()
                .and_then(|v| v.to_str())
                .ok_or(Hold::Unparsable)?;
            add(value, None)?;
        } else if let Some(value) = arg.strip_prefix("--add-dir=") {
            add(value, None)?;
        }
    }
    Ok(roots)
}

/// Every `writable_roots` list under a `sandbox_workspace_write` table in
/// `table`, at any depth; one that isn't a list of strings, or a
/// `sandbox_workspace_write` that isn't a table, holds as
/// [`Hold::Unparsable`].
fn writable_roots_in(table: &toml::Table) -> Result<Vec<&str>, Hold> {
    let mut found = Vec::new();
    for (key, value) in table {
        let toml::Value::Table(inner) = value else {
            if key == "sandbox_workspace_write" {
                return Err(Hold::Unparsable);
            }
            continue;
        };
        if key == "sandbox_workspace_write"
            && let Some(roots) = inner.get("writable_roots")
        {
            let toml::Value::Array(roots) = roots else {
                return Err(Hold::Unparsable);
            };
            for root in roots {
                found.push(root.as_str().ok_or(Hold::Unparsable)?);
            }
        }
        found.extend(writable_roots_in(inner)?);
    }
    Ok(found)
}
/// [`codex_editor_is_helper`] for Claude Code, with its selection
/// (`EditorSelection::ClaudeCode`, M22, M23): a non-empty `VISUAL`, else a
/// non-empty `EDITOR`, else the first of `code`, `vi` and `nano` on `PATH`,
/// which is never the helper; the value split on literal spaces with empty
/// words dropped. Exactly one word, byte for byte the helper's path, or
/// [`Hold::Editor`].
///
/// A Claude Code pane whose command has arguments runs under `$SHELL -c`
/// as a Codex line does, so a shell start-up file reaches it the same way.
/// Where the person's typing is held behind an unmatched Claude probe, the
/// lapse ([`super::query_ledger::T_TRIGGER`]) releases nothing (it only
/// lets a retry replace a probe that holds nothing), so that pane is held
/// until the agent restarts too. Claude Code also copies the `env` maps of
/// its settings files into its own environment when it starts, which this
/// environment read doesn't see: [`claude_env_guard`] holds those.
#[cfg(target_os = "linux")]
pub fn claude_editor_is_helper(
    env: impl Fn(&str) -> Option<OsString>,
    helper: &Path,
) -> Result<(), Hold> {
    let value = env("VISUAL")
        .filter(|v| !v.is_empty())
        .or_else(|| env("EDITOR").filter(|v| !v.is_empty()))
        .ok_or(Hold::Editor)?;
    match super::helper::split_spaces(&value).as_slice() {
        [only] if only.as_os_str() == helper.as_os_str() => Ok(()),
        _ => Err(Hold::Editor),
    }
}

/// Whether the bound agent's own environment `env` gives its editor helper
/// the generation the deck spawned it under, `generation`
/// (`DOT_AGENT_DECK_EDITOR_GEN`, the revcxfix3 review's NEW-1 by another
/// route). The helper takes its generation from the environment it
/// inherits; one set again between the deck and the agent (a shell's
/// start-up file, a launcher) names a generation the deck never armed, and
/// the helper then opens the person's saved editor on the check's Ctrl+G.
/// Any other value, or none, holds as [`Hold::Editor`]. Like
/// [`claude_editor_is_helper`], it reads the environment the agent was
/// started with: what Claude Code's settings `env` and Codex's `.env` set
/// as they start is [`claude_env_guard`]'s and [`codex_dotenv_guard`]'s.
pub fn generation_is_own(
    env: impl Fn(&str) -> Option<OsString>,
    generation: &str,
) -> Result<(), Hold> {
    match env(super::install::GENERATION_ENV) {
        Some(value) if value == generation => Ok(()),
        _ => Err(Hold::Editor),
    }
}

/// The editor check for an agent whose release's record selects its
/// editor by `selection`: [`claude_editor_is_helper`] or
/// [`codex_editor_is_helper`].
#[cfg(target_os = "linux")]
pub fn editor_is_helper(
    selection: crate::doorbell_activation::EditorSelection,
    env: impl Fn(&str) -> Option<OsString>,
    helper: &Path,
) -> Result<(), Hold> {
    match selection {
        crate::doorbell_activation::EditorSelection::ClaudeCode => {
            claude_editor_is_helper(env, helper)
        }
        crate::doorbell_activation::EditorSelection::Codex => codex_editor_is_helper(env, helper),
    }
}

impl KeymapBaseline {
    /// Claude Code's spawn read, when the bound agent's own environment `env`
    /// still names the file it was read from; [`Hold::Changed`] when it
    /// names another, and the path's own hold when it names none.
    pub fn claude_bound(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<(&Path, &SourceRead), Hold> {
        let (path, read) = self.claude.as_ref().map_err(|hold| *hold)?;
        match claude_keybindings_path(env) {
            Ok(now) if now == *path => Ok((path, read)),
            Ok(_) => Err(Hold::Changed),
            Err(hold) => Err(hold),
        }
    }

    /// Claude Code's `env` sources, judged for the bound agent
    /// ([`ClaudeEnvBaseline::bound`]).
    pub fn claude_env_bound(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
        args: Option<&[OsString]>,
        cwd: Option<&Path>,
    ) -> Result<&ClaudeEnvBaseline, Hold> {
        let baseline = self.claude_env.as_ref().map_err(|hold| *hold)?;
        baseline.bound(env, args, cwd).map(|()| baseline)
    }

    /// Codex's spawn baseline, when the bound agent launched with the same
    /// sources ([`CodexBaseline::bound`]): its arguments `args` after the
    /// program, its working directory `cwd` and the home its own
    /// environment `env` names ([`environ_lookup`]). No
    /// home, no `cwd`, or arguments that couldn't be read (`None`: an
    /// unreadable or over-long command line, which may carry a `-c`
    /// override the deck never saw) hold as unmeasured.
    pub fn codex_bound(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
        args: Option<&[OsString]>,
        cwd: Option<&Path>,
    ) -> Result<&CodexBaseline, Hold> {
        let codex = self.codex.as_ref().map_err(|hold| *hold)?;
        let (Some(home), Some(args), Some(cwd)) = (codex_home(env), args, cwd) else {
            return Err(Hold::Unmeasured);
        };
        codex.bound(&home, args, cwd).map(|()| codex)
    }
}

fn layer(merged: &mut toml::Table, read: &SourceRead) -> Result<(), Hold> {
    match read {
        SourceRead::Absent => Ok(()),
        SourceRead::Unreadable(why) => Err(Hold::Unreadable(*why)),
        SourceRead::Present { contents, .. } => {
            let text = std::str::from_utf8(contents).map_err(|_| Hold::Unparsable)?;
            let table: toml::Table = text.parse().map_err(|_| Hold::Unparsable)?;
            merge(merged, table);
            Ok(())
        }
    }
}

/// `-c key=value` as the table it sets: the key a dotted path, the value
/// TOML, or a string when it doesn't parse as TOML.
fn override_table(arg: &str) -> Result<toml::Table, Hold> {
    let (key, value) = arg.split_once('=').ok_or(Hold::Unparsable)?;
    let path: Vec<&str> = key.trim().split('.').map(str::trim).collect();
    if path.iter().any(|p| p.is_empty()) {
        return Err(Hold::Unparsable);
    }
    let value = format!("v = {}", value.trim())
        .parse::<toml::Table>()
        .ok()
        .and_then(|mut t| t.remove("v"))
        .unwrap_or_else(|| toml::Value::String(value.trim().to_string()));
    let mut table = toml::Table::new();
    let (first, rest) = path.split_first().expect("non-empty");
    let value = rest.iter().rev().fold(value, |inner, segment| {
        let mut table = toml::Table::new();
        table.insert((*segment).to_string(), inner);
        toml::Value::Table(table)
    });
    table.insert((*first).to_string(), value);
    Ok(table)
}

/// Lays `over` on `base`: tables merge key by key, anything else replaces.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(over)) => merge(base, over),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// The `tui.keymap` contexts and their actions that both pinned Codex
/// releases accept: `TuiKeymap` and its context structs in
/// `codex-rs/config/src/tui_keymap.rs` at `rust-v0.160.0` (`a956835d`) and
/// `rust-v0.164.0` (`6aaac694`), quoted with their line numbers from the
/// same pinned checkouts as the tester's source bundles, in
/// `.dot-agent-deck/sources/codex-keymap.md`. Each context cites the
/// `TuiKeymap` field and the struct, each action its field, as
/// `<0.160 line>, <0.164 line>`. A name only one release has (0.164's
/// `global.leader`, `chat.open_presets`, `agents.fork` and
/// `agents.toggle_pin`) isn't listed, so it holds.
pub const CODEX_KEYMAP: &[(&str, &[&str])] = &[
    // `global`: field of `TuiKeymap` at 504, 543; `TuiGlobalKeymap` at 94, 135
    (
        "global",
        &[
            "open_agents",              // 96, 139
            "open_transcript",          // 98, 141
            "find_transcript",          // 100, 143
            "focus_activity",           // 102, 145
            "open_external_editor",     // 104, 147
            "copy",                     // 106, 149
            "clear_terminal",           // 108, 151
            "submit",                   // 110, 153
            "queue",                    // 112, 155
            "toggle_shortcuts",         // 114, 157
            "toggle_vim_mode",          // 116, 159
            "toggle_fast_mode",         // 118, 161
            "toggle_raw_output",        // 120, 163
            "toggle_side_conversation", // 122, 165
        ],
    ),
    // `chat`: field of `TuiKeymap` at 506, 545; `TuiChatKeymap` at 129, 171
    (
        "chat",
        &[
            "toggle_voice",              // 131, 175
            "toggle_voice_mute",         // 133, 177
            "interrupt_turn",            // 135, 179
            "decrease_reasoning_effort", // 137, 181
            "increase_reasoning_effort", // 139, 183
            "previous_permission_mode",  // 141, 185
            "next_permission_mode",      // 143, 187
            "edit_queued_message",       // 145, 189
            "prompt_stack_back",         // 147, 191
            "skip_question",             // 149, 193
        ],
    ),
    // `composer`: field of `TuiKeymap` at 508, 547; `TuiComposerKeymap` at 156, 199
    (
        "composer",
        &[
            "submit",                  // 158, 201
            "queue",                   // 160, 203
            "toggle_shortcuts",        // 162, 205
            "history_search_previous", // 164, 207
            "history_search_next",     // 166, 209
        ],
    ),
    // `editor`: field of `TuiKeymap` at 510, 549; `TuiEditorKeymap` at 173, 215
    (
        "editor",
        &[
            "insert_newline",       // 175, 217
            "move_left",            // 177, 219
            "move_right",           // 179, 221
            "move_up",              // 181, 223
            "move_down",            // 183, 225
            "move_word_left",       // 185, 227
            "move_word_right",      // 187, 229
            "move_line_start",      // 189, 231
            "move_line_end",        // 191, 233
            "delete_backward",      // 193, 235
            "delete_forward",       // 195, 237
            "delete_backward_word", // 197, 239
            "delete_forward_word",  // 199, 241
            "kill_line_start",      // 201, 243
            "kill_whole_line",      // 203, 245
            "kill_line_end",        // 205, 247
            "yank",                 // 207, 249
        ],
    ),
    // `vim_normal`: field of `TuiKeymap` at 512, 551; `TuiVimNormalKeymap` at 217, 259
    (
        "vim_normal",
        &[
            "enter_insert",          // 219, 261
            "append_after_cursor",   // 221, 263
            "append_line_end",       // 223, 265
            "insert_line_start",     // 225, 267
            "open_line_below",       // 227, 269
            "open_line_above",       // 229, 271
            "enter_replace_mode",    // 231, 273
            "move_left",             // 233, 275
            "move_right",            // 235, 277
            "move_up",               // 237, 279
            "move_down",             // 239, 281
            "move_word_forward",     // 241, 283
            "move_word_backward",    // 243, 285
            "move_word_end",         // 245, 287
            "move_line_start",       // 247, 289
            "move_line_end",         // 249, 291
            "find_forward",          // 251, 293
            "find_backward",         // 253, 295
            "till_forward",          // 255, 297
            "till_backward",         // 257, 299
            "jump_top",              // 259, 301
            "jump_bottom",           // 261, 303
            "delete_char",           // 263, 305
            "replace_char",          // 265, 307
            "repeat_last_change",    // 267, 309
            "substitute_char",       // 269, 311
            "delete_to_line_end",    // 271, 313
            "change_to_line_end",    // 273, 315
            "yank_line",             // 275, 317
            "paste_after",           // 277, 319
            "start_delete_operator", // 279, 321
            "start_yank_operator",   // 281, 323
            "start_change_operator", // 283, 325
            "undo",                  // 285, 327
            "redo",                  // 287, 329
            "cancel_operator",       // 289, 331
        ],
    ),
    // `vim_operator`: field of `TuiKeymap` at 514, 553; `TuiVimOperatorKeymap` at 300, 342
    (
        "vim_operator",
        &[
            "delete_line",               // 302, 344
            "yank_line",                 // 304, 346
            "motion_left",               // 306, 348
            "motion_right",              // 308, 350
            "motion_up",                 // 310, 352
            "motion_down",               // 312, 354
            "motion_word_forward",       // 314, 356
            "motion_word_backward",      // 316, 358
            "motion_word_end",           // 318, 360
            "motion_line_start",         // 320, 362
            "motion_line_end",           // 322, 364
            "motion_find_forward",       // 324, 366
            "motion_find_backward",      // 326, 368
            "motion_till_forward",       // 328, 370
            "motion_till_backward",      // 330, 372
            "motion_jump_top",           // 332, 374
            "motion_jump_bottom",        // 334, 376
            "select_inner_text_object",  // 336, 378
            "select_around_text_object", // 338, 380
            "cancel",                    // 340, 382
        ],
    ),
    // `vim_search`: field of `TuiKeymap` at 516, 555; `TuiVimSearchKeymap` at 347, 388
    (
        "vim_search",
        &[
            "forward",  // 349, 390
            "backward", // 351, 392
            "next",     // 353, 394
            "previous", // 355, 396
        ],
    ),
    // `vim_text_object`: field of `TuiKeymap` at 518, 557; `TuiVimTextObjectKeymap` at 362, 402
    (
        "vim_text_object",
        &[
            "word",         // 364, 404
            "big_word",     // 366, 406
            "parentheses",  // 368, 408
            "brackets",     // 370, 410
            "braces",       // 372, 412
            "double_quote", // 374, 414
            "single_quote", // 376, 416
            "backtick",     // 378, 418
            "cancel",       // 380, 420
        ],
    ),
    // `pager`: field of `TuiKeymap` at 520, 559; `TuiPagerKeymap` at 387, 426
    (
        "pager",
        &[
            "scroll_up",        // 389, 428
            "scroll_down",      // 391, 430
            "page_up",          // 393, 432
            "page_down",        // 395, 434
            "half_page_up",     // 397, 436
            "half_page_down",   // 399, 438
            "jump_top",         // 401, 440
            "jump_bottom",      // 403, 442
            "close",            // 405, 444
            "close_transcript", // 407, 446
            "find",             // 409, 448
        ],
    ),
    // `list`: field of `TuiKeymap` at 522, 561; `TuiListKeymap` at 416, 454
    (
        "list",
        &[
            "move_up",     // 418, 456
            "move_down",   // 420, 458
            "move_left",   // 422, 460
            "move_right",  // 424, 462
            "page_up",     // 426, 464
            "page_down",   // 428, 466
            "jump_top",    // 430, 468
            "jump_bottom", // 432, 470
            "accept",      // 434, 472
            "cancel",      // 436, 474
        ],
    ),
    // `agents`: field of `TuiKeymap` at 524, 563; `TuiAgentsKeymap` at 443, 480
    (
        "agents",
        &[
            "resume",          // 445, 482
            "search",          // 447, 484
            "new_task",        // 449, 486
            "new_worktree",    // 451, 488
            "rename",          // 453, 492
            "stop",            // 455, 494
            "archive",         // 457, 496
            "delete",          // 459, 498
            "hide",            // 461, 500
            "toggle_grouping", // 463, 504
        ],
    ),
    // `approval`: field of `TuiKeymap` at 526, 565; `TuiApprovalKeymap` at 470, 510
    (
        "approval",
        &[
            "open_fullscreen",     // 472, 512
            "open_thread",         // 474, 514
            "approve",             // 476, 516
            "approve_for_session", // 478, 518
            "approve_for_prefix",  // 480, 520
            "deny",                // 482, 522
            "decline",             // 484, 524
            "cancel",              // 486, 526
        ],
    ),
];

/// One Codex key spec in canonical form, one string per stroke, or `None`
/// where the grammar both pinned releases accept refuses it: 0.160's
/// `normalize_keybinding_spec`, `normalize_keybinding_stroke` and
/// `normalize_key_name` (`tui_keymap.rs:539`, `:559`, `:640`; 0.164 at
/// `:578`, `:609`, `:700` accepts all of it and adds `super`/`cmd`/`command`
/// and `leader`, which this refuses). At most two strokes split at
/// whitespace; a stroke is lowercased and split at `-`, empty segments
/// dropped; `ctrl`/`control`, `alt`/`option` and `shift`, each at most once,
/// come before the key; the key is a printable ASCII character other than
/// `-`, a named key (aliases `escape`, `return`, `spacebar`,
/// `pgup`/`pageup`, `pgdn`/`pagedown`, `del`), or `f1`–`f24`. The canonical
/// stroke orders its modifiers `ctrl-alt-shift-`. Codex matches a key event
/// to a binding by `(key, modifiers)` equality after `normalize_key_parts`
/// (`codex-rs/tui/src/key_hint.rs:125,148` at 0.160, `:132,166` at 0.164),
/// so the deck's Ctrl+G (`0x07`, read as `g` with Control) is the stroke
/// `ctrl-g` and no other.
pub fn codex_key(raw: &str) -> Option<Vec<String>> {
    let strokes: Vec<&str> = raw.split_whitespace().collect();
    if strokes.is_empty() || strokes.len() > 2 {
        return None;
    }
    strokes.into_iter().map(codex_stroke).collect()
}

fn codex_stroke(raw: &str) -> Option<String> {
    const MODIFIERS: [&str; 3] = ["ctrl", "alt", "shift"];
    let lower = raw.trim().to_ascii_lowercase();
    let mut held = [false; 3];
    let mut key = Vec::new();
    for segment in lower.split('-').filter(|s| !s.is_empty()) {
        let modifier = match segment {
            "ctrl" | "control" => Some(0),
            "alt" | "option" => Some(1),
            "shift" => Some(2),
            _ => None,
        };
        match modifier {
            Some(_) if !key.is_empty() => return None,
            Some(i) if held[i] => return None,
            Some(i) => held[i] = true,
            None => key.push(segment),
        }
    }
    let key = key.join("-");
    let key = match key.as_str() {
        "escape" => "esc",
        "return" => "enter",
        "spacebar" => "space",
        "pgup" | "pageup" => "page-up",
        "pgdn" | "pagedown" => "page-down",
        "del" => "delete",
        "enter" | "tab" | "backspace" | "esc" | "delete" | "up" | "down" | "left" | "right"
        | "home" | "end" | "page-up" | "page-down" | "space" | "minus" => key.as_str(),
        one if one.len() == 1 && one.as_bytes()[0].is_ascii_graphic() && one != "-" => one,
        f if f
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n)) =>
        {
            f
        }
        _ => return None,
    };
    let mut stroke: Vec<&str> = MODIFIERS
        .iter()
        .zip(held)
        .filter_map(|(name, on)| on.then_some(*name))
        .collect();
    stroke.push(key);
    Some(stroke.join("-"))
}

/// The effective `tui.keymap`: contexts, each a table of action to a key or
/// a list of keys, every name in [`CODEX_KEYMAP`] and every key in
/// [`codex_key`]'s grammar, else [`Hold::UnknownKey`]. A key with Ctrl+G in
/// any stroke must be the single stroke `ctrl-g` on [`CODEX_EDITOR_ACTION`];
/// where that action is bound, `ctrl-g` must be one of its keys (another key
/// beside it moves nothing off Ctrl+G).
fn codex_bindings(merged: &toml::Table) -> Result<(), Hold> {
    let Some(tui) = merged.get("tui") else {
        return Ok(());
    };
    let tui = tui.as_table().ok_or(Hold::UnknownKey)?;
    let Some(keymap) = tui.get("keymap") else {
        return Ok(());
    };
    let keymap = keymap.as_table().ok_or(Hold::UnknownKey)?;
    for (name, context) in keymap {
        let known = CODEX_KEYMAP
            .iter()
            .find_map(|(known, actions)| (known == name).then_some(*actions))
            .ok_or(Hold::UnknownKey)?;
        let context = context.as_table().ok_or(Hold::UnknownKey)?;
        for (action, keys) in context {
            if !known.contains(&action.as_str()) {
                return Err(Hold::UnknownKey);
            }
            let keys: Vec<&str> = match keys {
                toml::Value::String(key) => vec![key.as_str()],
                toml::Value::Array(keys) => keys
                    .iter()
                    .map(|k| k.as_str().ok_or(Hold::UnknownKey))
                    .collect::<Result<_, _>>()?,
                _ => return Err(Hold::UnknownKey),
            };
            let keys: Vec<Vec<String>> = keys
                .into_iter()
                .map(|k| codex_key(k).ok_or(Hold::UnknownKey))
                .collect::<Result<_, _>>()?;
            let editor = action == CODEX_EDITOR_ACTION;
            let alone = |k: &Vec<String>| k.len() == 1 && k[0] == "ctrl-g";
            let anywhere = |k: &Vec<String>| k.iter().any(|stroke| stroke == "ctrl-g");
            if keys.iter().any(|k| anywhere(k) && !(editor && alone(k)))
                || (editor && !keys.iter().any(alone))
            {
                return Err(Hold::Rebound);
            }
        }
    }
    Ok(())
}

/// The two contexts a dialog that opens under the deck's token head reads its
/// keys in.
const FIRST_STAGE_CONTEXTS: [&str; 2] = ["list", "approval"];

/// A `list` or `approval` action a person bound to a character the first
/// stage of the deck's line types, or to something the deck can't read. It
/// carries names from [`CODEX_KEYMAP`] alone, so logging it shows nothing
/// else of the person's config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstStageBinding {
    pub context: &'static str,
    /// `None` for an action [`CODEX_KEYMAP`] doesn't list, or a context that
    /// isn't a table.
    pub action: Option<&'static str>,
}

impl std::fmt::Display for FirstStageBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.context, self.action.unwrap_or("(unknown)"))
    }
}

/// Issue #2956: whether a `list` or `approval` action may be bound to a
/// character the first stage of the deck's line can type
/// ([`crate::doorbell_txn::first_stage_chars`]). The token head goes in as
/// keys, so such a binding would act in a dialog that opens under it.
///
/// It reads the sources [`codex_keymap`] merges, in the same order, but asks
/// a narrower question and answers for each action on its own: a binding
/// elsewhere, or a name another release added, refuses nothing here. A
/// binding acts when any of its strokes is one of those characters with no
/// modifier. A `list` or `approval` value the deck can't read as keys counts
/// as one.
///
/// Whether Codex loads a project file depends on a root and a trust the deck
/// doesn't resolve ([`codex_project_files`]). So where no `-c` sets the
/// action, each project file's value and the user's own are each taken as
/// the one that may be in force.
///
/// `Err` when a source can't be read or parsed: nothing is known then.
pub fn first_stage_binding(read: &CodexRead) -> Result<Option<FirstStageBinding>, Hold> {
    let table = |reads: &[&SourceRead]| {
        let mut merged = toml::Table::new();
        for read in reads {
            layer(&mut merged, read)?;
        }
        Ok(merged)
    };
    let mut overrides = toml::Table::new();
    for value in &read.overrides {
        merge(&mut overrides, override_table(value)?);
    }
    let own: Vec<&SourceRead> = std::iter::once(&read.config)
        .chain(read.profile.as_ref())
        .collect();
    let mut may_be_in_force = vec![table(&own)?];
    for project in &read.projects {
        may_be_in_force.push(table(&[project])?);
    }
    for context in FIRST_STAGE_CONTEXTS {
        let unreadable = Some(FirstStageBinding {
            context,
            action: None,
        });
        let Ok(set) = keymap_context(&overrides, context) else {
            return Ok(unreadable);
        };
        for (action, keys) in set.into_iter().flatten() {
            if acts_on_first_stage(keys) {
                return Ok(Some(named(context, action)));
            }
        }
        for layer in &may_be_in_force {
            let Ok(bound) = keymap_context(layer, context) else {
                return Ok(unreadable);
            };
            for (action, keys) in bound.into_iter().flatten() {
                if !set.is_some_and(|set| set.contains_key(action)) && acts_on_first_stage(keys) {
                    return Ok(Some(named(context, action)));
                }
            }
        }
    }
    Ok(None)
}

/// `tui.keymap.<context>` of `table`: `None` where nothing sets it, `Err`
/// where something on the way isn't a table.
fn keymap_context<'t>(
    table: &'t toml::Table,
    context: &str,
) -> Result<Option<&'t toml::Table>, Hold> {
    let mut at = table;
    for name in ["tui", "keymap", context] {
        match at.get(name) {
            None => return Ok(None),
            Some(toml::Value::Table(inner)) => at = inner,
            Some(_) => return Err(Hold::UnknownKey),
        }
    }
    Ok(Some(at))
}

/// `action` in `context` by [`CODEX_KEYMAP`]'s own names.
fn named(context: &'static str, action: &str) -> FirstStageBinding {
    let action = CODEX_KEYMAP
        .iter()
        .find(|(known, _)| *known == context)
        .and_then(|(_, actions)| actions.iter().find(|known| **known == action))
        .copied();
    FirstStageBinding { context, action }
}

/// Whether one of `keys` (a key, or a list of them) has a stroke the first
/// stage can type, or can't be read as a key.
fn acts_on_first_stage(keys: &toml::Value) -> bool {
    let acts = |key: &toml::Value| {
        key.as_str().and_then(codex_key).is_none_or(|strokes| {
            strokes.iter().any(|stroke| {
                crate::doorbell_txn::first_stage_chars().any(|typed| stroke.chars().eq([typed]))
            })
        })
    };
    match keys {
        toml::Value::Array(keys) => keys.iter().any(acts),
        key => acts(key),
    }
}

/// Why the deck doesn't ring a Codex generation for its key bindings
/// ([`CodexRingKeys`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingKeysHold {
    /// A binding acts on the token head. It holds for the generation: Codex
    /// may have loaded it, whatever the files say later.
    Bound(FirstStageBinding),
    /// The last read couldn't tell. It holds that ring alone.
    Unreadable,
}

impl RingKeysHold {
    /// The clause the doorbell holds and logs with.
    pub fn clause(&self) -> &'static str {
        match self {
            RingKeysHold::Bound(_) => "key_binding",
            RingKeysHold::Unreadable => "keymap_unreadable",
        }
    }
}

/// Issue #2956: one generation's key-binding check for the doorbell's own
/// ring. It is read before the spawn and again before each ring, since
/// Codex's `/keymap` changes bindings while it runs. It is the ring's alone:
/// a typed press is a paste, which no single-key binding takes.
///
/// It shares [`CodexSources`] with the box check but none of its state: the
/// box check's reads ([`CodexReads`]) hold on any edit of a source, and exist
/// only where the editor helper is installed.
#[derive(Debug)]
pub struct CodexRingKeys {
    sources: Result<CodexSources, Hold>,
    bound: std::sync::OnceLock<FirstStageBinding>,
    unreadable: AtomicBool,
}

impl CodexRingKeys {
    /// The sources of the Codex that `command` starts in `cwd`, with `env`
    /// the variables its child gets. Reads no file.
    pub fn for_launch(
        command: Option<&str>,
        env: impl Fn(&str) -> Option<OsString>,
        cwd: &Path,
    ) -> CodexRingKeys {
        Self::of(ring_sources(command.unwrap_or_default(), env, cwd))
    }

    fn of(sources: Result<CodexSources, Hold>) -> CodexRingKeys {
        CodexRingKeys {
            sources,
            bound: std::sync::OnceLock::new(),
            unreadable: AtomicBool::new(false),
        }
    }

    /// Read the sources now and answer whether this ring may go. File I/O:
    /// no lock held, off the executor.
    pub fn check(&self, agent_id: &str) -> Result<(), RingKeysHold> {
        if let Some(bound) = self.bound.get() {
            return Err(RingKeysHold::Bound(*bound));
        }
        let found = self
            .sources
            .as_ref()
            .map_err(|hold| *hold)
            .and_then(|sources| first_stage_binding(&sources.read()));
        self.unreadable.store(found.is_err(), Ordering::SeqCst);
        match found {
            Ok(None) => Ok(()),
            Ok(Some(bound)) => {
                if self.bound.set(bound).is_ok() {
                    tracing::warn!(
                        target: "doorbell",
                        agent_id,
                        clause = RingKeysHold::Bound(bound).clause(),
                        action = %bound,
                        "doorbell off: a Codex key binding acts on a character of the deck's line"
                    );
                }
                Err(RingKeysHold::Bound(bound))
            }
            Err(hold) => {
                tracing::debug!(
                    target: "doorbell",
                    agent_id,
                    clause = RingKeysHold::Unreadable.clause(),
                    ?hold,
                    "Codex's key bindings can't be read; no ring this time"
                );
                Err(RingKeysHold::Unreadable)
            }
        }
    }

    /// What the reads so far say, with no file read.
    pub fn hold(&self) -> Option<RingKeysHold> {
        match self.bound.get() {
            Some(bound) => Some(RingKeysHold::Bound(*bound)),
            None => self
                .unreadable
                .load(Ordering::SeqCst)
                .then_some(RingKeysHold::Unreadable),
        }
    }
}

/// The key-binding sources of the Codex `command` starts, as far as the
/// command shows them: the words after its `codex`, the `NAME=value` words
/// before it, and `-C`/`--cd`. A launcher's own options are never read as
/// Codex's, and what a launcher adds that the command doesn't show isn't
/// seen: such a Codex is read with the user's and the project's files alone.
fn ring_sources(
    command: &str,
    env: impl Fn(&str) -> Option<OsString>,
    cwd: &Path,
) -> Result<CodexSources, Hold> {
    let (set, args) = codex_words(command);
    let home = env("HOME");
    let lookup = |name: &str| match set.iter().rev().find(|(set, _)| set == name) {
        Some((_, value)) => Some(expand_home(value, home.as_deref())),
        None => env(name),
    };
    let codex_home = codex_home(lookup).ok_or(Hold::Unmeasured)?;
    let cwd = match codex_cd(&args) {
        Some(dir) => cwd.join(expand_home(&dir, home.as_deref())),
        None => cwd.to_path_buf(),
    };
    let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    CodexSources::from_launch(&codex_home, &args, codex_project_files(&cwd, &codex_home)?)
}

/// `value` with a leading `~/`, `$HOME/` or `${HOME}/` replaced by `home`, as
/// the shell that runs the command does.
fn expand_home(value: &str, home: Option<&std::ffi::OsStr>) -> OsString {
    ["~/", "$HOME/", "${HOME}/"]
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .zip(home)
        .map_or_else(
            || OsString::from(value),
            |(rest, home)| Path::new(home).join(rest).into_os_string(),
        )
}

/// The `NAME=value` words before the first `codex` word of `command`, and the
/// words after it. A word that is itself a command line (`sh -c 'codex …'`)
/// is looked into; nothing after `codex` when no word names it.
fn codex_words(command: &str) -> (Vec<(String, String)>, Vec<String>) {
    let words = super::observe::shell_words(command)
        .unwrap_or_else(|| crate::event::tokenize_command(command));
    let names = crate::agent_registry::spec(&crate::event::AgentType::Codex).detect_basenames;
    let at = words.iter().position(|word| {
        Path::new(word)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| names.contains(&name))
    });
    let before = &words[..at.unwrap_or(words.len())];
    let set = before
        .iter()
        .filter(|word| crate::event::is_env_assignment(word))
        .filter_map(|word| word.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect::<Vec<_>>();
    if let Some(at) = at {
        return (set, words[at + 1..].to_vec());
    }
    for word in &words {
        if word.contains(char::is_whitespace) && word != command {
            let (inner, args) = codex_words(word);
            if !inner.is_empty() || !args.is_empty() {
                return (set.into_iter().chain(inner).collect(), args);
            }
        }
    }
    (set, Vec::new())
}

/// The directory `-C`/`--cd` moves Codex to, the last one given.
fn codex_cd(args: &[String]) -> Option<String> {
    let mut cd = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        } else if arg == "-C" || arg == "--cd" {
            cd = args.next().cloned();
        } else if let Some(dir) = arg.strip_prefix("--cd=").or(arg.strip_prefix("-C")) {
            cd = Some(dir.trim_start_matches('=').to_string());
        }
    }
    cd
}

#[cfg(test)]
mod tests {
    //! Codex's startup-answer trust writes ([`CODEX_TRUST_WRITES`]), on the
    //! `config.toml` bytes Codex 0.178.0 wrote (PRD #2905; contained, a
    //! scratch `CODEX_HOME`, the scratch paths shortened to `/w`).
    use super::*;
    use sha2::{Digest, Sha256};

    const ORDER: &[KeymapSource] = &[
        KeymapSource::CodexConfig,
        KeymapSource::CodexProfile,
        KeymapSource::CodexProject,
        KeymapSource::CodexOverride,
    ];

    /// Before the folder question's **Trust and continue**.
    const FOLDER_BEFORE: &str = "[tui]\nscreen_reader_detection_done = true\n";
    /// After it.
    const FOLDER_AFTER: &str = "[tui]\nscreen_reader_detection_done = true\n\n[projects.\"/w/project\"]\ntrust_level = \"trusted\"\n";
    /// Before the hooks question, the folder trusted.
    const HOOKS_BEFORE: &str = "[projects.\"/w/project\"]\ntrust_level = \"trusted\"\n\n[tui]\nscreen_reader_detection_done = true\n";
    /// After **Trust all and continue** (also `t` in the hook list and `t`
    /// on the hook, byte for byte).
    const HOOKS_AFTER: &str = "[projects.\"/w/project\"]\ntrust_level = \"trusted\"\n\n[tui]\nscreen_reader_detection_done = true\n\n[hooks.state]\n\n[hooks.state.\"/w/home/.codex/hooks.json:session_start:0:0\"]\ntrusted_hash = \"sha256:696abd07fc74736ff2d809abef82925e1ea697cd2e547d73317c677b0d407441\"\n";
    /// Before Trust all for a changed hook: its old hash recorded.
    const CHANGED_BEFORE: &str = "[projects.\"/w/project\"]\ntrust_level = \"trusted\"\n[hooks.state.\"/w/home/.codex/hooks.json:session_start:0:0\"]\ntrusted_hash = \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"\n\n[tui]\nscreen_reader_detection_done = true\n";

    fn present(contents: &str) -> SourceRead {
        SourceRead::Present {
            identity: Identity {
                dev: 1,
                ino: 1,
                size: contents.len() as u64,
                mtime_ns: 0,
                ctime_ns: 0,
                hash: Sha256::digest(contents.as_bytes()).into(),
            },
            contents: contents.as_bytes().to_vec(),
        }
    }

    fn read(config: &str) -> CodexRead {
        CodexRead {
            config: present(config),
            profile: None,
            projects: Vec::new(),
            overrides: Vec::new(),
            dotenv: SourceRead::Absent,
        }
    }

    fn step(before: &str, after: &str) -> Result<CodexStep, Hold> {
        codex_step(&read(before), &read(after))
    }

    const TRUST: Result<CodexStep, Hold> = Ok(CodexStep {
        bookkeeping: false,
        trust: true,
    });

    #[test]
    fn a_folder_trust_record_in_codexs_shape_is_accepted() {
        assert_eq!(step(FOLDER_BEFORE, FOLDER_AFTER), TRUST);
        assert_eq!(
            codex_keymap(&read(FOLDER_BEFORE), &read(FOLDER_AFTER), ORDER),
            Ok(())
        );
        // A home with no `config.toml` before the answer.
        let fresh = CodexRead {
            config: SourceRead::Absent,
            ..read("")
        };
        let trusted = "[projects.\"/w/project\"]\ntrust_level = \"trusted\"\n";
        assert_eq!(codex_step(&fresh, &read(trusted)), TRUST);
    }

    #[test]
    fn hook_trust_records_in_codexs_shape_are_accepted() {
        assert_eq!(step(HOOKS_BEFORE, HOOKS_AFTER), TRUST, "a new hook");
        assert_eq!(step(CHANGED_BEFORE, HOOKS_AFTER), TRUST, "a changed hook");
        assert_eq!(
            codex_keymap(&read(HOOKS_BEFORE), &read(HOOKS_AFTER), ORDER),
            Ok(())
        );
        // The deck's own hook records, with `enabled`, stay as they were.
        let deck = "\n[hooks.state.\"/w/home/.codex/hooks.json:stop:0:0\"]\nenabled = false\ntrusted_hash = \"sha256:1111111111111111111111111111111111111111111111111111111111111111\"\n";
        assert_eq!(
            step(
                &format!("{HOOKS_BEFORE}{deck}"),
                &format!("{HOOKS_AFTER}{deck}")
            ),
            TRUST
        );
        // Both answers between two reads, with Codex's marker.
        assert_eq!(
            step("", HOOKS_AFTER),
            Ok(CodexStep {
                bookkeeping: true,
                trust: true,
            })
        );
    }

    #[test]
    fn a_binding_change_in_the_same_write_still_holds() {
        let rebound = "\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n";
        for (before, after) in [
            (FOLDER_BEFORE, format!("{FOLDER_AFTER}{rebound}")),
            (HOOKS_BEFORE, format!("{HOOKS_AFTER}{rebound}")),
            (
                HOOKS_BEFORE,
                format!(
                    "{HOOKS_AFTER}\n[projects.\"/w/project/sub\"]\ntrust_level = \"trusted\"\n[projects.\"/w/project/sub\".tui.keymap.global]\nopen_external_editor = \"f6\"\n"
                ),
            ),
        ] {
            assert_eq!(step(before, &after), Err(Hold::Changed), "{after}");
        }
    }

    #[test]
    fn look_alike_trust_keys_still_hold() {
        let hash = "sha256:696abd07fc74736ff2d809abef82925e1ea697cd2e547d73317c677b0d407441";
        for (row, before, after) in [
            (
                "a project left untrusted",
                FOLDER_BEFORE.to_string(),
                format!("{FOLDER_BEFORE}\n[projects.\"/w/p\"]\ntrust_level = \"untrusted\"\n"),
            ),
            (
                "a project's table with more than its trust",
                FOLDER_BEFORE.to_string(),
                format!(
                    "{FOLDER_BEFORE}\n[projects.\"/w/p\"]\ntrust_level = \"trusted\"\nmodel = \"o3\"\n"
                ),
            ),
            (
                "a trust level as a boolean",
                FOLDER_BEFORE.to_string(),
                format!("{FOLDER_BEFORE}\n[projects.\"/w/p\"]\ntrust_level = true\n"),
            ),
            (
                "two projects in one write",
                FOLDER_BEFORE.to_string(),
                format!("{FOLDER_AFTER}\n[projects.\"/w/q\"]\ntrust_level = \"trusted\"\n"),
            ),
            (
                "a project's trust taken away",
                FOLDER_AFTER.to_string(),
                FOLDER_BEFORE.to_string(),
            ),
            (
                "a project's trust changed",
                FOLDER_AFTER.to_string(),
                FOLDER_AFTER.replace("\"trusted\"", "\"untrusted\""),
            ),
            (
                "trust_level under [tui]",
                FOLDER_BEFORE.to_string(),
                format!("{FOLDER_BEFORE}trust_level = \"trusted\"\n"),
            ),
            (
                "trusted_hash under [tui]",
                FOLDER_BEFORE.to_string(),
                format!("{FOLDER_BEFORE}trusted_hash = \"{hash}\"\n"),
            ),
            (
                "trusted_hash on [hooks]",
                HOOKS_BEFORE.to_string(),
                format!("{HOOKS_BEFORE}\n[hooks]\ntrusted_hash = \"{hash}\"\n"),
            ),
            (
                "trusted_hash on a project",
                HOOKS_BEFORE.to_string(),
                HOOKS_BEFORE.replace(
                    "trust_level = \"trusted\"\n",
                    &format!("trust_level = \"trusted\"\ntrusted_hash = \"{hash}\"\n"),
                ),
            ),
            (
                "a hash that isn't sha256",
                HOOKS_BEFORE.to_string(),
                HOOKS_AFTER.replace("sha256:", "sha1:"),
            ),
            (
                "a hash in upper case",
                HOOKS_BEFORE.to_string(),
                HOOKS_AFTER.replace("696abd07fc", "696ABD07FC"),
            ),
            (
                "a hook's hash beside a new key",
                HOOKS_BEFORE.to_string(),
                format!("{HOOKS_AFTER}enabled = true\n"),
            ),
            (
                "a hook's hash taken away",
                HOOKS_AFTER.to_string(),
                HOOKS_BEFORE.to_string(),
            ),
            (
                "only the [hooks.state] header added",
                HOOKS_BEFORE.to_string(),
                format!("{HOOKS_BEFORE}\n[hooks.state]\n"),
            ),
        ] {
            assert_eq!(step(&before, &after), Err(Hold::Changed), "{row}");
        }
    }

    #[test]
    fn a_generation_accepts_one_folder_and_one_hooks_trust_write() {
        let sources = CodexSources {
            config: PathBuf::from("/w/home/.codex/config.toml"),
            profile: None,
            projects: Vec::new(),
            overrides: Vec::new(),
            dotenv: PathBuf::from("/w/home/.codex/.env"),
        };
        let reads = CodexReads::new(&CodexBaseline {
            sources,
            read: read(FOLDER_BEFORE),
        });
        let settle = |config: &str| {
            let adopted = reads.lock().adoptions;
            reads.settle(
                CodexTicket {
                    adopted,
                    read: read(config),
                },
                ORDER,
            )
        };
        assert_eq!(settle(FOLDER_AFTER), Ok(()), "the folder answer");
        let hooks = format!(
            "{FOLDER_AFTER}\n[hooks.state.\"/w/h.json:session_start:0:0\"]\ntrusted_hash = \"sha256:{}\"\n",
            "a".repeat(64)
        );
        assert_eq!(settle(&hooks), Ok(()), "the hooks answer");
        let another = format!(
            "{hooks}\n[hooks.state.\"/w/h.json:stop:0:0\"]\ntrusted_hash = \"sha256:{}\"\n",
            "b".repeat(64)
        );
        assert_eq!(settle(&another), Err(Hold::Changed), "a third trust write");
    }

    #[test]
    fn a_late_read_of_a_replaced_hook_hash_is_not_adopted() {
        let sources = CodexSources {
            config: PathBuf::from("/w/home/.codex/config.toml"),
            profile: None,
            projects: Vec::new(),
            overrides: Vec::new(),
            dotenv: PathBuf::from("/w/home/.codex/.env"),
        };
        let reads = CodexReads::new(&CodexBaseline {
            sources,
            read: read(CHANGED_BEFORE),
        });
        let settle = |config: &str, adopted: u8| {
            reads.settle(
                CodexTicket {
                    adopted,
                    read: read(config),
                },
                ORDER,
            )
        };
        // Two checks read the file before Codex replaced the changed hook's
        // hash; the second check's read comes after it and settles first.
        let replaced = CHANGED_BEFORE.replace(&"0".repeat(64), &"a".repeat(64));
        assert_eq!(settle(&replaced, 0), Ok(()), "Codex's replacement");
        assert_eq!(settle(CHANGED_BEFORE, 0), Ok(()), "the late read");
        assert_eq!(reads.lock().last, read(&replaced), "the last stays forward");
        assert_eq!(reads.lock().trust_rewrites, 1);
        // The next check reads the file as it now is: the same as the last.
        let adopted = reads.lock().adoptions;
        assert_eq!(settle(&replaced, adopted), Ok(()), "the file as it is");
        // The folder's answer is the generation's second trust rewrite.
        let folder = format!("{replaced}\n[projects.\"/w/other\"]\ntrust_level = \"trusted\"\n");
        let adopted = reads.lock().adoptions;
        assert_eq!(settle(&folder, adopted), Ok(()), "a second trust rewrite");
    }

    fn first_stage(config: &str) -> Option<String> {
        first_stage_binding(&read(config))
            .unwrap()
            .map(|bound| bound.to_string())
    }

    fn list_accept(value: &str) -> String {
        format!("[tui.keymap.list]\naccept = {value}\n")
    }

    #[test]
    fn a_first_stage_binding_is_found_in_every_shape_codex_acts_on() {
        for typed in crate::doorbell_txn::first_stage_chars() {
            for context in ["list", "approval"] {
                let config = format!("[tui.keymap.{context}]\nsurprise = \"{typed}\"\n");
                assert_eq!(
                    first_stage(&config),
                    Some(format!("{context}.(unknown)")),
                    "{config}"
                );
            }
        }
        for value in [
            r#""b""#,
            r#""B""#,
            r#"" b ""#,
            r#""(""#,
            r#"["ctrl-x", "b"]"#,
            r#"["enter", "f12", "w"]"#,
        ] {
            assert_eq!(
                first_stage(&list_accept(value)).as_deref(),
                Some("list.accept"),
                "{value}"
            );
        }
        assert_eq!(
            first_stage("[tui.keymap.approval]\napprove = \"g\"\n").as_deref(),
            Some("approval.approve")
        );
    }

    #[test]
    fn a_binding_that_cannot_act_on_the_first_stage_refuses_nothing() {
        for value in [
            r#""alt-b""#,
            r#""shift-b""#,
            r#""ctrl-b""#,
            r#""u""#,
            r#""enter""#,
            "[]",
        ] {
            assert_eq!(first_stage(&list_accept(value)), None, "{value}");
        }
        for config in [
            "",
            "[tui.keymap.pager]\nscroll_down = \"b\"\n",
            "[tui.keymap.pager]\nscroll_down = \"no such key\"\n",
            "[tui.keymap.brand_new]\nact = \"b\"\n",
            "[profiles.work.tui.keymap.list]\naccept = \"b\"\n",
        ] {
            assert_eq!(first_stage(config), None, "{config}");
        }
    }

    #[test]
    fn a_list_or_approval_value_the_deck_cannot_read_refuses() {
        for value in [r#""hyper-b""#, r#""""#, "7", "[7]", "{ key = \"b\" }"] {
            assert_eq!(
                first_stage(&list_accept(value)).as_deref(),
                Some("list.accept"),
                "{value}"
            );
        }
        assert_eq!(
            first_stage("[tui.keymap]\napproval = \"b\"\n").as_deref(),
            Some("approval.(unknown)")
        );
        assert!(first_stage("[tui]\nkeymap = 1\n").is_some());
    }

    #[test]
    fn each_source_is_read_and_an_override_settles_its_action() {
        let harmless = list_accept(r#""f12""#);
        let binds = list_accept(r#""b""#);
        let found = |read: &CodexRead| first_stage_binding(read).unwrap().is_some();
        let project = |config: &str, project: &str| CodexRead {
            projects: vec![present(project)],
            ..read(config)
        };
        assert!(found(&project(&harmless, &binds)), "project over user");
        // The deck can't tell whether Codex trusts the project file, so the
        // user's own binding may still be the one in force.
        assert!(found(&project(&binds, &harmless)));
        assert!(!found(&project(&harmless, &harmless)));
        let profile = |config: &str, profile: &str| CodexRead {
            profile: Some(present(profile)),
            ..read(config)
        };
        assert!(found(&profile(&harmless, &binds)));
        assert!(!found(&profile(&binds, &harmless)), "a profile replaces it");
        let set = |config: &str, value: &str| CodexRead {
            overrides: vec![value.to_string()],
            ..project(config, config)
        };
        assert!(found(&set(&harmless, "tui.keymap.list.accept=\"b\"")));
        assert!(!found(&set(&binds, "tui.keymap.list.accept=\"f12\"")));
        assert!(found(&set(&binds, "tui.keymap.list.cancel=\"f12\"")));
    }

    #[test]
    fn a_source_that_cannot_be_read_is_no_binding() {
        for bad in [
            present("not toml ["),
            SourceRead::Unreadable(Unreadable::Io(std::io::ErrorKind::PermissionDenied)),
        ] {
            let config = CodexRead {
                config: bad.clone(),
                ..read("")
            };
            assert!(first_stage_binding(&config).is_err());
            let project = CodexRead {
                projects: vec![bad],
                ..read(&list_accept(r#""b""#))
            };
            assert!(first_stage_binding(&project).is_err());
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_found_binding_latches_and_an_unreadable_source_does_not() {
        let dir = crate::test_temp::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let keys = CodexRingKeys::for_launch(
            Some("codex"),
            |name| (name == "CODEX_HOME").then(|| dir.path().into()),
            dir.path(),
        );
        assert_eq!(keys.hold(), None);
        assert_eq!(keys.check("a"), Ok(()));
        std::fs::write(&config, "not toml [").unwrap();
        assert_eq!(keys.check("a"), Err(RingKeysHold::Unreadable));
        assert_eq!(keys.hold(), Some(RingKeysHold::Unreadable));
        // An unrelated edit is no reason to hold.
        std::fs::write(&config, "model = \"x\"\n").unwrap();
        assert_eq!(keys.check("a"), Ok(()));
        assert_eq!(keys.hold(), None);
        std::fs::write(&config, list_accept(r#""b""#)).unwrap();
        let bound = keys.check("a").unwrap_err();
        assert_eq!(bound.clause(), "key_binding");
        std::fs::remove_file(&config).unwrap();
        assert_eq!(keys.check("a"), Err(bound));
        assert_eq!(keys.hold(), Some(bound));
    }

    #[test]
    #[cfg(unix)]
    fn a_launch_is_read_where_its_codex_reads() {
        let dir = crate::test_temp::tempdir().unwrap();
        let home = dir.path().join("home");
        let other = dir.path().join("other");
        let project = dir.path().join("project");
        for made in [&home.join(".codex"), &other, &project.join(".codex")] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::write(other.join("config.toml"), list_accept(r#""b""#)).unwrap();
        std::fs::write(project.join(".codex/config.toml"), list_accept(r#""b""#)).unwrap();
        let bound = |command: &str| {
            CodexRingKeys::for_launch(
                Some(command),
                |name| (name == "HOME").then(|| home.clone().into()),
                dir.path(),
            )
            .check("a")
            .is_err_and(|hold| matches!(hold, RingKeysHold::Bound(_)))
        };
        let (other, project) = (other.display(), project.display());
        for harmless in [
            "codex".to_string(),
            "my-launcher -c tui.keymap.list.accept='\"b\"'".to_string(),
            "codex -- -C /nowhere".to_string(),
        ] {
            assert!(!bound(&harmless), "{harmless}");
        }
        for binds in [
            "codex -c 'tui.keymap.list.accept=\"b\"'".to_string(),
            "npx codex --config 'tui.keymap.list.accept=\"b\"'".to_string(),
            "sh -c \"codex -c tui.keymap.list.accept='b'\"".to_string(),
            format!("CODEX_HOME={other} codex"),
            format!("codex -C {project}"),
            format!("codex --cd={project}"),
        ] {
            assert!(bound(&binds), "{binds}");
        }
    }
}
