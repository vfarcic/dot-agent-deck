//! The `PATH` shim that switches on Codex's and Devin's own telemetry at the
//! moment they really start, however they are started.
//!
//! With telemetry on, the daemon writes a small `sh` script per agent —
//! each of [`PROGRAMS`] — into a directory of its own ([`install`]) and puts
//! that directory first on the `PATH` of every agent it starts. A pane that
//! runs `codex`, a script that runs it by name (`devbox run codex-big`), or
//! another agent in the pane that runs it, all reach the script, which
//! `exec`s the deck's hidden entrypoint ([`SUBCOMMAND`], [`run_if_invoked`]).
//! That entrypoint:
//!
//! 1. finds the real program: the first executable file of that name on
//!    `PATH` that is not a deck shim script, in the shim directory or any
//!    other (`resolve`) — none is the shell's `command not found` and
//!    status 127;
//! 2. decides from its own environment — the agent's real one, after any
//!    script or launcher — what the agent needs ([`super::launch`]), unless
//!    this program was already shimmed further up its process tree
//!    ([`GUARD_ENV`]), or the real program is not one of the forms the shim
//!    recognises as the agent itself — a native program, npm's Codex
//!    launcher, a Nix store script — and may be a wrapper that changes that
//!    environment before the agent reads it (`launcher_is_certain`), or the
//!    environment holds a value the decision cannot read exactly;
//! 3. replaces itself with the real program, those arguments in front of the
//!    user's own, so signals, the exit status and the terminal are the
//!    program's own.
//!
//! PRD #1790 stage 3: the shim is also how a restored agent is resumed into
//! its conversation, so the daemon installs it whether or not telemetry is
//! on (Unix), and Claude Code goes through it too, unchanged unless a resume
//! is asked for. PRD #1790 PR C: its directory goes first on every spawn's
//! `PATH` whatever telemetry says; on a spawn the daemon prepared no
//! telemetry run for (telemetry off) the shim adds nothing
//! ([`crate::launch_mark::SHIM_PASSTHROUGH_ENV`]). On a call that starts a
//! conversation it leaves a launch mark ([`crate::launch_mark`]), by which
//! the agent's hooks tell the deck that this launch came through it. A
//! restore spawn carries a
//! one-shot request in its environment ([`RESUME_AGENT_ENV`],
//! [`RESUME_SESSION_ENV`], [`RESUME_TOKEN_ENV`]). When this program is the
//! one it names, the shim removes the request from the program's environment,
//! so nothing the agent starts is resumed into the same conversation. A call
//! that starts no conversation (a version or help query, a managing
//! subcommand) leaves the token for the launch script's later call that does.
//! Otherwise the shim claims the token exclusively (`<token>.claim` in
//! [`RESUME_ACKS_DIR`], held by descriptor) and publishes one outcome: the
//! agent's resume arguments in front of its own as separate argv entries
//! ([`crate::agent_registry::ResumeSpec`]) with `<token>` acknowledging them,
//! or, for an id that is not of the agent's syntax or arguments that choose
//! another conversation or command, `<token>.refused` with the reason and the
//! program unchanged. A claimed token is never claimed again, whatever its
//! outcome. A minted token names its expiry, after which no shim claims it
//! and its files may be retired; the directory's entries are bounded. A
//! request for another program is left for it.
//!
//! Audit B3: a Start over's spawn carries a fresh-start request of the same
//! shape ([`FRESH_ENV_KEYS`]) for the agent's program, which the shim checks
//! against the arguments the program is really started with
//! ([`crate::agent_registry::FreshSpec`]): arguments that select an
//! existing conversation publish `<token>.refused`
//! ([`REFUSED_FRESH_ARGS_SELECT`]) and run unchanged; otherwise `<token>`,
//! and Claude Code is started under the new id the request carries. Any
//! other program the shim stands in front of, started meanwhile with
//! arguments that select a conversation, spends the token as a refusal too.
//! OpenCode and Pi go through the shim for this check only.
//!
//! Anything that goes wrong in step 2 runs the program unchanged: the shim
//! does not stop an agent from starting, with two exceptions. One is a
//! process tree that has passed through the shim [`MAX_HOPS`] times, which
//! would otherwise keep re-entering it. The other is a request of the
//! daemon's own automatic restore ([`RESUME_AUTOMATIC_ENV`], PRD #1790
//! review R1, N1 and K1), a resume or a start over: nobody chose that launch,
//! so it fails closed. The shim runs nothing when the arguments give the
//! agent a task ([`REFUSED_COMMAND_PROMPT`]), when it refuses the request for
//! another reason, and when it cannot check or apply it (an unusable token,
//! an acknowledgements directory that cannot be opened or is full, a claim
//! or an acknowledgement that cannot be written). It publishes the refusal
//! when it can. A version or help query or a managing subcommand still runs,
//! and so does a later call in the same pane without a task once the request
//! was applied.
//!
//! A script that calls the agent by an absolute path, replaces `PATH`, or
//! puts a directory holding the real agent in front of the shim's, does not
//! reach the shim, and neither does a command run before the agent by the
//! same launch. Two more things it does not see: a task piped or redirected
//! into the agent's standard input, and what a program it does run starts
//! later.
//!
//! On Windows the shim is the deck's own program under the agent's name
//! (`windows`, PRD #2828), and it stays until the agent has ended.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use super::config::EnvMap;

#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod command_line;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::install;
#[cfg(windows)]
pub(crate) use windows::{NpmLauncher, no_node, npm_launcher, npm_starts};
#[cfg(windows)]
use windows::{is_shim, launcher_is_certain, resolve, run};

/// The deck's hidden subcommand the shim scripts run. Never in the help: it
/// is handled before the command line is parsed.
pub const SUBCOMMAND: &str = "__telemetry-shim";

/// The programs the shim stands in front of. OpenCode and Pi only for a
/// Start over's fresh-start check (audit B3), and Antigravity's `agy` only
/// for a restore's resume (#2629): the shim adds nothing to them otherwise.
pub const PROGRAMS: [&str; 6] = ["agy", "claude", "codex", "devin", "opencode", "pi"];

/// PRD #1790 stage 3: the program a restore spawn asks to resume, by the
/// name the shim stands in front of ([`crate::agent_registry::ResumeSpec`]).
pub const RESUME_AGENT_ENV: &str = "DOT_AGENT_DECK_RESUME_AGENT";
/// The conversation id to resume it into.
pub const RESUME_SESSION_ENV: &str = "DOT_AGENT_DECK_RESUME_SESSION";
/// The request's one-shot token, the name of its acknowledgement.
pub const RESUME_TOKEN_ENV: &str = "DOT_AGENT_DECK_RESUME_TOKEN";
/// The request's variables, removed from the environment of the program the
/// request was for.
pub const RESUME_ENV_KEYS: [&str; 3] = [RESUME_AGENT_ENV, RESUME_SESSION_ENV, RESUME_TOKEN_ENV];
/// PRD #1790 review R1 and K1: set (`1`) on a request, a resume or a fresh
/// start, of the daemon's own automatic restore, which nobody chose. The shim
/// then refuses, and does not run the program, when the arguments it is
/// really started with give the agent a task or run it without a person
/// ([`crate::agent_registry::ResumeSpec::prompts`],
/// [`crate::agent_registry::FreshSpec::prompts`], [`REFUSED_COMMAND_PROMPT`]),
/// on another refusal, or when it cannot check or apply the request (N1).
/// Removed with the request.
pub const RESUME_AUTOMATIC_ENV: &str = "DOT_AGENT_DECK_RESUME_AUTOMATIC";

/// Audit B3: the program a Start over's spawn asks the shim to hold to a
/// fresh start ([`crate::agent_registry::FreshSpec`]).
pub const FRESH_AGENT_ENV: &str = "DOT_AGENT_DECK_FRESH_AGENT";
/// The new conversation id the agent is started under, for an agent with
/// [`crate::agent_registry::FreshSpec::new_id_option`] (Claude Code).
pub const FRESH_SESSION_ENV: &str = "DOT_AGENT_DECK_FRESH_SESSION";
/// The fresh-start request's one-shot token, the name of its
/// acknowledgement, from the same mint and directory as a resume's.
pub const FRESH_TOKEN_ENV: &str = "DOT_AGENT_DECK_FRESH_TOKEN";
/// The fresh-start request's variables, removed from the environment of the
/// program it named.
pub const FRESH_ENV_KEYS: [&str; 3] = [FRESH_AGENT_ENV, FRESH_SESSION_ENV, FRESH_TOKEN_ENV];
/// A refusal's reason: the program's own arguments select an existing
/// conversation, so the launch is not a fresh start.
pub const REFUSED_FRESH_ARGS_SELECT: &str = "fresh-args-select";

/// The directory beside the shim's, in the deck's telemetry directory, that
/// holds resume acknowledgements: `<token>` when the shim resumed the agent,
/// `<token>.refused` holding the reason when it did not.
pub const RESUME_ACKS_DIR: &str = "resume-acks";
/// The suffix of a refused request's acknowledgement.
pub const REFUSED_SUFFIX: &str = ".refused";
/// A refusal's reason: the agent's own arguments choose another
/// conversation, or a command a resume cannot be combined with.
pub const REFUSED_ARGS_CONFLICT: &str = "resume-args-conflict";
/// A refusal's reason: the id is not of the agent's own syntax.
pub const REFUSED_SESSION_ID_INVALID: &str = "session-id-invalid";
/// A refusal's reason: the program has no resume by id.
pub const REFUSED_AGENT_CANNOT_RESUME: &str = "agent-cannot-resume";
/// A refusal's reason, of an automatic restore's request only: the agent's
/// own arguments give it a task or run it without a person (review R1).
pub const REFUSED_COMMAND_PROMPT: &str = "command-prompt";
/// A refusal's reason: the program was not started at all, because it is not
/// on `PATH` or the system would not run it (PRD #2828). The conversation is
/// as it was, so the restore can be tried again.
pub const REFUSED_PROGRAM_NOT_STARTED: &str = "program-not-started";

/// The suffix of a token's claim: the one exclusive reservation a resume
/// and a refusal share (audit S2).
pub const CLAIM_SUFFIX: &str = ".claim";

/// #2629: the suffix of the log file the shim creates for an applied resume
/// whose witness is a log the agent writes where an option names
/// ([`crate::agent_registry::WitnessSource::LogOption`]), beside the
/// token's acknowledgement and retired with it ([`retire_expired`]).
pub const LOG_SUFFIX: &str = ".log";

/// #2492: the most bytes of an acknowledgement [`ack_witness`] reads: a
/// program name, a path and a length.
const MAX_ACK_BODY: u64 = 8 * 1024;

/// The longest resume token the shim accepts.
const MAX_TOKEN_LEN: usize = 64;

/// Audit S3: the most entries the acknowledgements directory holds before
/// the shim claims no new token and the daemon starts no new restore.
pub const MAX_ACK_ENTRIES: usize = 512;

/// The longest a minted token stays usable: an expiry further from now is
/// not claimed.
pub const MAX_TOKEN_LIFETIME_SECS: u64 = 60 * 60;

/// How long after a token's expiry its files are kept before
/// [`retire_expired`] removes them: room for a clock stepped backwards.
pub const ACK_RETIRE_GRACE_SECS: u64 = 60 * 60;

/// The most names one [`retire_expired`] call looks at.
const MAX_RETIRE_LISTED: usize = 4 * MAX_ACK_ENTRIES;

/// The resume acknowledgements' directory for the shim directory `shim_dir`
/// ([`install`]'s answer).
pub fn resume_acks_dir(shim_dir: &Path) -> Option<PathBuf> {
    shim_dir.parent().map(|dir| dir.join(RESUME_ACKS_DIR))
}

/// Whether `token` may name a resume acknowledgement: a plain file name of
/// ASCII letters, digits, `-` and `_`, not too long.
pub fn is_resume_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The shim directory's name inside the deck's telemetry directory.
pub const DIR_NAME: &str = "bin";

/// The deck's run id, in the environment of every agent the deck started a
/// run for, shim or not: what a Devin's per-run configuration is named for, so
/// the daemon removes it when the run ends, and what a tool the agent runs
/// joins its spans to the run by when `OTEL_RESOURCE_ATTRIBUTES` was removed
/// on the way (issue #1893). Blank for an agent the deck started no run for,
/// so one inherited from another deck's agent does not pass through (#1902).
pub const RUN_ID_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_RUN_ID";

/// The programs already shimmed in this process tree, `:`-separated: set on
/// the program the shim runs, so a program that runs itself again by name
/// (a wrapper of the user's called `codex`, say) gets the deck's additions
/// once.
pub const GUARD_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_SHIMMED";

/// How many times one process tree may pass through the shim — the entries
/// in [`GUARD_ENV`] — before the shim refuses to run the program again: far
/// more than agents starting agents need, and a bound on anything that keeps
/// bringing a launch back to the shim.
pub const MAX_HOPS: usize = 16;

/// How much of a candidate program the shim reads to tell whether it is a
/// deck shim script.
const HEAD_LEN: u64 = 16 * 1024;

/// The largest script the shim reads in full to tell whether it may add to
/// it; a larger one gets nothing.
#[cfg(unix)]
const SCRIPT_LIMIT: u64 = 64 * 1024;

/// Write the shim scripts into `config_dir`'s [`DIR_NAME`], each running the
/// deck at `deck`, and return that directory: owner-only, as are the scripts.
/// Each script is written beside its final name and renamed onto it, so an
/// agent starting meanwhile runs the old one or the new one, never half of
/// one. Refused for a directory `PATH` cannot carry (one with a `:`).
#[cfg(unix)]
pub fn install(config_dir: &Path, deck: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = config_dir.join(DIR_NAME);
    let Some(dir_str) = dir.to_str().filter(|d| !d.contains(':')) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the shim directory's path cannot go on PATH",
        ));
    };
    crate::platform::fsperm::ensure_owner_only_dir(config_dir)?;
    crate::platform::fsperm::ensure_owner_only_dir(&dir)?;
    for name in PROGRAMS {
        let staged = dir.join(format!(".{name}.{}", std::process::id()));
        let _ = std::fs::remove_file(&staged);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&staged)?;
        file.write_all(script(deck, dir_str, name).as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&staged, dir.join(name))?;
    }
    Ok(dir)
}

