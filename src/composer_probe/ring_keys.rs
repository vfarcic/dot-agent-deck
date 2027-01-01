//! Issue #2956: whether a key binding of a Codex pane can act on the head of
//! the doorbell's line, the part the deck types as keys
//! ([`crate::doorbell_txn::first_stage_chars`]). A dialog that opens under
//! the head reads its keys in Codex's `list` and `approval` contexts, so a
//! person's own binding of one of those characters there would act.
//!
//! **What Codex loads** is read as Codex 0.178.0 finds and merges it
//! (`codex-rs/config/src/loader/mod.rs` at `rust-v0.178.0`), lowest first:
//! `/etc/codex/config.toml`, `$CODEX_HOME/config.toml`, the selected
//! profile's file, each trusted project's `.codex/config.toml` from the
//! project root down to Codex's directory, each `-c`, and
//! `/etc/codex/managed_config.toml` ([`Launch::layers`]). On Windows the
//! first is `OpenAI\Codex\config.toml` in Windows' ProgramData folder and
//! Codex loads no `managed_config.toml`. Cloud-managed config and macOS
//! managed preferences are not read.
//!
//! **Where Codex runs** comes from its process where the deck can read it
//! ([`running`], Linux), and otherwise from the command the pane was started
//! with ([`Shell`]). On Windows it comes from the process alone, and a Codex
//! the deck can't find, read or follow there is not rung ([`strictly`]).
//!
//! **A read** does file I/O that a stalled mount can block without bound, so
//! it runs on a thread of its own, one at a time per generation
//! ([`CodexRingKeys`]), and whoever asked stops waiting at a bound.

use crate::agent_link::frame::RingKeys;

use super::keymap::{CODEX_KEYMAP, Hold, SOURCE_BYTES, read_contents};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The two contexts a dialog that opens under the deck's token head reads its
/// keys in.
const FIRST_STAGE_CONTEXTS: [&str; 2] = ["list", "approval"];

/// The longest wait before a check that keeps failing reads again.
pub const RETRY_MAX: Duration = Duration::from_secs(60);

/// The most processes [`running`] looks at below a pane's child.
#[cfg(target_os = "linux")]
const PROCESSES_MAX: usize = 256;

/// The largest git metadata file Codex reads (`MAX_GIT_METADATA_FILE_BYTES`,
/// `codex-rs/git-utils/src/trust.rs`).
const GIT_FILE_BYTES: u64 = 64 * 1024;

/// The most segments of a `-c` key the deck follows, as deep as the TOML
/// parser lets a file nest: each is a table in the one before, and those are
/// merged and dropped by recursion.
const OVERRIDE_SEGMENTS_MAX: usize = 80;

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

impl FirstStageBinding {
    /// The binding of `action` in `context`, by [`CODEX_KEYMAP`]'s own names:
    /// an action it doesn't list is `None`, as where the deck reads one, and
    /// so is the whole for a context the first stage doesn't read.
    fn named(context: &str, action: Option<&str>) -> Option<Self> {
        let context = FIRST_STAGE_CONTEXTS.into_iter().find(|c| *c == context)?;
        let (_, actions) = CODEX_KEYMAP.iter().find(|(c, _)| *c == context)?;
        let action = action.and_then(|a| actions.iter().copied().find(|known| *known == a));
        Some(Self { context, action })
    }
}

impl std::fmt::Display for FirstStageBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.context, self.action.unwrap_or("(unknown)"))
    }
}

/// The kind of source a ring was held for: all the log says of where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A file in Codex's system folder ([`system_dir`]).
    System,
    /// `$CODEX_HOME/config.toml` or the selected profile's file.
    User,
    /// A project's `.codex/config.toml`.
    Project,
    /// A `-c` on Codex's command line.
    CommandLine,
    /// Codex's own process, which says which files it reads.
    Process,
    /// The agent's host, which reads them in its sandbox and answers.
    Host,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::System => "system",
            Source::User => "user",
            Source::Project => "project",
            Source::CommandLine => "command line",
            Source::Process => "process",
            Source::Host => "agent host",
        }
    }
}

/// Why the deck doesn't ring a Codex generation for its key bindings
/// ([`CodexRingKeys`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingKeysHold {
    /// A binding acts on the token head. It holds for the generation: Codex
    /// may have loaded it, whatever the files say later.
    Bound(FirstStageBinding),
    /// The last read couldn't tell, or none has answered yet. A later read
    /// can lift it.
    Unreadable,
}

impl From<Result<(), RingKeysHold>> for RingKeys {
    fn from(answer: Result<(), RingKeysHold>) -> Self {
        match answer {
            Ok(()) => RingKeys::Clear,
            Err(RingKeysHold::Bound(FirstStageBinding { context, action })) => RingKeys::Bound {
                context: context.to_string(),
                action: action.map(str::to_string),
            },
            Err(RingKeysHold::Unreadable) => RingKeys::Unreadable,
        }
    }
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

/// What one read of a launch's sources found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub found: Found,
    /// Whether the deck met nothing it knows it can't follow on the way to
    /// where this Codex runs and which files it reads. Where it did, `found`
    /// speaks for the sources it could find.
    pub resolved: bool,
}

/// [`Reading::found`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// No binding acts on the head.
    Clear,
    Bound(FirstStageBinding, Source),
    /// A file Codex must load can't be read or parsed, or its process
    /// couldn't be read this time.
    Unreadable(Source, Hold),
}

/// Reads one launch's sources now, with the pane's child where it is known.
type Reader = dyn Fn(Option<u32>) -> Reading + Send + Sync;

/// One generation's key-binding check for the doorbell's own ring. It is
/// read before each ring, since Codex's `/keymap` changes bindings while it
/// runs, and not before the spawn: a found binding holds for good, and all
/// there is to read then is the command, which can name another Codex's
/// files. It is the ring's alone: a typed press is a paste, which no
/// single-key binding takes.
///
/// One read is out at a time. While it is, and for a growing wait after
/// repeated failures ([`retry_after`]), a ring is answered
/// [`RingKeysHold::Unreadable`] without another.
pub struct CodexRingKeys {
    reader: Arc<Reader>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    bound: Option<FirstStageBinding>,
    unreadable: bool,
    /// The read that is out, and whether its asker stopped waiting for it.
    out: Option<(u64, bool)>,
    reads: u64,
    failures: u32,
    retry_at: Option<Instant>,
    /// Whether the log has said that this launch can't be resolved.
    told_unresolved: bool,
}

impl std::fmt::Debug for CodexRingKeys {
    // The reader holds the pane's variables, so only the state is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexRingKeys")
            .field("state", &*self.lock())
            .finish_non_exhaustive()
    }
}

/// How long after the `failures`th failure in a row the next read may start:
/// at once after the first, then one second, doubling to [`RETRY_MAX`].
fn retry_after(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::ZERO,
        n => Duration::from_secs(1 << (n - 2).min(6)).min(RETRY_MAX),
    }
}

