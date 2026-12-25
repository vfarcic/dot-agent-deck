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
//! `/etc/codex/managed_config.toml` ([`Launch::layers`]). Cloud-managed
//! config and macOS managed preferences are not read.
//!
//! **Where Codex runs** comes from its process where the deck can read it
//! ([`running`], Linux), and otherwise from the command the pane was started
//! with ([`Shell`]).
//!
//! **A read** does file I/O that a stalled mount can block without bound, so
//! it runs on a thread of its own, one at a time per generation
//! ([`CodexRingKeys`]), and whoever asked stops waiting at a bound.

use super::keymap::{CODEX_KEYMAP, Hold, SourceRead, read_source};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The two contexts a dialog that opens under the deck's token head reads its
/// keys in.
const FIRST_STAGE_CONTEXTS: [&str; 2] = ["list", "approval"];

/// How long a spawn waits for its read. A read that takes longer goes on by
/// itself, and the first ring asks again.
pub const SPAWN_READ_WAIT: Duration = Duration::from_millis(500);

/// The longest wait before a check that keeps failing reads again.
pub const RETRY_MAX: Duration = Duration::from_secs(60);

/// The most processes [`running`] looks at below a pane's child.
#[cfg(target_os = "linux")]
const PROCESSES_MAX: usize = 256;

/// The largest git metadata file Codex reads (`MAX_GIT_METADATA_FILE_BYTES`,
/// `codex-rs/git-utils/src/trust.rs`).
const GIT_FILE_BYTES: u64 = 64 * 1024;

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

/// The kind of source a ring was held for: all the log says of where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A file in `/etc/codex`.
    System,
    /// `$CODEX_HOME/config.toml` or the selected profile's file.
    User,
    /// A project's `.codex/config.toml`.
    Project,
    /// A `-c` on Codex's command line.
    CommandLine,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::System => "system",
            Source::User => "user",
            Source::Project => "project",
            Source::CommandLine => "command line",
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
    /// Whether the deck could tell where this Codex runs and which files it
    /// reads. Where it couldn't, `found` speaks for the sources it could.
    pub resolved: bool,
}

/// [`Reading::found`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// No binding acts on the head.
    Clear,
    Bound(FirstStageBinding, Source),
    /// A file Codex must load can't be read or parsed.
    Unreadable(Source, Hold),
}

/// Reads one launch's sources now, with the pane's child where it is known.
type Reader = dyn Fn(Option<u32>) -> Reading + Send + Sync;