/// The shim directory this daemon installed last ([`record_installed`]).
static INSTALLED: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// PRD #1790 stage 3 (audit "later slices" 5): remember `dir`, the answer of
/// a successful [`install`], as the directory a restore resumes through.
pub fn record_installed(dir: PathBuf) {
    *INSTALLED.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

/// The shim directory this daemon installed ([`record_installed`]), `None`
/// when no installation succeeded: a restore then resumes nothing.
pub fn installed_dir() -> Option<PathBuf> {
    INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether the last [`install`] failed ([`record_missing`]).
static MISSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Remember that the shim could not be installed, so that the user is told that
/// an agent will not come back ([`is_missing`]).
pub fn record_missing() {
    MISSING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this daemon has no shim because it could not install one.
pub fn could_not_install() -> bool {
    MISSING.load(std::sync::atomic::Ordering::Relaxed) && installed_dir().is_none()
}

/// Whether there is no shim for `program` although this daemon installs one: it
/// could not be written, or something took it away since.
pub fn is_missing(program: &str) -> bool {
    match installed_dir() {
        Some(dir) => !dir.join(file_name(program)).is_file(),
        None => could_not_install(),
    }
}

/// The file the shim for `program` is, in its directory.
pub fn file_name(program: &str) -> String {
    format!("{program}{}", std::env::consts::EXE_SUFFIX)
}

/// What stands between the directories of a `PATH`.
pub(crate) const SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Whether `entry`, one of a `PATH`, is the shim directory `shim`. Windows
/// tells no two paths apart by case.
fn is_entry(entry: &str, shim: &str) -> bool {
    entry == shim || (cfg!(windows) && entry.to_lowercase() == shim.to_lowercase())
}

/// Whether `path` is a `PATH` that starts with the shim directory `shim`.
pub(crate) fn leads(shim: &str, path: &str) -> bool {
    path.split(SEPARATOR)
        .next()
        .is_some_and(|first| is_entry(first, shim))
}

/// `path` with the shim directory `shim` in front. An empty Unix `PATH` is the
/// current directory, and stays so after the shim: `<shim>:` ends in an empty
/// entry.
pub(crate) fn in_front(shim: &str, path: &str) -> String {
    format!("{shim}{SEPARATOR}{path}")
}

/// The `PATH` `current`, whose directories `separator` divides, with the shim
/// directory `shim` in front and nowhere else. An absent or empty one gives
/// `shim` alone.
pub(crate) fn path_behind(shim: &str, current: Option<&OsStr>, separator: char) -> Option<String> {
    let current = current.unwrap_or_default().to_str()?;
    let rest = current
        .split(separator)
        .filter(|entry| !current.is_empty() && !is_entry(entry, shim));
    let entries: Vec<&str> = std::iter::once(shim).chain(rest).collect();
    Some(entries.join(&separator.to_string()))
}

/// The start of every shim script's second line, this build's and the
/// earlier ones'.
const MARKER: &str = "# Written by dot-agent-deck:";

/// The shim script for `name`: run the deck at `deck` as the shim in `dir`,
/// with every argument passed on as it came.
///
/// PRD #1790 PR C (audit S2): when `deck` is no longer an executable file —
/// a removed development build or worktree whose daemon still runs — an
/// ordinary launch runs the real `name` on its own, found on `PATH` past
/// `dir`, past the script itself and past any deck's shim script (told by its
/// second line, read with the shell's own `read`, as the fallback cannot count
/// on any program but the shell), so it can never come back to a shim. `PATH`
/// is split with a colon appended (held in a variable, as only an expansion is
/// split), since field splitting drops a final empty entry, which names the
/// current directory as a leading one does; it
/// carries no launch mark, so the deck warns that the agent will not come
/// back. A restore's or a Start over's request ([`RESUME_ENV_KEYS`],
/// [`FRESH_ENV_KEYS`]) fails closed instead, as it would run the agent without
/// what it asked for.
#[cfg(unix)]
fn script(deck: &str, dir: &str, name: &str) -> String {
    let quote = super::launch::shell_quote;
    let requested: String = RESUME_ENV_KEYS
        .iter()
        .chain(FRESH_ENV_KEYS.iter())
        .map(|key| format!("${{{key}-}}"))
        .collect();
    let (deck, dir) = (quote(deck), quote(dir));
    format!(
        "#!/bin/sh\n\
         {MARKER} applies the deck's launch additions (telemetry, a restore), then runs the agent.\n\
         if [ ! -f {deck} ] || [ ! -x {deck} ]; then\n\
         \x20 # The deck that wrote this is gone: an ordinary launch runs the real program as it is; a restore or a start over cannot.\n\
         \x20 case \"{requested}\" in ?*)\n\
         \x20   printf 'dot-agent-deck: %s: the deck executable %s is gone, so this restore cannot run\\n' {name} {deck} >&2; exit 127;;\n\
         \x20 esac\n\
         \x20 set -f; IFS=:; p=\"$PATH:\"\n\
         \x20 for d in $p; do\n\
         \x20   d=${{d:-.}}; c=\"$d/{name}\"\n\
         \x20   [ \"$d\" != {dir} ] && [ -f \"$c\" ] && [ -x \"$c\" ] && ! [ \"$c\" -ef \"$0\" ] || continue\n\
         \x20   l1=; l2=; {{ IFS= read -r l1 && [ \"$l1\" = '#!/bin/sh' ] && IFS= read -r l2; }} < \"$c\" 2>/dev/null\n\
         \x20   case \"$l2\" in '{MARKER}'*) continue;; esac\n\
         \x20   unset IFS; set +f; exec \"$c\" \"$@\"\n\
         \x20 done\n\
         \x20 printf '%s: command not found\\n' {name} >&2; exit 127\n\
         fi\n\
         exec {deck} {SUBCOMMAND} {name} {dir} -- \"$@\"\n",
    )
}

/// The deck's entrypoint when this process is a shim — its first argument is
/// [`SUBCOMMAND`] — run before anything else reads the command line, which
/// holds the agent's arguments, not the deck's. `None` for any other
/// invocation. Returns only when the program could not be run.
pub fn run_if_invoked() -> Option<ExitCode> {
    #[cfg(windows)]
    if let Some((name, dir)) = windows::invoked_as() {
        return Some(run(name, &dir, std::env::args_os().skip(1).collect()));
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(SUBCOMMAND)) {
        return None;
    }
    let (Some(name), Some(dir), Some(dashes)) = (args.next(), args.next(), args.next()) else {
        eprintln!("dot-agent-deck: {SUBCOMMAND}: expected <program> <dir> -- <args>");
        return Some(ExitCode::from(2));
    };
    let name = name.to_string_lossy().into_owned();
    if dashes != "--" || !PROGRAMS.contains(&name.as_str()) {
        eprintln!("dot-agent-deck: {SUBCOMMAND}: expected <program> <dir> -- <args>");
        return Some(ExitCode::from(2));
    }
    Some(run(&name, Path::new(&dir), args.collect()))
}

/// What the shim runs: the real program, its arguments, and the variables
/// removed from and set on its environment.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    program: PathBuf,
    args: Vec<OsString>,
    remove_env: Vec<OsString>,
    /// PRD #1858: variables set on the program, for the run it holds or the
    /// nested run it was given ([`super::nested::plan`]).
    set_env: Vec<(String, String)>,
    /// PRD #2828: how many of `args` stand in front of the program's own, and
    /// how many of its own in front of the other added ones. Windows hands the
    /// own ones on as they were written ([`command_line`]).
    #[cfg(windows)]
    added: (usize, usize),
}

/// A restore spawn's one-shot resume request, as the shim's environment
/// carries it: `None` fields are unset.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ResumeRequest {
    agent: Option<String>,
    session: Option<String>,
    token: Option<String>,
    /// Review R1: the daemon's own automatic restore asked
    /// ([`RESUME_AUTOMATIC_ENV`]).
    automatic: bool,
}

impl ResumeRequest {
    fn from_env(env: &EnvMap) -> Self {
        Self {
            automatic: env.get(RESUME_AUTOMATIC_ENV).is_some_and(|v| v == "1"),
            ..Self::from_keys(env, RESUME_ENV_KEYS)
        }
    }

    /// Audit B3: a Start over's fresh-start request, which the environment
    /// carries in the same three-field shape ([`FRESH_ENV_KEYS`]).
    fn fresh_from_env(env: &EnvMap) -> Self {
        ResumeRequest {
            automatic: env.get(RESUME_AUTOMATIC_ENV).is_some_and(|v| v == "1"),
            ..Self::from_keys(env, FRESH_ENV_KEYS)
        }
    }

    fn from_keys(env: &EnvMap, [agent, session, token]: [&str; 3]) -> Self {
        let get = |key: &str| env.get(key).filter(|v| !v.is_empty()).cloned();
        ResumeRequest {
            agent: get(agent),
            session: get(session),
            token: get(token),
            automatic: false,
        }
    }

    /// The conversation id it carries, empty when it carries none.
    fn session(&self) -> &str {
        self.session.as_deref().unwrap_or_default()
    }
}

/// What [`run`] starts, or the code to end with when it starts nothing.
struct Decided {
    plan: Plan,
    /// [`GUARD_ENV`]'s value for the program.
    guard: OsString,
    /// The launch mark to leave on it.
    mark: Option<String>,
    /// The requests this call is the first to act on, for
    /// [`Self::did_not_start`].
    unsettled: Vec<String>,
}

impl Decided {
    /// Decide what to run as `name`, called with `args`, from this process's
    /// environment. Says why when that is nothing.
    fn of(name: &str, dir: &Path, args: Vec<OsString>) -> Result<Self, ExitCode> {
        let path = std::env::var_os("PATH");
        let guard = std::env::var_os(GUARD_ENV);
        let env = super::config::process_env();
        // The request is read whether or not the telemetry decision can read the
        // whole environment exactly: its own values are plain ASCII.
        let resume = ResumeRequest::from_env(&env);
        let fresh = ResumeRequest::fresh_from_env(&env);
        let unsettled = unsettled_tokens(name, dir, [&resume, &fresh]);
        // PRD #1790 PR C: this launch's mark, read from the program's own
        // arguments before the plan adds to them.
        let mark = crate::launch_mark::shim_mark(
            name,
            &args,
            crate::hook_provenance::token_from_env().as_deref(),
            std::env::var(crate::launch_mark::LAUNCH_MARK_ENV)
                .ok()
                .as_deref(),
        );
        let plan = plan_with(
            name,
            dir,
            args,
            path.as_deref(),
            guard.as_deref(),
            exact_env().then_some(&env),
            &Requests {
                resume: &resume,
                fresh: &fresh,
            },
            std::process::id(),
        );
        let (why, code) = match plan {
            Ok(plan) => {
                return Ok(Self {
                    plan,
                    guard: guarded(guard.as_deref(), name),
                    mark,
                    unsettled,
                });
            }
            Err(Refused::NotFound) => {
                settle_not_started(dir, &unsettled);
                ("command not found".to_string(), 127)
            }
            Err(Refused::Withheld) => (
                format!(
                    "not started: the deck restarted and did not bring this agent back on its own, because its command gives it a task or runs it without you, or because the deck could not check that it does not; restore it yourself from Interrupted work, or start {name} in a new pane"
                ),
                1,
            ),
            Err(Refused::TooManyHops) => (
                format!(
                    "not started: dot-agent-deck's telemetry shim was reached {MAX_HOPS} times in this process tree, so something keeps running it again instead of {name}; check the {name} entries on PATH"
                ),
                126,
            ),
        };
        eprintln!("{name}: {why}");
        Err(ExitCode::from(code))
    }

    /// The system did not start the program: say so in the acknowledgement of
    /// the request this call acted on, which may read as applied by now.
    fn did_not_start(&self, dir: &Path) {
        settle_not_started(dir, &self.unsettled);
    }

    /// Give `command`, which starts the program, its environment.
    fn prepare(&self, command: &mut std::process::Command) {
        command.env(GUARD_ENV, &self.guard);
        for key in &self.plan.remove_env {
            command.env_remove(key);
        }
        for (key, value) in &self.plan.set_env {
            command.env(key, value);
        }
        if let Some(mark) = &self.mark {
            command.env(crate::launch_mark::LAUNCH_MARK_ENV, mark);
        }
    }
}

/// The tokens of the `requests` for the program `name` that no call has acted
/// on yet. A request that was applied to an earlier call in the same pane is
/// not this one's to answer for.
fn unsettled_tokens(name: &str, dir: &Path, requests: [&ResumeRequest; 2]) -> Vec<String> {
    let tokens = requests
        .into_iter()
        .filter(|request| request.agent.as_deref() == Some(name))
        .filter_map(|request| request.token.clone())
        .filter(|token| is_resume_token(token) && token_usable(token, now_secs()));
    let tokens: Vec<String> = tokens.collect();
    if tokens.is_empty() {
        return tokens;
    }
    let Ok(acks) = open_acks(dir, true) else {
        return Vec::new();
    };
    tokens
        .into_iter()
        .filter(|token| ack_state(&acks, token) == AckState::Unclaimed)
        .collect()
}

/// PRD #2828: refuse each request of `tokens` as [`REFUSED_PROGRAM_NOT_STARTED`],
/// because the program it was for never ran. A request the shim had applied
/// before the system refused the program is refused after all:
/// [`ack_state`] reads a refusal first. One already refused keeps its reason,
/// and one another call claimed is left to that call.
fn settle_not_started(dir: &Path, tokens: &[String]) {
    if tokens.is_empty() {
        return;
    }
    let Ok(acks) = open_acks(dir, true) else {
        return;
    };
    for token in tokens {
        let settles = match ack_state(&acks, token) {
            AckState::Unclaimed => {
                count_entries(&acks, MAX_ACK_ENTRIES) < MAX_ACK_ENTRIES
                    && acks
                        .create_new_owner_only(&format!("{token}{CLAIM_SUFFIX}"))
                        .is_ok()
            }
            AckState::Resumed => true,
            AckState::Pending | AckState::Refused => false,
        };
        if settles {
            let _ = publish(
                &acks,
                token,
                &format!("{token}{REFUSED_SUFFIX}"),
                REFUSED_PROGRAM_NOT_STARTED,
            );
        }
    }
}

/// Say that the program `name` could not be started, and how the shim ends.
fn not_started(name: &str, error: &std::io::Error) -> ExitCode {
    eprintln!("{name}: {error}");
    ExitCode::from(if error.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    })
}

#[cfg(unix)]
fn run(name: &str, dir: &Path, args: Vec<OsString>) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let decided = match Decided::of(name, dir, args) {
        Ok(decided) => decided,
        Err(code) => return code,
    };
    let mut command = std::process::Command::new(&decided.plan.program);
    command.arg0(name).args(&decided.plan.args);
    decided.prepare(&mut command);
    let error = command.exec();
    decided.did_not_start(dir);
    not_started(name, &error)
}

/// Whether the decision can read every variable it uses exactly as the agent
/// will: [`super::config::process_env`] leaves out a value that is not UTF-8,
/// which for a configuration home or an `OTEL_*` variable would have the
/// decision read another configuration than the agent's.
fn exact_env() -> bool {
    std::env::vars_os().all(|(key, value)| {
        value.to_str().is_some()
            || !key.to_str().is_some_and(|k| {
                k.starts_with("OTEL_") || super::launch::CONFIG_HOME_ENV_KEYS.contains(&k)
            })
    })
}

/// Why the shim runs no program.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    /// No real program of that name on `PATH`.
    NotFound,
    /// The process tree has passed through the shim [`MAX_HOPS`] times.
    TooManyHops,
    /// Review R1 and N1: the daemon's own automatic restore asked for this
    /// program, and the shim refused the request or could not check or apply
    /// it, so the program is not run: unchanged, it could start work nobody
    /// chose.
    Withheld,
}

/// The shim's plan for `name` called with `args`, with `PATH` = `path`,
/// [`GUARD_ENV`] = `guard` and the environment `env` — `None` when it cannot
/// be read exactly, which adds nothing; the program will have process id
/// `pid`. A resume request is read from `env` ([`plan_with`]).
#[cfg(all(unix, test))]
fn plan(
    name: &str,
    dir: &Path,
    args: Vec<OsString>,
    path: Option<&OsStr>,
    guard: Option<&OsStr>,
    env: Option<&EnvMap>,
    pid: u32,
) -> Result<Plan, Refused> {
    let resume = env.map(ResumeRequest::from_env).unwrap_or_default();
    let fresh = env.map(ResumeRequest::fresh_from_env).unwrap_or_default();
    plan_with(
        name,
        dir,
        args,
        path,
        guard,
        env,
        &Requests {
            resume: &resume,
            fresh: &fresh,
        },
        pid,
    )
}

/// The one-shot requests a spawn's environment may carry: a restore's
/// resume, a Start over's fresh start.
struct Requests<'a> {
    resume: &'a ResumeRequest,
    fresh: &'a ResumeRequest,
}

/// [`plan`], with the resume request `resume` read separately from the
/// environment the telemetry decision reads.
#[allow(clippy::too_many_arguments)]
fn plan_with(
    name: &str,
    dir: &Path,
    args: Vec<OsString>,
    path: Option<&OsStr>,
    guard: Option<&OsStr>,
    env: Option<&EnvMap>,
    requests: &Requests<'_>,
    pid: u32,
) -> Result<Plan, Refused> {
    let resume = requests.resume;
    let shimmed = guard.map(|g| g.to_string_lossy().into_owned());
    let shimmed: Vec<&str> = shimmed
        .as_deref()
        .map(|g| g.split(':').filter(|n| !n.is_empty()).collect())
        .unwrap_or_default();
    if shimmed.len() >= MAX_HOPS {
        return Err(Refused::TooManyHops);
    }
    let program = resolve(name, path, dir).ok_or(Refused::NotFound)?;
    // A request for this program is consumed here, resumed or refused; one
    // for another program is left in the environment for it.
    let (mut resumed, mut remove_env) = if resume.agent.as_deref() == Some(name) {
        let resumed =
            resume_args(name, dir, &args, resume, env).or_else(|RequestRefused| refused(resume))?;
        let mut remove: Vec<OsString> = RESUME_ENV_KEYS.iter().map(OsString::from).collect();
        remove.push(RESUME_AUTOMATIC_ENV.into());
        (resumed, remove)
    } else {
        (Vec::new(), Vec::new())
    };
    // Audit B3: a Start over's fresh-start request, checked against the
    // arguments this program is really started with.
    resumed.extend(
        fresh_args(name, dir, &args, requests.fresh)
            .or_else(|RequestRefused| refused(requests.fresh))?,
    );
    if requests.fresh.agent.as_deref() == Some(name) {
        remove_env.extend(FRESH_ENV_KEYS.iter().map(OsString::from));
        remove_env.push(RESUME_AUTOMATIC_ENV.into());
    }
    // PRD #1858: an agent started inside the agent holding the run gets a
    // run of its own, and the agent the shim is certain of is marked with the
    // run it holds. Read only from an environment read exactly.
    let mut certain = None;
    let mut is_certain = || *certain.get_or_insert_with(|| launcher_is_certain(name, &program));
    let nested = match env {
        Some(env) => super::nested::plan(
            name,
            super::nested::starts_conversation(name, &args),
            &mut is_certain,
            is_passthrough(env),
            env,
            super::span::new_run_id,
            |run| nested_usage_file(dir, env, run),
        ),
        None => super::nested::NestedPlan::default(),
    };
    // The additions read the environment the program will have, so a nested
    // agent's own telemetry names its own run.
    let overlaid = env.filter(|_| !nested.set_env.is_empty()).map(|env| {
        let mut env = env.clone();
        env.extend(nested.set_env.iter().cloned());
        env
    });
    // PRD #1790 PR C: a spawn the daemon prepared no telemetry run for gets
    // nothing added ([`crate::launch_mark::SHIM_PASSTHROUGH_ENV`]). A program
    // shimmed further up its process tree gets nothing again, unless it is a
    // nested agent: the agent above it is not a wrapper of it.
    let added = match overlaid.as_ref().or(env) {
        Some(env)
            if (!shimmed.contains(&name) || nested.nested.is_some())
                && !is_passthrough(env)
                && is_certain() =>
        {
            additions(name, dir, &args, env, pid)
        }
        _ => Vec::new(),
    };
    // Issue #2002: the wrapper's embedded-mode pair stays first, in front of
    // these additions as well as the user's own arguments.
    let mut args = args;
    let rest = args.split_off(
        if name == "codex" && crate::wrap::opens_with_codex_embedded_args(&args) {
            crate::wrap::CODEX_EMBEDDED_ARGS.len()
        } else {
            0
        },
    );
    // PRD #1790 stage 3: the resume arguments go first of all, in front of
    // the embedded-mode pair too: Codex's `resume` is a subcommand.
    Ok(Plan {
        #[cfg(windows)]
        added: (resumed.len(), args.len()),
        program,
        args: resumed
            .into_iter()
            .chain(args)
            .chain(added.into_iter().map(OsString::from))
            .chain(rest)
            .collect(),
        remove_env,
        set_env: nested.set_env,
    })
}

/// PRD #1858: make nested run `run`'s usage file in the deck's usage
/// directory beside the shim directory `dir`, named for the daemon's lease
/// in `env` ([`super::nested::USAGE_LEASE_ENV`]). Its path, or `None`.
fn nested_usage_file(dir: &Path, env: &EnvMap, run: &str) -> Option<String> {
    let lease = super::config::non_empty(env, super::nested::USAGE_LEASE_ENV)?;
    super::nested::make_usage_file(dir.parent()?, run, lease)
}

/// PRD #1790 PR C: whether the spawn this program runs in asked the shim to
/// add nothing ([`crate::launch_mark::SHIM_PASSTHROUGH_ENV`]): with telemetry
/// off the shim is on its `PATH` only to resume a restore and to leave its
/// launch mark.
fn is_passthrough(env: &EnvMap) -> bool {
    env.get(crate::launch_mark::SHIM_PASSTHROUGH_ENV)
        .is_some_and(|v| v == "1")
}

/// What a refused `request` makes of the program: run unchanged for a
/// person's, and not run at all for the daemon's own automatic restore's
/// (review R1).
fn refused(request: &ResumeRequest) -> Result<Vec<OsString>, Refused> {
    if request.automatic {
        Err(Refused::Withheld)
    } else {
        Ok(Vec::new())
    }
}

/// N1: what a `request` the shim cannot check or apply makes of the program
/// called with `prompts` ("these arguments give it a task"): a person's runs
/// it unchanged; an automatic one is refused, except for a call without a
/// task after the request was already applied (`applied`), which is not the
/// launch the request was for.
fn unable(
    request: &ResumeRequest,
    prompts: bool,
    applied: bool,
) -> Result<Vec<OsString>, RequestRefused> {
    if request.automatic && (prompts || !applied) {
        Err(RequestRefused)
    } else {
        Ok(Vec::new())
    }
}

/// The arguments that resume `name` as `request` asks, or none. Resumes only
/// for a usable token ([`token_usable`]), only once per token, and only for a
/// call that starts a conversation: a version or help query, or a managing
/// subcommand ([`crate::agent_registry::ResumeSpec::inspects`], review R3),
/// claims nothing and leaves the request for the launch script's later call
/// that does. Otherwise the token is claimed exclusively ([`settle`]) before
/// anything else happens to it, whatever the outcome: an id that is not of
/// the agent's syntax, or the agent's own `args` choosing another
/// conversation or command, publishes the refused acknowledgement and gives
/// none. For an automatic request the prompt check comes first: a call it
/// counts as a task is refused, an inspection or not (B4-N1), and anything
/// that keeps the request from being checked or applied is a refusal too
/// ([`unable`]).
fn resume_args(
    name: &str,
    dir: &Path,
    args: &[OsString],
    request: &ResumeRequest,
    env: Option<&EnvMap>,
) -> Result<Vec<OsString>, RequestRefused> {
    let spec = resume_spec(name);
    let prompts = spec.is_some_and(|spec| spec.prompts(args));
    // B4-N1: an inspection answer never exempts an automatic request from the
    // prompt check.
    if !(request.automatic && prompts) && spec.is_some_and(|spec| spec.inspects(args)) {
        return Ok(Vec::new());
    }
    let Some(token) = request.token.as_deref().filter(|t| is_resume_token(t)) else {
        return unable(request, prompts, false);
    };
    if !token_usable(token, now_secs()) {
        let applied = open_acks(dir, false).is_ok_and(|acks| was_applied(&acks, token));
        return unable(request, prompts, applied);
    }
    let Ok(acks) = open_acks(dir, true) else {
        return unable(request, prompts, false);
    };
    settle_request(
        &acks,
        token,
        name,
        spec,
        request,
        prompts,
        args,
        env,
        resume_acks_dir(dir).as_deref(),
    )
}