impl CodexRingKeys {
    /// The check of the Codex that `command` starts in the directory `start`
    /// gives, with `env` the variables its child gets and `system` the
    /// directory of Codex's system files. Reads no file; the reads call
    /// `start`.
    pub fn for_launch(
        command: Option<&str>,
        env: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static,
        start: impl Fn() -> PathBuf + Send + Sync + 'static,
        system: PathBuf,
    ) -> CodexRingKeys {
        let command = command.unwrap_or_default().to_string();
        Self::reading(move |child| {
            let follow = || Launch::of_command(&command, &env, start());
            #[cfg(windows)]
            return strictly(
                child.map_or_else(|| Ok(vec![follow()]), every_codex),
                &system,
            );
            #[cfg(not(windows))]
            let launch = match child.map_or(Ok(None), running) {
                Ok(Some(launch)) => launch,
                Ok(None) => follow(),
                // No later read may look either, so the command is all there is.
                Err(std::io::ErrorKind::PermissionDenied) => Launch {
                    resolved: false,
                    ..follow()
                },
                // That Codex may load what the command doesn't show.
                Err(why) => {
                    let hold = Hold::Unreadable(super::keymap::Unreadable::Io(why));
                    return Reading {
                        found: Found::Unreadable(Source::Process, hold),
                        resolved: true,
                    };
                }
            };
            #[cfg(not(windows))]
            launch.read(&system)
        })
    }

    /// PRD #2662: the check of a Codex on an agent host: `ask` asks the host,
    /// which runs [`Self::for_launch`]'s in the sandbox, and gives its answer,
    /// or `None` where none came. It may block.
    pub fn of_host(ask: impl Fn() -> Option<RingKeys> + Send + Sync + 'static) -> CodexRingKeys {
        let unreadable = |why| {
            let hold = Hold::Unreadable(super::keymap::Unreadable::Io(why));
            Found::Unreadable(Source::Host, hold)
        };
        Self::reading(move |_| Reading {
            found: match ask() {
                Some(RingKeys::Clear) => Found::Clear,
                Some(RingKeys::Bound { context, action }) => {
                    match FirstStageBinding::named(&context, action.as_deref()) {
                        Some(bound) => Found::Bound(bound, Source::Host),
                        None => unreadable(std::io::ErrorKind::InvalidData),
                    }
                }
                Some(RingKeys::Unreadable) => unreadable(std::io::ErrorKind::Other),
                None => unreadable(std::io::ErrorKind::TimedOut),
            },
            resolved: true,
        })
    }

    fn reading(reader: impl Fn(Option<u32>) -> Reading + Send + Sync + 'static) -> CodexRingKeys {
        CodexRingKeys {
            reader: Arc::new(reader),
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Read the sources now on a thread of their own and hand `done` the
    /// answer: the number to [`Self::give_up`] with. `Err` is the answer
    /// where no read starts, and `done` is then dropped. `child` is the
    /// pane's child, where it runs.
    pub fn start(
        self: &Arc<Self>,
        agent_id: &str,
        child: Option<u32>,
        done: impl FnOnce(Result<(), RingKeysHold>) + Send + 'static,
    ) -> Result<u64, RingKeysHold> {
        let read = {
            let mut state = self.lock();
            if let Some(bound) = state.bound {
                return Err(RingKeysHold::Bound(bound));
            }
            if state.out.is_some() || state.retry_at.is_some_and(|at| Instant::now() < at) {
                return Err(RingKeysHold::Unreadable);
            }
            state.reads += 1;
            state.out = Some((state.reads, false));
            state.reads
        };
        let keys = Arc::clone(self);
        let agent = agent_id.to_string();
        let started = std::thread::Builder::new()
            .name("codex-ring-keys".into())
            .spawn(move || {
                let reader = Arc::clone(&keys.reader);
                // A panic in the read must not leave it out for good.
                let reading =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader(child)));
                done(keys.finish(&agent, reading.ok()));
            });
        if started.is_err() {
            let mut state = self.lock();
            state.out = None;
            state.failed();
            return Err(RingKeysHold::Unreadable);
        }
        Ok(read)
    }

    /// Stop waiting for `read`: recorded as unreadable, unless it has
    /// answered. It stays out until it ends, and what it then finds clears
    /// nothing; a binding it finds holds.
    pub fn give_up(&self, read: u64) {
        let mut state = self.lock();
        if state.out == Some((read, false)) {
            state.out = Some((read, true));
            state.failed();
        }
    }

    /// Take a finished read's answer, `None` where the read panicked.
    fn finish(&self, agent_id: &str, reading: Option<Reading>) -> Result<(), RingKeysHold> {
        let mut state = self.lock();
        let late = state.out.take().is_some_and(|(_, given_up)| given_up);
        let Some(Reading { found, resolved }) = reading else {
            if !late {
                state.failed();
            }
            return Err(RingKeysHold::Unreadable);
        };
        if !resolved && !std::mem::replace(&mut state.told_unresolved, true) {
            tracing::info!(
                target: "doorbell",
                agent_id,
                "the deck can't tell which folder or config files this Codex reads; \
                 its key bindings are checked in the files the deck can find"
            );
        }
        match found {
            Found::Bound(bound, source) => {
                state.bound = Some(bound);
                tracing::warn!(
                    target: "doorbell",
                    agent_id,
                    clause = RingKeysHold::Bound(bound).clause(),
                    action = %bound,
                    source = source.as_str(),
                    "doorbell off: a Codex key binding acts on a character of the deck's line"
                );
                Err(RingKeysHold::Bound(bound))
            }
            Found::Unreadable(source, hold) => {
                if !late {
                    state.failed();
                }
                tracing::debug!(
                    target: "doorbell",
                    agent_id,
                    clause = RingKeysHold::Unreadable.clause(),
                    source = source.as_str(),
                    ?hold,
                    "Codex's key bindings can't be read; no ring this time"
                );
                Err(RingKeysHold::Unreadable)
            }
            Found::Clear if late => Err(RingKeysHold::Unreadable),
            Found::Clear => {
                state.unreadable = false;
                state.failures = 0;
                state.retry_at = None;
                Ok(())
            }
        }
    }

    /// What the reads so far say, with no file read.
    pub fn hold(&self) -> Option<RingKeysHold> {
        let state = self.lock();
        match state.bound {
            Some(bound) => Some(RingKeysHold::Bound(bound)),
            None => state.unreadable.then_some(RingKeysHold::Unreadable),
        }
    }
}

impl State {
    fn failed(&mut self) {
        self.unreadable = true;
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(Instant::now() + retry_after(self.failures));
    }
}

/// Names another [`system_dir`] in the variables of a spawn, in a build with
/// debug assertions or the `e2e` feature.
pub const SYSTEM_DIR_VAR: &str = "DOT_AGENT_DECK_E2E_CODEX_SYSTEM_DIR";

/// The directory Codex keeps its system files in, for a spawn whose variables
/// `env` gives. A build with debug assertions or the `e2e` feature, as the
/// tests run, takes [`SYSTEM_DIR_VAR`]'s, or one that isn't there: its answers
/// don't depend on the machine's own.
pub fn system_dir(env: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    if cfg!(any(test, feature = "e2e", debug_assertions)) {
        return env(SYSTEM_DIR_VAR).map_or_else(
            || "/nonexistent/dot-agent-deck/etc-codex".into(),
            Into::into,
        );
    }
    #[cfg(windows)]
    return windows_system_dir(crate::platform::paths::program_data_dir());
    #[cfg(not(windows))]
    "/etc/codex".into()
}