/// One generation's key-binding check for the doorbell's own ring. It is
/// read before the spawn and again before each ring, since Codex's `/keymap`
/// changes bindings while it runs. It is the ring's alone: a typed press is a
/// paste, which no single-key binding takes.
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
            let launch = child
                .and_then(running)
                .unwrap_or_else(|| Launch::of_command(&command, &env, start()));
            launch.read(&system)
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
                done(keys.finish(&agent, child.is_some(), reading.ok()));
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

    /// [`Self::start`], waited for at most `bound`.
    pub fn check(
        self: &Arc<Self>,
        agent_id: &str,
        child: Option<u32>,
        bound: Duration,
    ) -> Result<(), RingKeysHold> {
        let (tx, rx) = std::sync::mpsc::channel();
        let read = self.start(agent_id, child, move |answer| {
            let _ = tx.send(answer);
        })?;
        rx.recv_timeout(bound).unwrap_or_else(|_| {
            self.give_up(read);
            Err(RingKeysHold::Unreadable)
        })
    }

    /// Take a finished read's answer. `running` says a child was there to
    /// read, `None` that the read panicked.
    fn finish(
        &self,
        agent_id: &str,
        running: bool,
        reading: Option<Reading>,
    ) -> Result<(), RingKeysHold> {
        let mut state = self.lock();
        let late = state.out.take().is_some_and(|(_, given_up)| given_up);
        let Some(Reading { found, resolved }) = reading else {
            if !late {
                state.failed();
            }
            return Err(RingKeysHold::Unreadable);
        };
        if running && !resolved && !std::mem::replace(&mut state.told_unresolved, true) {
            tracing::info!(
                target: "doorbell",
                agent_id,
                "the deck can't tell which folder or config files this Codex reads; \
                 its key bindings are checked in the files the deck can find"
            );
        }
        match found {
            // Before Codex runs, a project's binding found from a command the
            // deck can't follow may be another project's: the rings, which
            // can read Codex's process, decide.
            Found::Bound(_, Source::Project) if !running && !resolved => Ok(()),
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

/// Names another [`system_dir`] in the variables of a spawn, in a debug
/// build.
pub const SYSTEM_DIR_VAR: &str = "DOT_AGENT_DECK_E2E_CODEX_SYSTEM_DIR";

/// The directory Codex keeps its system files in, for a spawn whose variables
/// `env` gives. A debug build, as the tests run, takes [`SYSTEM_DIR_VAR`]'s,
/// or one that isn't there: its answers don't depend on the machine's own.
pub fn system_dir(env: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    if cfg!(any(test, feature = "e2e", debug_assertions)) {
        env(SYSTEM_DIR_VAR).map_or_else(
            || "/nonexistent/dot-agent-deck/etc-codex".into(),
            Into::into,
        )
    } else {
        "/etc/codex".into()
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
        let mut shell = Shell {
            env,
            vars: HashMap::new(),
            cwd: Some(start),
            resolved: true,
        };
        shell.run(command, 4).unwrap_or_else(|| {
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
        let above = [
            Layer {
                source: Source::CommandLine,
                table: command_line,
            },
            file(Source::System, system.join("managed_config.toml"))?,
        ];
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
    match read_source(path) {
        SourceRead::Absent => Ok(toml::Table::new()),
        SourceRead::Unreadable(why) => Err(Hold::Unreadable(why)),
        SourceRead::Present { contents, .. } => std::str::from_utf8(&contents)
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
/// with no `=` sets nothing; Codex doesn't start with one.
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
    let home = env("HOME").ok()?.filter(|home| !home.is_empty());
    #[cfg(unix)]
    let home = home.or_else(|| {
        // SAFETY: getuid can't fail.
        crate::platform::paths::passwd_home(unsafe { libc::getuid() })
    });
    Some(PathBuf::from(home?).join(".codex")).filter(|home| home.is_absolute())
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
            .find_map(|key| {
                self.trusted?
                    .get(key.to_string_lossy().as_ref())?
                    .get("trust_level")
            });
        match level.map(toml::Value::as_str) {
            None | Some(Some("untrusted")) => Trust::Skipped,
            Some(Some("trusted")) => Trust::Trusted,
            Some(_) => Trust::Unsettled,
        }
    }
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
    match super::keymap::read_source_within(path, GIT_FILE_BYTES) {
        SourceRead::Present { contents, .. } => {
            let text = String::from_utf8(contents).ok()?.trim().to_string();
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    }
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

/// The Codex running in the pane whose child is `child`, by its own process:
/// the first one found going down from the child that runs Codex, with the
/// directory, the variables and the arguments it was started with. `None`
/// where there is none, or one of those can't be read, or the process
/// changed while it was read.
#[cfg(target_os = "linux")]
fn running(child: u32) -> Option<Launch> {
    use super::observe::{children, proc_argv, proc_environ};
    use crate::platform::proc::process_start_of;
    let mut queue = std::collections::VecDeque::from([child]);
    let mut seen = 0;
    while let Some(pid) = queue.pop_front() {
        seen += 1;
        if seen > PROCESSES_MAX {
            return None;
        }
        let start = process_start_of(pid);
        let argv = proc_argv(pid).unwrap_or_default();
        let argv: Vec<String> = argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let Some(args) = codex_args(&argv) else {
            queue.extend(children(pid));
            continue;
        };
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        let environ = proc_environ(pid)?;
        if start.is_none() || process_start_of(pid) != start {
            return None;
        }
        let env = |name: &str| {
            Ok(environ
                .iter()
                .find(|(set, _)| set == name)
                .map(|(_, value)| value.clone()))
        };
        let args: Vec<Option<String>> = args.iter().cloned().map(Some).collect();
        return Some(Launch::new(&args, env, Some(cwd), true));
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn running(_child: u32) -> Option<Launch> {
    None
}

/// The arguments after Codex in `argv`, run by itself or by an interpreter
/// (npm's `node …/codex`); `None` for another program, and for a server
/// Codex runs beside its screen.
#[cfg(target_os = "linux")]
fn codex_args(argv: &[String]) -> Option<&[String]> {
    // A program that renamed itself, as `npm exec @openai/codex` does, has
    // its whole title as one word.
    let codex = |word: &String| {
        !word.contains(char::is_whitespace) && (names_codex(word) || word.ends_with("/codex.js"))
    };
    let interpreter = |program: &String| {
        let name = program.rsplit('/').next().unwrap_or_default();
        ["node", "bun", "deno", "sh", "bash", "dash", "zsh"].contains(&name)
            || name.starts_with("python")
    };
    let args = match argv {
        [program, args @ ..] if codex(program) => args,
        [program, script, args @ ..] if interpreter(program) && codex(script) => args,
        _ => return None,
    };
    let server = |arg: &String| arg == "app-server" || arg == "mcp-server";
    (!args.first().is_some_and(server)).then_some(args)
}

/// One piece of a shell word.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    /// `$NAME` or `${NAME}`.
    Var(String),
    /// A leading `~`.
    Home,
    /// Anything else the shell would expand.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Vec<Part>),
    End(End),
}

/// What ends a simple command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// `;`, `&&`, a line break or `(`: the next one runs after it.
    Then,
    /// `||`: the next one runs if it failed.
    Else,
    /// `)`: a subshell's end.
    Subshell,
    /// `|` or `&`: it runs in a shell of its own.
    Apart,
}

/// `line` in shell words. It reads what a person writes as a pane's command,
/// not the whole grammar: a redirection is a word like another.
fn tokens(line: &str) -> Vec<Token> {
    fn text(word: &mut Option<Vec<Part>>, c: char) {
        let parts = word.get_or_insert_default();
        match parts.last_mut() {
            Some(Part::Text(text)) => text.push(c),
            _ => parts.push(Part::Text(c.into())),
        }
    }
    fn dollar(word: &mut Option<Vec<Part>>, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        let braced = chars.next_if_eq(&'{').is_some();
        let mut name = String::new();
        while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
            name.push(c);
        }
        let whole = !braced || chars.next_if_eq(&'}').is_some();
        let part = if whole && name.starts_with(|c: char| !c.is_ascii_digit()) {
            Part::Var(name)
        } else {
            Part::Unknown
        };
        word.get_or_insert_default().push(part);
    }
    let mut tokens = Vec::new();
    let mut word: Option<Vec<Part>> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                word.get_or_insert_default();
                for c in chars.by_ref().take_while(|c| *c != '\'') {
                    text(&mut word, c);
                }
            }
            '"' => {
                word.get_or_insert_default();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '$' => dollar(&mut word, &mut chars),
                        '`' => word.get_or_insert_default().push(Part::Unknown),
                        '\\' => match chars.next_if(|c| matches!(c, '"' | '$' | '`' | '\\')) {
                            Some(c) => text(&mut word, c),
                            None => text(&mut word, '\\'),
                        },
                        c => text(&mut word, c),
                    }
                }
            }
            '\\' => {
                if let Some(c) = chars.next() {
                    text(&mut word, c);
                }
            }
            '$' => dollar(&mut word, &mut chars),
            '`' | '*' | '?' | '[' => word.get_or_insert_default().push(Part::Unknown),
            '~' if home_starts(&word) => {
                let whole = chars
                    .peek()
                    .is_none_or(|c| c.is_whitespace() || matches!(c, '/' | ';' | '&' | '|' | ')'));
                let part = if whole { Part::Home } else { Part::Unknown };
                word.get_or_insert_default().push(part);
            }
            '\n' | ';' | '&' | '|' | '(' | ')' => {
                tokens.extend(word.take().map(Token::Word));
                let doubled = matches!(c, '&' | '|') && chars.next_if_eq(&c).is_some();
                tokens.push(Token::End(match (c, doubled) {
                    ('|', true) => End::Else,
                    ('|' | '&', false) => End::Apart,
                    (')', _) => End::Subshell,
                    _ => End::Then,
                }));
            }
            c if c.is_whitespace() => tokens.extend(word.take().map(Token::Word)),
            c => text(&mut word, c),
        }
    }
    tokens.extend(word.map(Token::Word));
    tokens
}

/// Whether a `~` here is the person's home: at a word's start, or right
/// after an assignment's `=`.
fn home_starts(word: &Option<Vec<Part>>) -> bool {
    match word.as_deref() {
        None => true,
        Some([Part::Text(text)]) => {
            text.ends_with('=') && crate::event::is_env_assignment(text) && {
                text.matches('=').count() == 1
            }
        }
        _ => false,
    }
}

/// A shell running a pane's command, followed far enough to say where it
/// starts Codex and with what: `cd`, `export`, assignments and `env`. What it
/// can't follow leaves `resolved` false.
#[derive(Clone)]
struct Shell<'e> {
    env: &'e dyn Fn(&str) -> Option<OsString>,
    /// What the line set: the value (`None`: unset, `Err`: the deck can't
    /// tell) and whether programs get it.
    vars: HashMap<String, (Result<Option<String>, ()>, bool)>,
    cwd: Option<PathBuf>,
    resolved: bool,
}