/// How `name`'s conversations are resumed, if they can be.
fn resume_spec(name: &str) -> Option<&'static crate::agent_registry::ResumeSpec> {
    crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.session_args)
        .find(|resume| resume.program == name)
}

/// How `name` is started over, if the shim knows.
fn fresh_spec(name: &str) -> Option<&'static crate::agent_registry::FreshSpec> {
    crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.fresh_start)
        .find(|fresh| fresh.program == name)
}

/// Why a claimed resume `request` is refused for the agent's own `args`
/// (`prompts`: they give it a task), or `None` when it is applied.
fn resume_refusal(
    spec: Option<&crate::agent_registry::ResumeSpec>,
    request: &ResumeRequest,
    prompts: bool,
    args: &[OsString],
) -> Option<&'static str> {
    match spec {
        None => Some(REFUSED_AGENT_CANNOT_RESUME),
        Some(_) if request.automatic && prompts => Some(REFUSED_COMMAND_PROMPT),
        Some(spec) if !spec.valid_session_id(request.session()) => Some(REFUSED_SESSION_ID_INVALID),
        Some(spec) if spec.conflicts(args) => Some(REFUSED_ARGS_CONFLICT),
        Some(_) => None,
    }
}

/// [`resume_refusal`] for a claimed fresh-start `request`.
fn fresh_refusal(
    spec: &crate::agent_registry::FreshSpec,
    request: &ResumeRequest,
    prompts: bool,
    args: &[OsString],
) -> Option<&'static str> {
    if request.automatic && prompts {
        Some(REFUSED_COMMAND_PROMPT)
    } else if spec.selects(args) {
        Some(REFUSED_FRESH_ARGS_SELECT)
    } else if spec.new_id_option.is_some()
        && !crate::agent_registry::is_canonical_uuid(request.session())
    {
        Some(REFUSED_SESSION_ID_INVALID)
    } else {
        None
    }
}

/// Whether a call with `args` starts no conversation, so it leaves the
/// fresh-start `request` for a later one: the daemon's automatic request
/// believes that only of a first argument that says so
/// ([`crate::agent_registry::FreshSpec::opens_inspecting`]).
fn fresh_inspects(
    spec: &crate::agent_registry::FreshSpec,
    request: &ResumeRequest,
    args: &[OsString],
) -> bool {
    if request.automatic {
        spec.opens_inspecting(args)
    } else {
        spec.inspects(args)
    }
}

/// Whether `token`'s request was applied already.
fn was_applied(acks: &crate::platform::trusted_dir::TrustedDir, token: &str) -> bool {
    ack_state(acks, token) == AckState::Resumed
}

/// The shim refused a request: it published `<token>.refused`, or, for an
/// automatic restore's, could not check or apply it ([`unable`]).
#[derive(Debug, PartialEq, Eq)]
struct RequestRefused;

/// Audit B3: what a Start over's fresh-start `request` makes of `name`
/// called with `args`: the arguments to put in front of them (Claude Code's
/// new id, [`crate::agent_registry::FreshSpec::args`]), or none. A call that
/// starts no conversation leaves the request for a later call. The program
/// the request names claims its token and publishes one outcome: refused
/// (`<token>.refused`, [`REFUSED_FRESH_ARGS_SELECT`] or
/// [`REFUSED_SESSION_ID_INVALID`], the program run unchanged) when `args`
/// select an existing conversation or the new id is not one the agent
/// accepts, applied (`<token>`) otherwise. K1: an automatic request is first
/// refused ([`REFUSED_COMMAND_PROMPT`]) for `args` that give the agent a task
/// or run it without a person ([`crate::agent_registry::FreshSpec::prompts`]),
/// before they are read as an inspection, and each refusal of it, and
/// anything that keeps it from being checked or applied ([`unable`]), runs
/// nothing. Any other program the shim stands in front of that is started meanwhile with arguments that select a
/// conversation claims the token too, and refuses it: the launch reached an
/// agent's old conversation, whichever agent it is. A program started after
/// the token was claimed finds it spent and is not checked. `name` is the
/// program found on `PATH` (it may be a script of the user's named after the
/// agent): arguments such a script adds before it starts the agent by
/// another path are not seen here (round-4 F3/B1).
fn fresh_args(
    name: &str,
    dir: &Path,
    args: &[OsString],
    request: &ResumeRequest,
) -> Result<Vec<OsString>, RequestRefused> {
    let named = request.agent.as_deref() == Some(name);
    let Some(spec) = fresh_spec(name) else {
        return if named {
            unable(request, true, false)
        } else {
            Ok(Vec::new())
        };
    };
    let inspects = fresh_inspects(spec, request, args);
    let selects = spec.selects(args);
    let prompts = named && spec.prompts(args);
    // B4-N1: as for a resume, an inspection answer never exempts an automatic
    // request from the prompt check.
    let passed_over = inspects && !(request.automatic && prompts);
    if request.agent.is_none() || passed_over || !(named || selects) {
        return Ok(Vec::new());
    }
    let Some(token) = request.token.as_deref().filter(|t| is_resume_token(t)) else {
        return unable(request, prompts, false);
    };
    if !token_usable(token, now_secs()) {
        let applied = open_acks(dir, false).is_ok_and(|acks| was_applied(&acks, token));
        return unable(request, prompts, applied);
    }
    let Ok(acks) = open_acks(dir, true) else {
        return unable(request, prompts, false);
    };
    if count_entries(&acks, MAX_ACK_ENTRIES) >= MAX_ACK_ENTRIES
        || acks
            .create_new_owner_only(&format!("{token}{CLAIM_SUFFIX}"))
            .is_err()
    {
        return unable(request, prompts, was_applied(&acks, token));
    }
    if let Some(reason) = fresh_refusal(spec, request, prompts, args) {
        let _ = publish(&acks, token, &format!("{token}{REFUSED_SUFFIX}"), reason);
        return Err(RequestRefused);
    }
    match publish(&acks, token, token, name) {
        Ok(()) => Ok(spec.args(request.session())),
        Err(_) => unable(request, prompts, false),
    }
}

/// The tests' form of [`settle_request`], for a person's request.
#[cfg(all(unix, test))]
#[allow(clippy::too_many_arguments)]
fn settle(
    acks: &crate::platform::trusted_dir::TrustedDir,
    token: &str,
    name: &str,
    spec: Option<&crate::agent_registry::ResumeSpec>,
    session: Option<&str>,
    args: &[OsString],
    env: Option<&EnvMap>,
    acks_path: Option<&Path>,
) -> Vec<OsString> {
    let request = ResumeRequest {
        session: session.map(str::to_string),
        ..ResumeRequest::default()
    };
    settle_request(
        acks, token, name, spec, &request, false, args, env, acks_path,
    )
    .unwrap_or_default()
}

/// Audit S2: claim `token` in the held acknowledgements directory `acks`,
/// then publish its one outcome. The claim is `<token>.claim`, created
/// exclusively ([`CLAIM_SUFFIX`]): the one reservation a refusal and a resume
/// share, so a token refused once is consumed as a resumed one is, and of two
/// calls racing on one token only one decides. The outcome is written beside
/// it and linked into place complete ([`publish`]): `<token>` for a resume,
/// `<token>.refused` for a refusal. A claim with no outcome is a call that
/// failed after claiming ([`AckState::Pending`]), which gives no arguments.
/// The admission bound ([`MAX_ACK_ENTRIES`], audit S3) is checked first: a
/// full directory claims nothing. `acks_path` is where `acks` is, for a log
/// file the shim creates in it ([`applied`]).
///
/// For a request of the daemon's own automatic restore (`request.automatic`,
/// review R1), arguments that give the agent a task or run it without a
/// person (`prompts`) are refused ([`REFUSED_COMMAND_PROMPT`]) before any
/// other check of them, and a request that could not be claimed or whose
/// acknowledgement could not be published is refused too ([`unable`]).
/// `Err` when the request was refused.
#[allow(clippy::too_many_arguments)]
fn settle_request(
    acks: &crate::platform::trusted_dir::TrustedDir,
    token: &str,
    name: &str,
    spec: Option<&crate::agent_registry::ResumeSpec>,
    request: &ResumeRequest,
    prompts: bool,
    args: &[OsString],
    env: Option<&EnvMap>,
    acks_path: Option<&Path>,
) -> Result<Vec<OsString>, RequestRefused> {
    if count_entries(acks, MAX_ACK_ENTRIES) >= MAX_ACK_ENTRIES
        || acks
            .create_new_owner_only(&format!("{token}{CLAIM_SUFFIX}"))
            .is_err()
    {
        return unable(request, prompts, was_applied(acks, token));
    }
    let session = request.session();
    if let Some(reason) = resume_refusal(spec, request, prompts, args) {
        let _ = publish(acks, token, &format!("{token}{REFUSED_SUFFIX}"), reason);
        return Err(RequestRefused);
    }
    let (body, added, witnessed) = applied(
        Applied {
            name,
            spec,
            session,
            args,
            env,
            token,
            acks_path,
        },
        acks,
    );
    // PR #2646 audit A2: an automatic restore whose log witness could not be
    // prepared could never be confirmed, so the agent is not started; a
    // person's runs, confirmed by a hook if at all.
    if !witnessed && request.automatic {
        return unable(request, prompts, false);
    }
    match (spec, publish(acks, token, token, &body)) {
        (Some(spec), Ok(())) => Ok(spec.args(session).into_iter().chain(added).collect()),
        _ => unable(request, prompts, false),
    }
}

/// What [`applied`] reads: an applied resume of `name` (`spec`) into
/// conversation `session`, the agent's own `args` and environment `env`,
/// the request's `token`, and where the acknowledgements are.
struct Applied<'a> {
    name: &'a str,
    spec: Option<&'a crate::agent_registry::ResumeSpec>,
    session: &'a str,
    args: &'a [OsString],
    env: Option<&'a EnvMap>,
    token: &'a str,
    acks_path: Option<&'a Path>,
}

/// #2492: the body of an applied resume's acknowledgement, and the
/// arguments the shim adds after the resume's own. The body is the
/// program, and, for an agent confirmed from a file it writes
/// ([`crate::agent_registry::StoreWitness`]), that file and its length now,
/// before the agent is started, one per line ([`ack_witness`] reads them).
///
/// - Codex's rollout file ([`crate::agent_registry::WitnessSource::Store`]) is found in the agent's
///   own environment `env`, after any script or launcher.
/// - #2629: Antigravity's debug log
///   ([`crate::agent_registry::WitnessSource::LogOption`]) is the
///   file its own arguments already pass with `--log-file`, made empty here
///   (as `agy` 1.5.21 makes it when it starts) and owner-only when it is
///   new, or else a new owner-only `<token>.log` in the acknowledgements
///   directory, passed to it with `--log-file`. Either way its mark is 0:
///   every line in it is this run's.
///
/// With no environment read exactly, no file, a file that is not a regular
/// one of this user, or a path that is not one line of UTF-8, the body is
/// the program alone, nothing is added, and the restore is not confirmed
/// from a file. The third value is `false` when that happened to a log
/// witness ([`crate::agent_registry::WitnessSource::LogOption`]), which an
/// automatic restore does not run without (PR #2646 audit A2); a log path
/// is checked before anything is written to it.
fn applied(
    resume: Applied<'_>,
    acks: &crate::platform::trusted_dir::TrustedDir,
) -> (String, Vec<OsString>, bool) {
    use crate::agent_registry::WitnessSource;
    let name = resume.name;
    let plain = || (name.to_string(), Vec::new());
    let Some(witness) = resume.spec.and_then(|spec| spec.witness) else {
        let (body, added) = plain();
        return (body, added, true);
    };
    let one_line = |path: &Path| {
        path.to_str()
            .filter(|p| !p.contains(['\n', '\r']))
            .map(str::to_string)
    };
    match witness.source() {
        WitnessSource::Store(_) => {
            let mark = || {
                let path = witness.locate(resume.env?, resume.session)?;
                let text = one_line(&path)?;
                let len = std::fs::symlink_metadata(&path)
                    .ok()
                    .filter(|meta| meta.is_file())?
                    .len();
                Some(format!("{name}\n{text}\n{len}"))
            };
            let (body, added) = mark().map_or_else(plain, |body| (body, Vec::new()));
            (body, added, true)
        }
        WitnessSource::LogOption { option, given } => match given(resume.args) {
            Some(file) => {
                let mark = || {
                    let path = absolute_log_path(Path::new(&file))?;
                    // Checked before the file is touched (audit A2).
                    let text = one_line(&path)?;
                    let (dev, ino) = empty_user_log(&path)?;
                    Some(format!("{name}\n{text}\n0 {dev} {ino}"))
                };
                match mark() {
                    Some(body) => (body, Vec::new(), true),
                    None => (name.to_string(), Vec::new(), false),
                }
            }
            None => {
                let file = format!("{}{LOG_SUFFIX}", resume.token);
                let mark = || {
                    let path = resume.acks_path?.join(&file);
                    let text = one_line(&path).filter(|_| path.is_absolute())?;
                    let log = acks.create_new_owner_only(&file).ok()?;
                    let (dev, ino) = crate::platform::trusted_dir::identity_of(&log).ok()?;
                    Some((format!("{name}\n{text}\n0 {dev} {ino}"), path))
                };
                match mark() {
                    Some((body, path)) => (
                        body,
                        vec![OsString::from(option), path.into_os_string()],
                        true,
                    ),
                    None => (name.to_string(), Vec::new(), false),
                }
            }
        },
    }
}

/// #2629: `file`, the log the agent's own arguments name, as an absolute
/// path: relative to this process's directory, which the agent inherits.
fn absolute_log_path(file: &Path) -> Option<PathBuf> {
    if file.is_absolute() {
        Some(file.to_path_buf())
    } else {
        Some(std::env::current_dir().ok()?.join(file))
    }
}

/// #2629: the log file the agent's own arguments name, at the absolute
/// `path` ([`absolute_log_path`]), made ready for a resume's witness:
/// created owner-only when it does not exist, then made empty, as `agy`
/// 1.5.21 makes it when it starts, so no line from an earlier run is read as
/// this one's. `None`, and the file left alone, when it is a link, not a
/// regular file, not this user's, or writable by another account (PR #2632
/// review), which could write the line that confirms; what is already there
/// is checked before it is opened for writing (PR #2646 audit A2), and the
/// file opened is checked again before it is emptied.
#[cfg(unix)]
fn empty_user_log(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let usable = |meta: &std::fs::Metadata| {
        meta.is_file() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o022 == 0
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !usable(&meta) => return None,
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let log = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = log.metadata().ok()?;
    if !usable(&meta) {
        return None;
    }
    log.set_len(0).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// The Windows half, by owner and access list.
#[cfg(windows)]
fn empty_user_log(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

    let open = |options: &mut std::fs::OpenOptions| {
        let log = options
            .read(true)
            // A link itself, not what it leads to.
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if crate::platform::fsperm::only_this_user_writes(&log) {
            Ok(log)
        } else {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        }
    };
    match open(&mut std::fs::OpenOptions::new()) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let log = open(std::fs::OpenOptions::new().write(true).create(true)).ok()?;
    log.set_len(0).ok()?;
    crate::platform::trusted_dir::identity_of(&log).ok()
}

/// #2492: the witness file and its length at the agent's start, as the
/// applied acknowledgement of `token` names them ([`applied`]); `None`
/// for one that names none, or that cannot be read (a regular file, at most
/// [`MAX_ACK_BODY`] bytes, never through a link).
pub(crate) fn ack_witness(
    acks: &crate::platform::trusted_dir::TrustedDir,
    token: &str,
) -> Option<(PathBuf, crate::resume_witness::Mark)> {
    use std::io::Read;
    let mut body = String::new();
    acks.open_regular(token)
        .ok()?
        .take(MAX_ACK_BODY)
        .read_to_string(&mut body)
        .ok()?;
    let mut lines = body.strip_suffix('\n')?.split('\n');
    let (_program, path, len) = (lines.next()?, lines.next()?, lines.next()?);
    if lines.next().is_some() {
        return None;
    }
    let numbers: Vec<u64> = len
        .split(' ')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let mark = match numbers[..] {
        [len] => len.into(),
        // #2629: a log, and the device and inode of the file prepared.
        [len, dev, ino] => crate::resume_witness::Mark {
            len,
            file: Some((dev, ino)),
        },
        _ => return None,
    };
    Some((PathBuf::from(path), mark)).filter(|(path, _)| path.is_absolute())
}

/// Write `body` and a newline to a staging file beside `name` in `acks`,
/// owner-only and synced, then link it to `name`, which fails when `name`
/// exists: a reader sees no file or the whole one, never part of one.
fn publish(
    acks: &crate::platform::trusted_dir::TrustedDir,
    token: &str,
    name: &str,
    body: &str,
) -> std::io::Result<()> {
    use std::io::Write;
    let staged = format!(".{token}.tmp");
    #[cfg(all(test, unix))]
    if test_seams::fail_publish() {
        return Err(std::io::Error::other("publish failure (test seam)"));
    }
    let mut file = acks.create_new_owner_only(&staged)?;
    let linked = file
        .write_all(format!("{body}\n").as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| acks.link(&staged, name));
    drop(file);
    let _ = acks.remove_file(&staged);
    linked?;
    let _ = acks.sync();
    Ok(())
}

/// How many entries `acks` holds, counting at most `limit` (and `limit` when
/// it cannot be listed, so a directory that cannot be read admits nothing).
fn count_entries(acks: &crate::platform::trusted_dir::TrustedDir, limit: usize) -> usize {
    let Ok(mut stream) = acks.stream() else {
        return limit;
    };
    let mut count = 0;
    while count < limit {
        match stream.next_name() {
            Some(Ok(_)) => count += 1,
            Some(Err(_)) => return limit,
            None => break,
        }
    }
    count
}

/// The resume acknowledgements' directory of the shim directory `shim_dir`,
/// held (audit S1): the telemetry directory opened as the anchor (owned by
/// this account), then [`RESUME_ACKS_DIR`] below it, created owner-only when
/// `create`, opened without following a link and verified owner-only. Every
/// later operation is relative to the held descriptor, so a directory renamed
/// or replaced by a link after this cannot redirect one.
pub(crate) fn open_acks(
    shim_dir: &Path,
    create: bool,
) -> std::io::Result<crate::platform::trusted_dir::TrustedDir> {
    let parent = shim_dir.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the shim directory has no parent",
        )
    })?;
    crate::platform::trusted_dir::TrustedDir::anchor(parent)?.child(RESUME_ACKS_DIR, create)
}

/// Where a restore's token stands, as the daemon reads it ([`ack_state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckState {
    /// Nothing claimed it yet.
    Unclaimed,
    /// Claimed, with no outcome published: a call is deciding, or failed
    /// after claiming. Never a resume.
    Pending,
    /// The shim gave the agent its resume arguments, or, for a fresh-start
    /// request, checked its arguments and started it fresh.
    Resumed,
    /// The shim refused the request and ran the agent unchanged, or, for the
    /// daemon's own automatic restore, did not run it.
    Refused,
}

/// Where `token` stands in the held acknowledgements directory `acks`: each
/// name looked at without following a link, and only a regular file counts.
pub(crate) fn ack_state(acks: &crate::platform::trusted_dir::TrustedDir, token: &str) -> AckState {
    use crate::platform::trusted_dir::EntryKind;
    let is_file = |name: &str| {
        acks.entry(name)
            .is_ok_and(|entry| entry.kind == EntryKind::File)
    };
    if is_file(&format!("{token}{REFUSED_SUFFIX}")) {
        AckState::Refused
    } else if is_file(token) {
        AckState::Resumed
    } else if is_file(&format!("{token}{CLAIM_SUFFIX}")) {
        AckState::Pending
    } else {
        AckState::Unclaimed
    }
}