/// [`system_dir`] on Windows, in the ProgramData folder Windows names, or
/// where it names none in the one Codex then takes
/// (`windows_codex_system_dir`). The `ProgramData` variable is not asked:
/// Codex doesn't read it.
#[cfg(any(test, windows))]
fn windows_system_dir(program_data: Option<PathBuf>) -> PathBuf {
    program_data
        .unwrap_or_else(|| r"C:\ProgramData".into())
        .join("OpenAI")
        .join("Codex")
}

/// `dir` as a Windows process started in it reads its own directory: absolute,
/// with a link or a mapped drive kept as spelled, and without a `\\?\` before
/// a drive or a share, which Codex takes off
/// (`normalize_windows_device_path`).
pub(super) fn windows_folder(dir: &Path) -> PathBuf {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    // Without the separator a folder may be written with at its end.
    let dir: PathBuf = dir.components().collect();
    match dir.to_str() {
        Some(text) => crate::platform::paths::without_verbatim_prefix(text)
            .into_owned()
            .into(),
        None => dir,
    }
}

/// One Codex launch: where it runs, and what its command line gives it.
#[derive(Debug, Default)]
struct Launch {
    /// `CODEX_HOME` as Codex resolves it; `None` where the deck can't tell.
    home: Option<PathBuf>,
    /// The directory Codex reads projects from; `None` where the deck can't
    /// tell.
    cwd: Option<PathBuf>,
    profile: Option<String>,
    overrides: Vec<String>,
    /// [`Reading::resolved`].
    resolved: bool,
}

/// One config layer Codex merges.
struct Layer {
    source: Source,
    table: toml::Table,
}

/// The layers of one launch.
struct Layers {
    /// Those Codex loads, lowest precedence first.
    loaded: Vec<Layer>,
    /// Where in `loaded` the project layers end.
    after_projects: usize,
    /// Project files the deck can't tell whether Codex loads.
    maybe: Vec<Layer>,
}

/// What the person's config says of one directory's project files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trust {
    Trusted,
    /// Marked untrusted, or not recorded: Codex skips its files either way.
    Skipped,
    Unsettled,
}

impl Launch {
    /// The launch with `args` after Codex's name, started in `cwd` with the
    /// variables `env` gives: `Err` for one the deck can't tell. `None` in
    /// `args` is a word the deck can't expand.
    fn new(
        args: &[Option<String>],
        env: impl Fn(&str) -> Result<Option<OsString>, ()>,
        cwd: Option<PathBuf>,
        resolved: bool,
    ) -> Launch {
        let mut launch = Launch {
            home: codex_home(&env, cwd.as_deref()),
            cwd,
            resolved,
            ..Launch::default()
        };
        launch.take_args(args);
        launch.resolved &= launch.home.is_some() && launch.cwd.is_some();
        launch
    }

    /// The launch `command` shows, started in `start` with `env`.
    fn of_command(command: &str, env: &dyn Fn(&str) -> Option<OsString>, start: PathBuf) -> Launch {
        let mut shell = Shell::new(env, start, cfg!(windows));
        shell.run(command, SHELLS_MAX).unwrap_or_else(|| {
            // A launcher whose command doesn't name Codex.
            shell.resolved = false;
            shell.launch(&[])
        })
    }

    /// `-c`/`--config`, `-p`/`--profile` and `-C`/`--cd` in their separate,
    /// `=` and attached forms, up to a `--`.
    fn take_args(&mut self, args: &[Option<String>]) {
        const FLAGS: [(&str, &str); 3] = [("--config", "-c"), ("--profile", "-p"), ("--cd", "-C")];
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let Some(arg) = arg.as_deref() else {
                self.resolved = false;
                continue;
            };
            if arg == "--" {
                break;
            }
            let Some((flag, value)) = FLAGS.iter().find_map(|(long, short)| {
                if arg == *long || arg == *short {
                    // A flag with no value: Codex doesn't start with it.
                    return Some((*short, args.next().cloned().unwrap_or_default()));
                }
                let value = match arg.strip_prefix(long) {
                    Some(rest) => rest.strip_prefix('=')?,
                    None => {
                        let rest = arg.strip_prefix(short)?;
                        rest.strip_prefix('=').unwrap_or(rest)
                    }
                };
                Some((*short, Some(value.to_string())))
            }) else {
                continue;
            };
            let Some(value) = value.filter(|value| !value.is_empty()) else {
                self.resolved = false;
                if flag == "-C" {
                    self.cwd = None;
                }
                continue;
            };
            match flag {
                "-c" => self.overrides.push(value),
                "-p" => self.profile = Some(value),
                _ => self.cwd = self.cwd.take().and_then(|cwd| codex_cd(&cwd.join(value))),
            }
        }
    }

    /// Read the launch's sources and judge them. File I/O, unbounded in
    /// time.
    fn read(&self, system: &Path) -> Reading {
        let found = match self.layers(system) {
            Err((source, hold)) => Found::Unreadable(source, hold),
            Ok(layers) => layers.judge(),
        };
        Reading {
            found,
            resolved: self.resolved,
        }
    }

    fn layers(&self, system: &Path) -> Result<Layers, (Source, Hold)> {
        let file = |source: Source, path: PathBuf| {
            load(&path)
                .map(|table| Layer { source, table })
                .map_err(|hold| (source, hold))
        };
        let mut loaded = vec![file(Source::System, system.join("config.toml"))?];
        if let Some(home) = &self.home {
            loaded.push(file(Source::User, home.join("config.toml"))?);
            if let Some(profile) = &self.profile {
                let name = format!("{profile}.config.toml");
                loaded.push(file(Source::User, home.join(name))?);
            }
        }
        let mut command_line = toml::Table::new();
        for value in &self.overrides {
            apply_override(&mut command_line, value);
        }
        let mut above = vec![Layer {
            source: Source::CommandLine,
            table: command_line,
        }];
        if !cfg!(windows) {
            above.push(file(Source::System, system.join("managed_config.toml"))?);
        }
        // Codex picks the project root and the trust from everything but the
        // project files themselves.
        let mut settings = toml::Table::new();
        for layer in loaded.iter().chain(&above) {
            merge(&mut settings, &layer.table);
        }
        let mut maybe = Vec::new();
        if let Some(cwd) = &self.cwd {
            let projects = Projects::new(cwd, self.home.as_deref(), &settings);
            for dir in &projects.dirs {
                let dot_codex = dir.join(".codex");
                // As Codex: a `.codex` that isn't a directory, or that can't
                // be looked at, is no project folder, and Codex's own home is
                // no project's.
                if !dot_codex.is_dir() || self.is_home(&dot_codex) {
                    continue;
                }
                let path = dot_codex.join("config.toml");
                match projects.trust(dir) {
                    Trust::Skipped => {}
                    Trust::Trusted => loaded.push(file(Source::Project, path)?),
                    Trust::Unsettled => maybe.extend(file(Source::Project, path).ok()),
                }
            }
        }
        let after_projects = loaded.len();
        loaded.extend(above);
        Ok(Layers {
            loaded,
            after_projects,
            maybe,
        })
    }

    fn is_home(&self, dot_codex: &Path) -> bool {
        let same = |home: &Path| {
            home == dot_codex
                || std::fs::canonicalize(dot_codex)
                    .is_ok_and(|dot| std::fs::canonicalize(home).is_ok_and(|home| dot == home))
        };
        self.home.as_deref().is_some_and(same)
    }
}