/// The shell's own commands [`Shell::builtin`] follows or gives up at.
const BUILTINS: [&str; 9] = [
    "cd", "export", "unset", "pushd", "popd", "source", ".", "eval", "alias",
];

impl Shell<'_> {
    /// Run `line` up to the first Codex it starts.
    fn run(&mut self, line: &str, depth: usize) -> Option<Launch> {
        let mut words = Vec::new();
        let mut runs = true;
        for token in tokens(line).into_iter().chain([Token::End(End::Then)]) {
            match token {
                Token::Word(word) => words.push(word),
                Token::End(end) => {
                    let found = self.command(&std::mem::take(&mut words), end, runs, depth);
                    if found.is_some() {
                        return found;
                    }
                    // What a subshell changed doesn't last, and the deck
                    // doesn't know what it was before.
                    self.resolved &= end != End::Subshell;
                    runs = end != End::Else;
                }
            }
        }
        None
    }

    /// One simple command, ended by `end`. One that `runs` only if the last
    /// one failed changes nothing here: that one is taken to have worked.
    fn command(
        &mut self,
        words: &[Vec<Part>],
        end: End,
        runs: bool,
        depth: usize,
    ) -> Option<Launch> {
        let plain: Vec<Option<String>> = words.iter().map(|word| self.expand(word)).collect();
        let first = words.iter().zip(&plain).find_map(|(word, value)| {
            let value = value.as_deref();
            (assigned(word).is_none() && value != Some("{")).then_some(value)
        });
        if first.flatten().is_some_and(|name| BUILTINS.contains(&name)) {
            if runs {
                self.builtin(words, &plain, end);
            }
            return None;
        }
        let is_codex = |word: &Option<String>| {
            word.as_deref()
                .is_some_and(|word| !word.starts_with('-') && names_codex(word))
        };
        // A folder or a variable's value may be named `codex` too.
        let runs_codex = |at: &usize| {
            let option = at
                .checked_sub(1)
                .and_then(|before| plain[before].as_deref());
            is_codex(&plain[*at])
                && assigned(&words[*at]).is_none()
                && !matches!(option, Some("-C" | "--chdir"))
        };
        if let Some(mut at) = (0..plain.len()).find(runs_codex) {
            // `mise exec codex@latest -- codex …`: the first names a tool.
            if let Some(dashes) = plain[at..].iter().position(|w| w.as_deref() == Some("--"))
                && plain.get(at + dashes + 1).is_some_and(is_codex)
            {
                at += dashes + 1;
            }
            let mut child = self.clone();
            child.before_codex(words, &plain[..at]);
            return Some(child.launch(&plain[at + 1..]));
        }
        // A word that is itself a command line (`sh -c 'codex …'`).
        if depth > 0 {
            for word in plain.iter().flatten() {
                if word.contains(char::is_whitespace) {
                    let found = self.clone().run(word, depth - 1);
                    if found.is_some() {
                        return found;
                    }
                }
            }
        }
        if runs {
            self.builtin(words, &plain, end);
        }
        None
    }

    /// The words before Codex in its own command: assignments, and `env`'s
    /// options.
    fn before_codex(&mut self, words: &[Vec<Part>], plain: &[Option<String>]) {
        let mut in_env = false;
        let mut at = 0;
        while at < plain.len() {
            let word = plain[at].as_deref();
            at += 1;
            let Some(word) = word else {
                // An assignment whose value the deck can't expand.
                if !self.assign(&words[at - 1], None, true) {
                    self.resolved = false;
                }
                continue;
            };
            if self.assign(&words[at - 1], Some(word), true) {
                continue;
            }
            if !in_env {
                match Path::new(word).file_name().and_then(|name| name.to_str()) {
                    Some("env") => in_env = true,
                    // Another user's Codex reads another home.
                    Some("sudo" | "doas" | "su") => self.resolved = false,
                    _ => {}
                }
                continue;
            }
            let (option, value) = match word {
                "-C" | "--chdir" | "-u" | "--unset" => {
                    at += 1;
                    (word, plain.get(at - 1).cloned().flatten())
                }
                _ => match word
                    .split_once('=')
                    .filter(|(name, _)| name.starts_with("--"))
                {
                    Some((name, value)) => (name, Some(value.to_string())),
                    None => match word.get(..2) {
                        Some("-C" | "-u") => (&word[..2], Some(word[2..].to_string())),
                        _ => (word, None),
                    },
                },
            };
            match option {
                "-C" | "--chdir" => self.cd(value.as_deref()),
                "-u" | "--unset" => match value {
                    Some(name) => {
                        self.vars.insert(name, (Ok(None), true));
                    }
                    None => self.resolved = false,
                },
                "-" | "-i" | "--ignore-environment" | "-S" | "--split-string" => {
                    self.resolved = false;
                }
                option if option.starts_with('-') => {}
                // `env`'s own program: its options are its own.
                _ => in_env = false,
            }
        }
    }

    /// A command that starts no Codex, for what it changes in this shell.
    fn builtin(&mut self, words: &[Vec<Part>], plain: &[Option<String>], end: End) {
        let first = plain
            .iter()
            .zip(words)
            .position(|(value, word)| assigned(word).is_none() && value.as_deref() != Some("{"));
        let Some(first) = first else {
            for (word, value) in words.iter().zip(plain) {
                self.assign(word, value.as_deref(), false);
            }
            return;
        };
        let rest = first + 1..plain.len();
        match plain[first].as_deref() {
            Some("cd") if end == End::Apart => self.resolved = false,
            Some("cd") => {
                let mut args = plain[rest]
                    .iter()
                    .filter(|arg| !matches!(arg.as_deref(), Some("-L" | "-P" | "-e" | "--")));
                match (args.next(), args.next()) {
                    (None, _) => {
                        let home = self.var("HOME").ok().flatten();
                        self.cd(home.as_ref().and_then(|home| home.to_str()));
                    }
                    (Some(Some(dir)), None) if dir != "-" => self.cd(Some(dir)),
                    _ => self.cd(None),
                }
            }
            Some("export") => {
                for at in rest {
                    if !self.assign(&words[at], plain[at].as_deref(), true)
                        && let Some(name) = plain[at].as_deref()
                        && let Some((_, exported)) = self.vars.get_mut(name)
                    {
                        *exported = true;
                    }
                }
            }
            Some("unset") => {
                for name in plain[rest].iter().flatten() {
                    self.vars.insert(name.clone(), (Ok(None), true));
                }
            }
            Some("pushd" | "popd" | "source" | "." | "eval" | "alias") | None => {
                self.resolved = false
            }
            Some(_) => {}
        }
    }

    /// Take `word` as an assignment, its whole expansion `value`: whether it
    /// is one.
    fn assign(&mut self, word: &[Part], value: Option<&str>, exported: bool) -> bool {
        let Some(name) = assigned(word) else {
            return false;
        };
        let exported = exported
            || match self.vars.get(name) {
                Some((_, exported)) => *exported,
                None => (self.env)(name).is_some(),
            };
        let value = value
            .and_then(|value| value.split_once('='))
            .map(|(_, value)| Some(value.to_string()))
            .ok_or(());
        self.vars.insert(name.to_string(), (value, exported));
        true
    }

    fn cd(&mut self, dir: Option<&str>) {
        self.cwd = dir
            .zip(self.cwd.take())
            .and_then(|(dir, cwd)| std::fs::canonicalize(cwd.join(dir)).ok())
            .filter(|dir| dir.is_dir());
        self.resolved &= self.cwd.is_some();
    }

    /// `name` as this shell sees it.
    fn var(&self, name: &str) -> Result<Option<OsString>, ()> {
        match self.vars.get(name) {
            Some((value, _)) => value.clone().map(|value| value.map(OsString::from)),
            None => Ok((self.env)(name)),
        }
    }

    /// `word` as the shell expands it. A variable that isn't set counts as
    /// one the deck can't tell: a file the shell reads may set it.
    fn expand(&self, word: &[Part]) -> Option<String> {
        let mut expanded = String::new();
        for part in word {
            match part {
                Part::Text(text) => expanded.push_str(text),
                Part::Var(name) => expanded.push_str(self.var(name).ok()??.to_str()?),
                Part::Home => expanded.push_str(self.var("HOME").ok()??.to_str()?),
                Part::Unknown => return None,
            }
        }
        Some(expanded)
    }

    /// Codex started here, with `args`.
    fn launch(&self, args: &[Option<String>]) -> Launch {
        let env = |name: &str| match self.vars.get(name) {
            Some((_, false)) => Ok((self.env)(name)),
            _ => self.var(name),
        };
        Launch::new(args, env, self.cwd.clone(), self.resolved)
    }
}

/// The name `word` assigns, if it is `NAME=…`.
fn assigned(word: &[Part]) -> Option<&str> {
    let Some(Part::Text(text)) = word.first() else {
        return None;
    };
    crate::event::is_env_assignment(text)
        .then(|| text.split_once('='))
        .flatten()
        .map(|(name, _)| name)
}

#[cfg(all(test, unix))]
#[path = "ring_keys_tests.rs"]
mod tests;