/// What the shim did with `token`, for the journal's record of a restore
/// that did not take ([`crate::work_journal::ShimOutcome`]): [`ack_state`],
/// with a refusal's reason read from its acknowledgement (a regular file, at
/// most a line's worth, never through a link).
pub(crate) fn ack_outcome(
    acks: &crate::platform::trusted_dir::TrustedDir,
    token: &str,
) -> crate::work_journal::ShimOutcome {
    use crate::work_journal::ShimOutcome;
    use std::io::Read;
    match ack_state(acks, token) {
        AckState::Unclaimed => ShimOutcome::NotReached,
        AckState::Pending => ShimOutcome::Pending,
        AckState::Resumed => ShimOutcome::Resumed,
        AckState::Refused => {
            let mut body = String::new();
            let read = acks
                .open_regular(format!("{token}{REFUSED_SUFFIX}"))
                .and_then(|file| file.take(128).read_to_string(&mut body));
            match read.map(|_| body.trim()) {
                Ok(REFUSED_ARGS_CONFLICT) => ShimOutcome::ResumeArgsConflict,
                Ok(REFUSED_SESSION_ID_INVALID) => ShimOutcome::SessionIdInvalid,
                Ok(REFUSED_AGENT_CANNOT_RESUME) => ShimOutcome::AgentCannotResume,
                Ok(REFUSED_COMMAND_PROMPT) => ShimOutcome::CommandPrompt,
                Ok(REFUSED_PROGRAM_NOT_STARTED) => ShimOutcome::ProgramNotStarted,
                _ => ShimOutcome::Refused,
            }
        }
    }
}

/// Audit S3: a fresh token, unpredictable (16 bytes of OS randomness) and
/// bound to a lifetime: `<expiry>-<32 hex>`, the expiry in seconds since the
/// Unix epoch, `lifetime` from `now` and at most
/// [`MAX_TOKEN_LIFETIME_SECS`]. `None` without OS randomness.
pub fn mint_token(now: u64, lifetime: u64) -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let expiry = now.saturating_add(lifetime.min(MAX_TOKEN_LIFETIME_SECS));
    Some(format!("{expiry}-{hex}"))
}

/// The expiry a token names ([`mint_token`]), or `None` for a token of
/// another form.
pub fn token_expiry(token: &str) -> Option<u64> {
    let (expiry, rest) = token.split_once('-')?;
    (!rest.is_empty() && !expiry.is_empty() && expiry.len() <= 20)
        .then(|| expiry.parse().ok())
        .flatten()
}

/// Whether the shim may claim `token` at `now`: a token that names an expiry
/// only until it, and only when that expiry is within
/// [`MAX_TOKEN_LIFETIME_SECS`] of `now`. A token of another form has no time
/// bound; the admission bound ([`MAX_ACK_ENTRIES`]) is what limits those.
fn token_usable(token: &str, now: u64) -> bool {
    token_expiry(token)
        .is_none_or(|expiry| expiry >= now && expiry <= now.saturating_add(MAX_TOKEN_LIFETIME_SECS))
}

/// Seconds since the Unix epoch, now.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Audit S3: remove from `acks` every file of a token whose expiry passed
/// more than [`ACK_RETIRE_GRACE_SECS`] before `now`: its claim, its outcome
/// and a staging file left behind. Safe across daemons and without weakening
/// replay protection: a token past its expiry is claimed by no shim
/// ([`token_usable`]), so its files are no longer what stops a replay.
/// Files of a token of another form are never removed. Looks at most
/// [`MAX_RETIRE_LISTED`] names per call. Answers how many entries remain.
pub(crate) fn retire_expired(acks: &crate::platform::trusted_dir::TrustedDir, now: u64) -> usize {
    let Ok(mut stream) = acks.stream() else {
        return MAX_ACK_ENTRIES;
    };
    let mut names = Vec::new();
    while names.len() < MAX_RETIRE_LISTED {
        match stream.next_name() {
            Some(Ok(name)) => names.push(name),
            Some(Err(_)) | None => break,
        }
    }
    drop(stream);
    let mut remaining = 0;
    for name in names {
        let expired = name.to_str().is_some_and(|name| {
            let token = name.trim_start_matches('.');
            let token = token.split_once('.').map_or(token, |(token, _)| token);
            token_expiry(token)
                .is_some_and(|expiry| expiry.saturating_add(ACK_RETIRE_GRACE_SECS) < now)
        });
        if !(expired && acks.remove_file(&name).is_ok()) {
            remaining += 1;
        }
    }
    remaining
}

#[cfg(all(test, unix))]
pub(crate) mod test_seams {
    use std::cell::Cell;

    thread_local! {
        static FAIL_PUBLISH: Cell<bool> = const { Cell::new(false) };
    }

    /// Make this thread's next [`super::publish`] calls fail, until reset.
    pub(crate) fn set_fail_publish(fail: bool) {
        FAIL_PUBLISH.with(|f| f.set(fail));
    }

    pub(super) fn fail_publish() -> bool {
        FAIL_PUBLISH.with(Cell::get)
    }
}

/// The arguments the deck puts in front of `name`'s own `args`, or none —
/// whatever goes wrong deciding them, a panic included, is "none".
fn additions(name: &str, dir: &Path, args: &[OsString], env: &EnvMap, pid: u32) -> Vec<String> {
    let decide = || match name {
        "codex" => super::launch::codex_args(args, env),
        "devin" => {
            // A nested Devin's file is named for the run it was started
            // from, whose end removes it (PRD #1858).
            let run_id = super::config::non_empty(env, super::nested::PARENT_RUN_ID_ENV)
                .or_else(|| super::config::non_empty(env, RUN_ID_ENV));
            let (Some(run_id), Some(config_dir)) = (run_id, dir.parent()) else {
                return Vec::new();
            };
            let run = super::launch::DevinRun {
                run_id,
                config_dir,
                pid,
            };
            super::launch::devin_args(args, env, &run).unwrap_or_default()
        }
        _ => Vec::new(),
    };
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let decided = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decide));
    std::panic::set_hook(quiet);
    decided.unwrap_or_default()
}

/// `guard` with `name` added.
fn guarded(guard: Option<&OsStr>, name: &str) -> OsString {
    match guard.filter(|g| !g.is_empty()) {
        Some(g) => {
            let mut out = g.to_os_string();
            out.push(":");
            out.push(name);
            out
        }
        None => OsString::from(name),
    }
}

/// The program `name` as a shell would find it on `path`, skipping the
/// deck's shims: a file that, symlinks resolved, is in the shim directory
/// `dir` — so an entry that is the directory, or a symlink to it, or a link
/// to one of its scripts, is passed over — and any file that reads as a shim
/// script ([`is_shim_script`]), so another deck's shim directory, or a copy
/// or a hard link of a script, is passed over too. An empty entry is the
/// current directory, as for the shell.
#[cfg(unix)]
fn resolve(name: &str, path: Option<&OsStr>, dir: &Path) -> Option<PathBuf> {
    let shim = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::env::split_paths(path?)
        .map(|entry| {
            if entry.as_os_str().is_empty() {
                PathBuf::from(".").join(name)
            } else {
                entry.join(name)
            }
        })
        .find(|candidate| {
            std::fs::canonicalize(candidate).is_ok_and(|c| c.parent() != Some(shim.as_path()))
                && is_executable_file(candidate)
                && !is_shim_file(candidate)
        })
}

/// Whether the file at `path` reads as a shim script ([`is_shim_script`]),
/// whichever deck and directory it names. A test that resolves the real agent
/// from a `PATH` a deck put its shim directory on asks this too, or it runs
/// the shim as the agent.
pub fn is_shim_file(path: &Path) -> bool {
    #[cfg(windows)]
    if is_shim(path) {
        return true;
    }
    head(path).is_some_and(|h| is_shim_script(&h))
}

/// PRD #2828: whether a process that runs `program` is a shim waiting for the
/// agent it started, and so not that agent, although it has its name. Only on
/// Windows: elsewhere the shim becomes the agent.
pub(crate) fn waits_for_an_agent(program: &Path) -> bool {
    cfg!(windows) && is_shim_file(program)
}

/// PRD #2828: the program process `pid` runs, for whoever tells an agent by
/// its program's name. `None` also for a shim that waits for its agent
/// ([`waits_for_an_agent`]).
pub(crate) fn agent_program_of(pid: u32) -> Option<PathBuf> {
    crate::platform::proc::executable_of(pid).filter(|program| !waits_for_an_agent(program))
}

/// What a file says of itself to [`read_script`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Script {
    /// A deck's shim script, for this program of [`PROGRAMS`].
    Shim(&'static str),
    /// Not a shim script.
    Other,
    /// A shim script by one of the two readings the deck has of one and not
    /// by the other, so two decks' shims could answer differently for it.
    Unclear,
}

/// Issue #2915: the file at `path` read as a shim script for whoever decides
/// which process a launch became. The shim passes over a file by the line
/// that runs it ([`is_shim_script`]); a script whose deck is gone does by the
/// first two lines ([`script`]). Every deck so far writes scripts that are
/// shims by both, and only such a file is one here. A file that cannot be
/// read is not one, as for both of them.
pub fn read_script(path: &Path) -> Script {
    let Some(head) = head(path) else {
        return Script::Other;
    };
    let mut lines = head.split(|b| *b == b'\n');
    let marked = lines.next() == Some(b"#!/bin/sh")
        && lines
            .next()
            .is_some_and(|line| line.starts_with(MARKER.as_bytes()));
    match (is_shim_script(&head), marked) {
        (false, false) => Script::Other,
        (true, true) => PROGRAMS
            .into_iter()
            .find(|name| {
                let call = format!(" {SUBCOMMAND} {name} ");
                head.split(|b| *b == b'\n').any(|line| {
                    line.starts_with(b"exec ")
                        && line.windows(call.len()).any(|w| w == call.as_bytes())
                })
            })
            .map_or(Script::Unclear, Script::Shim),
        _ => Script::Unclear,
    }
}

/// Issue #2915: the requests a spawn's own environment carries, read by
/// whoever decides which process that launch became: what the shim puts in
/// front of the arguments for them ([`Self::args`]).
#[cfg(unix)]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LaunchRequests {
    resume: ResumeRequest,
    fresh: ResumeRequest,
}

#[cfg(unix)]
impl LaunchRequests {
    /// The requests in `env`, the variables the deck set for the spawn, where
    /// a later entry wins. The daemon's own environment is not asked: a
    /// spawn inherits no request from it.
    pub fn of(env: &[(String, String)]) -> Self {
        let env: EnvMap = env.iter().cloned().collect();
        LaunchRequests {
            resume: ResumeRequest::from_env(&env),
            fresh: ResumeRequest::fresh_from_env(&env),
        }
    }

    /// Whether a request is there at all, usable or not: a script whose deck
    /// is gone then runs nothing ([`script`]).
    pub fn any(&self) -> bool {
        [&self.resume, &self.fresh]
            .iter()
            .any(|r| r.agent.is_some() || r.session.is_some() || r.token.is_some())
    }

    /// The arguments the shim puts in front of `args` when it applies the
    /// request for `name`: a resume's or a start over's, as
    /// [`resume_args`] and [`fresh_args`] give them. `None` when it would
    /// apply none: there is none for `name`, its token or its id is not one,
    /// or `args` refuse it. Whether the token is still unused is not read:
    /// the shim spends it, so a launch with a spent one adds nothing and is
    /// not told apart here. With a request of each kind for `name`, which
    /// the deck never sends, the answer is `None` too.
    pub fn args(&self, name: &str, args: &[OsString]) -> Option<Vec<OsString>> {
        let asks = |r: &ResumeRequest| {
            r.agent.as_deref() == Some(name) && r.token.as_deref().is_some_and(is_resume_token)
        };
        match (asks(&self.resume), asks(&self.fresh)) {
            (true, false) => {
                let spec = resume_spec(name)?;
                let refused =
                    resume_refusal(Some(spec), &self.resume, spec.prompts(args), args).is_some();
                (!refused && !spec.inspects(args)).then(|| spec.args(self.resume.session()))
            }
            (false, true) => {
                let spec = fresh_spec(name)?;
                let refused = fresh_refusal(spec, &self.fresh, spec.prompts(args), args).is_some();
                let inspects = fresh_inspects(spec, &self.fresh, args);
                (!refused && !inspects).then(|| spec.args(self.fresh.session()))
            }
            _ => None,
        }
    }
}

/// The first [`HEAD_LEN`] bytes of the file at `path`, or `None` when it
/// cannot be read.
fn head(path: &Path) -> Option<Vec<u8>> {
    read_up_to(path, HEAD_LEN)
}