impl Layers {
    /// Whether a binding in force can act on the head: with the layers Codex
    /// loads, and with each one it may load laid over the projects'.
    fn judge(&self) -> Found {
        let settled: Vec<&Layer> = self.loaded.iter().collect();
        let with = |maybe| {
            let mut layers = settled.clone();
            layers.insert(self.after_projects, maybe);
            layers
        };
        std::iter::once(settled.clone())
            .chain(self.maybe.iter().map(with))
            .find_map(|layers| first_stage_binding(&layers))
            .map_or(Found::Clear, |(bound, source)| Found::Bound(bound, source))
    }
}

/// `path` as TOML, empty where it is absent.
fn load(path: &Path) -> Result<toml::Table, Hold> {
    match read_contents(path, SOURCE_BYTES) {
        Ok(None) => Ok(toml::Table::new()),
        Err(why) => Err(Hold::Unreadable(why)),
        Ok(Some(contents)) => std::str::from_utf8(&contents)
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or(Hold::Unparsable),
    }
}

/// Lays `over` on `base`: tables merge key by key, anything else replaces.
fn merge(base: &mut toml::Table, over: &toml::Table) {
    for (key, value) in over {
        match (base.get_mut(key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(over)) => merge(base, over),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Sets `-c key=value` in `table` as Codex does (`apply_toml_override`,
/// `config/src/overrides.rs`): the key split at every `.`, with no quoting,
/// and the value TOML, or a string when it doesn't parse as TOML. An argument
/// with no `=` sets nothing; Codex doesn't start with one. Nor does a key of
/// more than [`OVERRIDE_SEGMENTS_MAX`] segments, none of which the deck looks
/// for.
fn apply_override(table: &mut toml::Table, arg: &str) {
    let Some((key, value)) = arg.split_once('=') else {
        return;
    };
    let value = value.trim();
    let parsed = format!("v = {value}")
        .parse::<toml::Table>()
        .ok()
        .and_then(|mut parsed| parsed.remove("v"))
        .unwrap_or_else(|| toml::Value::String(value.trim_matches(['"', '\'']).to_string()));
    let mut path: Vec<&str> = key.trim().split('.').collect();
    if path.len() > OVERRIDE_SEGMENTS_MAX {
        return;
    }
    let last = path.pop().unwrap_or_default();
    let mut at = table;
    for name in path {
        let next = at
            .entry(name)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if !next.is_table() {
            *next = toml::Value::Table(toml::Table::new());
        }
        let toml::Value::Table(inner) = next else {
            unreachable!("made a table above");
        };
        at = inner;
    }
    at.insert(last.to_string(), parsed);
}

/// The binding `layers`, merged lowest first, puts on a character of the
/// head in `list` or `approval`, and the kind of source that set it. A
/// value there the deck can't read as keys counts as one; a binding
/// elsewhere doesn't.
fn first_stage_binding(layers: &[&Layer]) -> Option<(FirstStageBinding, Source)> {
    let mut merged = toml::Table::new();
    for layer in layers {
        merge(&mut merged, &layer.table);
    }
    for context in FIRST_STAGE_CONTEXTS {
        let bound = match keymap_context(&merged, context) {
            Ok(None) => continue,
            Ok(Some(actions)) => {
                let Some((action, _)) = actions.iter().find(|(_, keys)| acts_on_first_stage(keys))
                else {
                    continue;
                };
                Some(action.as_str())
            }
            Err(()) => None,
        };
        let set_by = layers.iter().rev().find(|layer| {
            match (keymap_context(&layer.table, context), bound) {
                (Err(()), _) => true,
                (Ok(Some(actions)), Some(action)) => actions.contains_key(action),
                _ => false,
            }
        });
        return Some((
            FirstStageBinding {
                context,
                action: bound.and_then(|action| known_action(context, action)),
            },
            set_by.map_or(Source::User, |layer| layer.source),
        ));
    }
    None
}

/// `tui.keymap.<context>` of `table`: `None` where nothing sets it, `Err`
/// where something on the way isn't a table.
fn keymap_context<'t>(
    table: &'t toml::Table,
    context: &str,
) -> Result<Option<&'t toml::Table>, ()> {
    let mut at = table;
    for name in ["tui", "keymap", context] {
        match at.get(name) {
            None => return Ok(None),
            Some(toml::Value::Table(inner)) => at = inner,
            Some(_) => return Err(()),
        }
    }
    Ok(Some(at))
}

/// `action` in `context` by [`CODEX_KEYMAP`]'s own name.
fn known_action(context: &str, action: &str) -> Option<&'static str> {
    CODEX_KEYMAP
        .iter()
        .find(|(known, _)| *known == context)
        .and_then(|(_, actions)| actions.iter().find(|known| **known == action))
        .copied()
}

/// Whether one of `keys` (a key, or a list of them) can be pressed by the
/// head alone, or can't be read as a key.
fn acts_on_first_stage(keys: &toml::Value) -> bool {
    let acts = |key: &toml::Value| {
        key.as_str()
            .and_then(pressed_by_head)
            .is_none_or(|pressed| pressed)
    };
    match keys {
        toml::Value::Array(keys) => keys.iter().any(acts),
        key => acts(key),
    }
}

/// Whether the head alone presses the key or chord `raw`, in Codex 0.178.0's
/// grammar (`normalize_keybinding_spec`, `config/src/tui_keymap.rs`); `None`
/// where that refuses it. The head presses a chord only when it types both
/// strokes. `leader` stands for a key the head can't type: Codex refuses a
/// plain character there (`tui/src/keymap/leader.rs`).
fn pressed_by_head(raw: &str) -> Option<bool> {
    let strokes: Vec<&str> = raw.split_whitespace().collect();
    match strokes.as_slice() {
        [key] => typed_stroke(key),
        [leader, key] if leader.eq_ignore_ascii_case("leader") => typed_stroke(key).map(|_| false),
        [prefix, key] => Some(typed_stroke(prefix)? & typed_stroke(key)?),
        _ => None,
    }
}

/// Whether the head types the stroke `raw`, `None` where it is none.
fn typed_stroke(raw: &str) -> Option<bool> {
    let lower = raw.to_ascii_lowercase();
    let mut held = Vec::new();
    let mut key = Vec::new();
    for segment in lower.split('-').filter(|segment| !segment.is_empty()) {
        let modifier = match segment {
            "ctrl" | "control" => "ctrl",
            "alt" | "option" => "alt",
            "shift" => "shift",
            "super" | "cmd" | "command" => "super",
            _ => {
                key.push(segment);
                continue;
            }
        };
        if !key.is_empty() || held.contains(&modifier) {
            return None;
        }
        held.push(modifier);
    }
    let key = key.join("-");
    let mut chars = key.chars();
    if let (Some(one), None) = (chars.next(), chars.next()) {
        return (!one.is_control()).then(|| {
            held.is_empty() && crate::doorbell_txn::first_stage_chars().any(|typed| typed == one)
        });
    }
    let named = matches!(
        key.as_str(),
        "enter"
            | "return"
            | "tab"
            | "backspace"
            | "esc"
            | "escape"
            | "delete"
            | "del"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "page-up"
            | "pgup"
            | "pageup"
            | "page-down"
            | "pgdn"
            | "pagedown"
            | "space"
            | "spacebar"
            | "minus"
    ) || key
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number));
    named.then_some(false)
}

/// Where Codex keeps its home (`find_codex_home`,
/// `utils/home-dir/src/lib.rs`): a `CODEX_HOME` that is set, not empty and
/// UTF-8, resolved from the directory Codex starts in, else `.codex` in the
/// person's home. `None` where the deck can't tell, or where the directory
/// `CODEX_HOME` names isn't there, with which Codex doesn't start.
fn codex_home(
    env: &impl Fn(&str) -> Result<Option<OsString>, ()>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let set = env("CODEX_HOME")
        .ok()?
        .and_then(|value| value.into_string().ok())
        .filter(|value| !value.is_empty());
    if let Some(value) = set {
        let path = PathBuf::from(value);
        let path = if path.is_absolute() {
            path
        } else {
            cwd?.join(path)
        };
        return std::fs::canonicalize(path)
            .ok()
            .filter(|path| path.is_dir());
    }
    #[cfg(unix)]
    let home = env("HOME")
        .ok()?
        .filter(|home| !home.is_empty())
        .or_else(|| {
            // SAFETY: getuid can't fail.
            crate::platform::paths::passwd_home(unsafe { libc::getuid() })
        })
        .map(PathBuf::from)?;
    // Codex asks Windows for the account's folder, whatever `HOME` says.
    #[cfg(not(unix))]
    let home = crate::platform::paths::home_dir();
    Some(home.join(".codex")).filter(|home| home.is_absolute())
}

/// The directory `-C path` moves Codex to
/// (`canonicalize_existing_preserving_symlinks`,
/// `utils/absolute-path/src/lib.rs`): the path as the kernel names it, but
/// kept as written where a symlink below the top level is on it, whose own
/// parents are then the ones Codex looks in. `None` where it isn't there.
fn codex_cd(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let mut logical = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                logical.pop();
            }
            part => logical.push(part),
        }
    }
    let nested_link = logical.ancestors().any(|dir| {
        dir.parent().and_then(Path::parent).is_some()
            && std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink())
    });
    Some(if nested_link { logical } else { canonical })
}

/// The project folders of a launch in one directory, and what the settings
/// say of each.
struct Projects<'s> {
    /// From the project root down to the launch's directory.
    dirs: Vec<PathBuf>,
    root: PathBuf,
    /// The main checkout's root, whose trust covers its linked worktrees.
    repo: Option<PathBuf>,
    /// `projects`, where the settings are known.
    trusted: Option<&'s toml::Table>,
    settled: bool,
}

impl<'s> Projects<'s> {
    fn new(cwd: &Path, home: Option<&Path>, settings: &'s toml::Table) -> Projects<'s> {
        let markers = match settings.get("project_root_markers") {
            None => Some(vec![".git"]),
            Some(value) => value
                .as_array()
                .and_then(|markers| markers.iter().map(toml::Value::as_str).collect()),
        };
        // With no user config read, neither the markers nor the trust are
        // known: every folder up to `/` is one Codex may read.
        let markers = markers.filter(|_| home.is_some());
        let root = match &markers {
            Some(markers) => project_root(cwd, markers).unwrap_or(cwd),
            None => Path::new("/"),
        };
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in cwd.ancestors() {
            dirs.push(dir.to_path_buf());
            if dir == root {
                break;
            }
        }
        dirs.reverse();
        let projects = settings.get("projects");
        Projects {
            dirs,
            root: root.to_path_buf(),
            repo: main_checkout(cwd),
            trusted: projects.and_then(toml::Value::as_table),
            settled: markers.is_some() && projects.is_none_or(toml::Value::is_table),
        }
    }

    /// Codex's decision for the project files in `dir`
    /// (`ProjectTrustContext::decision_for_dir`): the first record found for
    /// it, the project root and the main checkout, each by its canonical path
    /// and then as written.
    fn trust(&self, dir: &Path) -> Trust {
        if !self.settled {
            return Trust::Unsettled;
        }
        let level = [Some(dir), Some(&self.root), self.repo.as_deref()]
            .into_iter()
            .flatten()
            .flat_map(|dir| [std::fs::canonicalize(dir).ok(), Some(dir.to_path_buf())])
            .flatten()
            .find_map(|key| recorded(self.trusted?, &key.to_string_lossy(), cfg!(windows)));
        match level.map(toml::Value::as_str) {
            None | Some(Some("untrusted")) => Trust::Skipped,
            Some(Some("trusted")) => Trust::Trusted,
            Some(_) => Trust::Unsettled,
        }
    }
}

/// The `trust_level` that `projects` records for the folder `dir`. A record
/// without one is no record, as Codex drops those before it looks. With
/// `windows_rules`, letters match in any case, as in Codex's
/// `project_trust_for_lookup_key`, and `dir` is looked up as it is given, then
/// without a `\\?\` before a drive or a share. Codex takes that prefix off a
/// canonical path only before a drive, and only where the short form is safe
/// (`dunce`), so either spelling can be the one it recorded.
fn recorded<'p>(
    projects: &'p toml::Table,
    dir: &str,
    windows_rules: bool,
) -> Option<&'p toml::Value> {
    if !windows_rules {
        return projects.get(dir)?.get("trust_level");
    }
    // The lowercase key first, then the smallest that matches.
    let in_any_case = |dir: &str| {
        projects
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(dir))
            .filter_map(|(key, project)| Some((key, project.get("trust_level")?)))
            .min_by_key(|(key, _)| (**key != dir.to_ascii_lowercase(), *key))
            .map(|(_, level)| level)
    };
    in_any_case(dir).or_else(|| in_any_case(&crate::platform::paths::without_verbatim_prefix(dir)))
}

/// Whether `dir` holds `marker` as Codex counts it: a `.git` directory
/// without a `HEAD` is none.
fn holds_marker(dir: &Path, marker: &str) -> bool {
    let path = dir.join(marker);
    std::fs::metadata(&path).is_ok_and(|meta| {
        marker != ".git" || !meta.is_dir() || std::fs::metadata(path.join("HEAD")).is_ok()
    })
}

fn project_root<'p>(cwd: &'p Path, markers: &[&str]) -> Option<&'p Path> {
    cwd.ancestors()
        .find(|dir| markers.iter().any(|marker| holds_marker(dir, marker)))
}

/// The root of the main checkout `cwd` belongs to, whose trust Codex applies
/// to a linked worktree (`resolve_root_git_project_for_trust`,
/// `git-utils/src/trust.rs`): the nearest folder with a `.git` directory, or,
/// from a linked worktree's `.git` file, the checkout it is registered with.
/// `None` where Codex finds none, a worktree whose files don't agree
/// included.
fn main_checkout(cwd: &Path) -> Option<PathBuf> {
    let root = project_root(cwd, &[".git"])?;
    let dot_git = root.join(".git");
    if std::fs::metadata(&dot_git).ok()?.is_dir() {
        return Some(root.to_path_buf());
    }
    let git_dir = gitdir_of(&dot_git)?;
    let canonical = std::fs::canonicalize(&git_dir).ok()?;
    let worktrees = canonical.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees.parent()?;
    let registered = canonical.join(git_line(&canonical.join("gitdir"))?);
    let linked = canonical.join(git_line(&canonical.join("commondir"))?);
    let same = |a: &Path, b: &Path| {
        std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
    };
    if registered.file_name()? != ".git"
        || !same(registered.parent()?, root)
        || !same(&linked, common)
    {
        return None;
    }
    let main = git_dir.parent()?.parent()?.parent()?;
    let main_git = main.join(".git");
    let main_git = if std::fs::metadata(&main_git).ok()?.is_dir() {
        main_git
    } else {
        gitdir_of(&main_git)?
    };
    same(&main_git, common).then(|| main.to_path_buf())
}