/// The file at `path` up to `limit` bytes and one more, so a caller can tell
/// a file longer than `limit`; `None` when it cannot be read.
fn read_up_to(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// Whether `head`, the start of a file, is a shim script as [`script`] writes
/// them, whichever deck and directory it names.
fn is_shim_script(head: &[u8]) -> bool {
    let needle = format!(" {SUBCOMMAND} ");
    head.starts_with(b"#!")
        && head.split(|b| *b == b'\n').any(|line| {
            line.starts_with(b"exec ") && line.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
}

/// Whether `program`, the real `name` the shim is about to run, is one of the
/// forms the shim adds to. Anything else may be a wrapper of the user's that
/// changes the agent's configuration home, or anything else the decision
/// reads, before running the agent, so the decision would have read the wrong
/// configuration; the shim declines it rather than guess what it does. The
/// forms, by the file with symlinks resolved:
///
/// - a native executable ([`is_native`]);
/// - for Codex, npm's launcher: `bin/codex.js` in an `@openai/codex` package
///   ([`is_codex_npm_launcher`]);
/// - a script in the Nix store whose text names neither a configuration home
///   nor an `OTEL_` variable ([`is_nix_store_path`],
///   [`names_no_decision_variable`]).
///
/// A file it cannot read is none of them.
#[cfg(unix)]
fn launcher_is_certain(name: &str, program: &Path) -> bool {
    let Ok(canonical) = std::fs::canonicalize(program) else {
        return false;
    };
    read_up_to(&canonical, SCRIPT_LIMIT).is_some_and(|text| is_recognised(name, &canonical, &text))
}

/// [`launcher_is_certain`] for the file at `canonical`, symlinks resolved,
/// whose first [`SCRIPT_LIMIT`] bytes and one more are `text`.
#[cfg(unix)]
fn is_recognised(name: &str, canonical: &Path, text: &[u8]) -> bool {
    is_native(text)
        || (name == "codex" && is_codex_npm_launcher(canonical))
        || (is_nix_store_path(canonical)
            && text.starts_with(b"#!")
            && text.len() as u64 <= SCRIPT_LIMIT
            && names_no_decision_variable(text))
}

/// Whether `head`, the start of a file, is an ELF or Mach-O executable.
#[cfg(unix)]
fn is_native(head: &[u8]) -> bool {
    const MAGICS: [[u8; 4]; 6] = [
        [0x7f, b'E', b'L', b'F'],
        [0xfe, 0xed, 0xfa, 0xce],
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xce, 0xfa, 0xed, 0xfe],
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xca, 0xfe, 0xba, 0xbe],
    ];
    MAGICS.iter().any(|m| head.starts_with(m))
}

/// Whether `canonical`, a program's path with symlinks resolved, is the
/// launcher npm installs for Codex: the `bin` entry of the `@openai/codex`
/// package, `bin/codex.js`, wherever the package's `node_modules` is.
#[cfg(unix)]
fn is_codex_npm_launcher(canonical: &Path) -> bool {
    canonical.ends_with("node_modules/@openai/codex/bin/codex.js")
}

/// Whether `canonical`, a program's path with symlinks resolved, is in the Nix
/// store, which Nix keeps read-only: a script there is one a Nix build wrote,
/// not one edited in place.
#[cfg(unix)]
fn is_nix_store_path(canonical: &Path) -> bool {
    canonical.starts_with("/nix/store/")
}

/// Whether `text`, a script, names neither `HOME` (which `CODEX_HOME` and
/// `XDG_CONFIG_HOME` contain) nor an `OTEL_` variable, the configuration the
/// decision reads. A check of the text, not of what the script does: a name
/// the script computes or splits, and a script that runs another one that
/// sets them, are not caught.
#[cfg(unix)]
fn names_no_decision_variable(text: &[u8]) -> bool {
    !["HOME", "OTEL_"]
        .iter()
        .any(|v| text.windows(v.len()).any(|w| w == v.as_bytes()))
}

/// Whether `path` is, symlinks followed, a regular file this process may
/// execute.
#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn the_shim_leads_a_path_once() {
        let behind = |path: &str, separator| path_behind("shim", Some(path.as_ref()), separator);
        assert_eq!(path_behind("shim", None, ';').as_deref(), Some("shim"));
        assert_eq!(behind("", ';').as_deref(), Some("shim"));
        assert_eq!(behind("shim", ';').as_deref(), Some("shim"));
        assert_eq!(
            behind("shim;one;shim;two", ';').as_deref(),
            Some("shim;one;two")
        );
        // A Windows path holds a colon.
        assert_eq!(
            behind(r"C:\one;D:\two", ';').as_deref(),
            Some(r"shim;C:\one;D:\two")
        );
        // An empty entry is kept as it was: it means something on Unix.
        assert_eq!(behind("one::two", ':').as_deref(), Some("shim:one::two"));

        let path = in_front("shim", "one");
        assert!(leads("shim", &path) && leads("shim", "shim"));
        assert!(!leads("shim", "one") && !leads("shim", "shimmy") && !leads("shim", ""));
        assert_eq!(leads("shim", "SHIM"), cfg!(windows));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// `plan` without what it sets in the environment (PRD #1858's run mark,
    /// checked by the tests that are about it).
    #[cfg(unix)]
    fn without_set_env(plan: Result<Plan, Refused>) -> Result<Plan, Refused> {
        plan.map(|plan| Plan {
            set_env: Vec::new(),
            ..plan
        })
    }
    use spec::spec;
    use std::os::unix::fs::PermissionsExt;

    const RUN: &str = "0123456789abcdef0123456789abcdef";

    /// A stand-in for a real agent: a native program, as far as the start of
    /// its file goes — the shim reads it and never runs it here.
    fn executable(path: &Path) {
        crate::test_isolation::write_script(path, b"\x7fELF\x02\x01\x01\x00").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path_of(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    fn env(pairs: &[(&str, &str)]) -> EnvMap {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    const RESUME_ID: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    const RESUME_ENV_KEYS: [&str; 3] = [
        "DOT_AGENT_DECK_RESUME_AGENT",
        "DOT_AGENT_DECK_RESUME_SESSION",
        "DOT_AGENT_DECK_RESUME_TOKEN",
    ];

    fn resume_env(program: &str, id: &str, token: &str) -> EnvMap {
        env(&[
            (RESUME_ENV_KEYS[0], program),
            (RESUME_ENV_KEYS[1], id),
            (RESUME_ENV_KEYS[2], token),
        ])
    }

    fn assert_resume_env_removed(plan: &Plan) {
        for key in RESUME_ENV_KEYS {
            assert!(
                plan.remove_env.contains(&OsString::from(key)),
                "child retains {key}: {plan:?}"
            );
        }
    }

    /// Issue #2495: Pi and OpenCode are resumed with `--session <id>` in
    /// front of the user's own arguments, each by its own id syntax;
    /// arguments a resume cannot be combined with refuse it and leave the
    /// program's arguments alone, and a version query leaves the request for
    /// the launch's later call.
    #[test]
    fn pi_and_opencode_are_resumed_by_session_before_user_args() {
        for (program, id, conflicting) in [
            ("pi", RESUME_ID, "--no-session"),
            ("opencode", "ses_dcd3fa97affeKRgAjkAjbDbTwm", "mini"),
        ] {
            let f = fixture();
            crate::test_isolation::write_script(f.real.join(program), b"#!/bin/sh\nexit 0\n")
                .unwrap();
            let input = ["--model", "mini"];
            let version = f
                .plan(
                    program,
                    &["--version"],
                    &resume_env(program, id, "early-token"),
                )
                .unwrap();
            assert_eq!(version.args, os(&["--version"]), "{program}");
            let acks = f.telemetry.join("resume-acks");
            assert!(!acks.join("early-token").exists(), "{program}");
            assert!(!acks.join("early-token.claim").exists(), "{program}");

            let planned = f
                .plan(program, &input, &resume_env(program, id, "restore-token"))
                .unwrap();
            let mut expected = os(&["--session", id]);
            expected.extend(os(&input));
            assert_eq!(planned.args, expected, "{program}");
            assert_resume_env_removed(&planned);
            assert!(acks.join("restore-token").is_file(), "{program}");

            let refused = f
                .plan(
                    program,
                    &[conflicting],
                    &resume_env(program, id, "conflict-token"),
                )
                .unwrap();
            assert_eq!(refused.args, os(&[conflicting]), "{program}");
            assert!(acks.join("conflict-token.refused").is_file(), "{program}");

            let other = if program == "pi" {
                "ses_dcd3fa97affeKRgAjkAjbDbTwm"
            } else {
                RESUME_ID
            };
            let invalid = f
                .plan(
                    program,
                    &input,
                    &resume_env(program, other, "invalid-token"),
                )
                .unwrap();
            assert_eq!(invalid.args, os(&input), "{program}");
            assert!(acks.join("invalid-token.refused").is_file(), "{program}");
        }
    }

    /// Scenario: Launch Claude, Codex or Antigravity through the shim with a one-shot resume request, including a shell-script launcher and Codex's embedded arguments. The child receives separate resume arguments (for Antigravity, followed by the shim's own log file), loses the request environment and gets a private exclusive acknowledgement; unrelated launches pass through.
    #[spec("journal/restore/004")]
    #[test]
    fn journal_restore_004_the_shim_resumes_once_before_user_and_embedded_args() {
        for (program, prefix) in [
            ("claude", "--resume"),
            ("codex", "resume"),
            ("agy", "--conversation"),
        ] {
            let f = fixture();
            // A wrapper is deliberately not a telemetry-certain launcher.
            crate::test_isolation::write_script(f.real.join(program), b"#!/bin/sh\nexit 0\n")
                .unwrap();
            let request = resume_env(program, RESUME_ID, "restore-token");
            let mut input = if program == "codex" {
                crate::wrap::CODEX_EMBEDDED_ARGS.to_vec()
            } else {
                Vec::new()
            };
            input.extend(["--model", "mini"]);
            let planned = f.plan(program, &input, &request).unwrap();
            let mut expected = os(&[prefix, RESUME_ID]);
            if program == "agy" {
                // #2629: the log its restore is confirmed from.
                let log = f.telemetry.join("resume-acks/restore-token.log");
                expected.extend(os(&["--log-file", log.to_str().unwrap()]));
            }
            expected.extend(os(&input));
            assert_eq!(planned.program, f.real.join(program));
            assert_eq!(planned.args, expected, "{program}");
            assert_resume_env_removed(&planned);
            let acks = f.telemetry.join("resume-acks");
            let ack = acks.join("restore-token");
            assert!(ack.is_file(), "shim did not acknowledge {program}");
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&acks), 0o700);
            assert_eq!(mode(&ack), 0o600);
            assert!(!acks.join("restore-token.refused").exists());

            // O_EXCL: a second plan cannot overwrite the first acknowledgement.
            std::fs::write(&ack, "first-owner").unwrap();
            let repeated = f.plan(program, &input, &request).unwrap();
            assert_eq!(std::fs::read_to_string(&ack).unwrap(), "first-owner");
            assert_eq!(
                repeated.args,
                os(&input),
                "a consumed token must not inject again"
            );
            assert_resume_env_removed(&repeated);
        }
        for program in ["claude", "codex", "agy"] {
            let f = fixture();
            executable(&f.real.join(program));
            let plain = f.plan(program, &["--model", "mini"], &env(&[])).unwrap();
            assert_eq!(plain.args, os(&["--model", "mini"]));
            assert!(!f.telemetry.join("resume-acks").exists());
            let other = if program == "claude" {
                "codex"
            } else {
                "claude"
            };
            let unmatched = f
                .plan(
                    program,
                    &["--model", "mini"],
                    &resume_env(other, RESUME_ID, "not-mine"),
                )
                .unwrap();
            assert_eq!(unmatched.args, os(&["--model", "mini"]));
            assert!(
                unmatched.remove_env.is_empty(),
                "a launcher for another program must preserve the request"
            );
            assert!(!f.telemetry.join("resume-acks").exists());
        }
        let f = fixture();
        executable(&f.real.join("claude"));
        let plain = f
            .plan("claude", &["--model", "haiku"], &f.env(&[]))
            .unwrap();
        assert_eq!(
            plain.args,
            os(&["--model", "haiku"]),
            "ordinary Claude gains no telemetry args"
        );
    }

    /// Scenario: Ask the shim to resume with an invalid id or launch options that select another conversation or command. It starts the original command unchanged, removes the one-shot environment and writes a refusal with the reason instead of a success acknowledgement.
    #[spec("journal/restore/005")]
    #[test]
    fn journal_restore_005_conflicts_and_bad_ids_write_refused_acks() {
        for (program, args, id, reason) in [
            (
                "claude",
                vec!["--continue"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "claude",
                vec!["--resume", RESUME_ID],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "claude",
                vec!["--resume=some-name"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "claude",
                vec!["--session-id", RESUME_ID],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "claude",
                vec!["--fork-session"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "claude",
                vec!["-p", "hello"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "codex",
                vec!["exec", "hello"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "codex",
                vec!["resume", RESUME_ID],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "codex",
                vec!["hello world"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "codex",
                vec!["--model", "mini", "hello"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            ("claude", vec![], "--continue", "session-id-invalid"),
            (
                "codex",
                vec![],
                "01234567-89AB-4CDE-8FAB-0123456789AB",
                "session-id-invalid",
            ),
            ("claude", vec![], "$(touch sentinel)", "session-id-invalid"),
            ("agy", vec!["--continue"], RESUME_ID, "resume-args-conflict"),
            (
                "agy",
                vec!["-conversation=another"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            (
                "agy",
                vec!["-i", "the task again"],
                RESUME_ID,
                "resume-args-conflict",
            ),
            ("agy", vec![], "not-a-conversation", "session-id-invalid"),
        ] {
            let f = fixture();
            executable(&f.real.join(program));
            let planned = f
                .plan(program, &args, &resume_env(program, id, "refused-token"))
                .unwrap();
            assert_eq!(planned.args, os(&args), "{program} {args:?} {id}");
            assert_resume_env_removed(&planned);
            let acks = f.telemetry.join("resume-acks");
            assert!(!acks.join("refused-token").exists());
            let refusal = acks.join("refused-token.refused");
            assert_eq!(std::fs::read_to_string(&refusal).unwrap().trim(), reason);
            assert_eq!(
                std::fs::metadata(&refusal).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    /// PRD #1790 stage 3, lane-2 `journal/restore/017`'s failed run: in a
    /// restored Codex pane the deck's wrapper runs `codex app-server` (its
    /// hooks trust probe) before the agent itself. That call starts no
    /// conversation, so it must leave the one-shot request unclaimed: before
    /// this, the shim refused it there (`app-server` read as a prompt),
    /// consuming the token, and the real launch then started a new
    /// conversation that the daemon stopped as `not-resumed`.
    #[test]
    fn a_codex_app_server_call_leaves_the_resume_for_the_launch() {
        let f = fixture();
        executable(&f.real.join("codex"));
        let id = "01a206e2-2b6a-7412-9069-33b41fd7962e";
        let request = resume_env("codex", id, "restore-token");
        let acks = f.telemetry.join("resume-acks");
        let probe = f.plan("codex", &["app-server"], &request).unwrap();
        assert_eq!(probe.args, os(&["app-server"]));
        assert!(
            !acks.join("restore-token.refused").exists()
                && !acks.join("restore-token.claim").exists(),
            "the probe spent the resume request"
        );
        let launch = [
            "-c",
            "shell_environment_policy.set={}",
            "--model",
            "gpt-5.6-luna",
            "--sandbox",
            "workspace-write",
            "--ask-for-approval",
            "never",
            "-c",
            "model_reasoning_effort=\"low\"",
        ];
        let planned = f.plan("codex", &launch, &request).unwrap();
        let mut expected = os(&["resume", id]);
        expected.extend(os(&launch));
        assert_eq!(planned.args, expected);
        assert!(acks.join("restore-token").is_file());
        assert!(!acks.join("restore-token.refused").exists());
    }

    /// PRD #1790 stage 3 (audit S2): a refusal consumes the token as a resume
    /// does, so the same token with arguments that would resume gets nothing,
    /// and the daemon reads it refused.
    #[test]
    fn a_refused_token_is_consumed_and_a_valid_replay_gets_nothing() {
        let f = fixture();
        executable(&f.real.join("claude"));
        let request = resume_env("claude", RESUME_ID, "replayed-token");
        let refused = f.plan("claude", &["--continue"], &request).unwrap();
        assert_eq!(refused.args, os(&["--continue"]));
        let replay = f.plan("claude", &["--model", "haiku"], &request).unwrap();
        assert_eq!(replay.args, os(&["--model", "haiku"]), "replayed");
        let acks = f.telemetry.join(RESUME_ACKS_DIR);
        assert!(!acks.join("replayed-token").exists());
        let held = open_acks(&f.shim, false).unwrap();
        assert_eq!(ack_state(&held, "replayed-token"), AckState::Refused);
        assert_eq!(ack_state(&held, "never-used"), AckState::Unclaimed);
        use crate::work_journal::ShimOutcome;
        assert_eq!(
            ack_outcome(&held, "replayed-token"),
            ShimOutcome::ResumeArgsConflict
        );
        assert_eq!(ack_outcome(&held, "never-used"), ShimOutcome::NotReached);
        let bad_id = resume_env("claude", "not-a-uuid", "bad-id-token");
        f.plan("claude", &[], &bad_id).unwrap();
        assert_eq!(
            ack_outcome(&held, "bad-id-token"),
            ShimOutcome::SessionIdInvalid
        );
        let resumed = resume_env("claude", RESUME_ID, "resumed-token");
        f.plan("claude", &[], &resumed).unwrap();
        assert_eq!(ack_outcome(&held, "resumed-token"), ShimOutcome::Resumed);
        std::fs::write(acks.join("odd-token.refused"), "something else\n").unwrap();
        assert_eq!(ack_outcome(&held, "odd-token"), ShimOutcome::Refused);
    }

    /// PRD #1790 stage 3 (audit S2): of calls racing on one token with
    /// conflicting and resuming arguments, exactly one claims it and exactly
    /// one outcome is published.
    #[test]
    fn concurrent_calls_on_one_token_publish_one_outcome() {
        for round in 0..8 {
            let f = std::sync::Arc::new(fixture());
            executable(&f.real.join("claude"));
            let token = format!("race-{round}");
            let handles: Vec<_> = (0..6)
                .map(|n| {
                    let f = std::sync::Arc::clone(&f);
                    let token = token.clone();
                    std::thread::spawn(move || {
                        let args: &[&str] = if n % 2 == 0 {
                            &["--continue"]
                        } else {
                            &["--model", "haiku"]
                        };
                        let planned = f
                            .plan("claude", args, &resume_env("claude", RESUME_ID, &token))
                            .unwrap();
                        planned.args.first() == Some(&OsString::from("--resume"))
                    })
                })
                .collect();
            let resumed = handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|r| *r)
                .count();
            let acks = f.telemetry.join(RESUME_ACKS_DIR);
            let success = acks.join(&token).exists();
            let refusal = acks.join(format!("{token}{REFUSED_SUFFIX}")).exists();
            assert!(success ^ refusal, "round {round}: one outcome");
            assert_eq!(resumed, usize::from(success), "round {round}");
        }
    }

    /// PRD #1790 stage 3 (audit S2): a call that fails after claiming the
    /// token publishes nothing, gives no arguments, reads pending (never a
    /// resume), and leaves the token consumed.
    #[test]
    fn a_failure_after_the_claim_is_pending_and_consumes_the_token() {
        let f = fixture();
        executable(&f.real.join("claude"));
        let request = resume_env("claude", RESUME_ID, "failed-token");
        test_seams::set_fail_publish(true);
        let failed = f.plan("claude", &["--model", "haiku"], &request);
        test_seams::set_fail_publish(false);
        assert_eq!(failed.unwrap().args, os(&["--model", "haiku"]));
        let held = open_acks(&f.shim, false).unwrap();
        assert_eq!(ack_state(&held, "failed-token"), AckState::Pending);
        let again = f.plan("claude", &["--model", "haiku"], &request).unwrap();
        assert_eq!(again.args, os(&["--model", "haiku"]));
        assert_eq!(ack_state(&held, "failed-token"), AckState::Pending);
    }

    /// PRD #1790 stage 3 (audit S1): the acknowledgements directory is held
    /// by descriptor, so replacing it with a link after it was opened does not
    /// redirect the claim or the outcome; and a link in its place is refused.
    #[test]
    fn a_replaced_acks_directory_does_not_redirect_the_outcome() {
        let f = fixture();
        let held = open_acks(&f.shim, true).unwrap();
        let acks = f.telemetry.join(RESUME_ACKS_DIR);
        let moved = f.telemetry.join("moved-acks");
        let elsewhere = f.telemetry.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::rename(&acks, &moved).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &acks).unwrap();
        let spec = crate::agent_registry::spec(&crate::event::AgentType::ClaudeCode).resume;
        let args = settle(
            &held,
            "held-token",
            "claude",
            spec,
            Some(RESUME_ID),
            &[],
            None,
            None,
        );
        assert_eq!(args, os(&["--resume", RESUME_ID]));
        assert!(moved.join("held-token").is_file());
        assert!(moved.join("held-token.claim").is_file());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(
            open_acks(&f.shim, true).is_err(),
            "a link where the directory was is refused"
        );
    }

    /// PRD #1790 review R1: an automatic restore's request is refused
    /// `command-prompt` when the agent's own arguments give it a task, before
    /// the conflict check, and the daemon reads that outcome back; a person's
    /// request with the same arguments resumes, and an automatic one with no
    /// prompt resumes too.
    #[test]
    fn an_automatic_request_with_a_prompt_is_refused_command_prompt() {
        let f = fixture();
        let held = open_acks(&f.shim, true).unwrap();
        let claude = crate::agent_registry::spec(&crate::event::AgentType::ClaudeCode).resume;
        let settle_as = |token: &str,
                         name: &str,
                         spec: Option<&'static crate::agent_registry::ResumeSpec>,
                         args: &[OsString],
                         automatic: bool| {
            let request = ResumeRequest {
                session: Some(RESUME_ID.to_string()),
                automatic,
                ..ResumeRequest::default()
            };
            let prompts = spec.is_some_and(|spec| spec.prompts(args));
            settle_request(
                &held, token, name, spec, &request, prompts, args, None, None,
            )
        };
        for (token, args) in [
            ("prompt-token", os(&["fix the login tests"])),
            ("print-token", os(&["-p", "hello"])),
            ("dashdash-token", os(&["--", "hello"])),
        ] {
            let outcome = settle_as(token, "claude", claude, &args, true);
            assert_eq!(outcome, Err(RequestRefused), "{args:?}");
            assert_eq!(ack_state(&held, token), AckState::Refused, "{args:?}");
            assert_eq!(
                ack_outcome(&held, token),
                crate::work_journal::ShimOutcome::CommandPrompt,
                "{args:?}"
            );
        }
        let manual = settle_as(
            "manual-token",
            "claude",
            claude,
            &os(&["fix the login tests"]),
            false,
        );
        assert_eq!(
            manual,
            Ok(os(&["--resume", RESUME_ID])),
            "a person's restore keeps the prompt"
        );
        let quiet = settle_as(
            "quiet-token",
            "claude",
            claude,
            &os(&["--model", "haiku"]),
            true,
        );
        assert_eq!(quiet, Ok(os(&["--resume", RESUME_ID])));
        let codex = crate::agent_registry::spec(&crate::event::AgentType::Codex).resume;
        let exec = settle_as(
            "codex-exec-token",
            "codex",
            codex,
            &os(&["exec", "do it"]),
            true,
        );
        assert_eq!(exec, Err(RequestRefused));
        assert_eq!(
            ack_outcome(&held, "codex-exec-token"),
            crate::work_journal::ShimOutcome::CommandPrompt
        );
    }

    /// PRD #2828: a request whose program never ran is refused
    /// `program-not-started`, whether nothing had acted on it yet (the program
    /// is missing) or the shim had just applied it (the system refused the
    /// program). A request an earlier call acted on, and a refusal with
    /// another reason, are left as they are.
    #[test]
    fn a_program_that_did_not_start_refuses_its_request() {
        use crate::work_journal::ShimOutcome;
        let f = fixture();
        let acks = open_acks(&f.shim, true).unwrap();
        let request = || ResumeRequest {
            agent: Some("claude".into()),
            session: Some(RESUME_ID.to_string()),
            token: mint_token(now_secs(), 60),
            automatic: false,
        };
        let none = ResumeRequest::default();
        let token = |request: &ResumeRequest| request.token.clone().unwrap();

        let missing = request();
        let own = unsettled_tokens("claude", &f.shim, [&missing, &none]);
        assert_eq!(own, vec![token(&missing)]);
        assert!(
            unsettled_tokens("codex", &f.shim, [&missing, &none]).is_empty(),
            "another program's request is not this one's"
        );
        settle_not_started(&f.shim, &own);
        assert_eq!(
            ack_outcome(&acks, &token(&missing)),
            ShimOutcome::ProgramNotStarted
        );

        let blocked = request();
        let own = unsettled_tokens("claude", &f.shim, [&none, &blocked]);
        let applied = resume_args("claude", &f.shim, &[], &blocked, None);
        assert_eq!(applied, Ok(os(&["--resume", RESUME_ID])));
        assert_eq!(ack_state(&acks, &token(&blocked)), AckState::Resumed);
        assert!(
            unsettled_tokens("claude", &f.shim, [&blocked, &none]).is_empty(),
            "a later call in the pane does not answer for it"
        );
        settle_not_started(&f.shim, &own);
        assert_eq!(
            ack_outcome(&acks, &token(&blocked)),
            ShimOutcome::ProgramNotStarted
        );

        let conflicting = request();
        let own = unsettled_tokens("claude", &f.shim, [&conflicting, &none]);
        let args = os(&["--resume", "another"]);
        let _ = resume_args("claude", &f.shim, &args, &conflicting, None);
        settle_not_started(&f.shim, &own);
        assert_eq!(
            ack_outcome(&acks, &token(&conflicting)),
            ShimOutcome::ResumeArgsConflict
        );
    }

    /// B4-N1: an automatic request is held to the prompt check before anything
    /// reads its arguments as an inspection, so an option's value that names a
    /// managing subcommand (`pi --name list ... '<task>'`) does not run the
    /// task, for a resume or a start over. A person's request keeps the order
    /// it had: an inspection runs unchanged and leaves the request.
    #[test]
    fn an_automatic_request_is_checked_for_a_task_before_an_inspection() {
        const TASK: &str = "Run ./deploy.sh";
        for (program, id, args) in [
            ("pi", RESUME_ID, vec!["--name", "list", "--approve", TASK]),
            ("pi", RESUME_ID, vec!["--myflag", "list", TASK]),
            ("pi", RESUME_ID, vec!["list"]),
            (
                "opencode",
                "ses_dcd3fa97affeKRgAjkAjbDbTwm",
                vec!["--cors", "debug", TASK],
            ),
            (
                "opencode",
                "ses_dcd3fa97affeKRgAjkAjbDbTwm",
                vec!["--agent", "session", "--prompt", TASK],
            ),
            (
                "opencode",
                "ses_dcd3fa97affeKRgAjkAjbDbTwm",
                vec!["session", "list"],
            ),
        ] {
            for fresh in [false, true] {
                let f = fixture();
                let mut request = resume_env(program, id, "auto-token");
                if fresh {
                    request = env(&[
                        (FRESH_AGENT_ENV, program),
                        (FRESH_SESSION_ENV, RESUME_ID),
                        (FRESH_TOKEN_ENV, "auto-token"),
                    ]);
                }
                crate::test_isolation::write_script(f.real.join(program), b"#!/bin/sh\nexit 0\n")
                    .unwrap();
                request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
                assert_eq!(
                    f.plan(program, &args, &request),
                    Err(Refused::Withheld),
                    "{program} {args:?} fresh={fresh}"
                );
                let acks = open_acks(&f.shim, true).unwrap();
                assert_eq!(
                    ack_outcome(&acks, "auto-token"),
                    crate::work_journal::ShimOutcome::CommandPrompt,
                    "{program} {args:?} fresh={fresh}"
                );
            }
        }
        // Antigravity has no fresh start: its resume is held to the same
        // order, and a fresh request for it is withheld whatever it runs.
        for args in [
            vec!["--settings", "list", "-i", TASK],
            vec!["--myflag", "models", "-i", TASK],
            vec!["models"],
        ] {
            let f = fixture();
            executable(&f.real.join("agy"));
            let mut request = resume_env("agy", RESUME_ID, "auto-token");
            request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
            assert_eq!(
                f.plan("agy", &args, &request),
                Err(Refused::Withheld),
                "{args:?}"
            );
            let acks = open_acks(&f.shim, true).unwrap();
            assert_eq!(
                ack_outcome(&acks, "auto-token"),
                crate::work_journal::ShimOutcome::CommandPrompt,
                "{args:?}"
            );
            let fresh = env(&[
                (FRESH_AGENT_ENV, "agy"),
                (FRESH_TOKEN_ENV, "fresh-token"),
                (RESUME_AUTOMATIC_ENV, "1"),
            ]);
            assert_eq!(
                f.plan("agy", &args, &fresh),
                Err(Refused::Withheld),
                "{args:?}"
            );
        }
        // A person's: a genuine inspection runs unchanged, claiming nothing;
        // the same value of an option is not one, and resumes.
        for (program, id, inspection) in [
            ("pi", RESUME_ID, vec!["list"]),
            ("pi", RESUME_ID, vec!["--version"]),
            (
                "opencode",
                "ses_dcd3fa97affeKRgAjkAjbDbTwm",
                vec!["session", "list"],
            ),
        ] {
            let f = fixture();
            crate::test_isolation::write_script(f.real.join(program), b"#!/bin/sh\nexit 0\n")
                .unwrap();
            let plan = f
                .plan(program, &inspection, &resume_env(program, id, "person"))
                .unwrap();
            assert_eq!(plan.args, os(&inspection), "{program}");
            let acks = open_acks(&f.shim, true).unwrap();
            assert_eq!(ack_state(&acks, "person"), AckState::Unclaimed, "{program}");
        }
        let f = fixture();
        crate::test_isolation::write_script(f.real.join("pi"), b"#!/bin/sh\nexit 0\n").unwrap();
        let named = ["--name", "list", "--approve", TASK];
        let plan = f
            .plan("pi", &named, &resume_env("pi", RESUME_ID, "person"))
            .unwrap();
        let mut expected = os(&["--session", RESUME_ID]);
        expected.extend(os(&named));
        assert_eq!(plan.args, expected);
    }

    /// Review N1: an automatic resume the shim cannot check or apply runs
    /// nothing, whatever kept it from doing so; a person's runs the program
    /// unchanged. A later call without a task in the pane whose request was
    /// applied still runs, and so does a call that starts no conversation.
    #[test]
    fn an_automatic_request_that_cannot_be_applied_runs_nothing() {
        let expired = format!("1-{}", "0".repeat(32));
        let case = |what: &str, token: Option<&str>, prepare: &dyn Fn(&Fixture)| {
            for automatic in [true, false] {
                let f = fixture();
                prepare(&f);
                let mut request = resume_env("claude", RESUME_ID, token.unwrap_or_default());
                if automatic {
                    request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
                }
                let planned = f.plan("claude", &["--model", "haiku"], &request);
                test_seams::set_fail_publish(false);
                if automatic {
                    assert_eq!(planned, Err(Refused::Withheld), "{what}");
                } else {
                    let plan = planned.unwrap_or_else(|e| panic!("{what}: {e:?}"));
                    assert!(
                        !plan.args.contains(&OsString::from("--resume")),
                        "{what}: {plan:?}"
                    );
                    assert!(plan.args.contains(&OsString::from("haiku")), "{what}");
                }
            }
        };
        let spent = |f: &Fixture| {
            let acks = open_acks(&f.shim, true).unwrap();
            drop(acks.create_new_owner_only("spent-token.claim").unwrap());
        };
        case("no token", None, &|_| {});
        case("a malformed token", Some("../escape"), &|_| {});
        case("an expired token", Some(&expired), &|_| {});
        case("no directory", Some("no-dir-token"), &|f| {
            std::fs::write(f.telemetry.join(RESUME_ACKS_DIR), "").unwrap();
        });
        case("a full directory", Some("full-token"), &|f| {
            let acks = open_acks(&f.shim, true).unwrap();
            for n in 0..MAX_ACK_ENTRIES {
                drop(acks.create_new_owner_only(&format!("other-{n}")).unwrap());
            }
        });
        case("a spent claim", Some("spent-token"), &spent);
        case("an unpublished outcome", Some("publish-token"), &|_| {
            test_seams::set_fail_publish(true);
        });

        let f = fixture();
        let mut request = resume_env("claude", RESUME_ID, "applied-token");
        request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
        let first = f.plan("claude", &[], &request).unwrap();
        assert!(first.args.contains(&OsString::from("--resume")));
        assert!(
            first
                .remove_env
                .contains(&OsString::from(RESUME_AUTOMATIC_ENV))
        );
        let again = f.plan("claude", &[], &request).unwrap();
        assert!(!again.args.contains(&OsString::from("--resume")));
        assert_eq!(
            f.plan("claude", &["do it"], &request),
            Err(Refused::Withheld),
            "a later call with a task is not started by a launch nobody chose"
        );
        let mut unapplied = resume_env("claude", RESUME_ID, "");
        unapplied.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
        assert!(
            f.plan("claude", &["--version"], &unapplied).is_ok(),
            "a version query starts nothing"
        );
    }

    /// Review K1: an automatic start over is held to the same prompt check,
    /// by the program's grammar or the default, and to the same fail-closed
    /// policy; a person's keeps its command.
    #[test]
    fn an_automatic_start_over_is_checked_for_a_task() {
        let request = |program: &str, token: &str, automatic: bool| {
            let mut env = env(&[
                (FRESH_AGENT_ENV, program),
                (FRESH_SESSION_ENV, RESUME_ID),
                (FRESH_TOKEN_ENV, token),
            ]);
            if automatic {
                env.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
            }
            env
        };
        let f = fixture();
        let acks = open_acks(&f.shim, true).unwrap();
        for (token, program, args) in [
            ("oc-positional", "opencode", vec!["do it"]),
            ("oc-prompt", "opencode", vec!["--prompt=do it"]),
            (
                "oc-agent",
                "opencode",
                vec!["--agent", "debug", "--prompt", "x"],
            ),
            ("pi-option", "pi", vec!["--prompt=do it"]),
            ("devin-option", "devin", vec!["--model", "x"]),
            ("claude-print", "claude", vec!["-p", "do it"]),
        ] {
            assert_eq!(
                f.plan(program, &args, &request(program, token, true)),
                Err(Refused::Withheld),
                "{program} {args:?}"
            );
            assert_eq!(
                ack_outcome(&acks, token),
                crate::work_journal::ShimOutcome::CommandPrompt,
                "{program} {args:?}"
            );
            let person = format!("{token}-person");
            assert!(
                f.plan(program, &args, &request(program, &person, false))
                    .is_ok(),
                "a person's start over keeps its command: {program} {args:?}"
            );
        }
        for (token, program, args) in [
            ("oc-bare", "opencode", vec![]),
            (
                "oc-model",
                "opencode",
                vec!["--standalone", "--model", "a/b"],
            ),
            ("pi-bare", "pi", vec![]),
        ] {
            let plan = f
                .plan(program, &args, &request(program, token, true))
                .unwrap_or_else(|e| panic!("{program} {args:?}: {e:?}"));
            assert_eq!(ack_state(&acks, token), AckState::Resumed);
            assert!(
                plan.remove_env
                    .contains(&OsString::from(RESUME_AUTOMATIC_ENV))
            );
        }
        // B4-N1: OpenCode's grammar counts a version query; Claude's does not.
        assert_eq!(
            f.plan("opencode", &["--version"], &request("opencode", "", true)),
            Err(Refused::Withheld)
        );
        assert!(
            f.plan("claude", &["--version"], &request("claude", "", true))
                .is_ok(),
            "a version query starts nothing"
        );
        for token in ["", "../escape"] {
            assert_eq!(
                f.plan("opencode", &[], &request("opencode", token, true)),
                Err(Refused::Withheld),
                "{token:?}"
            );
        }
        test_seams::set_fail_publish(true);
        let unpublished = f.plan("pi", &[], &request("pi", "pi-unpublished", true));
        test_seams::set_fail_publish(false);
        assert_eq!(unpublished, Err(Refused::Withheld));
        assert_eq!(
            f.plan("opencode", &["-c"], &request("pi", "other-selects", true)),
            Err(Refused::Withheld),
            "another agent reopening a conversation is not this start over"
        );
    }

    /// #2492: an applied Codex resume names, in its acknowledgement, the
    /// conversation's rollout file in the Codex home the agent's own
    /// environment names, and its length before Codex started; the daemon
    /// reads both back. With no environment, or no such file, it names the
    /// program alone and nothing is read back.
    #[test]
    fn an_applied_codex_resume_marks_its_rollout_file() {
        let f = fixture();
        let held = open_acks(&f.shim, true).unwrap();
        let spec = crate::agent_registry::spec(&crate::event::AgentType::Codex).resume;
        let codex_home = f.telemetry.join("codex-home");
        let day = codex_home.join("sessions/2026/11/30");
        std::fs::create_dir_all(&day).unwrap();
        let rollout = day.join(format!("rollout-2026-11-30T13-13-47-{RESUME_ID}.jsonl"));
        std::fs::write(&rollout, "{}\n{}\n").unwrap();
        let env: EnvMap = [("CODEX_HOME".to_string(), codex_home.display().to_string())].into();
        let args = settle(
            &held,
            "codex-token",
            "codex",
            spec,
            Some(RESUME_ID),
            &[],
            Some(&env),
            None,
        );
        assert_eq!(args, os(&["resume", RESUME_ID]));
        assert_eq!(ack_state(&held, "codex-token"), AckState::Resumed);
        assert_eq!(ack_witness(&held, "codex-token"), Some((rollout, 6.into())));

        for (token, env) in [
            ("no-env-token", None),
            (
                "no-file-token",
                Some(EnvMap::from([("HOME".to_string(), "/nowhere".to_string())])),
            ),
        ] {
            let args = settle(
                &held,
                token,
                "codex",
                spec,
                Some(RESUME_ID),
                &[],
                env.as_ref(),
                None,
            );
            assert_eq!(args, os(&["resume", RESUME_ID]), "{token}");
            assert_eq!(ack_state(&held, token), AckState::Resumed, "{token}");
            assert_eq!(ack_witness(&held, token), None, "{token}");
        }
    }

    /// #2629: an applied Antigravity resume with no `--log-file` of its own
    /// gets a new owner-only `<token>.log` beside its acknowledgement, passed
    /// after `--conversation <id>`, and the acknowledgement names it at mark
    /// 0. One whose own arguments pass `--log-file` gets no second one: its
    /// file, emptied, is the one named; a link there, or a file another
    /// account can write, is neither emptied nor named.
    #[test]
    fn an_applied_agy_resume_names_the_log_file_it_writes() {
        use std::os::unix::fs::PermissionsExt as _;
        let f = fixture();
        let held = open_acks(&f.shim, true).unwrap();
        let acks = f.telemetry.join(RESUME_ACKS_DIR);
        let spec = crate::agent_registry::spec(&crate::event::AgentType::Antigravity).resume;
        assert!(spec.is_some(), "Antigravity is resumed");
        let settle_agy = |token: &str, args: &[&str]| {
            settle(
                &held,
                token,
                "agy",
                spec,
                Some(RESUME_ID),
                &os(args),
                None,
                Some(&acks),
            )
        };

        let prepared = |path: &Path| {
            use std::os::unix::fs::MetadataExt as _;
            let meta = std::fs::metadata(path).unwrap();
            crate::resume_witness::Mark {
                len: 0,
                file: Some((meta.dev(), meta.ino())),
            }
        };
        let made = acks.join("agy-token.log");
        let args = settle_agy("agy-token", &["--model", "m"]);
        let made_text = made.to_str().unwrap();
        assert_eq!(
            args,
            os(&["--conversation", RESUME_ID, "--log-file", made_text])
        );
        assert_eq!(ack_state(&held, "agy-token"), AckState::Resumed);
        assert_eq!(
            ack_witness(&held, "agy-token"),
            Some((made.clone(), prepared(&made)))
        );
        let meta = std::fs::symlink_metadata(&made).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "owner-only");

        let own = f.telemetry.join("own-agy.log");
        std::fs::write(&own, "a line of an earlier run\n").unwrap();
        // Set, not left to the umask: under a umask of 0002 the file is created
        // group-writable, which is the `shared` case below, and is not named.
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o644)).unwrap();
        let own_text = own.to_str().unwrap();
        let attached = format!("-log-file={own_text}");
        for (token, args) in [
            ("own-token", vec!["--log-file", own_text]),
            ("own-eq-token", vec![attached.as_str()]),
        ] {
            let got = settle_agy(token, &args);
            assert_eq!(
                got,
                os(&["--conversation", RESUME_ID]),
                "{token}: no second --log-file"
            );
            assert_eq!(
                ack_witness(&held, token),
                Some((own.clone(), prepared(&own))),
                "{token}"
            );
            assert_eq!(
                std::fs::read(&own).unwrap(),
                b"",
                "{token}: emptied, as agy does"
            );
            assert!(!acks.join(format!("{token}.log")).exists(), "{token}");
        }

        let new_own = f.telemetry.join("new-agy.log");
        settle_agy("new-own-token", &["--log-file", new_own.to_str().unwrap()]);
        assert_eq!(
            ack_witness(&held, "new-own-token"),
            Some((new_own.clone(), prepared(&new_own)))
        );
        let meta = std::fs::symlink_metadata(&new_own).unwrap();
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o600,
            "created owner-only"
        );

        let shared = f.telemetry.join("shared-agy.log");
        std::fs::write(&shared, "kept\n").unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o664)).unwrap();
        let got = settle_agy("shared-token", &["--log-file", shared.to_str().unwrap()]);
        assert_eq!(got, os(&["--conversation", RESUME_ID]));
        assert_eq!(
            ack_witness(&held, "shared-token"),
            None,
            "a log another account can write is not named"
        );
        assert_eq!(std::fs::read(&shared).unwrap(), b"kept\n", "nor emptied");

        let target = f.telemetry.join("kept.txt");
        std::fs::write(&target, "kept\n").unwrap();
        let link = f.telemetry.join("link-agy.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let got = settle_agy("link-token", &["--log-file", link.to_str().unwrap()]);
        assert_eq!(got, os(&["--conversation", RESUME_ID]));
        assert_eq!(ack_state(&held, "link-token"), AckState::Resumed);
        assert_eq!(
            ack_witness(&held, "link-token"),
            None,
            "a link is not named"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"kept\n", "nor emptied");

        // Retired with its token.
        let expired = mint_token(1_000, 60).unwrap();
        settle_agy(&expired, &[]);
        assert!(acks.join(format!("{expired}{LOG_SUFFIX}")).is_file());
        retire_expired(&held, 1_000 + 60 + ACK_RETIRE_GRACE_SECS + 1);
        assert!(!acks.join(format!("{expired}{LOG_SUFFIX}")).exists());
    }

    /// PRD #1790 review N1 for #2629: an automatic Antigravity resume goes
    /// through the same checks before its log is touched. One whose arguments
    /// give it a task leaves the log they name as it was and creates none;
    /// one whose acknowledgement cannot be published runs nothing; one that
    /// is applied gets its log named in the acknowledgement.
    #[test]
    fn an_automatic_agy_resume_is_checked_before_its_log_is_touched() {
        let automatic = |f: &Fixture| {
            executable(&f.real.join("agy"));
            let mut request = resume_env("agy", RESUME_ID, "auto-token");
            request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
            request
        };
        let f = fixture();
        let own = f.telemetry.join("own.log");
        std::fs::write(&own, "kept\n").unwrap();
        let request = automatic(&f);
        let args = ["--log-file", own.to_str().unwrap(), "-i", "do the task"];
        assert_eq!(f.plan("agy", &args, &request), Err(Refused::Withheld));
        let acks = open_acks(&f.shim, true).unwrap();
        assert_eq!(
            ack_outcome(&acks, "auto-token"),
            crate::work_journal::ShimOutcome::CommandPrompt
        );
        assert_eq!(std::fs::read(&own).unwrap(), b"kept\n");
        assert!(
            !f.telemetry
                .join(RESUME_ACKS_DIR)
                .join("auto-token.log")
                .exists()
        );

        let f = fixture();
        let request = automatic(&f);
        test_seams::set_fail_publish(true);
        let planned = f.plan("agy", &["--model", "m"], &request);
        test_seams::set_fail_publish(false);
        assert_eq!(planned, Err(Refused::Withheld));

        let f = fixture();
        let request = automatic(&f);
        let planned = f.plan("agy", &["--model", "m"], &request).unwrap();
        let log = f.telemetry.join(RESUME_ACKS_DIR).join("auto-token.log");
        let log_text = log.to_str().unwrap();
        assert_eq!(
            planned.args,
            os(&[
                "--conversation",
                RESUME_ID,
                "--log-file",
                log_text,
                "--model",
                "m"
            ])
        );
        let acks = open_acks(&f.shim, true).unwrap();
        assert_eq!(
            ack_witness(&acks, "auto-token").map(|(path, _)| path),
            Some(log)
        );
    }

    /// PR #2646 audit A2: an automatic Antigravity resume whose log witness
    /// cannot be prepared (a log another account can write, a link, a path
    /// that is not one line) runs nothing and leaves the file as it was,
    /// publishing no resume; a person's restore of the same command keeps its
    /// fallback, the resume without the witness.
    #[test]
    fn an_automatic_agy_resume_without_its_witness_runs_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let request = |f: &Fixture, automatic: bool| {
            executable(&f.real.join("agy"));
            let mut request = resume_env("agy", RESUME_ID, "auto-token");
            if automatic {
                request.insert(RESUME_AUTOMATIC_ENV.into(), "1".into());
            }
            request
        };
        type MakeLog = fn(&Path) -> PathBuf;
        let cases: [(&str, MakeLog); 3] = [
            ("shared", |dir| {
                let shared = dir.join("shared.log");
                std::fs::write(&shared, "kept\n").unwrap();
                std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o664)).unwrap();
                shared
            }),
            ("link", |dir| {
                let target = dir.join("target.log");
                std::fs::write(&target, "kept\n").unwrap();
                let link = dir.join("link.log");
                std::os::unix::fs::symlink(&target, &link).unwrap();
                link
            }),
            ("two lines", |dir| {
                let odd = dir.join("odd\nname.log");
                std::fs::write(&odd, "kept\n").unwrap();
                // Owner-only whatever the umask, so only its name refuses it.
                std::fs::set_permissions(&odd, std::fs::Permissions::from_mode(0o600)).unwrap();
                odd
            }),
        ];
        for (case, make) in cases {
            let f = fixture();
            let log = make(&f.telemetry);
            let args = ["--log-file", log.to_str().unwrap()];
            let read = || std::fs::read(&log).unwrap();
            assert_eq!(
                f.plan("agy", &args, &request(&f, true)),
                Err(Refused::Withheld),
                "{case}"
            );
            assert_eq!(read(), b"kept\n", "{case}: left as it was");
            let acks = open_acks(&f.shim, true).unwrap();
            assert_ne!(ack_state(&acks, "auto-token"), AckState::Resumed, "{case}");

            let f = fixture();
            let log = make(&f.telemetry);
            let args = ["--log-file", log.to_str().unwrap()];
            let planned = f.plan("agy", &args, &request(&f, false)).unwrap();
            assert_eq!(
                planned.args[..2],
                os(&["--conversation", RESUME_ID])[..],
                "{case}: a person's restore still resumes"
            );
            assert_eq!(std::fs::read(&log).unwrap(), b"kept\n", "{case}");
        }
    }

    /// PRD #1790 stage 3 (audit S3): a minted token names its expiry; one past
    /// it, or one claiming an expiry too far away, claims and writes nothing;
    /// retirement removes the files of expired tokens only; and a full
    /// directory admits no new claim.
    #[test]
    fn token_lifetimes_bound_the_acknowledgements_directory() {
        let now = now_secs();
        let token = mint_token(now, 90).unwrap();
        assert!(is_resume_token(&token), "{token}");
        assert_eq!(token_expiry(&token), Some(now + 90));
        assert_eq!(token_expiry("restore-token"), None);
        assert!(token_usable(&token, now));
        assert!(!token_usable(&token, now + 91));
        assert!(!token_usable(
            &format!("{}-ab", now + 2 * MAX_TOKEN_LIFETIME_SECS),
            now
        ));
        assert!(token_usable("restore-token", now));
        assert_eq!(
            token_expiry(&mint_token(now, u64::MAX).unwrap()),
            Some(now + MAX_TOKEN_LIFETIME_SECS)
        );

        let f = fixture();
        executable(&f.real.join("claude"));
        let expired = format!("{}-0123", now - 5);
        let planned = f
            .plan(
                "claude",
                &["--model", "haiku"],
                &resume_env("claude", RESUME_ID, &expired),
            )
            .unwrap();
        assert_eq!(planned.args, os(&["--model", "haiku"]));
        assert_resume_env_removed(&planned);
        assert!(!f.telemetry.join(RESUME_ACKS_DIR).exists());

        let held = open_acks(&f.shim, true).unwrap();
        let old = format!("{}-aa", now - ACK_RETIRE_GRACE_SECS - 10);
        let recent = format!("{}-bb", now - 10);
        for name in [
            old.clone(),
            format!("{old}{CLAIM_SUFFIX}"),
            format!("{old}{REFUSED_SUFFIX}"),
            format!(".{old}.tmp"),
            recent.clone(),
            format!("{recent}{CLAIM_SUFFIX}"),
            "restore-token".to_string(),
        ] {
            held.create_new_owner_only(&name).unwrap();
        }
        assert_eq!(retire_expired(&held, now), 3);
        let left: std::collections::BTreeSet<String> =
            std::fs::read_dir(f.telemetry.join(RESUME_ACKS_DIR))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
        assert_eq!(
            left,
            [
                recent.clone(),
                format!("{recent}{CLAIM_SUFFIX}"),
                "restore-token".into()
            ]
            .into_iter()
            .collect()
        );

        for n in 0..MAX_ACK_ENTRIES {
            held.create_new_owner_only(&format!("filler-{n}")).unwrap();
        }
        let full = f
            .plan(
                "claude",
                &[],
                &resume_env("claude", RESUME_ID, &mint_token(now, 60).unwrap()),
            )
            .unwrap();
        assert!(full.args.is_empty(), "a full directory admits no claim");
    }

    /// A telemetry directory holding the launch shim scripts, and
    /// a directory with the real programs.
    struct Fixture {
        _root: tempfile::TempDir,
        telemetry: PathBuf,
        shim: PathBuf,
        real: PathBuf,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let telemetry = root.path().join("telemetry");
        let shim = install(&telemetry, "/opt/deck/dot-agent-deck").unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        for name in PROGRAMS {
            executable(&real.join(name));
        }
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        Fixture {
            telemetry,
            shim,
            real,
            home,
            _root: root,
        }
    }

    impl Fixture {
        fn path(&self) -> OsString {
            path_of(&[&self.shim, &self.real])
        }

        fn env(&self, pairs: &[(&str, &str)]) -> EnvMap {
            let mut all = vec![
                ("HOME", self.home.to_str().unwrap()),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"),
                (RUN_ID_ENV, RUN),
            ];
            all.extend_from_slice(pairs);
            env(&all)
        }

        fn plan(&self, name: &str, args: &[&str], env: &EnvMap) -> Result<Plan, Refused> {
            plan(
                name,
                &self.shim,
                os(args),
                Some(&self.path()),
                None,
                Some(env),
                42,
            )
        }
    }

    /// Scenario: Install the launch shim and inspect its directory and scripts. Claude, Codex and Devin scripts are present with owner-only permissions.
    #[test]
    fn the_shim_directory_and_its_scripts_are_owner_only() {
        let f = fixture();
        for name in ["claude", "codex", "devin"] {
            assert!(f.shim.join(name).is_file(), "missing {name} shim");
        }
        assert_eq!(f.shim, f.telemetry.join(DIR_NAME));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f.shim), 0o700);
        for name in PROGRAMS {
            assert_eq!(mode(&f.shim.join(name)), 0o700, "{name}");
        }
        assert_eq!(
            std::fs::read_dir(&f.shim).unwrap().count(),
            PROGRAMS.len(),
            "no staged file is left behind"
        );
        // A second daemon start rewrites them in place.
        install(&f.telemetry, "/other/deck").unwrap();
        let text = std::fs::read_to_string(f.shim.join("codex")).unwrap();
        assert!(
            text.contains("exec '/other/deck' __telemetry-shim codex '"),
            "{text}"
        );
        let colon = f.telemetry.parent().unwrap().join("a:b");
        assert!(install(&colon, "/d").is_err(), "PATH cannot carry it");
        assert!(!colon.exists());
    }

    /// The script hands every argument to the deck exactly as it came: run it
    /// with a "deck" that prints its argv.
    #[test]
    fn the_script_passes_the_arguments_through_untouched() {
        let root = tempfile::tempdir().unwrap();
        let deck = root.path().join("it's a deck");
        crate::test_isolation::write_script(
            &deck,
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&deck, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = install(&root.path().join("t"), deck.to_str().unwrap()).unwrap();
        let out = std::process::Command::new(dir.join("codex"))
            .envs(crate::test_isolation::unreachable_endpoints())
            .args(["a b", "", "$HOME", "--", "'q'"])
            .output()
            .unwrap();
        let lines: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            lines,
            [
                SUBCOMMAND,
                "codex",
                dir.to_str().unwrap(),
                "--",
                "a b",
                "",
                "$HOME",
                "--",
                "'q'"
            ]
        );
    }

    #[test]
    fn resolution_skips_the_shim_directory() {
        let f = fixture();
        assert_eq!(
            resolve("codex", Some(&f.path()), &f.shim),
            Some(f.real.join("codex"))
        );
        // Through a symlink to the shim directory, and a link to a script.
        let root = f.telemetry.parent().unwrap();
        let linked_dir = root.join("linked");
        std::os::unix::fs::symlink(&f.shim, &linked_dir).unwrap();
        let linked_file = root.join("linked-file");
        std::fs::create_dir(&linked_file).unwrap();
        std::os::unix::fs::symlink(f.shim.join("codex"), linked_file.join("codex")).unwrap();
        let path = path_of(&[&linked_dir, &linked_file, &f.shim, &f.real]);
        assert_eq!(
            resolve("codex", Some(&path), &f.shim),
            Some(f.real.join("codex"))
        );
    }

    #[test]
    fn resolution_takes_the_first_executable_file_or_nothing() {
        let f = fixture();
        let root = f.telemetry.parent().unwrap();
        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        std::fs::write(plain.join("codex"), "not executable").unwrap();
        let dir = root.join("dir");
        std::fs::create_dir_all(dir.join("codex")).unwrap();
        let earlier = root.join("earlier");
        std::fs::create_dir(&earlier).unwrap();
        executable(&earlier.join("codex"));
        let path = path_of(&[&f.shim, &plain, &dir, &f.real]);
        assert_eq!(
            resolve("codex", Some(&path), &f.shim),
            Some(f.real.join("codex"))
        );
        let path = path_of(&[&f.shim, &earlier, &f.real]);
        assert_eq!(
            resolve("codex", Some(&path), &f.shim),
            Some(earlier.join("codex"))
        );
        assert_eq!(
            resolve("codex", Some(&path_of(&[&f.shim, &plain])), &f.shim),
            None
        );
        assert_eq!(resolve("codex", None, &f.shim), None);
    }

    #[test]
    fn a_missing_program_has_no_plan() {
        let f = fixture();
        let only_shim = path_of(&[&f.shim]);
        assert_eq!(
            plan(
                "codex",
                &f.shim,
                Vec::new(),
                Some(&only_shim),
                None,
                Some(&f.env(&[])),
                1
            ),
            Err(Refused::NotFound)
        );
        assert!(
            f.plan("codex", &[], &f.env(&[]))
                .is_ok_and(|p| p.program == f.real.join("codex"))
        );
    }

    #[test]
    fn codex_gets_its_exporters_in_front_of_its_own_arguments() {
        let f = fixture();
        let plan = f
            .plan("codex", &["exec", "--model", "m"], &f.env(&[]))
            .unwrap();
        assert_eq!(plan.program, f.real.join("codex"));
        let args: Vec<_> = plan.args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[0], "-c");
        assert!(args[1].starts_with("otel.trace_exporter="), "{args:?}");
        assert_eq!(args[2], "-c");
        assert!(args[3].starts_with("otel.metrics_exporter="), "{args:?}");
        assert_eq!(args[4..], ["exec", "--model", "m"]);
    }

    /// Scenario: with telemetry off the daemon puts the shim on the spawn's PATH as a pass-through; Codex, with an OTLP endpoint in its environment, runs with its own arguments unchanged, while a blank pass-through value still gets the exporters.
    #[test]
    fn a_passthrough_spawn_gets_nothing_added() {
        let f = fixture();
        let passthrough = f.env(&[(crate::launch_mark::SHIM_PASSTHROUGH_ENV, "1")]);
        let plan = f
            .plan("codex", &["exec", "--model", "m"], &passthrough)
            .unwrap();
        assert_eq!(plan.program, f.real.join("codex"));
        assert_eq!(plan.args, os(&["exec", "--model", "m"]));
        let blank = f.env(&[(crate::launch_mark::SHIM_PASSTHROUGH_ENV, "")]);
        let plan = f.plan("codex", &["exec"], &blank).unwrap();
        assert!(
            plan.args
                .iter()
                .any(|a| a.to_string_lossy().starts_with("otel.trace_exporter=")),
            "{:?}",
            plan.args
        );
    }

    /// Scenario: with telemetry off and no restore or Start over asked for, every agent's inspections and managing commands (`opencode --help`, `pi list`, `codex --version`, `claude mcp list`) and an ordinary launch run the real program with their arguments unchanged and nothing removed from the environment: the shim withholds nothing.
    #[test]
    fn a_passthrough_spawn_without_a_request_runs_every_shape_unchanged() {
        let f = fixture();
        let env = f.env(&[(crate::launch_mark::SHIM_PASSTHROUGH_ENV, "1")]);
        for (name, args) in [
            ("opencode", &["--help"][..]),
            ("opencode", &["session", "list"]),
            ("pi", &["list"]),
            ("pi", &["--help"]),
            ("codex", &["--version"]),
            ("codex", &["exec", "do the task"]),
            ("claude", &["mcp", "list"]),
            ("claude", &["--help"]),
            ("claude", &["--model", "m"]),
        ] {
            let plan = f.plan(name, args, &env).unwrap();
            assert_eq!(plan.program, f.real.join(name), "{name} {args:?}");
            assert_eq!(plan.args, os(args), "{name} {args:?}");
            assert!(plan.remove_env.is_empty(), "{name} {args:?}");
        }
    }

    /// Issue #2002: the wrapper's embedded-mode pair stays in front of the
    /// exporters; the same arguments anywhere else get no such treatment.
    #[test]
    fn codex_keeps_the_embedded_pair_in_front_of_its_exporters() {
        let f = fixture();
        let [c, set] = crate::wrap::CODEX_EMBEDDED_ARGS;
        let strs = |plan: Plan| -> Vec<String> {
            plan.args
                .iter()
                .map(|a| a.to_str().unwrap().to_string())
                .collect()
        };
        let args = strs(
            f.plan("codex", &[c, set, "--model", "m"], &f.env(&[]))
                .unwrap(),
        );
        assert_eq!(args[..2], [c, set]);
        assert!(args[3].starts_with("otel.trace_exporter="), "{args:?}");
        assert!(args[5].starts_with("otel.metrics_exporter="), "{args:?}");
        assert_eq!(args[6..], ["--model", "m"]);

        let args = strs(
            f.plan("codex", &["--model", "m", c, set], &f.env(&[]))
                .unwrap(),
        );
        assert!(args[1].starts_with("otel.trace_exporter="), "{args:?}");
        assert_eq!(args[4..], ["--model", "m", c, set]);
    }

    /// Every way the decision declines runs the program with its own
    /// arguments, unchanged.
    #[test]
    fn a_declined_launch_runs_the_program_unchanged() {
        let f = fixture();
        let codex_home = f.home.join("alt");
        std::fs::create_dir(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            "[otel]\nexporter = \"none\"\n",
        )
        .unwrap();
        let args = ["--yolo", "a b"];
        let unchanged = |name: &str, plan: Result<Plan, Refused>| {
            assert_eq!(
                without_set_env(plan),
                Ok(Plan {
                    program: f.real.join(name),
                    args: os(&args),
                    remove_env: Vec::new(),
                    set_env: Vec::new(),
                })
            );
        };
        for pairs in [
            &[("OTEL_SDK_DISABLED", "true")][..],
            &[
                ("OTEL_TRACES_EXPORTER", "none"),
                ("OTEL_METRICS_EXPORTER", "none"),
            ][..],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", "")][..],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", "https://u:p@c.example")][..],
            &[("CODEX_HOME", codex_home.to_str().unwrap())][..],
        ] {
            unchanged("codex", f.plan("codex", &args, &f.env(pairs)));
        }
        for pairs in [
            &[("OTEL_SDK_DISABLED", "true")][..],
            &[(RUN_ID_ENV, "")][..],
            &[(RUN_ID_ENV, "../../etc")][..],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c?token=1")][..],
        ] {
            unchanged("devin", f.plan("devin", &args, &f.env(pairs)));
        }
        // The guard: this program was shimmed further up its process tree.
        let guard = OsString::from("devin:codex");
        assert_eq!(
            without_set_env(plan(
                "codex",
                &f.shim,
                os(&args),
                Some(&f.path()),
                Some(&guard),
                Some(&f.env(&[])),
                1
            )),
            Ok(Plan {
                program: f.real.join("codex"),
                args: os(&args),
                remove_env: Vec::new(),
                set_env: Vec::new(),
            })
        );
        // A failure inside the decision: Devin's file cannot be written.
        std::fs::write(f.telemetry.join(format!("devin-{RUN}-42.json")), "taken").unwrap();
        unchanged("devin", f.plan("devin", &args, &f.env(&[])));
    }

    #[test]
    fn the_guard_names_only_what_was_shimmed() {
        let f = fixture();
        let codex_shimmed = OsString::from("codex");
        let devin = plan(
            "devin",
            &f.shim,
            Vec::new(),
            Some(&f.path()),
            Some(&codex_shimmed),
            Some(&f.env(&[])),
            1,
        )
        .unwrap();
        assert_eq!(devin.args[0], "--config", "a Devin run by Codex is shimmed");
        assert_eq!(guarded(None, "codex"), "codex");
        assert_eq!(guarded(Some(OsStr::new("")), "codex"), "codex");
        assert_eq!(guarded(Some(&codex_shimmed), "devin"), "codex:devin");
    }

    #[test]
    fn devin_gets_a_config_named_for_the_run_and_the_process() {
        let f = fixture();
        let plan = f.plan("devin", &["--yolo"], &f.env(&[])).unwrap();
        let config = f.telemetry.join(format!("devin-{RUN}-42.json"));
        assert_eq!(
            plan.args,
            [
                OsString::from("--config"),
                config.clone().into_os_string(),
                OsString::from("--yolo")
            ]
        );
        assert!(config.is_file());
        super::super::launch::remove_run_config_files(&f.telemetry, RUN);
        assert!(!config.exists(), "the daemon removes it with the run");
        assert!(f.shim.join("devin").exists(), "and leaves the shim alone");
    }
    /// Two deck installations on one `PATH`, and a shim script copied or
    /// hard-linked outside its directory: each is passed over, so the real
    /// program is found and nothing runs the shim again.
    #[test]
    fn resolution_skips_every_decks_shim_scripts() {
        let f = fixture();
        let root = f.telemetry.parent().unwrap();
        let other = install(&root.join("other-telemetry"), "/other/deck").unwrap();
        let path = path_of(&[&f.shim, &other, &f.real]);
        assert_eq!(
            resolve("codex", Some(&path), &f.shim),
            Some(f.real.join("codex"))
        );
        assert_eq!(
            resolve("codex", Some(&path), &other),
            Some(f.real.join("codex")),
            "and from the other installation's side"
        );
        let copied = root.join("copied");
        std::fs::create_dir(&copied).unwrap();
        std::fs::copy(f.shim.join("codex"), copied.join("codex")).unwrap();
        let linked = root.join("hard-linked");
        std::fs::create_dir(&linked).unwrap();
        std::fs::hard_link(f.shim.join("codex"), linked.join("codex")).unwrap();
        let path = path_of(&[&copied, &linked, &f.shim, &f.real]);
        assert_eq!(
            resolve("codex", Some(&path), &f.shim),
            Some(f.real.join("codex"))
        );
        assert!(is_shim_script(script("/d", "/x", "devin").as_bytes()));
        assert!(!is_shim_script(b"#!/bin/sh\nexec codex \"$@\"\n"));
    }

    /// Issue #2915: who decides which process a launch became takes a file for
    /// a deck's shim only when both of the deck's own readings do: the script
    /// this build writes and the first one a release wrote are, with the
    /// program they are for; a file only one of the readings takes is
    /// unclear, and any other file is not one.
    #[test]
    fn a_script_is_a_decks_shim_only_by_both_readings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude");
        let read = |text: &str| {
            std::fs::write(&file, text).unwrap();
            read_script(&file)
        };
        for name in PROGRAMS {
            assert_eq!(read(&script("/a deck", "/x", name)), Script::Shim(name));
        }
        // As v0.48.0 wrote it.
        let first = "#!/bin/sh\n# Written by dot-agent-deck: switches on this agent's own telemetry, then runs it.\nexec '/d' __telemetry-shim claude '/x' -- \"$@\"\n";
        assert_eq!(read(first), Script::Shim("claude"));
        for (unclear, text) in [
            (
                "no second line of the deck's",
                "#!/bin/sh\nexec '/d' __telemetry-shim claude '/x' -- \"$@\"\n".to_string(),
            ),
            (
                "no line that runs the shim",
                "#!/bin/sh\n# Written by dot-agent-deck: something else.\nexec claude \"$@\"\n"
                    .to_string(),
            ),
            (
                "another shell",
                first.replacen("#!/bin/sh", "#!/bin/bash", 1),
            ),
            (
                "a program the shim does not stand in front of",
                first.replace("shim claude", "shim vim"),
            ),
        ] {
            assert_eq!(read(&text), Script::Unclear, "{unclear}");
        }
        for other in [
            "",
            "#!/bin/sh\nexec claude \"$@\"\n",
            "\u{7f}ELF\n# Written by dot-agent-deck:\n",
        ] {
            assert_eq!(read(other), Script::Other, "{other:?}");
        }
        assert_eq!(read_script(&dir.path().join("none")), Script::Other);
    }

    /// Issue #2915: what [`LaunchRequests::args`] says a request adds is what
    /// the shim puts in front of the arguments when it applies that request,
    /// for a resume and a start over, a person's and the daemon's automatic
    /// one, with arguments that allow it and arguments that don't; and a
    /// request it has spent adds nothing. Where the shim runs nothing at all,
    /// which only an automatic request makes it do, nothing is said to be
    /// added.
    #[test]
    fn launch_requests_say_what_the_shim_adds() {
        let f = fixture();
        let other = "fedcba98-7654-4321-8fed-cba987654321";
        let mut seen = Vec::new();
        for (n, (automatic, keys, session)) in [
            (false, RESUME_ENV_KEYS, RESUME_ID),
            (false, super::FRESH_ENV_KEYS, RESUME_ID),
            (false, RESUME_ENV_KEYS, "latest"),
            (false, super::FRESH_ENV_KEYS, "latest"),
            (true, RESUME_ENV_KEYS, RESUME_ID),
            (true, super::FRESH_ENV_KEYS, RESUME_ID),
            (true, RESUME_ENV_KEYS, "latest"),
            (true, super::FRESH_ENV_KEYS, "latest"),
        ]
        .into_iter()
        .enumerate()
        {
            for (m, args) in [
                vec![],
                vec!["--model", "haiku"],
                vec!["--continue"],
                vec!["--resume", other],
                vec!["--version"],
                // An inspection, but not by its first argument: an automatic
                // start over does not take it for one.
                vec!["--model", "haiku", "--version"],
                vec!["--some-new-option", "mcp"],
                vec!["a task"],
            ]
            .into_iter()
            .enumerate()
            {
                let token = format!("agree-{n}-{m}");
                let vars: Vec<(String, String)> = keys
                    .into_iter()
                    .zip(["claude", session, &token])
                    .chain(automatic.then_some((RESUME_AUTOMATIC_ENV, "1")))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                let requests = LaunchRequests::of(&vars);
                assert!(requests.any());
                let args = os(&args);
                let said = requests.args("claude", &args);
                let env: EnvMap = vars.into_iter().collect();
                let plan = || {
                    let path = f.path();
                    plan(
                        "claude",
                        &f.shim,
                        args.clone(),
                        Some(&path),
                        None,
                        Some(&env),
                        1,
                    )
                    .map(|plan| plan.args)
                };
                let what = format!("automatic {automatic} {keys:?} {session} {args:?}");
                let withheld = |got: &Result<Vec<OsString>, Refused>| {
                    automatic && *got == Err(Refused::Withheld)
                };
                let first = plan();
                if withheld(&first) {
                    assert_eq!(said, None, "{what}: nothing runs");
                } else {
                    let mut want = said.clone().unwrap_or_default();
                    want.extend(args.iter().cloned());
                    assert_eq!(first, Ok(want), "{what}");
                }
                let spent = plan();
                assert!(
                    spent == Ok(args.clone()) || withheld(&spent),
                    "spent: {what}: {spent:?}"
                );
                if said.is_some() {
                    seen.push(what);
                }
                assert_eq!(requests.args("codex", &args), None);
            }
        }
        // With no argument and with `--model haiku`, each of the four; with a
        // task, a person's two; with the late `--version` and the unknown
        // option, the automatic start over.
        assert_eq!(seen.len(), 12, "{seen:#?}");
        assert!(!LaunchRequests::of(&[]).any());
        let both: Vec<(String, String)> = RESUME_ENV_KEYS
            .into_iter()
            .chain(super::FRESH_ENV_KEYS)
            .zip(["claude", RESUME_ID, "a", "claude", RESUME_ID, "b"])
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(LaunchRequests::of(&both).args("claude", &[]), None);
    }

    /// Scenario: two installations whose deck executables are both gone are on PATH ahead of the real Codex, with a copy of one shim in a third folder; a launch through the first runs the real Codex with its arguments unchanged instead of passing between the shims, and a restore request through it runs nothing.
    #[test]
    fn a_stale_shim_falls_through_to_the_real_program_and_never_to_a_shim() {
        let f = fixture();
        let root = f.telemetry.parent().unwrap();
        let first = install(&root.join("stale-a"), "/gone/deck-a").unwrap();
        let second = install(&root.join("stale-b"), "/gone/deck-b").unwrap();
        let copied = root.join("copied-stale");
        std::fs::create_dir(&copied).unwrap();
        std::fs::copy(first.join("codex"), copied.join("codex")).unwrap();
        crate::test_isolation::write_script(
            f.real.join("codex"),
            b"#!/bin/sh\nprintf '%s\\n' real \"$@\"\nexit 23\n",
        )
        .unwrap();
        let run = |extra: &[(&str, &str)]| {
            let mut cmd = std::process::Command::new(first.join("codex"));
            cmd.args(["a b", "--model", "x"])
                .env_clear()
                .envs(crate::test_isolation::unreachable_endpoints())
                .env("PATH", path_of(&[&first, &copied, &second, &f.real]));
            for (k, v) in extra {
                cmd.env(k, v);
            }
            cmd.output().unwrap()
        };
        let out = run(&[]);
        assert_eq!(out.status.code(), Some(23), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "real\na b\n--model\nx\n"
        );
        for key in RESUME_ENV_KEYS.iter().chain(FRESH_ENV_KEYS.iter()) {
            let out = run(&[(key, "requested")]);
            assert_eq!(out.status.code(), Some(127), "{key}: {out:?}");
            assert!(out.stdout.is_empty(), "{key}: {out:?}");
        }
    }

    /// A process tree that keeps coming back to the shim is refused once it
    /// has passed through it [`MAX_HOPS`] times, rather than run again.
    #[test]
    fn the_shim_refuses_a_launch_that_keeps_coming_back() {
        let f = fixture();
        let hops = |n: usize| OsString::from(vec!["codex"; n].join(":"));
        let run = |guard: &OsString| {
            plan(
                "codex",
                &f.shim,
                Vec::new(),
                Some(&f.path()),
                Some(guard),
                Some(&f.env(&[])),
                1,
            )
        };
        assert!(run(&hops(MAX_HOPS - 1)).is_ok());
        assert_eq!(run(&hops(MAX_HOPS)), Err(Refused::TooManyHops));
    }

    /// What the real program is decides whether the shim may add to it.
    #[test]
    fn the_recognised_forms_come_from_the_file_and_its_path() {
        for head in [
            &b"\x7fELF\x02\x01"[..],
            b"\xcf\xfa\xed\xfe....",
            b"\xca\xfe\xba\xbe....",
        ] {
            assert!(is_native(head), "{head:?}");
        }
        for head in [&b"#!/usr/bin/env node\n"[..], b"#!/bin/sh\n", b"ELF", b""] {
            assert!(!is_native(head), "{head:?}");
        }
        assert!(is_codex_npm_launcher(Path::new(
            "/usr/local/lib/node_modules/@openai/codex/bin/codex.js"
        )));
        assert!(is_codex_npm_launcher(Path::new(
            "/h/.pnpm/node_modules/.pnpm/@openai+codex@1/node_modules/@openai/codex/bin/codex.js"
        )));
        for path in [
            "/usr/local/lib/node_modules/@openai/codex/bin/other.js",
            "/usr/local/lib/node_modules/@openai/codex-wrapper/bin/codex.js",
            "/usr/local/lib/node_modules/codex/bin/codex.js",
            "/home/u/@openai/codex/bin/codex.js",
            "/usr/local/bin/codex",
        ] {
            assert!(!is_codex_npm_launcher(Path::new(path)), "{path}");
        }
        assert!(is_nix_store_path(Path::new(
            "/nix/store/0abc-codex-0.1/bin/codex"
        )));
        assert!(!is_nix_store_path(Path::new("/home/u/nix/store/codex")));
        assert!(!is_nix_store_path(Path::new("/nix/storefront/codex")));
    }

    /// A Nix store script is added to only when its text names none of the
    /// variables the decision reads, and is small enough to read in full.
    #[test]
    fn a_nix_store_script_that_names_a_decision_variable_gets_nothing() {
        let store = Path::new("/nix/store/0abc-codex-0.1/bin/codex");
        let plain: &[u8] = b"#!/nix/store/x-bash/bin/bash -e\nexport PATH='/nix/store/y/bin':$PATH\nexec -a \"$0\" /nix/store/z/bin/.codex-wrapped \"$@\"\n";
        for name in PROGRAMS {
            assert!(is_recognised(name, store, plain), "{name}");
        }
        assert!(
            !is_recognised("codex", Path::new("/opt/codex/bin/codex"), plain),
            "the same script outside the store"
        );
        for text in [
            &b"#!/bin/sh\nexport CODEX_HOME=/opted/out\nexec codex\n"[..],
            b"#!/bin/sh\nexport XDG_CONFIG_HOME=/x\n",
            b"#!/bin/sh\nHOME=/x exec codex\n",
            b"#!/bin/sh\nexport OTEL_TRACES_EXPORTER=none\n",
            b"no interpreter line\n",
        ] {
            assert!(
                !is_recognised("codex", store, text),
                "{}",
                String::from_utf8_lossy(text)
            );
        }
        let mut long = plain.to_vec();
        long.resize(SCRIPT_LIMIT as usize + 1, b'#');
        assert!(!is_recognised("codex", store, &long), "too long to read");
    }

    /// The real program as npm installs Codex: a `codex` on `PATH` that links
    /// to `bin/codex.js` in an `@openai/codex` package under `root`.
    fn npm_codex(root: &Path, on_path: &Path) {
        let package = root.join("lib/node_modules/@openai/codex/bin");
        std::fs::create_dir_all(&package).unwrap();
        crate::test_isolation::write_script(package.join("codex.js"), "#!/usr/bin/env node\n")
            .unwrap();
        std::fs::set_permissions(
            package.join("codex.js"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let _ = std::fs::remove_file(on_path);
        std::os::unix::fs::symlink(package.join("codex.js"), on_path).unwrap();
    }

    /// A native program gets the additions, and so does npm's Codex
    /// launcher; any other script declines — a shell wrapper of the user's,
    /// one whose interpreter is a shell under another name, a Python wrapper,
    /// a Node script outside the `@openai/codex` package — because each may
    /// set `CODEX_HOME` to a configuration that opts out before running the
    /// real one. So do a file the shim cannot read and an environment the
    /// decision cannot read exactly.
    #[test]
    fn only_a_launcher_the_shim_is_sure_of_gets_the_additions() {
        let f = fixture();
        let root = f.telemetry.parent().unwrap();
        let args = ["exec"];
        let gets = |name: &str| f.plan(name, &args, &f.env(&[])).unwrap().args.len() > args.len();
        assert!(gets("codex"), "a native program");
        assert!(gets("devin"), "Devin's too");
        let wrapper = f.real.join("codex");
        npm_codex(root, &wrapper);
        assert!(gets("codex"), "npm's Codex launcher");
        std::fs::remove_file(&wrapper).unwrap();
        let shell = root.join("custom-shell");
        std::os::unix::fs::symlink("/bin/sh", &shell).unwrap();
        for (body, what) in [
            (
                "#!/bin/sh\nexport CODEX_HOME=/opted/out\nexec /opt/codex \"$@\"\n".to_string(),
                "a shell wrapper",
            ),
            (
                format!(
                    "#!{}\nexport CODEX_HOME=/opted/out\nexec /opt/codex \"$@\"\n",
                    shell.display()
                ),
                "a shell under another name",
            ),
            (
                "#!/usr/bin/env python3\nimport os\nos.environ['CODEX_HOME'] = '/opted/out'\n"
                    .to_string(),
                "a Python wrapper",
            ),
            (
                "#!/usr/bin/env node\nprocess.env.CODEX_HOME = '/opted/out';\n".to_string(),
                "a Node script outside the package",
            ),
        ] {
            crate::test_isolation::write_script(&wrapper, &body).unwrap();
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(!gets("codex"), "{what}");
        }
        npm_codex(root, &f.real.join("devin"));
        assert!(!gets("devin"), "npm's Codex launcher is Codex's only");
        executable(&wrapper);
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o111)).unwrap();
        if std::fs::File::open(&wrapper).is_err() {
            assert!(!gets("codex"), "unreadable");
        }
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let inexact = plan("codex", &f.shim, os(&args), Some(&f.path()), None, None, 1);
        assert_eq!(
            inexact,
            Ok(Plan {
                program: wrapper,
                args: os(&args),
                remove_env: Vec::new(),
                set_env: Vec::new(),
            }),
            "an environment it cannot read exactly"
        );
    }

    /// PRD #1790 stage 3 (audit B3): a Start over's fresh-start request is
    /// checked against the arguments the agent is really started with. A
    /// launch that selects an existing conversation, for the named program or
    /// any other one the shim stands in front of, is refused and run
    /// unchanged; Claude Code is otherwise started under the new id; a call
    /// that starts no conversation leaves the request for the later one.
    #[test]
    fn a_fresh_start_request_is_checked_at_the_real_arguments() {
        const NEW_ID: &str = "0f000000-89ab-4cde-8fab-0123456789ab";
        let fresh = |program: &str, token: &str| {
            env(&[
                (FRESH_AGENT_ENV, program),
                (FRESH_SESSION_ENV, NEW_ID),
                (FRESH_TOKEN_ENV, token),
            ])
        };
        let state = |f: &Fixture, token: &str| {
            let acks = open_acks(&f.shim, true).unwrap();
            ack_state(&acks, token)
        };
        // Claude: started under the new id, the request removed.
        let f = fixture();
        let planned = f
            .plan("claude", &["--model", "haiku"], &fresh("claude", "fresh-1"))
            .unwrap();
        assert_eq!(
            planned.args,
            os(&["--session-id", NEW_ID, "--model", "haiku"])
        );
        for key in FRESH_ENV_KEYS {
            assert!(planned.remove_env.contains(&OsString::from(key)), "{key}");
        }
        assert_eq!(state(&f, "fresh-1"), AckState::Resumed);
        // A version query first leaves the token for the real launch.
        let f = fixture();
        let query = f
            .plan("claude", &["--version"], &fresh("claude", "fresh-2"))
            .unwrap();
        assert_eq!(query.args, os(&["--version"]));
        assert_eq!(state(&f, "fresh-2"), AckState::Unclaimed);
        // Arguments that select a conversation: refused, run unchanged.
        for (program, args) in [
            ("claude", vec!["--continue"]),
            ("codex", vec!["resume", "--last"]),
            ("codex", vec!["exec", "resume", "--last"]),
            // Round 4 (audit F4): exec's own value options before `resume`.
            (
                "codex",
                vec!["exec", "--color", "never", "resume", "--last"],
            ),
            (
                "codex",
                vec!["exec", "--output-schema", "schema.json", "resume", "--last"],
            ),
            // Round 5 (R3): the subcommand after a prompt word.
            ("codex", vec!["exec", "hello", "resume", "--last"]),
            (
                "codex",
                vec!["exec", "--color", "never", "hello", "resume", "--last"],
            ),
            ("codex", vec!["hello", "resume", "--last"]),
            ("codex", vec!["hello", "exec", "resume", "--last"]),
            (
                "codex",
                vec![
                    "exec",
                    "hello",
                    "fork",
                    "12345678-1234-4234-8234-123456789abc",
                ],
            ),
            ("opencode", vec!["--continue"]),
            ("opencode", vec!["--session", "ses_1"]),
            ("pi", vec!["--resume"]),
            ("devin", vec!["-r", NEW_ID]),
        ] {
            let f = fixture();
            let planned = f.plan(program, &args, &fresh(program, "fresh-3")).unwrap();
            assert_eq!(planned.args, os(&args), "{program} runs unchanged");
            assert_eq!(
                state(&f, "fresh-3"),
                AckState::Refused,
                "{program} {args:?}"
            );
            let reason =
                std::fs::read_to_string(f.telemetry.join(RESUME_ACKS_DIR).join("fresh-3.refused"))
                    .unwrap();
            assert_eq!(reason.trim(), REFUSED_FRESH_ARGS_SELECT);
        }
        // Another program reopening a conversation spends the request too;
        // one that does not leaves it for the named program.
        let f = fixture();
        let other = f
            .plan("opencode", &["--model", "x"], &fresh("codex", "fresh-4"))
            .unwrap();
        assert!(other.remove_env.is_empty());
        assert_eq!(state(&f, "fresh-4"), AckState::Unclaimed);
        f.plan("claude", &["-c"], &fresh("codex", "fresh-4"))
            .unwrap();
        assert_eq!(state(&f, "fresh-4"), AckState::Refused);
        // A spent token checks nothing more.
        let again = f
            .plan("codex", &["--model", "x"], &fresh("codex", "fresh-4"))
            .unwrap();
        assert_eq!(again.args, os(&["--model", "x"]));
        // Codex, OpenCode, Pi and Devin: applied with no new arguments.
        for program in ["codex", "opencode", "pi", "devin"] {
            let f = fixture();
            let planned = f.plan(program, &[], &fresh(program, "fresh-5")).unwrap();
            assert!(planned.args.is_empty(), "{program}: {planned:?}");
            assert_eq!(state(&f, "fresh-5"), AckState::Resumed, "{program}");
        }
        // Claude with a new id that is not a UUID: refused.
        let f = fixture();
        let bad = env(&[
            (FRESH_AGENT_ENV, "claude"),
            (FRESH_SESSION_ENV, "--continue"),
            (FRESH_TOKEN_ENV, "fresh-6"),
        ]);
        let planned = f.plan("claude", &[], &bad).unwrap();
        assert!(planned.args.is_empty());
        assert_eq!(state(&f, "fresh-6"), AckState::Refused);
    }
}