/// The directory a `.git` file points at.
fn gitdir_of(dot_git: &Path) -> Option<PathBuf> {
    let line = git_line(dot_git)?;
    let target = line.strip_prefix("gitdir:")?.trim();
    (!target.is_empty()).then(|| dot_git.parent().unwrap_or(Path::new("/")).join(target))
}

/// A git metadata file's contents, trimmed.
fn git_line(path: &Path) -> Option<String> {
    if std::fs::symlink_metadata(path)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let contents = read_contents(path, GIT_FILE_BYTES).ok()??;
    let text = String::from_utf8(contents).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Whether `word` runs Codex: its file name, without a package version
/// (`@openai/codex@latest`).
fn names_codex(word: &str) -> bool {
    let names = crate::agent_registry::spec(&crate::event::AgentType::Codex).detect_basenames;
    Path::new(word)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.split_once('@').map_or(name, |(name, _)| name))
        .is_some_and(|name| names.contains(&name))
}

/// The Codex running in the pane whose child is `child`, by its own process,
/// with the directory it is in and the variables and arguments it was started
/// with: the first one found going down from the child that is Codex itself.
/// A script named Codex may start the real one with other settings, so it
/// counts only where no such process is below it. `Ok(None)` where the deck
/// finds neither; `Err` where it finds one and can't read it, with
/// `PermissionDenied` where it may not look into it.
#[cfg(target_os = "linux")]
fn running(child: u32) -> Result<Option<Launch>, std::io::ErrorKind> {
    walk(child, seen, super::observe::children)
        .map(|(pid, start, argv)| launch_of(pid, start, &argv))
        .transpose()
}

/// The start and argv of `pid`, the argv empty where it can't be read.
#[cfg(target_os = "linux")]
fn seen(pid: u32) -> (Option<u64>, Vec<String>) {
    let start = crate::platform::proc::process_start_of(pid);
    let argv = super::observe::proc_argv(pid).unwrap_or_default();
    let argv = argv.iter().map(|arg| arg.to_string_lossy().into_owned());
    (start, argv.collect())
}

/// [`running`]'s search from `child`, at most [`PROCESSES_MAX`] processes
/// long: the pid, start and argv of the Codex it settles on. `read`
/// gives a process's start and argv. Once it meets a script named Codex, it
/// looks only below that script.
#[cfg(target_os = "linux")]
fn walk(
    child: u32,
    read: impl Fn(u32) -> (Option<u64>, Vec<String>),
    children: impl Fn(u32) -> Vec<u32>,
) -> Option<(u32, Option<u64>, Vec<String>)> {
    let mut queue = std::collections::VecDeque::from([child]);
    let mut script = None;
    for _ in 0..PROCESSES_MAX {
        let Some(pid) = queue.pop_front() else { break };
        let (start, argv) = read(pid);
        match codex_args(&argv) {
            Some((_, Runs::Itself)) => return Some((pid, start, argv)),
            Some((_, Runs::Script)) if script.is_none() => {
                script = Some((pid, start, argv));
                queue.clear();
            }
            _ => {}
        }
        queue.extend(children(pid));
    }
    script
}

/// The launch of the Codex `pid`, which the walk saw start at `start` with
/// `argv`. `WouldBlock` where either is another now (an `exec` keeps the
/// start and brings other arguments), or its environment isn't there: Linux
/// shows a program that is just starting with its arguments and, for a
/// moment, an empty environment, which would read as no `CODEX_HOME`. A
/// Codex really started with none is never rung.
#[cfg(target_os = "linux")]
fn launch_of(pid: u32, start: Option<u64>, argv: &[String]) -> Result<Launch, std::io::ErrorKind> {
    let environ = || match super::observe::proc_environ(pid) {
        Some(environ) if !environ.is_empty() => Ok(environ),
        // Opening it says whether the deck may look.
        _ => Err(std::fs::File::open(format!("/proc/{pid}/environ"))
            .map_or_else(|error| error.kind(), |_| std::io::ErrorKind::WouldBlock)),
    };
    let read = std::fs::read_link(format!("/proc/{pid}/cwd"))
        .map_err(|error| error.kind())
        .and_then(|cwd| Ok((cwd, environ()?)));
    // Last, and before an error counts: it may be another process's.
    let (now, argv_now) = seen(pid);
    if start.is_none() || now != start || argv_now != argv {
        return Err(std::io::ErrorKind::WouldBlock);
    }
    let (cwd, environ) = read?;
    let env = |name: &str| {
        Ok(environ
            .iter()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.clone()))
    };
    let (args, _) = codex_args(argv).ok_or(std::io::ErrorKind::WouldBlock)?;
    let args: Vec<Option<String>> = args.iter().cloned().map(Some).collect();
    Ok(Launch::new(&args, env, Some(cwd), true))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn running(_child: u32) -> Result<Option<Launch>, std::io::ErrorKind> {
    Ok(None)
}

/// The answer where only a Codex the deck could follow is rung: every one of
/// `launches` counts, and none found, or one the deck can't read or resolve,
/// leaves the bindings unread. A binding found in any of them holds.
#[cfg(any(test, windows))]
fn strictly(launches: Result<Vec<Launch>, std::io::ErrorKind>, system: &Path) -> Reading {
    use std::io::ErrorKind;
    let unread = |why| {
        let hold = Hold::Unreadable(super::keymap::Unreadable::Io(why));
        Found::Unreadable(Source::Process, hold)
    };
    let found = match launches {
        Err(why) => unread(why),
        Ok(launches) if launches.is_empty() => unread(ErrorKind::NotFound),
        Ok(launches) => launches.iter().fold(Found::Clear, |so_far, launch| {
            match (so_far, launch.read(system)) {
                (Found::Bound(..), _) => so_far,
                (_, reading) if matches!(reading.found, Found::Bound(..)) => reading.found,
                (Found::Unreadable(..), _) => so_far,
                (_, reading) if !reading.resolved => unread(ErrorKind::Unsupported),
                (_, reading) => reading.found,
            }
        }),
    };
    Reading {
        found,
        resolved: true,
    }
}

/// Every Codex running in the pane whose child is `child`, by its own process:
/// the folder it is in, and the variables and arguments it runs with. `Err`
/// where one of them can't be read.
#[cfg(windows)]
fn every_codex(child: u32) -> Result<Vec<Launch>, std::io::ErrorKind> {
    use crate::platform::proc;
    use std::io::ErrorKind;
    let listed = proc::listed_processes().ok_or(ErrorKind::WouldBlock)?;
    let mut launches = Vec::new();
    let shim = |pid| {
        proc::executable_of(pid)
            .is_some_and(|program| crate::telemetry::shim::waits_for_an_agent(&program))
    };
    for pid in codexes_below(child, &listed, shim) {
        let start = proc::process_start_of(pid).ok_or(ErrorKind::WouldBlock)?;
        let argv = proc::command_line_of(pid).ok_or(ErrorKind::WouldBlock)?;
        let args = argv.get(1..).unwrap_or_default();
        if is_server(args) {
            continue;
        }
        let (folder, variables) =
            proc::folder_and_variables_of(pid, start).map_err(|error| error.kind())?;
        launches.push(windows_launch(args, &folder, &variables));
    }
    Ok(launches)
}

/// The launch of a Codex on Windows that runs in `folder` with `variables`.
#[cfg(any(test, windows))]
fn windows_launch(args: &[String], folder: &Path, variables: &[(OsString, OsString)]) -> Launch {
    let args: Vec<Option<String>> = args
        .iter()
        // What stands for text that is not Unicode is not what Codex reads.
        .map(|arg| (!arg.contains(char::REPLACEMENT_CHARACTER)).then(|| arg.clone()))
        .collect();
    let env = |name: &str| {
        Ok(variables
            .iter()
            .find(|(set, _)| set.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone()))
    };
    Launch::new(&args, env, Some(windows_folder(folder)), true)
}

/// One process of a Windows snapshot.
#[cfg(any(test, windows))]
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    pub(crate) pid: u32,
    /// The recorded parent, which may have ended since.
    pub(crate) parent: u32,
    /// The file name of its program, which the snapshot holds also for a
    /// process this user may not look into.
    pub(crate) program: String,
    /// When it started; `None` where Windows doesn't say.
    pub(crate) started: Option<u64>,
}

/// The processes at or below `child` that run Codex on Windows, by the name of
/// their program. One of them can be a launcher named Codex (Scoop's, Volta's
/// and mise's are), which may start the real one through any other program and
/// with other settings, and nothing here tells the two apart. So every process
/// below `child` is followed, however deep, and what a Codex runs for its own
/// work counts too where that is a Codex.
///
/// `shim` says which process is the deck's own launch shim. That is never the
/// Codex, so it is followed and not named: below it alone, no Codex was found.
///
/// A recorded parent that started after its child is another process that got
/// the parent's number. Where either start isn't known, it counts as the
/// parent: one process too many can hold a notice, one too few can let it into
/// a Codex the deck never read.
#[cfg(any(test, windows))]
fn codexes_below(child: u32, listed: &[Listed], shim: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::from([child]);
    let mut queue = std::collections::VecDeque::from([child]);
    while let Some(pid) = queue.pop_front() {
        let this = listed.iter().find(|process| process.pid == pid);
        if this.is_some_and(|process| is_codex_program(&process.program)) && !shim(pid) {
            found.push(pid);
        }
        let started = this.and_then(|process| process.started);
        for below in listed.iter().filter(|process| process.parent == pid) {
            let reused = matches!((started, below.started), (Some(up), Some(down)) if up > down);
            if !reused && seen.insert(below.pid) {
                queue.push_back(below.pid);
            }
        }
    }
    found
}

/// Whether a program with the file name `name` is Codex on Windows: its own
/// name, or the one its releases carry.
#[cfg(any(test, windows))]
fn is_codex_program(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    name == "codex" || name.starts_with("codex-x86_64-") || name.starts_with("codex-aarch64-")
}

/// Whether Codex's arguments make it a server that runs beside its screen.
#[cfg(any(test, target_os = "linux", windows))]
fn is_server(args: &[String]) -> bool {
    args.first()
        .is_some_and(|arg| arg == "app-server" || arg == "mcp-server")
}

/// How a process runs Codex.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
    /// It is the program named Codex.
    Itself,
    /// It is an interpreter running a script named Codex: npm's
    /// `node …/codex`, or a person's own wrapper.
    Script,
}

/// The arguments after Codex in `argv`, and how it runs; `None` for another
/// program, and for a server Codex runs beside its screen.
#[cfg(target_os = "linux")]
fn codex_args(argv: &[String]) -> Option<(&[String], Runs)> {
    // A program that renamed itself, as `npm exec @openai/codex` does, has
    // its whole title as one word.
    let codex = |word: &String| {
        !word.contains(char::is_whitespace) && (names_codex(word) || word.ends_with("/codex.js"))
    };
    // A release's binary under its own name: `codex-x86_64-unknown-linux-musl`.
    let release = |program: &String| {
        let name = program.rsplit('/').next().unwrap_or_default();
        name.strip_prefix("codex-").is_some_and(|target| {
            ["x86_64-", "aarch64-"]
                .iter()
                .any(|a| target.starts_with(a))
        })
    };
    let interpreter = |program: &String| {
        let name = program.rsplit('/').next().unwrap_or_default();
        ["node", "bun", "deno", "sh", "bash", "dash", "zsh"].contains(&name)
            || name.starts_with("python")
    };
    let (args, runs) = match argv {
        [program, args @ ..] if codex(program) || release(program) => (args, Runs::Itself),
        [program, script, args @ ..] if interpreter(program) && codex(script) => {
            (args, Runs::Script)
        }
        _ => return None,
    };
    (!is_server(args)).then_some((args, runs))
}

/// The most shells inside each other [`Shell`] follows.
const SHELLS_MAX: usize = 4;

/// One word of a command, expanded.
#[derive(Debug, Clone, Default)]
struct Word {
    text: String,
    /// It holds something the deck can't expand, left out of `text`.
    unknown: bool,
}

impl Word {
    fn known(&self) -> Option<&str> {
        (!self.unknown).then_some(self.text.as_str())
    }

    /// The name it assigns, if it is `NAME=…`.
    fn assigned(&self) -> Option<&str> {
        crate::event::is_env_assignment(&self.text)
            .then(|| self.text.split_once('='))
            .flatten()
            .map(|(name, _)| name)
    }

    fn is_codex(&self) -> bool {
        self.known().is_some_and(names_codex)
    }
}

/// A shell running a pane's command, followed as far as people usually write
/// one: `cd <dir>` and `export NAME=…` ended by `&&` or `;`, then Codex, with
/// assignments, `env`, `exec`, `npx` or a nested `sh -c` before it. Anything
/// else leaves `resolved` false, and the rest is read as if it changed
/// nothing. These are `sh`'s rules on every platform; of what `cmd.exe` reads
/// otherwise, only [`Self::command`]'s `%` and `^` and [`Self::cd`]'s spelling
/// of a folder are known here.
#[derive(Clone)]
struct Shell<'e> {
    env: &'e dyn Fn(&str) -> Option<OsString>,
    /// What the line set, `None` where the deck can't tell the value.
    vars: HashMap<String, Option<String>>,
    cwd: Option<PathBuf>,
    resolved: bool,
    /// Whether Windows runs the line.
    windows_rules: bool,
}

impl<'e> Shell<'e> {
    fn new(
        env: &'e dyn Fn(&str) -> Option<OsString>,
        start: PathBuf,
        windows_rules: bool,
    ) -> Shell<'e> {
        Shell {
            env,
            vars: HashMap::new(),
            cwd: Some(start),
            resolved: true,
            windows_rules,
        }
    }

    /// Run `line`, with at most `depth` shells below this one, up to the
    /// first Codex it starts.
    fn run(&mut self, line: &str, depth: usize) -> Option<Launch> {
        let mut chars = line.chars().peekable();
        let mut words: Vec<Word> = Vec::new();
        let mut word: Option<Word> = None;
        let mut quoted = false;
        loop {
            let Some(c) = chars.next() else {
                words.extend(word);
                return self.command(words, depth);
            };
            match c {
                '"' => {
                    quoted = !quoted;
                    word.get_or_insert_default();
                }
                '\'' if !quoted => {
                    let word = word.get_or_insert_default();
                    word.text.extend(chars.by_ref().take_while(|c| *c != '\''));
                }
                '\\' if quoted => {
                    let escaped = chars.next_if(|c| matches!(c, '"' | '$' | '`' | '\\'));
                    word.get_or_insert_default().text.push(escaped.unwrap_or(c));
                }
                '\\' => word.get_or_insert_default().text.extend(chars.next()),
                '$' => {
                    let word = word.get_or_insert_default();
                    match self.variable(&mut chars) {
                        Some(value) => word.text.push_str(&value),
                        None => word.unknown = true,
                    }
                }
                '`' => word.get_or_insert_default().unknown = true,
                '*' | '?' | '[' if !quoted => word.get_or_insert_default().unknown = true,
                '~' if !quoted
                    && word.as_ref().is_none_or(|word| {
                        word.assigned()
                            .is_some_and(|n| n.len() + 1 == word.text.len())
                    }) =>
                {
                    let word = word.get_or_insert_default();
                    let own = chars
                        .peek()
                        .is_none_or(|c| c.is_whitespace() || matches!(c, '/' | ';' | '&'));
                    match self.var("HOME").filter(|_| own) {
                        Some(home) => word.text.push_str(&home),
                        None => word.unknown = true,
                    }
                }
                '\n' | ';' | '&' | '|' | '(' | ')' if !quoted => {
                    words.extend(word.take());
                    let followed =
                        matches!(c, '\n' | ';') || c == '&' && chars.next_if_eq(&'&').is_some();
                    self.resolved &= followed;
                    let found = self.command(std::mem::take(&mut words), depth);
                    if found.is_some() {
                        return found;
                    }
                }
                c if c.is_whitespace() && !quoted => words.extend(word.take()),
                c => word.get_or_insert_default().text.push(c),
            }
        }
    }

    /// The value of the `NAME` or `{NAME}` that `chars` starts with, `None`
    /// where the deck can't tell it. A variable that isn't set is one: a file
    /// the shell reads may set it.
    fn variable(&self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
        let braced = chars.next_if_eq(&'{').is_some();
        let mut name = String::new();
        while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
            name.push(c);
        }
        let whole = !braced || chars.next_if_eq(&'}').is_some();
        self.var(&name).filter(|_| whole)
    }

    fn var(&self, name: &str) -> Option<String> {
        match self.vars.get(name) {
            Some(value) => value.clone(),
            None => (self.env)(name)?.into_string().ok(),
        }
    }

    /// One simple command: the Codex it starts, or what it changes in this
    /// shell. On Windows a command with a `%` or a `^` is one the deck can't
    /// follow: `cmd.exe` puts a variable's value for `%NAME%`, inside quotes
    /// too, and takes a `^` as an escape. Its words are kept as written, so a
    /// binding they show is still found.
    fn command(&mut self, words: Vec<Word>, depth: usize) -> Option<Launch> {
        if self.windows_rules {
            self.resolved &= !words.iter().any(|word| word.text.contains(['%', '^']));
        }
        match words.split_first() {
            None => return None,
            Some((first, args)) if first.known() == Some("cd") => {
                self.cd(match args {
                    [dir] => dir.known().filter(|dir| !dir.starts_with('-')),
                    _ => None,
                });
                return None;
            }
            Some((first, args)) if first.known() == Some("export") => {
                self.resolved &= self.assign(args).is_empty();
                return None;
            }
            Some(_) => {}
        }
        // What comes before a program changes nothing after it.
        let mut child = self.clone();
        let found = child.program(&words, depth);
        self.resolved &= found.is_some();
        found
    }

    /// The Codex that `words` start, by themselves or through a program
    /// before it.
    fn program(&mut self, words: &[Word], depth: usize) -> Option<Launch> {
        let mut words = words;
        loop {
            words = self.assign(words);
            let (first, args) = words.split_first()?;
            if first.is_codex() {
                return Some(self.launch(args));
            }
            let name = first.known().and_then(|name| name.rsplit('/').next());
            match name {
                Some("exec") => words = args,
                Some("env") => words = self.env_options(args),
                Some("sh" | "bash" | "dash" | "zsh") if depth > 0 => {
                    // `sh -c`, `bash -lc`.
                    let line = args.iter().position(|arg| {
                        let arg = arg.known().unwrap_or_default();
                        arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c')
                    })?;
                    return self.run(args.get(line + 1)?.known()?, depth - 1);
                }
                _ => {
                    // A program the deck doesn't know may start Codex
                    // elsewhere or with other variables; `npx` runs its
                    // first word that is no option.
                    let runs = args.iter().find(|arg| !arg.text.starts_with('-'));
                    self.resolved &=
                        matches!(name, Some("npx" | "bunx")) && runs.is_some_and(Word::is_codex);
                    // `mise exec codex@latest -- codex …`: the first names a
                    // tool.
                    let after_dashes = args
                        .windows(2)
                        .position(|pair| pair[0].known() == Some("--") && pair[1].is_codex())
                        .map(|dashes| dashes + 1);
                    let codex = after_dashes.or_else(|| args.iter().position(Word::is_codex))?;
                    return Some(self.launch(&args[codex + 1..]));
                }
            }
        }
    }

    /// Take the assignments `words` start with: what follows them.
    fn assign<'w>(&mut self, words: &'w [Word]) -> &'w [Word] {
        let mut words = words;
        while let Some((word, rest)) = words.split_first()
            && let Some(name) = word.assigned()
        {
            let value = word.known().map(|word| word[name.len() + 1..].to_string());
            self.vars.insert(name.to_string(), value);
            words = rest;
        }
        words
    }

    /// Follow `env`'s own words, assignments and `-C`: what follows them.
    fn env_options<'w>(&mut self, words: &'w [Word]) -> &'w [Word] {
        let mut words = words;
        loop {
            words = self.assign(words);
            words = match words {
                [option, dir, rest @ ..] if matches!(option.known(), Some("-C" | "--chdir")) => {
                    self.cd(dir.known());
                    rest
                }
                [option, rest @ ..] if option.text.starts_with("--chdir=") => {
                    self.cd(option.known().map(|option| &option["--chdir=".len()..]));
                    rest
                }
                [option, rest @ ..] if option.text.starts_with('-') => {
                    self.resolved = false;
                    rest
                }
                _ => return words,
            };
        }
    }

    /// Move to `dir`: as the kernel names it, or on Windows as spelled
    /// ([`windows_folder`]).
    fn cd(&mut self, dir: Option<&str>) {
        let windows_rules = self.windows_rules;
        self.cwd = dir
            .zip(self.cwd.take())
            .and_then(|(dir, cwd)| match cwd.join(dir) {
                dir if windows_rules => Some(windows_folder(&dir)),
                dir => std::fs::canonicalize(dir).ok(),
            })
            .filter(|dir| dir.is_dir());
        self.resolved &= self.cwd.is_some();
    }

    /// Codex started here, with `args`.
    fn launch(&self, args: &[Word]) -> Launch {
        let args: Vec<Option<String>> = args
            .iter()
            .map(|arg| arg.known().map(str::to_string))
            .collect();
        let env = |name: &str| match self.vars.get(name) {
            Some(value) => value.clone().map(|value| Some(value.into())).ok_or(()),
            None => Ok((self.env)(name)),
        };
        Launch::new(&args, env, self.cwd.clone(), self.resolved)
    }
}

#[cfg(all(test, unix))]
#[path = "ring_keys_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "ring_keys_platform_tests.rs"]
mod platform_tests;
